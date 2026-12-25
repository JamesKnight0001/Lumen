//! Expressions and structs.

use super::*;
use crate::cabi::DataModel;
use crate::casts::Cast;
use crate::int_ops::IntOp;

impl Codegen {
    pub(super) fn is_bool(e: &Expr) -> bool {
        match e {
            Expr::Bool(_) => true,
            Expr::Binary { op, .. } => matches!(
                op,
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
            ),
            Expr::Unary { op: UnOp::Not, .. } => true,
            _ => false,
        }
    }

    pub(super) fn gen_expr(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Lambda { .. } | Expr::Await(_) => {
                return Err("internal: unlifted lambda/await in codegen".into());
            }
            Expr::Closure { fn_name, captures } => {
                let f = self
                    .fns
                    .get(fn_name)
                    .ok_or_else(|| self.err(format!("internal: unknown closure '{fn_name}'")))?;

                let total = f.params.len();
                let ncap = captures.len();
                let user_arity = total - ncap;
                let sym = Self::fnsym(fn_name);
                let text = self.add_string(crate::lift::function_text(fn_name));
                let _ = writeln!(out, "    lea rcx, [rip + {sym}]");
                let _ = writeln!(out, "    mov rdx, {user_arity}");
                let _ = writeln!(out, "    mov r8, {ncap}");
                let _ = writeln!(out, "    lea r9, [rip + {text}]");
                out.push_str("    call lumen_closure_new\n");

                let coff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{coff}], rax");
                for (i, cap) in captures.iter().enumerate() {
                    self.gen_expr(cap, ctx, out)?;
                    let _ = writeln!(out, "    mov r8, rax");
                    let _ = writeln!(out, "    mov rdx, {i}");
                    let _ = writeln!(out, "    mov rcx, [rbp{coff}]");
                    out.push_str("    call lumen_closure_set_cap\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{coff}]");
            }
            Expr::Int(n) => {
                if *n >= -(1i64 << 47) && *n < (1i64 << 47) {
                    let boxed: u64 = 0x7FF9_0000_0000_0000u64 | ((*n as u64) & 0xFFFF_FFFF_FFFF);
                    let _ = writeln!(out, "    mov rax, {boxed}");
                } else {
                    let _ = writeln!(out, "    mov rcx, {n}");
                    out.push_str("    call lumen_from_int\n");
                }
            }
            Expr::ByteStr(bytes) => {
                let label = self.add_string(bytes);
                let _ = writeln!(out, "    lea rcx, [rip + {label}]\n    call lumen_from_int");
            }
            Expr::Utf16Str(units) => {
                let label = self.add_utf16(units);
                let _ = writeln!(out, "    lea rcx, [rip + {label}]\n    call lumen_from_int");
            }
            Expr::Zeroed
            | Expr::AddrOf(_)
            | Expr::InlineAsm { .. } => {
                return Err(self.err(
                    "this systems construct requires the LLVM backend (`--backend llvm`)",
                ));
            }
            Expr::Cast { expr, ty } => {
                self.gen_expr(expr, ctx, out)?;
                if let Some(what) = crate::casts::refusal(ty) {
                    let what = self.add_string(&what);
                    gen_cast(Cast::to(ty, DataModel::Llp64), &what, out);
                }
            }
            Expr::Float(x) => {
                let bits = x.to_bits();
                let _ = writeln!(out, "    mov rax, {bits}");
                out.push_str("    movq xmm0, rax\n    call lumen_from_double\n");
            }
            Expr::Bool(b) => {
                let boxed: u64 = if *b {
                    0x7FFA_0000_0000_0001
                } else {
                    0x7FFA_0000_0000_0000
                };
                let _ = writeln!(out, "    mov rax, {boxed}");
            }
            Expr::Nil => {
                let _ = writeln!(out, "    mov rax, {}", 0x7FFB_0000_0000_0000u64);
            }
            Expr::Str(s) => self.emit_str_lit(s.as_bytes(), out),
            Expr::FStr(parts) => self.gen_fstring(parts, ctx, out)?,
            Expr::Ident(n) => {
                if ctx.raw_fval(n) && ctx.locals.contains_key(n) {
                    self.eval_rfloat(e, ctx, out)?;
                    self.box_float(out);
                } else if let Some(reg) = ctx.int_loc.get(n) {
                    let _ = writeln!(out, "    mov rax, {reg}");
                    self.emit_box_val(out);
                } else if let Some(&off) = ctx.locals.get(n) {
                    let _ = writeln!(out, "    mov rax, [rbp{off}]");
                    if ctx.is_raw(n) {
                        self.emit_box_val(out);
                    }
                } else if let Some(f) = self.fns.get(n) {
                    let arity = f.params.len();
                    let sym = Self::fnsym(n);
                    let _ = writeln!(out, "    lea rcx, [rip + {sym}]");
                    let _ = writeln!(out, "    mov rdx, {arity}");
                    let text = self.add_string(crate::lift::function_text(n));
                    let _ = writeln!(out, "    lea r8, [rip + {text}]");
                    out.push_str("    call lumen_func_new\n");
                } else {
                    return Err(self.err(format!(
                        "undefined variable '{n}'{}",
                        crate::other_languages::undefined_help(n, "is it spelled correctly and in scope?")
                    )));
                }
            }
            Expr::SelfExpr => {
                let off = *ctx.locals.get("self").ok_or("native: self not in scope")?;
                let _ = writeln!(out, "    mov rax, [rbp{off}]");
            }
            Expr::List(elems) => {
                let _ = writeln!(out, "    mov rcx, {}", elems.len());
                out.push_str("    call lumen_list_new\n");
                let loff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{loff}], rax");
                for el in elems {
                    self.gen_expr(el, ctx, out)?;
                    let _ = writeln!(out, "    mov rdx, rax\n    mov rcx, [rbp{loff}]");
                    out.push_str("    call lumen_list_push\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{loff}]");
            }

            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                let acc = format!("__lc_acc_{}", self.new_unique());
                out.push_str("    mov rcx, 0\n    call lumen_list_new\n");
                let accoff = self.slot(ctx, &acc);
                let _ = writeln!(out, "    mov [rbp{accoff}], rax");

                let voff = self.slot(ctx, var);
                let saveoff = self.temp(ctx);
                let _ = writeln!(out, "    mov rax, [rbp{voff}]");
                let _ = writeln!(out, "    mov [rbp{saveoff}], rax");
                let push = Stmt::ExprStmt(Expr::Method {
                    obj: Box::new(Expr::Ident(acc.clone())),
                    name: "push".to_string(),
                    args: vec![(**elem).clone()],
                });
                let body = match cond {
                    Some(c) => vec![Stmt::If {
                        cond: (**c).clone(),
                        then: vec![push],
                        elifs: vec![],
                        els: None,
                    }],
                    None => vec![push],
                };
                let for_stmt = Stmt::For {
                    var: var.clone(),
                    iter: (**iter).clone(),
                    body,
                };
                self.gen_stmt(&for_stmt, ctx, out)?;

                let _ = writeln!(out, "    mov rax, [rbp{saveoff}]");
                let _ = writeln!(out, "    mov [rbp{voff}], rax");
                let _ = writeln!(out, "    mov rax, [rbp{accoff}]");
            }
            Expr::Map(entries) => {
                out.push_str("    call lumen_map_new\n");
                let moff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{moff}], rax");
                for (k, v) in entries {
                    self.gen_expr(k, ctx, out)?;
                    let koff = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{koff}], rax");
                    self.gen_expr(v, ctx, out)?;
                    let _ = writeln!(out, "    mov r8, rax");
                    let _ = writeln!(out, "    mov rdx, [rbp{koff}]");
                    let _ = writeln!(out, "    mov rcx, [rbp{moff}]");
                    out.push_str("    call lumen_map_set\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{moff}]");
            }
            Expr::Range { lo, hi } => {
                self.gen_rangelist(lo, hi, ctx, out)?;
            }

            Expr::IfElse { cond, then, els } => {
                let else_lbl = self.new_label("cond_else");
                let end_lbl = self.new_label("cond_end");
                self.gen_expr(cond, ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_truthy\n    cmp rax, 0\n");
                let _ = writeln!(out, "    je {else_lbl}");
                self.gen_expr(then, ctx, out)?;
                let _ = writeln!(out, "    jmp {end_lbl}");
                let _ = writeln!(out, "{else_lbl}:");
                self.gen_expr(els, ctx, out)?;
                let _ = writeln!(out, "{end_lbl}:");
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                self.gen_expr(obj, ctx, out)?;
                let o = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{o}], rax");
                self.gen_expr(index, ctx, out)?;

                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                out.push_str("    call lumen_index_get\n");
            }

            Expr::Slice { obj, lo, hi } => {
                self.gen_expr(obj, ctx, out)?;
                let o = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{o}], rax");
                match lo {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => self.gen_expr(&Expr::Int(0), ctx, out)?,
                }
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                match hi {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => self.gen_expr(&Expr::Int(crate::dispatch::NO_SLICE_END), ctx, out)?,
                }
                let ht = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{ht}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                let _ = writeln!(out, "    mov rdx, [rbp{lt}]");
                let _ = writeln!(out, "    mov r8, [rbp{ht}]");
                out.push_str("    call lumen_slice\n");
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if let Some(msg) =
                    crate::cabi::field_on_extern_struct_call(e, &self.externs, &self.cabi)
                {
                    return Err(self.err(msg));
                }
                self.gen_expr(obj, ctx, out)?;
                let lbl = self.add_string(name);
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    lea rdx, [rip + {lbl}]");
                let hint = self.field_hint(name);
                if hint >= 0 {
                    let _ = writeln!(out, "    mov r8, {hint}\n    call lumen_struct_get_at");
                } else {
                    out.push_str("    call lumen_struct_get\n");
                }
            }
            Expr::Deref(_) => {
                match crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    Some(acc) => self.gen_caccess_load(&acc, ctx, out)?,
                    None => return Err(self.err("dereference '*' requires a typed pointer (*T)")),
                }
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())
                    .map_err(|err| self.err(err))?
                    .ok_or_else(|| self.err("internal: failed to evaluate layout intrinsic"))?;
                let _ = writeln!(out, "    mov rcx, {n}");
                out.push_str("    call lumen_from_int\n");
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnOp::Neg) && self.is_kfloat(expr, ctx) {
                    self.eval_rfloat(e, ctx, out)?;
                    self.box_float(out);
                    return Ok(());
                }
                if matches!(op, UnOp::BitNot) && self.is_kint(expr, ctx) {
                    self.eval_raw(expr, ctx, out)?;
                    out.push_str("    not rax\n");
                    self.emit_box_val(out);
                    return Ok(());
                }
                self.gen_expr(expr, ctx, out)?;
                match op {
                    UnOp::Neg => out.push_str("    mov rcx, rax\n    call lumen_neg\n"),
                    UnOp::BitNot => out.push_str("    mov rcx, rax\n    call lumen_bitnot\n"),
                    UnOp::Not => {
                        out.push_str("    mov rcx, rax\n    call lumen_truthy\n");
                        out.push_str(
                            "    cmp rax, 0\n    sete cl\n    movzx rcx, cl\n    call lumen_bool\n",
                        );
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.gen_binary(*op, lhs, rhs, ctx, out)?,
            Expr::Method { .. } if self.wrapping_ints(e, ctx).is_some() => {
                self.eval_raw(e, ctx, out)?;
                self.emit_box_val(out);
            }
            Expr::Method { obj, name, args } => {
                if self.gen_static(obj, name, args, ctx, out)? {
                    return Ok(());
                }
                self.gen_method(obj, name, args, ctx, out)?;
                self.line_after(e, ctx, out);
            }
            Expr::Call { callee, args } => {
                self.gen_call(callee, args, ctx, out)?;
                self.line_after(e, ctx, out);
            }
            Expr::NamedCall { callee, args } => self.gen_ncall(callee, args, ctx, out)?,
            Expr::TypeApp { .. } => {
                return Err("internal: unmonomorphized type application reached codegen".into())
            }
        }
        Ok(())
    }

    pub(super) fn gen_rangelist(
        &mut self,
        lo: &Expr,
        hi: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        self.gen_expr(lo, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let ioff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        self.gen_expr(hi, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let hoff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{hoff}], rax");
        // Reject an absurd materialized range before allocating the list
        // (LB-26). Counter-loop lowering never reaches this path.
        let _ = writeln!(out, "    mov rcx, [rbp{ioff}]");
        let _ = writeln!(out, "    mov rdx, [rbp{hoff}]");
        out.push_str("    call lumen_range_check\n");
        out.push_str("    mov rcx, 0\n    call lumen_list_new\n");
        let loff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{loff}], rax");
        let top = self.new_label("rtop");
        let end = self.new_label("rend");
        let _ = writeln!(out, "{top}:");
        let _ = writeln!(
            out,
            "    mov rax, [rbp{ioff}]\n    mov rcx, [rbp{hoff}]\n    cmp rax, rcx\n    jge {end}"
        );
        let _ = writeln!(out, "    mov rcx, [rbp{ioff}]\n    call lumen_from_int\n    mov rdx, rax\n    mov rcx, [rbp{loff}]\n    call lumen_list_push");
        let _ = writeln!(out, "    mov rax, [rbp{ioff}]\n    add rax, 1");
        let _ = writeln!(out, "    mov [rbp{ioff}], rax\n    jmp {top}");
        let _ = writeln!(out, "{end}:");
        let _ = writeln!(out, "    mov rax, [rbp{loff}]");
        Ok(())
    }

    pub(super) fn gen_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if matches!(
            op,
            BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
        ) && self.is_kfloat(lhs, ctx)
            && self.is_kfloat(rhs, ctx)
        {
            let e = Expr::Binary {
                op,
                lhs: Box::new(lhs.clone()),
                rhs: Box::new(rhs.clone()),
            };
            self.eval_rfloat(&e, ctx, out)?;
            self.box_float(out);
            return Ok(());
        }
        if op == BinOp::Coalesce {
            let lbl = self.new_label("coal");
            self.gen_expr(lhs, ctx, out)?;
            let _ = writeln!(out, "    mov r10, {}", 0x7FFB_0000_0000_0000u64);
            out.push_str("    cmp rax, r10\n");
            let _ = writeln!(out, "    jne {lbl}_end");
            self.gen_expr(rhs, ctx, out)?;
            let _ = writeln!(out, "{lbl}_end:");
            return Ok(());
        }
        if op == BinOp::And || op == BinOp::Or {
            let lbl = self.new_label("sc");
            self.gen_expr(lhs, ctx, out)?;
            out.push_str("    mov rcx, rax\n    call lumen_truthy\n    cmp rax, 0\n");
            if op == BinOp::And {
                let _ = writeln!(out, "    je {lbl}");
            } else {
                let _ = writeln!(out, "    jne {lbl}");
            }
            self.gen_expr(rhs, ctx, out)?;
            out.push_str(
                "    mov rcx, rax\n    call lumen_truthy\n    mov rcx, rax\n    call lumen_bool\n",
            );
            let _ = writeln!(out, "    jmp {lbl}_end");
            let short = if op == BinOp::And { 0 } else { 1 };
            let _ = writeln!(
                out,
                "{lbl}:\n    mov rcx, {short}\n    call lumen_bool\n{lbl}_end:"
            );
            return Ok(());
        }

        if matches!(op, BinOp::Shl | BinOp::Shr)
            && matches!(rhs, Expr::Int(k) if *k >= 0)
            && self.is_kint(lhs, ctx)
        {
            self.eval_raw(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            self.emit_box_val(out);
            return Ok(());
        }
        let fast_kind: Option<&str> = match op {
            BinOp::Add | BinOp::AddAssign => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::Mul => Some("imul"),
            BinOp::BitAnd => Some("and"),
            BinOp::BitOr => Some("or"),
            BinOp::BitXor => Some("xor"),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => Some("cmp"),
            _ => None,
        };
        if let Some(kind) = fast_kind {
            if self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx) {
                let lhs_simple = self.simple_rop(lhs, ctx);
                let rhs_simple = self.simple_rop(rhs, ctx);
                match (&lhs_simple, &rhs_simple) {
                    (Some(l), Some(r)) => {
                        let _ = writeln!(out, "    mov r8, {l}");
                        let _ = writeln!(out, "    mov r9, {r}");
                    }
                    (_, Some(r)) => {
                        self.eval_raw(lhs, ctx, out)?;
                        out.push_str("    mov r8, rax\n");
                        let _ = writeln!(out, "    mov r9, {r}");
                    }
                    (Some(l), None) => {
                        self.eval_raw(rhs, ctx, out)?;
                        out.push_str("    mov r9, rax\n");
                        let _ = writeln!(out, "    mov r8, {l}");
                    }
                    (None, None) => {
                        self.eval_raw(lhs, ctx, out)?;
                        let lt = self.temp(ctx);
                        let _ = writeln!(out, "    mov [rbp{lt}], rax");
                        self.eval_raw(rhs, ctx, out)?;
                        let _ = writeln!(out, "    mov r9, rax");
                        let _ = writeln!(out, "    mov r8, [rbp{lt}]");
                    }
                }
                if kind == "cmp" {
                    out.push_str("    cmp r8, r9\n");
                    let cc = match op {
                        BinOp::Lt => "setl",
                        BinOp::Le => "setle",
                        BinOp::Gt => "setg",
                        BinOp::Ge => "setge",
                        BinOp::Eq => "sete",
                        BinOp::Ne => "setne",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(out, "    {cc} al\n    movzx rax, al");

                    out.push_str("    mov rcx, 0x7FFA000000000000\n    or rax, rcx\n");
                } else {
                    let _ = writeln!(out, "    {kind} r8, r9");
                    if let Some(what) = IntOp::of(op) {
                        self.raise_on_overflow(what, self.cur_line, out);
                    }
                    out.push_str("    mov rax, r8\n");
                    self.emit_box_val(out);
                }
                return Ok(());
            }
        }

        self.gen_expr(lhs, ctx, out)?;
        let lt = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{lt}], rax");
        self.gen_expr(rhs, ctx, out)?;
        out.push_str("    mov rdx, rax\n");
        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");

        let fast: Option<&str> = match op {
            BinOp::Add | BinOp::AddAssign => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::Mul => Some("imul"),
            BinOp::BitAnd => Some("and"),
            BinOp::BitOr => Some("or"),
            BinOp::BitXor => Some("xor"),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => Some("cmp"),
            _ => None,
        };
        if let Some(kind) = fast {
            let slow = self.new_label("bin_slow");
            let done = self.new_label("bin_done");

            out.push_str("    mov r8, rcx\n    shr r8, 48\n    cmp r8, 0x7FF9\n");
            let _ = writeln!(out, "    jne {slow}");
            out.push_str("    mov r9, rdx\n    shr r9, 48\n    cmp r9, 0x7FF9\n");
            let _ = writeln!(out, "    jne {slow}");

            out.push_str("    mov r8, rcx\n    shl r8, 16\n    sar r8, 16\n");
            out.push_str("    mov r9, rdx\n    shl r9, 16\n    sar r9, 16\n");
            if kind == "cmp" {
                out.push_str("    cmp r8, r9\n");

                let cc = match op {
                    BinOp::Lt => "setl",
                    BinOp::Le => "setle",
                    BinOp::Gt => "setg",
                    BinOp::Ge => "setge",
                    BinOp::Eq => "sete",
                    BinOp::Ne => "setne",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "    {cc} al\n    movzx rax, al");

                out.push_str("    mov rcx, 0x7FFA000000000000\n    or rax, rcx\n");
            } else {
                let _ = writeln!(out, "    {kind} r8, r9");
                if op == BinOp::Mul {
                    // The runtime raises the error.
                    let _ = writeln!(out, "    jo {slow}");
                }
                out.push_str("    mov rax, r8\n");
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    jmp {done}");
            let _ = writeln!(out, "{slow}:");

            let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
            let f = Self::op_name(op);
            let _ = writeln!(out, "    call {f}");
            let _ = writeln!(out, "{done}:");
            return Ok(());
        }

        let f = Self::op_name(op);
        let _ = writeln!(out, "    call {f}");
        Ok(())
    }

    pub(super) fn gen_fstring(
        &mut self,
        parts: &[FStrPart],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if parts.is_empty() {
            out.push_str(
                "    lea rcx, [rip + .empty_str]\n    mov rdx, 0\n    call lumen_str_new_len\n",
            );
            self.want_empty();
            return Ok(());
        }
        // Reserve one contiguous stack array for all pieces. Slots are GC-
        // visible and live until the single concat call; this replaces the
        // O(n^2) chain of binary concatenations (LB-15).
        let n = parts.len();
        ctx.stack_size += 8 * n as i32;
        let base = -ctx.stack_size;
        for (i, p) in parts.iter().enumerate() {
            match p {
                FStrPart::Lit(l) => self.emit_str_lit(l, out),
                FStrPart::Expr(e) => {
                    self.gen_expr(e, ctx, out)?;
                    out.push_str("    mov rcx, rax\n    call lumen_to_str\n");
                }
            }
            let slot = base + 8 * i as i32;
            let _ = writeln!(out, "    mov [rbp{slot}], rax");
        }
        let _ = writeln!(out, "    lea rcx, [rbp{base}]");
        let _ = writeln!(out, "    mov rdx, {n}");
        out.push_str("    call lumen_str_concat_n\n");
        Ok(())
    }

    pub(super) fn want_empty(&mut self) {
        if !self.field_tables.contains(".empty_str:") {
            self.field_tables.push_str(".empty_str: .asciz \"\"\n");
        }
    }

    pub(super) fn gen_ncall(
        &mut self,
        callee: &Expr,
        args: &[(String, Expr)],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            _ => return Err(self.err("a constructor call must name a struct type")),
        };
        if !self.structs.contains_key(&name) {
            return Err(self.err(crate::dispatch::not_a_struct(&name, self.fns.contains_key(&name))));
        }
        let sd = self.structs.get(&name).cloned().unwrap();
        if args.len() > sd.fields.len() {
            return Err(self.err(format!(
                "too many arguments for struct '{name}': it has {} field(s) but {} were given",
                sd.fields.len(),
                args.len()
            )));
        }
        for (field, _) in args {
            if !sd.fields.iter().any(|declared| declared.name == *field) {
                return Err(self.err(format!("no field '{field}' on struct '{name}'")));
            }
            if args.iter().filter(|(f, _)| f == field).count() > 1 {
                return Err(self.err(format!("duplicate field '{field}' on struct '{name}'")));
            }
        }
        self.gen_struct(&name, args, ctx, out)
    }

    pub(super) fn gen_struct(
        &mut self,
        name: &str,
        args: &[(String, Expr)],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let sd = self.structs.get(name).cloned().unwrap();

        let name_lbl = self.add_string(name);
        let table_lbl = format!(".fields_{name}");
        if !self.field_tables.contains(&format!("{table_lbl}:")) {
            let mut entries = Vec::new();
            for f in &sd.fields {
                let fl = self.add_string(&f.name);
                entries.push(fl);
            }
            if entries.is_empty() {
                let _ = writeln!(self.field_tables, "{}: .quad 0", table_lbl);
            } else {
                let _ = writeln!(
                    self.field_tables,
                    "{}: .quad {}",
                    table_lbl,
                    entries
                        .iter()
                        .map(|e| e.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        let _ = writeln!(out, "    lea rcx, [rip + {name_lbl}]");
        let _ = writeln!(out, "    mov rdx, {}", sd.fields.len());
        let _ = writeln!(out, "    lea r8, [rip + {table_lbl}]");
        out.push_str("    call lumen_struct_new\n");
        let soff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{soff}], rax");
        for (fname, fexpr) in args {
            self.gen_expr(fexpr, ctx, out)?;
            let v = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{v}], rax");
            let fl = self.add_string(fname);
            let _ = writeln!(out, "    mov rcx, [rbp{soff}]");
            let _ = writeln!(out, "    lea rdx, [rip + {fl}]");
            let _ = writeln!(out, "    mov r8, [rbp{v}]");
            out.push_str("    call lumen_struct_set\n");
        }
        let _ = writeln!(out, "    mov rax, [rbp{soff}]");
        Ok(())
    }
}

/// `v as T` for the managed value in rax, with `lumen_cast_*` of the runtime.
/// `what` is the label of the text that begins the error.
fn gen_cast(to: Cast, what: &str, out: &mut String) {
    let (f, then) = match to {
        Cast::Same => return,
        Cast::Int { bits: 8, signed: true } => ("int", "movsx rcx, al\n    call lumen_from_int"),
        Cast::Int { bits: 8, signed: false } => ("int", "movzx ecx, al\n    call lumen_from_int"),
        Cast::Int { bits: 16, signed: true } => ("int", "movsx rcx, ax\n    call lumen_from_int"),
        Cast::Int { bits: 16, signed: false } => ("int", "movzx ecx, ax\n    call lumen_from_int"),
        Cast::Int { bits: 32, signed: true } => ("int", "movsxd rcx, eax\n    call lumen_from_int"),
        Cast::Int { bits: 32, signed: false } => ("int", "mov ecx, eax\n    call lumen_from_int"),
        Cast::Int { .. } => ("int", "mov rcx, rax\n    call lumen_from_int"),
        Cast::Address => ("address", "mov rcx, rax\n    call lumen_from_int"),
        Cast::F64 => ("f64", "call lumen_from_double"),
        Cast::F32 => ("f64", "cvtsd2ss xmm0, xmm0\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double"),
        Cast::F16 => ("f16", "call lumen_from_double"),
        Cast::Bf16 => ("bf16", "call lumen_from_double"),
        Cast::Bool => ("bool", "mov ecx, eax\n    call lumen_bool"),
    };
    let _ = writeln!(out, "    mov rcx, rax\n    lea rdx, [rip + {what}]\n    call lumen_cast_{f}\n    {then}");
}
