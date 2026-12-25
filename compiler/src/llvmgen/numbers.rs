//! Unboxed integer and float arithmetic.

use super::*;
use crate::int_ops::IntOp;

impl LlvmGen {
    // Is e provably a plain i64 (so we can compute it unboxed)? Conservative:
    // int literals, proven-int idents/params, int-returning calls, and int ops
    // over int operands. Anything else -> false (stay boxed).
    pub(super) fn known_int(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.info.is_ivar(&ctx.func, n),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => self.known_int(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                // Div/Mod only when the divisor is a nonzero int literal: then
                // the runtime's zero-check is moot and C-truncating srem/sdiv
                // matches lumen_div/lumen_mod exactly. Otherwise stay boxed.
                let arith = matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                );
                let divmod = matches!(op, BinOp::Div | BinOp::Mod) && nonzero_lit(rhs);
                let shift = matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0);
                (arith || divmod || shift)
                    && self.known_int(lhs, ctx)
                    && self.known_int(rhs, ctx)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if self.info.int_ret.contains(n))
            }
            Expr::Field { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t)) =>
            {
                true
            }
            // Reading a proven C access or int-list at an index yields an int.
            Expr::Index { obj, index } => {
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t))
                {
                    return true;
                }
                matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n))
                    && self.known_int(index, ctx)
            }
            Expr::Method { .. } if self.math_is_module(ctx) && crate::types::wrapping_math(e).is_some() => true,
            // `.len()` on a proven list is the list length field: an int with no
            // runtime call or boxing. Removes lumen_len/lumen_from_int from loop
            // conditions like `while i < xs.len()` (O3).
            Expr::Method { obj, name, args } if name == "len" && args.is_empty() => {
                matches!(&**obj, Expr::Ident(n)
                    if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
            }
            _ => false,
        }
    }

    // Evaluate a proven-int expr to a RAW i64 (unboxed). Leaves unbox via
    // shift; arithmetic stays raw with wrap48 after add/sub/mul.
    pub(super) fn eval_int(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Int(n) => Ok(format!("{n}")),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "internal: failed to evaluate layout intrinsic".to_string())?;
                Ok(format!("{n}"))
            }
            // raw-int slot: the alloca already holds a plain i64, load it directly
            Expr::Ident(n) if ctx.raw_slots.contains(n) && ctx.locals.contains_key(n) => {
                let slot = ctx.locals.get(n).unwrap().clone();
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => {
                let a = self.eval_int(expr, ctx, out)?;
                Ok(self.int_or_raise("ssub", IntOp::Neg, "0", &a, ctx, out))
            }
            Expr::Unary {
                op: UnOp::BitNot,
                expr,
            } if self.known_int(expr, ctx) => {
                let a = self.eval_int(expr, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = xor i64 {a}, -1");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                ) && self.known_int(lhs, ctx)
                    && self.known_int(rhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                let b = self.eval_int(rhs, ctx, out)?;
                let checked = match op {
                    BinOp::Add | BinOp::AddAssign => Some(("sadd", IntOp::Add)),
                    BinOp::Sub => Some(("ssub", IntOp::Sub)),
                    BinOp::Mul => Some(("smul", IntOp::Mul)),
                    _ => None,
                };
                if let Some((inst, what)) = checked {
                    return Ok(self.int_or_raise(inst, what, &a, &b, ctx, out));
                }
                let r = self.vreg();
                let inst = match op {
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = {inst} i64 {a}, {b}");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0)
                    && self.known_int(lhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                let Expr::Int(k) = &**rhs else {
                    unreachable!()
                };
                let sh = *k;
                if sh >= 64 {
                    if *op == BinOp::Shl {
                        Ok("0".to_string())
                    } else {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = ashr i64 {a}, 63");
                        Ok(r)
                    }
                } else {
                    let r = self.vreg();
                    let inst = if *op == BinOp::Shl { "shl" } else { "ashr" };
                    let _ = writeln!(out, "  {r} = {inst} i64 {a}, {sh}");
                    Ok(r)
                }
            }
            // div/mod by a nonzero int literal: C-truncating sdiv/srem matches
            // the runtime exactly; result stays in range so no wrap48 needed.
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Div | BinOp::Mod)
                    && nonzero_lit(rhs)
                    && self.known_int(lhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                // The hardware cannot divide the smallest int by -1.
                if matches!(&**rhs, Expr::Int(-1)) {
                    return Ok(if *op == BinOp::Div {
                        self.int_or_raise("ssub", IntOp::Div, "0", &a, ctx, out)
                    } else {
                        "0".to_string()
                    });
                }
                let b = self.eval_int(rhs, ctx, out)?;
                let r = self.vreg();
                let inst = if *op == BinOp::Div { "sdiv" } else { "srem" };
                let _ = writeln!(out, "  {r} = {inst} i64 {a}, {b}");
                Ok(r)
            }
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t)) =>
            {
                use crate::cabi::CType;
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "internal: caccess resolution vanished".to_string())?;
                let a = self.gen_caccess_addr(&acc, ctx, out)?;
                let vol = if acc.is_volatile { " volatile" } else { "" };
                let align = if acc.is_volatile {
                    String::new()
                } else {
                    format!(", align {}", acc.align.max(1))
                };
                match &acc.ty {
                    CType::I8 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i8 {v} to i64");
                        Ok(x)
                    }
                    CType::I16 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i16 {v} to i64");
                        Ok(x)
                    }
                    CType::I32 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i32 {v} to i64");
                        Ok(x)
                    }
                    CType::U8 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i8 {v} to i64");
                        Ok(x)
                    }
                    CType::U16 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i16 {v} to i64");
                        Ok(x)
                    }
                    CType::U32 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i32 {v} to i64");
                        Ok(x)
                    }
                    CType::I64 | CType::U64 | CType::Ptr(_) => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i64, ptr {a}{align}");
                        Ok(v)
                    }
                    _ => unreachable!(),
                }
            }
            // O3: proven int-list read. The fast path loads the boxed element
            // inline with a bounds check; negative/out-of-range falls back to
            // lumen_index_get so the error text and location match every other
            // engine. Mirrors the asm backend's ilidx fast path.
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n))
                    && self.known_int(index, ctx)
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let i = self.eval_int(index, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let lp0 = self.vreg();
                let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                // unsigned compare also rejects negative indices (they wrap)
                let oob = self.vreg();
                let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                let slow = self.label("ilidx_slow");
                let fast = self.label("ilidx_fast");
                let end = self.label("ilidx_end");
                let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                let _ = writeln!(out, "{fast}:");
                let ip = self.vreg();
                let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                let items = self.vreg();
                let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                let ep = self.vreg();
                let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                let ev = self.vreg();
                let _ = writeln!(out, "  {ev} = load i64, ptr {ep}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{slow}:");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let ib = self.vreg();
                let _ = writeln!(out, "  {ib} = call i64 @lumen_from_int(i64 {i})");
                let bv = self.vreg();
                let _ = writeln!(out, "  {bv} = call i64 @lumen_index_get(i64 {o}, i64 {ib})");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let boxed = self.vreg();
                let _ = writeln!(out, "  {boxed} = phi i64 [ {ev}, %{fast} ], [ {bv}, %{slow} ]");
                Ok(self.unbox_int(&boxed, out))
            }
            Expr::Method { .. } if self.wrapping_ints(e, ctx).is_some() => {
                let (inst, a, b) = self.wrapping_ints(e, ctx).unwrap_or(("add", e, e));
                let a = self.eval_int(a, ctx, out)?;
                let b = self.eval_int(b, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = {inst} i64 {a}, {b}");
                Ok(r)
            }
            // O3: `.len()` on a proven list reads the length field directly.
            // Guarded by the same ilist/flist proofs as the index fast paths, so
            // the receiver is known to be a LumenList (layout: len at +16).
            Expr::Method { obj, name, args }
                if name == "len"
                    && args.is_empty()
                    && matches!(&**obj, Expr::Ident(n)
                        if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let pp = self.vreg();
                let _ = writeln!(out, "  {pp} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {pp}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                Ok(len)
            }
            // Raw variant call: the result is already a raw i64, so calling it
            // directly avoids a box-then-unbox round trip. Requires every arg
            // to be provably int (the variant's ABI); otherwise take the boxed
            // call below and unbox normally.
            Expr::Call { callee, args }
                if matches!(&**callee, Expr::Ident(n) if self.raw_syms.contains(n)) =>
            {
                let Expr::Ident(n) = &**callee else {
                    unreachable!()
                };
                if args.iter().all(|a| self.known_int(a, ctx))
                    && self
                        .fns
                        .get(n)
                        .is_some_and(|f| f.params.len() == args.len())
                {
                    let v = self.gen_raw_call(n, args, ctx, out)?;
                    self.line_after(e, ctx, out);
                    return Ok(v);
                }
                let v = self.gen_expr(e, ctx, out)?;
                Ok(self.unbox_int(&v, out))
            }
            // any other proven-int expr (ident, call): eval boxed then unbox
            _ => {
                let v = self.gen_expr(e, ctx, out)?;
                Ok(self.unbox_int(&v, out))
            }
        }
    }

    /// `a op b`, or the error for a result that does not fit in 64 bits.
    /// `inst` is the name of the LLVM intrinsic, such as `sadd`.
    fn int_or_raise(&mut self, inst: &str, op: IntOp, a: &str, b: &str, ctx: &Ctx, out: &mut String) -> String {
        if self.unoptimized {
            // Without the optimizer a branch for each operator would take three
            // times the stack, and recursion would end early.
            let f = format!("lumen_checked_{inst}");
            self.need(&f, &format!("i64 @{f}(i64, i64, i32, i32)"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{f}(i64 {a}, i64 {b}, i32 {}, i32 {})", op as i32, ctx.error_line());
            return r;
        }
        let f = format!("llvm.{inst}.with.overflow.i64");
        self.need(&f, &format!("{{ i64, i1 }} @{f}(i64, i64)"));
        self.need("lumen_int_overflow", "void @lumen_int_overflow(i32, i32) noreturn cold");
        let [pair, r, over] = [self.vreg(), self.vreg(), self.vreg()];
        let [bad, good] = [self.label("int_over"), self.label("int_ok")];
        let _ = writeln!(
            out,
            "  {pair} = call {{ i64, i1 }} @{f}(i64 {a}, i64 {b})\n  \
             {r} = extractvalue {{ i64, i1 }} {pair}, 0\n  \
             {over} = extractvalue {{ i64, i1 }} {pair}, 1\n  \
             br i1 {over}, label %{bad}, label %{good}\n\
             {bad}:\n  \
             call void @lumen_int_overflow(i32 {}, i32 {})\n  \
             unreachable\n\
             {good}:",
            op as i32, ctx.error_line()
        );
        r
    }

    // Unbox a boxed integer (inline 48-bit TAG_INT fast path, OBJ_INT64 slow path).
    pub(super) fn unbox_int(&mut self, v: &str, out: &mut String) -> String {
        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
        let tag = self.vreg();
        let is48 = self.vreg();
        let fast = self.label("ui_fast");
        let slow = self.label("ui_slow");
        let end = self.label("ui_end");
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48");
        let _ = writeln!(out, "  {is48} = icmp eq i64 {tag}, 32761");
        let _ = writeln!(out, "  br i1 {is48}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let s = self.vreg();
        let rf = self.vreg();
        let _ = writeln!(out, "  {s} = shl i64 {v}, 16");
        let _ = writeln!(out, "  {rf} = ashr i64 {s}, 16");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let rs = self.vreg();
        let _ = writeln!(out, "  {rs} = call i64 @lumen_to_int(i64 {v})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {rf}, %{fast} ], [ {rs}, %{slow} ]");
        r
    }

    /// Like `unbox_int`, but the slow path calls `lumen_caddr`, so a cbuf
    /// (a repr(C) struct held by value) yields its storage address.
    pub(super) fn unbox_addr(&mut self, v: &str, out: &mut String) -> String {
        self.need("lumen_caddr", "i64 @lumen_caddr(i64)");
        let tag = self.vreg();
        let is48 = self.vreg();
        let fast = self.label("ua_fast");
        let slow = self.label("ua_slow");
        let end = self.label("ua_end");
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48");
        let _ = writeln!(out, "  {is48} = icmp eq i64 {tag}, 32761");
        let _ = writeln!(out, "  br i1 {is48}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let s = self.vreg();
        let rf = self.vreg();
        let _ = writeln!(out, "  {s} = shl i64 {v}, 16");
        let _ = writeln!(out, "  {rf} = ashr i64 {s}, 16");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let rs = self.vreg();
        let _ = writeln!(out, "  {rs} = call i64 @lumen_caddr(i64 {v})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {rf}, %{fast} ], [ {rs}, %{slow} ]");
        r
    }

    // Box a raw i64 (inline 48-bit TAG_INT fast path, OBJ_INT64 slow path).
    pub(super) fn box_int(&mut self, raw: &str, out: &mut String) -> String {
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        let sh = self.vreg();
        let se = self.vreg();
        let fits = self.vreg();
        let fast = self.label("bi_fast");
        let slow = self.label("bi_slow");
        let end = self.label("bi_end");
        let _ = writeln!(out, "  {sh} = shl i64 {raw}, 16");
        let _ = writeln!(out, "  {se} = ashr i64 {sh}, 16");
        let _ = writeln!(out, "  {fits} = icmp eq i64 {se}, {raw}");
        let _ = writeln!(out, "  br i1 {fits}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let m = self.vreg();
        let bf = self.vreg();
        let _ = writeln!(out, "  {m} = and i64 {raw}, 281474976710655"); // (1<<48)-1
        let _ = writeln!(out, "  {bf} = or i64 {m}, 9221401712017801216"); // 0x7FF9000000000000
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let bs = self.vreg();
        let _ = writeln!(out, "  {bs} = call i64 @lumen_from_int(i64 {raw})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {bf}, %{fast} ], [ {bs}, %{slow} ]");
        r
    }

    // both operands proven int: compute unboxed, box the result. Returns None
    // for ops we don't fast-path (Pow, In, NotIn) so the caller falls back.
    pub(super) fn int_binop(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        // arithmetic -> raw result, box it. Div/Mod included only when known_int
        // already proved the divisor is a nonzero literal (eval_int emits sdiv/srem).
        let divmod_ok = matches!(op, BinOp::Div | BinOp::Mod) && nonzero_lit(rhs);
        let shift_ok = matches!(op, BinOp::Shl | BinOp::Shr)
            && matches!(rhs, Expr::Int(k) if *k >= 0);
        if matches!(
            op,
            BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
        ) || divmod_ok
            || shift_ok
        {
            let raw = self.eval_int(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            return Ok(Some(self.box_int(&raw, out)));
        }
        // compares -> icmp on raw, box as bool
        let cc = match op {
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "slt",
            BinOp::Le => "sle",
            BinOp::Gt => "sgt",
            BinOp::Ge => "sge",
            _ => return Ok(None), // Pow / In / NotIn: not fast-pathed
        };
        let a = self.eval_int(lhs, ctx, out)?;
        let b = self.eval_int(rhs, ctx, out)?;
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = icmp {cc} i64 {a}, {b}");
        Ok(Some(self.box_bool(&c, out)))
    }

    // Is e provably an f64? Float literals, proven-float idents/params,
    // float-returning calls, float ops over float operands.
    pub(super) fn known_float(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Float(_) => true,
            Expr::Ident(n) => self.info.is_fvar(&ctx.func, n),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => self.known_float(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                matches!(op, BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div)
                    && self.known_float(lhs, ctx)
                    && self.known_float(rhs, ctx)
            }
            Expr::Call { callee, args } => match &**callee {
                // gen_call reaches the builtin conversion whenever no local
                // shadows it; it returns a float or raises.
                Expr::Ident(n) if n == "float" => args.len() == 1 && !ctx.locals.contains_key(n),
                Expr::Ident(n) => self.info.float_ret.contains(n),
                _ => false,
            },
            // The builtin math functions in types::FLOAT_MATH return a float or
            // raise; the guard is gen_method's test for a module call.
            Expr::Method { obj, name, args } => {
                matches!(&**obj, Expr::Ident(m) if m == "math" && self.math_is_module(ctx))
                    && crate::types::is_float_math(name, args.len())
            }
            Expr::Field { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64)) =>
            {
                true
            }
            // A field every write of which stores a float (types::float_fields):
            // the read yields a float or raises. eval_float reads it boxed and
            // reinterprets the bits.
            Expr::Field { obj, name } if self.resolve_caccess_ty(e, ctx).is_none() => {
                self.info.is_float_field_read(obj, name)
            }
            // Reading a proven C float access or float-list at an index yields a float.
            Expr::Index { obj, index } => {
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64))
                {
                    return true;
                }
                matches!(&**obj, Expr::Ident(n) if self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
            }
            _ => false,
        }
    }

    /// `math.wrapping_add(a, b)` and the like, when both operands are known ints.
    pub(super) fn wrapping_ints<'e>(&self, e: &'e Expr, ctx: &Ctx) -> Option<(&'static str, &'e Expr, &'e Expr)> {
        crate::types::wrapping_math(e)
            .filter(|(_, a, b)| self.math_is_module(ctx) && self.known_int(a, ctx) && self.known_int(b, ctx))
    }

    /// `math` resolves to the builtin module in this function (the same test
    /// gen_method applies before it emits a module call).
    pub(super) fn math_is_module(&self, ctx: &Ctx) -> bool {
        crate::builtins::is_module("math")
            && !ctx.locals.contains_key("math")
            && !ctx.raw_slots.contains("math")
            && !self.statics.contains_key("math")
    }

    // A boxed float, including canonical NaN, has a valid f64 bit pattern.
    pub(super) fn eval_float(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Float(f) => Ok(fmt_double(*f)),
            Expr::Ident(n) if ctx.raw_fslots.contains(n) && ctx.locals.contains_key(n) => {
                let slot = ctx.locals[n].clone();
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load double, ptr {slot}");
                Ok(r)
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => {
                let a = self.eval_float(expr, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fneg double {a}");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div)
                    && self.known_float(lhs, ctx)
                    && self.known_float(rhs, ctx) =>
            {
                let a = self.eval_float(lhs, ctx, out)?;
                let b = self.eval_float(rhs, ctx, out)?;
                let inst = match op {
                    BinOp::Add | BinOp::AddAssign => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    BinOp::Div => "fdiv",
                    _ => unreachable!(),
                };
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = {inst} double {a}, {b}");
                Ok(r)
            }
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64)) =>
            {
                use crate::cabi::CType;
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "internal: caccess resolution vanished".to_string())?;
                let a = self.gen_caccess_addr(&acc, ctx, out)?;
                let vol = if acc.is_volatile { " volatile" } else { "" };
                let align = if acc.is_volatile {
                    String::new()
                } else {
                    format!(", align {}", acc.align.max(1))
                };
                if matches!(acc.ty, CType::F32) {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} float, ptr {a}{align}");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext float {v} to double");
                    Ok(d)
                } else {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} double, ptr {a}{align}");
                    Ok(v)
                }
            }
            // O3: proven float-list read (mirror of the int-list fast path; a
            // Lumen float IS its own f64 bits, so the loaded word bitcasts).
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n) if self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let i = self.eval_int(index, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let lp0 = self.vreg();
                let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                let oob = self.vreg();
                let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                let slow = self.label("flidx_slow");
                let fast = self.label("flidx_fast");
                let end = self.label("flidx_end");
                let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                let _ = writeln!(out, "{fast}:");
                let ip = self.vreg();
                let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                let items = self.vreg();
                let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                let ep = self.vreg();
                let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                let ev = self.vreg();
                let _ = writeln!(out, "  {ev} = load i64, ptr {ep}");
                let fv = self.vreg();
                let _ = writeln!(out, "  {fv} = bitcast i64 {ev} to double");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{slow}:");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let ib = self.vreg();
                let _ = writeln!(out, "  {ib} = call i64 @lumen_from_int(i64 {i})");
                let bv = self.vreg();
                let _ = writeln!(out, "  {bv} = call i64 @lumen_index_get(i64 {o}, i64 {ib})");
                let sv = self.vreg();
                let _ = writeln!(out, "  {sv} = bitcast i64 {bv} to double");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = phi double [ {fv}, %{fast} ], [ {sv}, %{slow} ]");
                Ok(r)
            }
            // Exact math on proven floats: one LLVM operation with the same IEEE
            // result as the runtime's libm call. min/max keep the runtime's
            // `x < y ? x : y` NaN behaviour.
            Expr::Method { obj, name, args }
                if matches!(&**obj, Expr::Ident(m) if m == "math")
                    && self.known_float(e, ctx)
                    && args.iter().all(|a| self.known_float(a, ctx))
                    && (float_intrinsic(name, args.len()).is_some()
                        || matches!(name.as_str(), "min" | "max")) =>
            {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval_float(a, ctx, out)?);
                }
                let r = self.vreg();
                if let Some(f) = float_intrinsic(name, args.len()) {
                    let params = vec!["double"; args.len()].join(", ");
                    self.need(f, &format!("double @{f}({params})"));
                    let a = vals
                        .iter()
                        .map(|v| format!("double {v}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(out, "  {r} = call double @{f}({a})");
                } else {
                    let c = self.vreg();
                    let cmp = if name == "min" { "olt" } else { "ogt" };
                    let _ = writeln!(out, "  {c} = fcmp {cmp} double {}, {}", vals[0], vals[1]);
                    let _ = writeln!(out, "  {r} = select i1 {c}, double {}, double {}", vals[0], vals[1]);
                }
                Ok(r)
            }
            // ident / call: eval boxed then bitcast i64 -> double
            _ => {
                let v = self.gen_expr(e, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i64 {v} to double");
                Ok(r)
            }
        }
    }

    // Raw arithmetic can produce signed NaNs whose bits also encode pointers.
    pub(super) fn box_float(&mut self, raw: &str, out: &mut String) -> String {
        let bits = self.vreg();
        let nan = self.vreg();
        let r = self.vreg();
        let _ = writeln!(out, "  {bits} = bitcast double {raw} to i64");
        let _ = writeln!(out, "  {nan} = fcmp uno double {raw}, 0.0");
        let _ = writeln!(
            out,
            "  {r} = select i1 {nan}, i64 {LUMEN_CANON_NAN_BITS}, i64 {bits}"
        );
        r
    }

    // both operands proven float: compute unboxed, box the result. Compares
    // return a boxed bool. Returns None for Pow/Mod/In (not fast-pathed).
    pub(super) fn float_binop(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        if matches!(op, BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div) {
            let raw = self.eval_float(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            return Ok(Some(self.box_float(&raw, out)));
        }
        let cc = match op {
            BinOp::Eq => "oeq",
            BinOp::Ne => "une",
            BinOp::Lt => "olt",
            BinOp::Le => "ole",
            BinOp::Gt => "ogt",
            BinOp::Ge => "oge",
            _ => return Ok(None), // Pow / Mod / In: not fast-pathed
        };
        let a = self.eval_float(lhs, ctx, out)?;
        let b = self.eval_float(rhs, ctx, out)?;
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = fcmp {cc} double {a}, {b}");
        Ok(Some(self.box_bool(&c, out)))
    }
}
