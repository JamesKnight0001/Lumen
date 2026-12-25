//! Statements, slots and type inference.

use super::*;

impl LlvmGen {
    pub(super) fn sanitize_id(s: &str) -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect()
    }

    pub(super) fn ng_stmt(
        &mut self,
        s: &Stmt,
        ctx: &mut NogcCtx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        match s {
            Stmt::SrcLine(n) => {
                ctx.dbg_line = (*n).max(1) as usize;
                if self.dbg.is_some() {
                    crate::debug_info::mark(out, ctx.dbg_line);
                }
                Ok(())
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for bs in body {
                    self.ng_stmt(bs, ctx, out, term)?;
                    if *term {
                        break;
                    }
                }
                Ok(())
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                let target_ty = if matches!(ty, Type::Unknown) {
                    self.ng_infer_ty(value, ctx)?
                } else {
                    NativeTy::from_ast(ty, &self.cabi)?
                };
                if matches!(target_ty, NativeTy::Void) {
                    return Err(format!(
                        "@nogc fn '{}': local '{name}' type could not be inferred; add `: T`",
                        ctx.func_name
                    ));
                }
                let slot = self.ng_slot(name, &target_ty, ctx, out);
                let ast_ty = if matches!(ty, Type::Unknown) {
                    target_ty.to_ast()
                } else {
                    ty.clone()
                };
                ctx.var_types.insert(name.clone(), ast_ty);
                self.ng_init_slot(&slot, &target_ty, value, ctx, out)
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                let acc = crate::cabi::resolve_value(&deref, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "@nogc: dereference assignment requires typed *T".to_string())?;
                self.ng_caccess_store(&acc, value, ctx, out)
            }
            Stmt::Assign { target, value } => match target {
                Expr::Ident(n) => {
                    if let Some((slot, nty)) = ctx.locals.get(n).cloned() {
                        self.ng_init_slot(&slot, &nty, value, ctx, out)
                    } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                        let ptr_reg = format!("@{sym}");
                        self.ng_init_slot(&ptr_reg, &nty, value, ctx, out)
                    } else {
                        Err(format!("@nogc: assignment to undeclared variable '{n}'"))
                    }
                }
                Expr::Field { .. } | Expr::Index { .. } => {
                    if let Expr::Index { obj, index } = target {
                        if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                            let (sv, _) = self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                            let sp = self.vreg();
                            let _ = writeln!(out, "  {sp} = extractvalue {{ ptr, i64 }} {sv}, 0");
                            let (iv, it) = self.ng_expr(index, Some(&NativeTy::I64), ctx, out)?;
                            let idx = self.ng_coerce(&iv, &it, &NativeTy::I64, out)?;
                            let ep = self.vreg();
                            let _ = writeln!(out, "  {ep} = getelementptr {}, ptr {sp}, i64 {idx}", elem.stride(&self.cabi));
                            if elem.is_aggregate() {
                                return self.ng_init_slot(&ep, &elem, value, ctx, out);
                            }
                            let (vv, vt) = self.ng_expr(value, Some(&elem), ctx, out)?;
                            let cv = self.ng_coerce(&vv, &vt, &elem, out)?;
                            let align = elem.align(&self.cabi);
                            if matches!(*elem, NativeTy::Bool) {
                                let b = self.vreg();
                                let _ = writeln!(out, "  {b} = zext i1 {cv} to i8");
                                let _ = writeln!(out, "  store i8 {b}, ptr {ep}, align 1");
                            } else {
                                let _ = writeln!(out, "  store {} {cv}, ptr {ep}, align {align}", elem.llty());
                            }
                            return Ok(());
                        }
                    }
                    let acc = crate::cabi::resolve_value(target, &self.cabi, &ctx.var_types)?
                        .ok_or_else(|| "@nogc: field/index target requires typed C struct/pointer".to_string())?;
                    self.ng_caccess_store(&acc, value, ctx, out)
                }
                _ => Err("@nogc: invalid assignment target".into()),
            },
            Stmt::ExprStmt(e) => {
                let _ = self.ng_expr(e, None, ctx, out)?;
                Ok(())
            }
            Stmt::Return(None) => {
                if !matches!(ctx.ret_ty, NativeTy::Void) {
                    return Err(format!(
                        "@nogc fn '{}': bare return in non-void function",
                        ctx.func_name
                    ));
                }
                out.push_str("  ret void\n");
                *term = true;
                Ok(())
            }
            Stmt::Return(Some(e)) => {
                if let Some((sret_ptr, sret_ty)) = ctx.sret_slot.clone() {
                    self.ng_init_slot(&sret_ptr, &sret_ty, e, ctx, out)?;
                    if let Some(ty) = &ctx.ret_regs {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = load {ty}, ptr {sret_ptr}, align 8");
                        let _ = writeln!(out, "  ret {ty} {r}");
                    } else {
                        out.push_str("  ret void\n");
                    }
                } else if matches!(ctx.ret_ty, NativeTy::Void) {
                    let _ = self.ng_expr(e, None, ctx, out)?;
                    out.push_str("  ret void\n");
                } else {
                    let hint = ctx.ret_ty.clone();
                    let (v, vty) = self.ng_expr(e, Some(&hint), ctx, out)?;
                    let cv = self.ng_coerce(&v, &vty, &hint, out)?;
                    let _ = writeln!(out, "  ret {} {cv}", hint.llty());
                }
                *term = true;
                Ok(())
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let mut arms: Vec<(&Expr, &[Stmt])> = vec![(cond, then.as_slice())];
                for (c, b) in elifs {
                    arms.push((c, b.as_slice()));
                }
                if self.ng_try_switch_if(&arms, els.as_deref(), ctx, out, term)? {
                    return Ok(());
                }
                let end = self.label("ng.if.end");
                let mut all_term = els.is_some();
                for (i, (c, b)) in arms.iter().enumerate() {
                    let (cv, cty) = self.ng_expr(c, Some(&NativeTy::Bool), ctx, out)?;
                    let c1 = self.ng_to_i1(&cv, &cty, out)?;
                    let then_l = self.label("ng.then");
                    let next_l = if i + 1 == arms.len() && els.is_none() {
                        end.clone()
                    } else {
                        self.label("ng.next")
                    };
                    let _ = writeln!(out, "  br i1 {c1}, label %{then_l}, label %{next_l}");
                    let _ = writeln!(out, "{then_l}:");
                    let mut t = false;
                    for st in *b {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    if !t {
                        all_term = false;
                        let _ = writeln!(out, "  br label %{end}");
                    }
                    if next_l != end {
                        let _ = writeln!(out, "{next_l}:");
                    }
                }
                if let Some(eb) = els {
                    let mut t = false;
                    for st in eb {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    if !t {
                        all_term = false;
                        let _ = writeln!(out, "  br label %{end}");
                    }
                }
                if all_term {
                    *term = true;
                } else {
                    let _ = writeln!(out, "{end}:");
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                let head = self.label("ng.wh.head");
                let bl = self.label("ng.wh.body");
                let end = self.label("ng.wh.end");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{head}:");
                let (cv, cty) = self.ng_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.ng_to_i1(&cv, &cty, out)?;
                let _ = writeln!(out, "  br i1 {c1}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                ctx.loops.push((head.clone(), end.clone()));
                let mut t = false;
                for st in body {
                    self.ng_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{head}");
                }
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::For { var, iter, body } => {
                if let Expr::Range { lo, hi } = iter {
                    let (lov, loty) = self.ng_expr(lo, Some(&NativeTy::I64), ctx, out)?;
                    let loi = self.ng_coerce(&lov, &loty, &NativeTy::I64, out)?;
                    let (hiv, hity) = self.ng_expr(hi, Some(&NativeTy::I64), ctx, out)?;
                    let hii = self.ng_coerce(&hiv, &hity, &NativeTy::I64, out)?;

                    let vslot = self.ng_slot(var, &NativeTy::I64, ctx, out);
                    ctx.var_types.insert(var.clone(), Type::Named("i64".into()));
                    let _ = writeln!(out, "  store i64 {loi}, ptr {vslot}, align 8");

                    let head = self.label("ng.for.head");
                    let bl = self.label("ng.for.body");
                    let cont = self.label("ng.for.cont");
                    let end = self.label("ng.for.end");
                    let _ = writeln!(out, "  br label %{head}");
                    let _ = writeln!(out, "{head}:");
                    let cur = self.vreg();
                    let _ = writeln!(out, "  {cur} = load i64, ptr {vslot}, align 8");
                    let cmp = self.vreg();
                    let _ = writeln!(out, "  {cmp} = icmp slt i64 {cur}, {hii}");
                    let _ = writeln!(out, "  br i1 {cmp}, label %{bl}, label %{end}");
                    let _ = writeln!(out, "{bl}:");
                    ctx.loops.push((cont.clone(), end.clone()));
                    let mut t = false;
                    for st in body {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    ctx.loops.pop();
                    if !t {
                        let _ = writeln!(out, "  br label %{cont}");
                    }
                    let _ = writeln!(out, "{cont}:");
                    let cur2 = self.vreg();
                    let _ = writeln!(out, "  {cur2} = load i64, ptr {vslot}, align 8");
                    let nxt = self.vreg();
                    let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
                    let _ = writeln!(out, "  store i64 {nxt}, ptr {vslot}, align 8");
                    let _ = writeln!(out, "  br label %{head}");
                    let _ = writeln!(out, "{end}:");
                    return Ok(());
                }
                let (it_val, it_ty) = self.ng_expr(iter, None, ctx, out)?;
                let (base_ptr, len_i64, elem_ty) = match it_ty {
                    NativeTy::Array(elem, n) => (it_val, n.to_string(), *elem),
                    NativeTy::Slice(elem) => {
                        let p = self.vreg();
                        let l = self.vreg();
                        let _ = writeln!(out, "  {p} = extractvalue {{ ptr, i64 }} {it_val}, 0");
                        let _ = writeln!(out, "  {l} = extractvalue {{ ptr, i64 }} {it_val}, 1");
                        (p, l, *elem)
                    }
                    _ => {
                        return Err(
                            "@nogc: `for` loop requires a `lo..hi` range, `[T; N]` array, or `[]T` slice".into()
                        );
                    }
                };
                let idx_slot = self.vreg();
                let _ = writeln!(out, "  {idx_slot} = alloca i64, align 8");
                let _ = writeln!(out, "  store i64 0, ptr {idx_slot}, align 8");
                let vslot = self.ng_slot(var, &elem_ty, ctx, out);
                ctx.var_types.insert(var.clone(), elem_ty.to_ast());

                let head = self.label("ng.for.head");
                let bl = self.label("ng.for.body");
                let cont = self.label("ng.for.cont");
                let end = self.label("ng.for.end");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{head}:");
                let idx = self.vreg();
                let _ = writeln!(out, "  {idx} = load i64, ptr {idx_slot}, align 8");
                let cmp = self.vreg();
                let _ = writeln!(out, "  {cmp} = icmp slt i64 {idx}, {len_i64}");
                let _ = writeln!(out, "  br i1 {cmp}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                if elem_ty.is_aggregate() {
                    let esz = elem_ty.elem_size(&self.cabi);
                    let eal = elem_ty.align(&self.cabi);
                    let boff = self.vreg();
                    let ep = self.vreg();
                    let _ = writeln!(out, "  {boff} = mul i64 {idx}, {esz}");
                    let _ = writeln!(out, "  {ep} = getelementptr i8, ptr {base_ptr}, i64 {boff}");
                    if esz > 0 {
                        self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                        let _ = writeln!(
                            out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr align {eal} {vslot}, ptr align {eal} {ep}, i64 {esz}, i1 false)"
                        );
                    }
                } else {
                    let eal = elem_ty.align(&self.cabi);
                    let ep = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {ep} = getelementptr {}, ptr {base_ptr}, i64 {idx}",
                        elem_ty.llty()
                    );
                    if matches!(elem_ty, NativeTy::Bool) {
                        let b = self.vreg();
                        let _ = writeln!(out, "  {b} = load i8, ptr {ep}, align 1");
                        let _ = writeln!(out, "  {ev} = icmp ne i8 {b}, 0");
                    } else {
                        let _ = writeln!(out, "  {ev} = load {}, ptr {ep}, align {eal}", elem_ty.llty());
                    }
                    let _ = writeln!(out, "  store {} {ev}, ptr {vslot}, align {eal}", elem_ty.llty());
                }
                ctx.loops.push((cont.clone(), end.clone()));
                let mut t = false;
                for st in body {
                    self.ng_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{cont}");
                }
                let _ = writeln!(out, "{cont}:");
                let idx2 = self.vreg();
                let nxt = self.vreg();
                let _ = writeln!(out, "  {idx2} = load i64, ptr {idx_slot}, align 8");
                let _ = writeln!(out, "  {nxt} = add i64 {idx2}, 1");
                let _ = writeln!(out, "  store i64 {nxt}, ptr {idx_slot}, align 8");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::Break => {
                let (_, brk) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@nogc: `break` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{brk}");
                *term = true;
                Ok(())
            }
            Stmt::Continue => {
                let (cnt, _) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@nogc: `continue` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{cnt}");
                *term = true;
                Ok(())
            }
            Stmt::Try { .. } | Stmt::Raise(_) | Stmt::Yield(_) => {
                Err("@nogc: exceptions/generators are forbidden in @nogc code".into())
            }
        }
    }

    pub(super) fn ng_init_slot(
        &mut self,
        slot: &str,
        nty: &NativeTy,
        value: &Expr,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(), String> {
        match (nty, value) {
            (NativeTy::Struct(sname), Expr::Zeroed) => {
                let sz = self.cabi.get(sname).map(|s| s.size).unwrap_or(0);
                if sz > 0 {
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(out, "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {sz}, i1 false)");
                }
                Ok(())
            }
            (NativeTy::Array(_, _), Expr::Zeroed) => {
                let ct = self.cabi.resolve_type(&nty.to_ast())?;
                let sz = ct.size(&self.cabi);
                if sz > 0 {
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(out, "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {sz}, i1 false)");
                }
                Ok(())
            }
            (NativeTy::Array(elem, n), Expr::List(items)) => {
                if items.len() != *n {
                    return Err(format!(
                        "@nogc: array literal length mismatch: expected {n}, got {}",
                        items.len()
                    ));
                }
                for (i, item) in items.iter().enumerate() {
                    let eptr = if i == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr {}, ptr {slot}, i64 {i}", elem.stride(&self.cabi));
                        p
                    };
                    if elem.is_aggregate() {
                        self.ng_init_slot(&eptr, elem, item, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(item, Some(elem), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, elem, out)?;
                        let align = elem.align(&self.cabi);
                        let _ = writeln!(out, "  store {} {cv}, ptr {eptr}, align {align}", elem.llty());
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(sname), Expr::NamedCall { callee, args })
                if matches!(&**callee, Expr::Ident(n) if n == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("unknown repr(C) struct '{sname}'"))?
                    .clone();
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {}, i1 false)",
                    cst.size
                );
                for (fname, fval) in args {
                    let cf = cst
                        .field(fname)
                        .ok_or_else(|| format!("repr(C) struct '{sname}' has no field '{fname}'"))?;
                    let fnty = NativeTy::from_ctype(&cf.ty);
                    let fptr = if cf.offset == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr i8, ptr {slot}, i64 {}", cf.offset);
                        p
                    };
                    if fnty.is_aggregate() {
                        self.ng_init_slot(&fptr, &fnty, fval, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(
                            out,
                            "  store {} {cv}, ptr {fptr}, align {align}",
                            fnty.llty()
                        );
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(sname), Expr::Call { callee, args })
                if matches!(&**callee, Expr::Ident(n) if n == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("unknown repr(C) struct '{sname}'"))?
                    .clone();
                if cst.is_union {
                    if args.len() > 1 {
                        return Err(format!(
                            "repr(C) union '{sname}' positional init takes at most 1 value"
                        ));
                    }
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {}, i1 false)",
                        cst.size
                    );
                    if let (Some(cf), Some(fval)) = (cst.fields.first(), args.first()) {
                        let fnty = NativeTy::from_ctype(&cf.ty);
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", fnty.llty());
                    }
                    return Ok(());
                }
                if args.len() != cst.fields.len() {
                    return Err(format!(
                        "repr(C) struct '{sname}' expects {} field(s), got {}",
                        cst.fields.len(),
                        args.len()
                    ));
                }
                for (cf, fval) in cst.fields.iter().zip(args.iter()) {
                    let fnty = NativeTy::from_ctype(&cf.ty);
                    let fptr = if cf.offset == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr i8, ptr {slot}, i64 {}", cf.offset);
                        p
                    };
                    if fnty.is_aggregate() {
                        self.ng_init_slot(&fptr, &fnty, fval, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(
                            out,
                            "  store {} {cv}, ptr {fptr}, align {align}",
                            fnty.llty()
                        );
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(_), Expr::IfElse { cond, then, els }) => {
                let (cv, cty) = self.ng_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.ng_to_i1(&cv, &cty, out)?;
                let (first, second, end) = (self.label("ng.pick.t"), self.label("ng.pick.f"), self.label("ng.pick.end"));
                let _ = writeln!(out, "  br i1 {c1}, label %{first}, label %{second}");
                for (label, side) in [(&first, then), (&second, els)] {
                    let _ = writeln!(out, "{label}:");
                    self.ng_init_slot(slot, nty, side, ctx, out)?;
                    let _ = writeln!(out, "  br label %{end}");
                }
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            (NativeTy::Struct(sname), _) => {
                let sz = self.cabi.get(sname).map(|s| s.size).unwrap_or(0);
                let (srcp, _) = self.ng_expr(value, Some(&NativeTy::Ptr(None)), ctx, out)?;
                if sz > 0 && slot != srcp {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr {slot}, ptr {srcp}, i64 {sz}, i1 false)"
                    );
                }
                Ok(())
            }
            (NativeTy::Array(_, _), _) => {
                let sz = nty.elem_size(&self.cabi);
                let (srcp, _) = self.ng_expr(value, Some(nty), ctx, out)?;
                if sz > 0 && slot != srcp {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr {slot}, ptr {srcp}, i64 {sz}, i1 false)"
                    );
                }
                Ok(())
            }
            _ => {
                let (rv, rty) = self.ng_expr(value, Some(nty), ctx, out)?;
                let cv = self.ng_coerce(&rv, &rty, nty, out)?;
                let align = nty.align(&self.cabi);
                let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", nty.llty());
                Ok(())
            }
        }
    }

    pub(super) fn ng_infer_ty(&self, e: &Expr, ctx: &NogcCtx) -> Result<NativeTy, String> {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                Ok(NativeTy::I64)
            }
            Expr::Float(_) => Ok(NativeTy::F64),
            Expr::Bool(_) => Ok(NativeTy::Bool),
            Expr::ByteStr(_) => Ok(NativeTy::Ptr(Some(Box::new(NativeTy::U8)))),
            Expr::Utf16Str(_) => Ok(NativeTy::Ptr(Some(Box::new(NativeTy::U16)))),
            Expr::Nil => Ok(NativeTy::Ptr(None)),
            Expr::Cast { ty, .. } => NativeTy::from_ast(ty, &self.cabi),
            Expr::Ident(n) => {
                if let Some((_, ty)) = ctx.locals.get(n) {
                    Ok(ty.clone())
                } else if let Some((_, _, ty)) = self.statics.get(n) {
                    Ok(ty.clone())
                } else if let Some(f) = self.fns.get(n) {
                    let _ = f;
                    Ok(NativeTy::FnPtr)
                } else {
                    Err(format!("@nogc: unknown identifier '{n}'"))
                }
            }
            Expr::AddrOf(inner) => {
                if let Expr::Ident(n) = &**inner {
                    if self.fns.contains_key(n) || self.externs.contains_key(n) {
                        return Ok(NativeTy::FnPtr);
                    }
                    if let Some((_, ty)) = ctx.locals.get(n) {
                        return Ok(NativeTy::Ptr(Some(Box::new(ty.clone()))));
                    }
                    if let Some((_, _, ty)) = self.statics.get(n) {
                        return Ok(NativeTy::Ptr(Some(Box::new(ty.clone()))));
                    }
                }
                if let Ok(Some(acc)) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types) {
                    return Ok(NativeTy::Ptr(Some(Box::new(NativeTy::from_ctype(&acc.ty)))));
                }
                Ok(NativeTy::Ptr(None))
            }
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                if let Expr::Field { obj, name } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        if name == "len" {
                            return Ok(NativeTy::I64);
                        }
                        if name == "ptr" {
                            return Ok(NativeTy::Ptr(Some(elem)));
                        }
                    }
                }
                if let Expr::Index { obj, .. } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        return Ok(*elem);
                    }
                }
                if let Ok(Some(acc)) = crate::cabi::resolve_value(e, &self.cabi, &ctx.var_types) {
                    Ok(NativeTy::from_ctype(&acc.ty))
                } else {
                    Ok(NativeTy::I64)
                }
            }
            Expr::Unary { op: UnOp::Not, .. } => Ok(NativeTy::Bool),
            Expr::Unary { expr, .. } => self.ng_infer_ty(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                if matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or
                ) {
                    return Ok(NativeTy::Bool);
                }
                let lt = self.ng_infer_ty(lhs, ctx)?;
                let rt = self.ng_infer_ty(rhs, ctx)?;
                Ok(Self::ng_promote_ty(&lt, &rt))
            }
            Expr::Call { callee, args } => {
                if let Expr::Ident(n) = &**callee {
                    if n == "slice" && args.len() == 2 {
                        let pt = self.ng_infer_ty(&args[0], ctx)?;
                        let elem = match pt {
                            NativeTy::Ptr(Some(inner)) => *inner,
                            _ => NativeTy::U8,
                        };
                        return Ok(NativeTy::Slice(Box::new(elem)));
                    }
                    if n == "len" && args.len() == 1 {
                        return Ok(NativeTy::I64);
                    }
                    if self.cabi.get(n).is_some() {
                        return Ok(NativeTy::Struct(n.clone()));
                    }
                    if let Some(f) = self.fns.get(n) {
                        return NativeTy::from_ast(&f.ret, &self.cabi);
                    }
                    if let Some(ef) = self.externs.get(n) {
                        return NativeTy::from_ast(&ef.ret, &self.cabi);
                    }
                    if n == "int" {
                        return Ok(NativeTy::I64);
                    }
                    if n == "float" {
                        return Ok(NativeTy::F64);
                    }
                    if n == "likely" || n == "unlikely" {
                        return Ok(NativeTy::Bool);
                    }
                    if (n == "min" || n == "max") && !self.fns.contains_key(n) {
                        let mut widest = NativeTy::I64;
                        for (i, a) in args.iter().enumerate() {
                            let ty = self.ng_infer_ty(a, ctx)?;
                            widest = if i == 0 { ty } else { Self::ng_promote_ty(&widest, &ty) };
                        }
                        return Ok(widest);
                    }
                }
                if let Some((_, _, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
                    if matches!(&*ret, Type::Unknown | Type::Nil) {
                        return Ok(NativeTy::Void);
                    }
                    return NativeTy::from_ast(&ret, &self.cabi);
                }
                Ok(NativeTy::I64)
            }
            Expr::NamedCall { callee, .. } => {
                if let Expr::Ident(n) = &**callee {
                    if self.cabi.get(n).is_some() {
                        return Ok(NativeTy::Struct(n.clone()));
                    }
                    if let Some(f) = self.fns.get(n) {
                        return NativeTy::from_ast(&f.ret, &self.cabi);
                    }
                    if let Some(ef) = self.externs.get(n) {
                        return NativeTy::from_ast(&ef.ret, &self.cabi);
                    }
                }
                Ok(NativeTy::I64)
            }
            Expr::Method { obj, name, .. } => {
                if let Expr::Ident(m) = &**obj {
                    if m == "mem" {
                        return Ok(match name.as_str() {
                            "alloc" | "realloc" | "alloc_aligned" | "virtual_alloc" | "null" | "read_ptr" | "ptr_add" => NativeTy::Ptr(None),
                            "protect" => NativeTy::Bool,
                            "read_f32" => NativeTy::F32,
                            "read_f64" => NativeTy::F64,
                            "read_i8" => NativeTy::I8,
                            "read_u8" | "vread_u8" => NativeTy::U8,
                            "read_i16" => NativeTy::I16,
                            "read_u16" | "vread_u16" => NativeTy::U16,
                            "read_i32" | "vread_i32" => NativeTy::I32,
                            "read_u32" | "vread_u32" => NativeTy::U32,
                            "read_u64" | "vread_u64" => NativeTy::U64,
                            "mmap_ro" | "mmap_rw" => NativeTy::Ptr(None),
                            "munmap" | "free" | "free_aligned" | "virtual_free" | "copy" | "set"
                            | "zero" | "fence" => NativeTy::Void,
                            _ if name.starts_with("write_") || name.starts_with("vwrite_") => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "arena" {
                        return Ok(match name.as_str() {
                            "new" | "alloc" => NativeTy::Ptr(None),
                            "reset" | "free" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "bits" {
                        return Ok(match name.as_str() {
                            "u64_to_f64" | "f64_from_parts" => NativeTy::F64,
                            "u32_to_f32" | "f16_to_f32" | "bf16_to_f32" => NativeTy::F32,
                            "f64_to_u64" => NativeTy::U64,
                            "f32_to_u32" | "f64_hi32" | "f64_lo32" | "popcount" | "clz32"
                            | "ctz32" | "rotl32" | "rotr32" | "bswap32" => NativeTy::U32,
                            "f32_to_f16" | "f32_to_bf16" => NativeTy::U16,
                            "get" => NativeTy::Bool,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "atomic" {
                        if name.starts_with("cas_") {
                            return Ok(NativeTy::Bool);
                        }
                        if name.starts_with("store_") || name.starts_with("fence") {
                            return Ok(NativeTy::Void);
                        }
                        return Ok(Self::ng_atomic_width_from_name(name));
                    }
                    if m == "thread" {
                        return Ok(match name.as_str() {
                            "yield" | "sleep_ms" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "parallel" {
                        return Ok(match name.as_str() {
                            "for_range" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "sync" {
                        return Ok(match name.as_str() {
                            "mutex_new" | "spinlock_new" | "barrier_new" => NativeTy::Ptr(None),
                            "channel_send" => NativeTy::Bool,
                            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
                            | "spinlock_unlock" | "spinlock_free" | "barrier_wait"
                            | "barrier_free" | "channel_close" | "channel_free" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "math" {
                        return Ok(match name.as_str() {
                            "isfinite" | "isnan" | "isinf" => NativeTy::Bool,
                            _ => NativeTy::F64,
                        });
                    }
                    if m == "simd" {
                        if let Some(vt) = Self::ng_simd_vec_ret(name) {
                            return Ok(vt);
                        }
                        return Ok(match name.as_str() {
                            "dot_f32" | "dot_f64" | "sum_f32" => NativeTy::F64,
                            _ => NativeTy::Void,
                        });
                    }
                    if m == "gpu" {
                        return Ok(match name.as_str() {
                            "available" | "init" | "set_device" | "copy_h2d" | "copy_d2h"
                            | "copy_h2d_async" | "copy_d2h_async" | "copy_d2d_async" | "memset"
                            | "launch" | "sync" | "stream_sync" | "event_record" | "event_sync"
                            | "graph_begin" | "graph_launch" => NativeTy::Bool,
                            "device_count" | "alloc" | "alloc_managed" | "buf_ptr"
                            | "stream_create" | "load_ptx" | "event_create" | "graph_end" => {
                                NativeTy::I64
                            }
                            "event_elapsed_ms" => NativeTy::F64,
                            "device_name" | "alloc_pinned" | "last_error" => NativeTy::Ptr(None),
                            _ => NativeTy::Void,
                        });
                    }
                }
                if let Some(sname) = self.ng_recv_struct(obj, ctx) {
                    if let Some(m) = self.methods.get(&(sname, name.clone())) {
                        return NativeTy::from_ast(&m.ret, &self.cabi);
                    }
                }
                Ok(NativeTy::I64)
            }
            Expr::IfElse { then, .. } => self.ng_infer_ty(then, ctx),
            Expr::Slice { obj, .. } => Ok(NativeTy::Slice(match self.ng_infer_ty(obj, ctx)? {
                NativeTy::Array(item, _) | NativeTy::Slice(item) | NativeTy::Ptr(Some(item)) => item,
                _ => Box::new(NativeTy::U8),
            })),
            _ => Ok(NativeTy::I64),
        }
    }

    pub(super) fn ng_recv_struct(&self, obj: &Expr, ctx: &NogcCtx) -> Option<String> {
        if let Expr::Ident(n) = obj {
            if let Some(t) = ctx.var_types.get(n) {
                match t {
                    Type::Named(s) if self.cabi.get(s).is_some() => return Some(s.clone()),
                    Type::Ptr(inner) => {
                        if let Type::Named(s) = &**inner {
                            if self.cabi.get(s).is_some() {
                                return Some(s.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }

    pub(super) fn ng_promote_ty(a: &NativeTy, b: &NativeTy) -> NativeTy {
        if a == b {
            return a.clone();
        }
        match (a, b) {
            (NativeTy::F64, _) | (_, NativeTy::F64) => NativeTy::F64,
            (NativeTy::F32, _) | (_, NativeTy::F32) => NativeTy::F32,
            (NativeTy::F16, NativeTy::Bf16) | (NativeTy::Bf16, NativeTy::F16) => NativeTy::F32,
            (NativeTy::F16, _) | (_, NativeTy::F16) => NativeTy::F16,
            (NativeTy::Bf16, _) | (_, NativeTy::Bf16) => NativeTy::Bf16,
            (NativeTy::Ptr(_), _) => a.clone(),
            (_, NativeTy::Ptr(_)) => b.clone(),
            (NativeTy::U128, _) | (_, NativeTy::U128) => NativeTy::U128,
            (NativeTy::I128, _) | (_, NativeTy::I128) => NativeTy::I128,
            (NativeTy::U64, _) | (_, NativeTy::U64) => NativeTy::U64,
            (NativeTy::I64, _) | (_, NativeTy::I64) => NativeTy::I64,
            (NativeTy::U32, _) | (_, NativeTy::U32) => NativeTy::U32,
            (NativeTy::I32, _) | (_, NativeTy::I32) => NativeTy::I32,
            (NativeTy::U16, _) | (_, NativeTy::U16) => NativeTy::U16,
            (NativeTy::I16, _) | (_, NativeTy::I16) => NativeTy::I16,
            _ => NativeTy::I64,
        }
    }

    pub(super) fn ng_to_i1(&mut self, v: &str, ty: &NativeTy, out: &mut String) -> Result<String, String> {
        match ty {
            NativeTy::Bool => Ok(v.to_string()),
            NativeTy::F16 | NativeTy::Bf16 => {
                let f = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext {} {v} to float", ty.llty());
                let _ = writeln!(out, "  {r} = fcmp one float {f}, 0.0");
                Ok(r)
            }
            NativeTy::F32 | NativeTy::F64 => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fcmp one {} {v}, 0.0", ty.llty());
                Ok(r)
            }
            NativeTy::Ptr(_) | NativeTy::FnPtr => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = icmp ne ptr {v}, null");
                Ok(r)
            }
            _ => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = icmp ne {} {v}, 0", ty.llty());
                Ok(r)
            }
        }
    }

    pub(super) fn extract_int_eq_arm(cond: &Expr) -> Option<(&str, i64)> {
        fn int_lit(e: &Expr) -> Option<i64> {
            match e {
                Expr::Int(k) => Some(*k),
                Expr::Unary { op: UnOp::Neg, expr } => match &**expr {
                    Expr::Int(k) => Some(k.wrapping_neg()),
                    _ => None,
                },
                _ => None,
            }
        }
        let Expr::Binary {
            op: BinOp::Eq,
            lhs,
            rhs,
        } = cond
        else {
            return None;
        };
        if let (Expr::Ident(v), Some(k)) = (&**lhs, int_lit(rhs)) {
            return Some((v.as_str(), k));
        }
        if let (Some(k), Expr::Ident(v)) = (int_lit(lhs), &**rhs) {
            return Some((v.as_str(), k));
        }
        None
    }

    pub(super) fn ng_try_switch_if(
        &mut self,
        arms: &[(&Expr, &[Stmt])],
        els: Option<&[Stmt]>,
        ctx: &mut NogcCtx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<bool, String> {
        if arms.len() < 3 {
            return Ok(false);
        }
        let mut target_var: Option<&str> = None;
        let mut seen = HashSet::new();
        let mut cases: Vec<(i64, &[Stmt])> = Vec::with_capacity(arms.len());
        for (cond, body) in arms {
            let Some((v, k)) = Self::extract_int_eq_arm(cond) else {
                return Ok(false);
            };
            if let Some(prev) = target_var {
                if prev != v {
                    return Ok(false);
                }
            } else {
                target_var = Some(v);
            }
            if !seen.insert(k) {
                return Ok(false);
            }
            cases.push((k, *body));
        }
        let Some(var_name) = target_var else {
            return Ok(false);
        };
        let var_expr = Expr::Ident(var_name.to_string());
        let Ok(int_ty) = self.ng_infer_ty(&var_expr, ctx) else {
            return Ok(false);
        };
        if !int_ty.is_int() {
            return Ok(false);
        }
        let (sv, _) = self.ng_expr(&var_expr, Some(&int_ty), ctx, out)?;
        let llty = int_ty.llty();
        let end = self.label("ng.sw.end");
        let default_l = if els.is_some() {
            self.label("ng.sw.def")
        } else {
            end.clone()
        };
        let mut arm_labels = Vec::with_capacity(cases.len());
        let _ = writeln!(out, "  switch {llty} {sv}, label %{default_l} [");
        for (k, _) in &cases {
            let lbl = self.label("ng.sw.case");
            let _ = writeln!(out, "    {llty} {k}, label %{lbl}");
            arm_labels.push(lbl);
        }
        out.push_str("  ]\n");

        let mut all_term = els.is_some();
        for (lbl, (_, body)) in arm_labels.into_iter().zip(cases) {
            let _ = writeln!(out, "{lbl}:");
            let mut t = false;
            for st in body {
                self.ng_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                all_term = false;
                let _ = writeln!(out, "  br label %{end}");
            }
        }
        if let Some(eb) = els {
            let _ = writeln!(out, "{default_l}:");
            let mut t = false;
            for st in eb {
                self.ng_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                all_term = false;
                let _ = writeln!(out, "  br label %{end}");
            }
        }
        if all_term {
            *term = true;
        } else {
            let _ = writeln!(out, "{end}:");
        }
        Ok(true)
    }
}
