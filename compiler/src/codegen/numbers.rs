//! Unboxed integer and float arithmetic.

use super::*;
use crate::int_ops::IntOp;

impl Codegen {
    pub(super) fn is_kint(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.int_info.is_ivar(&ctx.func_name, n),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => self.is_kint(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                let basic = matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                );
                let shift = matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0);
                (basic || shift) && self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if self.int_info.int_ret.contains(n))
            }
            Expr::Method { .. } => !ctx.locals.contains_key("math") && crate::types::wrapping_math(e).is_some(),
            Expr::Index { obj, index } => {
                matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_ilist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx)
            }
            _ => false,
        }
    }

    /// `math.wrapping_add(a, b)` and the like, when both operands are known ints.
    pub(super) fn wrapping_ints<'e>(&self, e: &'e Expr, ctx: &FnCtx) -> Option<(&'static str, &'e Expr, &'e Expr)> {
        crate::types::wrapping_math(e).filter(|(_, a, b)| {
            !ctx.locals.contains_key("math") && self.is_kint(a, ctx) && self.is_kint(b, ctx)
        })
    }

    pub(super) fn simple_rop(&self, e: &Expr, ctx: &FnCtx) -> Option<String> {
        match e {
            Expr::Int(n) => Some(format!("{n}")),
            Expr::Ident(n) if ctx.is_raw(n) => {
                if let Some(reg) = ctx.int_loc.get(n) {
                    return Some(reg.clone());
                }
                ctx.locals.get(n).map(|off| format!("[rbp{off}]"))
            }
            _ => None,
        }
    }

    /// Jumps to an error if the instruction before it overflowed. The error
    /// stands at the end of the function, see `overflow_errors`.
    pub(super) fn raise_on_overflow(&mut self, op: IntOp, line: u32, out: &mut String) {
        let label = match self.overflows.get(&(op as i32, line)) {
            Some(label) => label.clone(),
            None => self.new_label("overflow"),
        };
        let _ = writeln!(out, "    jo {label}");
        self.overflows.insert((op as i32, line), label);
    }

    pub(super) fn overflow_errors(&mut self, out: &mut String) {
        for ((op, line), label) in std::mem::take(&mut self.overflows) {
            let _ = writeln!(
                out,
                "{label}:\n    and rsp, -16\n    sub rsp, 32\n    mov ecx, {op}\n    mov edx, {line}\n    call lumen_int_overflow\n    ud2"
            );
        }
    }

    // Signed division by a compile-time constant, no idiv. Power-of-two divisors use
    // a shift (plus a bias so truncation rounds toward zero, not negative infinity);
    // everything else uses a precomputed magic multiply. Mirrors the interpreter so
    // both backends agree bit-for-bit.
    pub(super) fn const_div(&mut self, d: i64, out: &mut String) {
        if d == 1 {
            return;
        }
        if d == -1 {
            out.push_str("    neg rax\n");
            return;
        }
        let ad = (d as i128).unsigned_abs() as u64;
        if ad.is_power_of_two() {
            let k = ad.trailing_zeros();
            if k == 0 {
                // Dividing by +/-1: the shift is a no-op; sign handled below.
            } else {
                // Add (sign>>(64-k)) before the arithmetic shift so negatives
                // round toward zero to match C/Lumen integer division.
                out.push_str("    mov rcx, rax\n");
                out.push_str("    sar rcx, 63\n");
                let _ = writeln!(out, "    shr rcx, {}", 64 - k);
                out.push_str("    add rax, rcx\n");
                let _ = writeln!(out, "    sar rax, {k}");
            }
            if d < 0 {
                out.push_str("    neg rax\n");
            }
            return;
        }

        let (m, s) = magic_signed(ad);

        // Magic-number division: rax = (n * m) >> (64 + s), reading the high half
        // of the 128-bit imul from rdx. When m is "negative" (top bit set) add n
        // back to correct it, then add the sign bit so the result rounds toward 0.
        out.push_str("    mov rcx, rax\n");
        let _ = writeln!(out, "    movabs rdx, {m}");
        out.push_str("    imul rdx\n");
        out.push_str("    mov rax, rdx\n");

        if m < 0 {
            out.push_str("    add rax, rcx\n");
        }

        if s > 0 {
            let _ = writeln!(out, "    sar rax, {s}");
        }

        out.push_str("    mov rcx, rax\n");
        out.push_str("    shr rcx, 63\n");
        out.push_str("    add rax, rcx\n");

        if d < 0 {
            out.push_str("    neg rax\n");
        }
    }

    pub(super) fn simple_fop(&self, e: &Expr, ctx: &FnCtx) -> Option<String> {
        match e {
            Expr::Ident(n) if ctx.raw_fval(n) => {
                if let Some(reg) = ctx.float_loc.get(n) {
                    return Some(reg.to_string());
                }
                ctx.locals.get(n).map(|off| format!("[rbp{off}]"))
            }
            _ => None,
        }
    }

    pub(super) fn fmt_xmm(op: &str) -> String {
        if op.starts_with("xmm") {
            op.to_string()
        } else {
            format!("qword ptr {op}")
        }
    }

    pub(super) fn eval_raw(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Int(n) => {
                let _ = writeln!(out, "    mov rax, {n}");
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())
                    .map_err(|err| self.err(err))?
                    .ok_or_else(|| self.err("internal: failed to evaluate layout intrinsic"))?;
                let _ = writeln!(out, "    mov rax, {n}");
            }

            Expr::Ident(n) if ctx.is_raw(n) => {
                if let Some(reg) = ctx.int_loc.get(n) {
                    let _ = writeln!(out, "    mov rax, {reg}");
                } else {
                    let off = *ctx.locals.get(n).ok_or("native: raw ident not in scope")?;
                    let _ = writeln!(out, "    mov rax, [rbp{off}]");
                }
            }
            Expr::Method { .. } if self.wrapping_ints(e, ctx).is_some() => {
                let (inst, a, b) = self.wrapping_ints(e, ctx).unwrap_or(("add", e, e));
                self.eval_raw(a, ctx, out)?;
                let at = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{at}], rax");
                self.eval_raw(b, ctx, out)?;
                let inst = if inst == "mul" { "imul" } else { inst };
                let _ = writeln!(out, "    mov rcx, rax\n    mov rax, [rbp{at}]\n    {inst} rax, rcx");
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } if self.is_kint(expr, ctx) => {
                self.eval_raw(expr, ctx, out)?;
                out.push_str("    neg rax\n");
                self.raise_on_overflow(IntOp::Neg, self.cur_line, out);
            }
            Expr::Unary {
                op: UnOp::BitNot,
                expr,
            } if self.is_kint(expr, ctx) => {
                self.eval_raw(expr, ctx, out)?;
                out.push_str("    not rax\n");
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
                    && self.is_kint(lhs, ctx)
                    && self.is_kint(rhs, ctx) =>
            {
                self.eval_raw(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                self.eval_raw(rhs, ctx, out)?;
                let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                match op {
                    BinOp::BitAnd => out.push_str("    and rax, rcx\n"),
                    BinOp::BitOr => out.push_str("    or rax, rcx\n"),
                    BinOp::BitXor => out.push_str("    xor rax, rcx\n"),
                    _ => unreachable!(),
                }
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0)
                    && self.is_kint(lhs, ctx) =>
            {
                self.eval_raw(lhs, ctx, out)?;
                let Expr::Int(k) = &**rhs else {
                    unreachable!()
                };
                let sh = *k;
                if sh >= 64 {
                    if *op == BinOp::Shl {
                        out.push_str("    xor eax, eax\n");
                    } else {
                        out.push_str("    sar rax, 63\n");
                    }
                } else if sh > 0 {
                    let inst = if *op == BinOp::Shl { "shl" } else { "sar" };
                    let _ = writeln!(out, "    {inst} rax, {sh}");
                }
            }

            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kint(lhs, ctx)
                    && self.is_kint(rhs, ctx) =>
            {
                if matches!(op, BinOp::Div | BinOp::Mod) {
                    if let Expr::Int(d) = &**rhs {
                        let d = *d;
                        if d != 0 {
                            self.eval_raw(lhs, ctx, out)?;
                            if matches!(op, BinOp::Mod) {
                                // n % 2^k by masking, no idiv/imul. Bias by the
                                // sign so the remainder truncates toward zero
                                // (matches interp wrapping_rem). Guard: positive
                                // power-of-two with d-1 in imm32.
                                let ad = (d as i128).unsigned_abs() as u64;
                                if d > 0 && ad.is_power_of_two() && d <= (1i64 << 31) {
                                    let k = ad.trailing_zeros();
                                    let mask = d - 1;
                                    out.push_str("    mov rcx, rax\n");
                                    out.push_str("    sar rcx, 63\n");
                                    let _ = writeln!(out, "    shr rcx, {}", 64 - k);
                                    out.push_str("    add rax, rcx\n");
                                    let _ = writeln!(out, "    and rax, {mask}");
                                    out.push_str("    sub rax, rcx\n");
                                    return Ok(());
                                }
                                let nt = self.temp(ctx);
                                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                                self.const_div(d, out);

                                let _ = writeln!(out, "    movabs rcx, {d}");
                                out.push_str("    imul rax, rcx\n");
                                out.push_str("    mov rcx, rax\n");
                                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                                out.push_str("    sub rax, rcx\n");
                            } else {
                                self.const_div(d, out);
                                if d == -1 {
                                    self.raise_on_overflow(IntOp::Div, self.cur_line, out);
                                }
                            }
                            return Ok(());
                        }
                    }
                }

                let what = IntOp::of(*op).unwrap_or(IntOp::Add);
                if !matches!(op, BinOp::Div | BinOp::Mod) {
                    if let Some(rhs_op) = self.simple_rop(rhs, ctx) {
                        self.eval_raw(lhs, ctx, out)?;

                        let imm32 = match &**rhs {
                            Expr::Int(n) => i32::try_from(*n).ok(),
                            _ => None,
                        };
                        match (op, imm32) {
                            (BinOp::Add | BinOp::AddAssign, Some(n)) => {
                                let _ = writeln!(out, "    add rax, {n}");
                            }
                            (BinOp::Sub, Some(n)) => {
                                let _ = writeln!(out, "    sub rax, {n}");
                            }
                            (BinOp::Mul, Some(n)) => {
                                let _ = writeln!(out, "    imul rax, rax, {n}");
                            }
                            _ => {
                                let _ = writeln!(out, "    mov rcx, {rhs_op}");
                                match op {
                                    BinOp::Add | BinOp::AddAssign => out.push_str("    add rax, rcx\n"),
                                    BinOp::Sub => out.push_str("    sub rax, rcx\n"),
                                    BinOp::Mul => out.push_str("    imul rax, rcx\n"),
                                    _ => unreachable!(),
                                }
                            }
                        }
                        self.raise_on_overflow(what, self.cur_line, out);
                        return Ok(());
                    }

                    if let Some(lhs_op) = self.simple_rop(lhs, ctx) {
                        self.eval_raw(rhs, ctx, out)?;
                        match op {
                            BinOp::Add | BinOp::AddAssign => {
                                let _ = writeln!(out, "    mov rcx, {lhs_op}");
                                out.push_str("    add rax, rcx\n");
                            }
                            BinOp::Mul => {
                                let _ = writeln!(out, "    mov rcx, {lhs_op}");
                                out.push_str("    imul rax, rcx\n");
                            }
                            BinOp::Sub => {
                                out.push_str("    mov rcx, rax\n");
                                let _ = writeln!(out, "    mov rax, {lhs_op}");
                                out.push_str("    sub rax, rcx\n");
                            }
                            _ => unreachable!(),
                        }
                        self.raise_on_overflow(what, self.cur_line, out);
                        return Ok(());
                    }
                }

                self.eval_raw(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                self.eval_raw(rhs, ctx, out)?;
                match op {
                    BinOp::Add | BinOp::AddAssign => {
                        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                        out.push_str("    add rax, rcx\n");
                        self.raise_on_overflow(what, self.cur_line, out);
                    }
                    BinOp::Sub => {
                        out.push_str("    mov rcx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        out.push_str("    sub rax, rcx\n");
                        self.raise_on_overflow(what, self.cur_line, out);
                    }
                    BinOp::Mul => {
                        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                        out.push_str("    imul rax, rcx\n");
                        self.raise_on_overflow(what, self.cur_line, out);
                    }

                    BinOp::Div | BinOp::Mod => {
                        // Variable divisor: branch on 0 or -1 to runtime so division by
                        // zero errors identically and INT64_MIN / -1 never triggers #DE.
                        let nz = self.new_label("divnz");
                        let slow = self.new_label("divslow");
                        let done = self.new_label("divdone");
                        out.push_str("    test rax, rax\n");
                        let _ = writeln!(out, "    jz {slow}");
                        out.push_str("    cmp rax, -1\n");
                        let _ = writeln!(out, "    jne {nz}");
                        let _ = writeln!(out, "{slow}:");

                        self.emit_box_val(out);
                        out.push_str("    mov rdx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        self.emit_box_val(out);
                        out.push_str("    mov rcx, rax\n");
                        let f = Self::op_name(*op);
                        let _ = writeln!(out, "    call {f}");
                        self.emit_unbox_val(out);
                        let _ = writeln!(out, "    jmp {done}");

                        let _ = writeln!(out, "{nz}:");
                        out.push_str("    mov rcx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        out.push_str("    cqo\n    idiv rcx\n");
                        if matches!(op, BinOp::Mod) {
                            out.push_str("    mov rax, rdx\n");
                        }
                        let _ = writeln!(out, "{done}:");
                    }
                    _ => unreachable!(),
                }
            }

            Expr::Binary {
                op: BinOp::Pow,
                lhs,
                rhs,
            } if self.is_kint(lhs, ctx)
                && matches!(&**rhs, Expr::Int(e) if (0..=8).contains(e)) =>
            {
                let exp = match &**rhs {
                    Expr::Int(e) => *e,
                    _ => unreachable!(),
                };
                if exp == 0 {
                    out.push_str("    mov rax, 1\n");
                } else {
                    self.eval_raw(lhs, ctx, out)?;
                    let bt = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{bt}], rax");

                    for _ in 1..exp {
                        let _ = writeln!(out, "    mov rcx, [rbp{bt}]");
                        out.push_str("    imul rax, rcx\n");
                        self.raise_on_overflow(IntOp::Pow, self.cur_line, out);
                    }
                }
            }

            // Int-list unboxed read: bounds-checked inline load + unbox, skipping
            // the lumen_index_get dispatch. Mirror of the float-list movsd path but
            // the element is a NaN-boxed int, so we shl/sar-unbox instead. The slow
            // path (negative/oob index) falls back to the runtime so it raises the
            // same error and stays byte-identical.
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_ilist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx) =>
            {
                self.gen_expr(obj, ctx, out)?;
                let objt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{objt}], rax");

                self.eval_raw(index, ctx, out)?;
                let idxt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idxt}], rax");

                let slow = self.new_label("ilidx_slow");
                let done = self.new_label("ilidx_done");

                let _ = writeln!(out, "    mov r8, [rbp{objt}]");
                out.push_str("    mov r11, 0xFFFFFFFFFFFF\n    and r8, r11\n");

                let _ = writeln!(out, "    mov r9, [rbp{idxt}]");
                out.push_str("    test r9, r9\n");
                let _ = writeln!(out, "    js {slow}");
                out.push_str("    cmp r9, qword ptr [r8+16]\n");
                let _ = writeln!(out, "    jae {slow}");

                // items pointer at +32; element is a NaN-boxed int -> unbox into rax.
                out.push_str("    mov r8, qword ptr [r8+32]\n");
                out.push_str("    mov rax, qword ptr [r8+r9*8]\n");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{slow}:");
                let _ = writeln!(out, "    mov rax, [rbp{idxt}]");
                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{objt}]");
                out.push_str("    call lumen_index_get\n");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "{done}:");
            }

            Expr::Call { callee, args }
                if matches!(&**callee, Expr::Ident(n)
                    if self.int_info.int_ret.contains(n)) =>
            {
                if let Expr::Ident(n) = &**callee {
                    if self.raw_fns.contains(n)
                        && self
                            .fns
                            .get(n)
                            .is_some_and(|f| f.params.len() == args.len())
                    {
                        self.raw_call(n, args, ctx, out)?;
                        self.line_after(e, ctx, out);
                        return Ok(());
                    }
                }
                self.gen_expr(e, ctx, out)?;
                self.emit_unbox_val(out);
            }

            _ => {
                self.gen_expr(e, ctx, out)?;
                self.emit_unbox_val(out);
            }
        }
        Ok(())
    }

    pub(super) fn is_kfloat(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Float(_) => true,
            Expr::Ident(n) => self.int_info.is_fvar(&ctx.func_name, n),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => self.is_kfloat(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kfloat(lhs, ctx)
                    && self.is_kfloat(rhs, ctx)
            }
            Expr::Call { callee, args } => match &**callee {
                // gen_call reaches the builtin conversion whenever no local
                // shadows it; it returns a float or raises.
                Expr::Ident(n) if n == "float" => args.len() == 1 && !ctx.locals.contains_key(n),
                Expr::Ident(n) => self.int_info.float_ret.contains(n),
                _ => false,
            },
            // types::FLOAT_MATH functions return a float or raise; the guard is
            // gen_method's test for a module call.
            Expr::Method { obj, name, args } => {
                matches!(&**obj, Expr::Ident(m) if m == "math" && !ctx.locals.contains_key(m))
                    && crate::types::is_float_math(name, args.len())
            }
            // A field whose every write stores a float (types::float_fields).
            Expr::Field { obj, name } => self.int_info.is_float_field_read(obj, name),

            Expr::Index { obj, index } => {
                matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_flist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx)
            }
            _ => false,
        }
    }

    pub(super) fn idx_intish(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.int_info.is_ivar(&ctx.func_name, n) || ctx.is_raw(n),
            Expr::Binary { op, lhs, rhs } => {
                matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                ) && self.idx_intish(lhs, ctx)
                    && self.idx_intish(rhs, ctx)
            }
            _ => false,
        }
    }

    pub(super) fn eval_rfloat(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Float(x) => {
                let lbl = self.add_double(x.to_bits());
                let _ = writeln!(out, "    movsd xmm0, qword ptr [rip + {lbl}]");
            }

            Expr::Ident(n) if ctx.raw_fval(n) => {
                if let Some(reg) = ctx.float_loc.get(n) {
                    let _ = writeln!(out, "    movapd xmm0, {reg}");
                } else {
                    let off = *ctx
                        .locals
                        .get(n)
                        .ok_or("native: raw-float ident not in scope")?;
                    let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                }
            }

            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } if self.is_kfloat(expr, ctx) => {
                self.eval_rfloat(expr, ctx, out)?;
                out.push_str("    movq rax, xmm0\n");
                out.push_str("    mov rcx, 0x8000000000000000\n    xor rax, rcx\n");
                out.push_str("    movq xmm0, rax\n");
            }

            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kfloat(lhs, ctx)
                    && self.is_kfloat(rhs, ctx) =>
            {
                if !matches!(op, BinOp::Mod) {
                    if let Some(rhs_op) = self.simple_fop(rhs, ctx) {
                        self.eval_rfloat(lhs, ctx, out)?;
                        let ins = match op {
                            BinOp::Add | BinOp::AddAssign => "addsd",
                            BinOp::Sub => "subsd",
                            BinOp::Mul => "mulsd",
                            BinOp::Div => "divsd",
                            _ => unreachable!(),
                        };
                        let _ = writeln!(out, "    {} xmm0, {}", ins, Self::fmt_xmm(&rhs_op));
                        return Ok(());
                    }

                    if let Some(lhs_op) = self.simple_fop(lhs, ctx) {
                        match op {
                            BinOp::Add | BinOp::AddAssign | BinOp::Mul => {
                                self.eval_rfloat(rhs, ctx, out)?;
                                let ins = if matches!(op, BinOp::Add | BinOp::AddAssign) {
                                    "addsd"
                                } else {
                                    "mulsd"
                                };
                                let _ =
                                    writeln!(out, "    {} xmm0, {}", ins, Self::fmt_xmm(&lhs_op));
                            }
                            BinOp::Sub | BinOp::Div => {
                                self.eval_rfloat(rhs, ctx, out)?;
                                out.push_str("    movapd xmm1, xmm0\n");

                                if lhs_op.starts_with("xmm") {
                                    let _ = writeln!(out, "    movapd xmm0, {lhs_op}");
                                } else {
                                    let _ = writeln!(out, "    movsd xmm0, qword ptr {lhs_op}");
                                }
                                let ins = if matches!(op, BinOp::Sub) {
                                    "subsd"
                                } else {
                                    "divsd"
                                };
                                let _ = writeln!(out, "    {ins} xmm0, xmm1");
                            }
                            _ => unreachable!(),
                        }
                        return Ok(());
                    }
                }

                self.eval_rfloat(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    movsd qword ptr [rbp{lt}], xmm0");
                self.eval_rfloat(rhs, ctx, out)?;
                out.push_str("    movapd xmm1, xmm0\n");
                let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{lt}]");
                match op {
                    BinOp::Add | BinOp::AddAssign => out.push_str("    addsd xmm0, xmm1\n"),
                    BinOp::Sub => out.push_str("    subsd xmm0, xmm1\n"),
                    BinOp::Mul => out.push_str("    mulsd xmm0, xmm1\n"),
                    BinOp::Div => out.push_str("    divsd xmm0, xmm1\n"),
                    BinOp::Mod => {
                        out.push_str("    movapd xmm2, xmm0\n");
                        out.push_str("    divsd xmm0, xmm1\n");
                        out.push_str("    cvttsd2si rax, xmm0\n");
                        out.push_str("    cvtsi2sd xmm0, rax\n");
                        out.push_str("    mulsd xmm0, xmm1\n");
                        out.push_str("    subsd xmm2, xmm0\n");
                        out.push_str("    movapd xmm0, xmm2\n");
                    }
                    _ => unreachable!(),
                }
            }

            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_flist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx) =>
            {
                self.gen_expr(obj, ctx, out)?;
                let objt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{objt}], rax");

                self.eval_raw(index, ctx, out)?;
                let idxt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idxt}], rax");

                let slow = self.new_label("flidx_slow");
                let done = self.new_label("flidx_done");

                let _ = writeln!(out, "    mov r8, [rbp{objt}]");
                out.push_str("    mov r11, 0xFFFFFFFFFFFF\n    and r8, r11\n");

                let _ = writeln!(out, "    mov r9, [rbp{idxt}]");
                out.push_str("    test r9, r9\n");
                let _ = writeln!(out, "    js {slow}");
                out.push_str("    cmp r9, qword ptr [r8+16]\n");
                let _ = writeln!(out, "    jae {slow}");

                out.push_str("    mov r8, qword ptr [r8+32]\n");
                out.push_str("    movsd xmm0, qword ptr [r8+r9*8]\n");
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{slow}:");
                let _ = writeln!(out, "    mov rax, [rbp{idxt}]");
                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{objt}]");
                out.push_str("    call lumen_index_get\n");
                out.push_str("    movq xmm0, rax\n");
                let _ = writeln!(out, "{done}:");
            }

            Expr::Call { callee, .. }
                if matches!(&**callee, Expr::Ident(n)
                    if self.int_info.float_ret.contains(n)) =>
            {
                self.gen_expr(e, ctx, out)?;
                out.push_str("    movq xmm0, rax\n");
            }

            // sqrt, min and max of proven floats in one instruction. minsd and
            // maxsd return the second operand unless the first compares less
            // (greater), which is the runtime's `x < y ? x : y`, NaN included.
            Expr::Method { obj, name, args }
                if matches!(&**obj, Expr::Ident(m) if m == "math")
                    && self.is_kfloat(e, ctx)
                    && matches!((name.as_str(), args.len()), ("sqrt", 1) | ("min", 2) | ("max", 2))
                    && args.iter().all(|a| self.is_kfloat(a, ctx)) =>
            {
                if name == "sqrt" {
                    self.eval_rfloat(&args[0], ctx, out)?;
                    out.push_str("    sqrtsd xmm0, xmm0\n");
                } else {
                    self.eval_rfloat(&args[0], ctx, out)?;
                    let lt = self.temp(ctx);
                    let _ = writeln!(out, "    movsd qword ptr [rbp{lt}], xmm0");
                    self.eval_rfloat(&args[1], ctx, out)?;
                    out.push_str("    movapd xmm1, xmm0\n");
                    let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{lt}]");
                    let ins = if name == "min" { "minsd" } else { "maxsd" };
                    let _ = writeln!(out, "    {ins} xmm0, xmm1");
                }
            }

            _ => {
                self.gen_expr(e, ctx, out)?;
                out.push_str("    movq xmm0, rax\n");
            }
        }
        Ok(())
    }

    pub(super) fn op_name(op: BinOp) -> &'static str {
        match op {
            BinOp::Add => "lumen_add",
            BinOp::AddAssign => "lumen_add_assign",
            BinOp::Sub => "lumen_sub",
            BinOp::Mul => "lumen_mul",
            BinOp::MatMul => "lumen_matmul",
            BinOp::Pow => "lumen_pow",
            BinOp::Div => "lumen_div",
            BinOp::FloorDiv => "lumen_floordiv",
            BinOp::Mod => "lumen_mod",
            BinOp::BitAnd => "lumen_bitand",
            BinOp::BitOr => "lumen_bitor",
            BinOp::BitXor => "lumen_bitxor",
            BinOp::Shl => "lumen_shl",
            BinOp::Shr => "lumen_shr",
            BinOp::Eq => "lumen_eq",
            BinOp::Ne => "lumen_ne",
            BinOp::Lt => "lumen_lt",
            BinOp::Le => "lumen_le",
            BinOp::Gt => "lumen_gt",
            BinOp::Ge => "lumen_ge",
            BinOp::In => "lumen_in",
            BinOp::NotIn => "lumen_not_in",
            BinOp::And | BinOp::Or | BinOp::Coalesce => unreachable!(),
        }
    }
}
