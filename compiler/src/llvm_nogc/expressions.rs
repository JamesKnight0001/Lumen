//! Expressions, conversions and calls.

use super::*;

/// The error of `e`, a field, an item or `*p`, whose object has no layout.
pub(super) fn ng_no_access(e: &Expr) -> String {
    match e {
        Expr::Field { name, .. } => format!(
            "`{name}` is not a field here: in a `@nogc` function a field belongs to a `repr(C)` struct or a typed pointer to one, as in `p: *Point`"
        ),
        Expr::Deref(_) => "`*` in a `@nogc` function needs a typed pointer, as in `p: *u32`".into(),
        _ => "`[...]` in a `@nogc` function needs an array `[T; N]`, a slice `[]T` or a typed pointer, as in `p: *u32`".into(),
    }
}

fn ng_no_operator(op: BinOp, ty: &NativeTy) -> String {
    let (sign, advice) = match op {
        BinOp::Pow => ("**", "; multiply, or use `math.pow`, which gives a float"),
        BinOp::MatMul => ("@", ""),
        BinOp::BitAnd => ("&", "; cast the number to an integer type"),
        BinOp::BitOr => ("|", "; cast the number to an integer type"),
        BinOp::BitXor => ("^", "; cast the number to an integer type"),
        BinOp::Shl => ("<<", "; cast the number to an integer type"),
        BinOp::Shr => (">>", "; cast the number to an integer type"),
        _ => ("this operator", ""),
    };
    let kind = if ty.is_float() { "floats" } else if ty.is_int() { "integers" } else { "these values" };
    format!("`{sign}` does not work on {kind} in a `@nogc` function{advice}")
}

impl LlvmGen {
    pub(super) fn ng_coerce(
        &mut self,
        v: &str,
        from: &NativeTy,
        to: &NativeTy,
        out: &mut String,
    ) -> Result<String, String> {
        if from == to {
            return Ok(v.to_string());
        }
        if matches!((from, to), (NativeTy::Slice(_), NativeTy::Slice(_))) {
            return Ok(v.to_string());
        }
        if from.is_ptr() && to.is_ptr() {
            return Ok(v.to_string()); // opaque `ptr` in LLVM IR
        }
        if from.is_ptr() && to.is_int() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = ptrtoint ptr {v} to {}", to.llty());
            return Ok(r);
        }
        if from.is_int() && to.is_ptr() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = inttoptr {} {v} to ptr", from.llty());
            return Ok(r);
        }
        if from.is_int() && to.is_int() {
            let fw = from.bit_width();
            let tw = to.bit_width();
            if fw == tw {
                return Ok(v.to_string());
            }
            let r = self.vreg();
            if fw < tw {
                let op = if from.is_unsigned() { "zext" } else { "sext" };
                let _ = writeln!(out, "  {r} = {op} {} {v} to {}", from.llty(), to.llty());
            } else {
                let _ = writeln!(out, "  {r} = trunc {} {v} to {}", from.llty(), to.llty());
            }
            return Ok(r);
        }
        if matches!(from, NativeTy::Bool) && to.is_int() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = zext i1 {v} to {}", to.llty());
            return Ok(r);
        }
        if from.is_int() && matches!(to, NativeTy::Bool) {
            return self.ng_to_i1(v, from, out);
        }
        match (from, to) {
            (NativeTy::F16, NativeTy::F32)
            | (NativeTy::F16, NativeTy::F64)
            | (NativeTy::Bf16, NativeTy::F32)
            | (NativeTy::Bf16, NativeTy::F64)
            | (NativeTy::F32, NativeTy::F64) => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fpext {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F64, NativeTy::F32)
            | (NativeTy::F64, NativeTy::F16)
            | (NativeTy::F32, NativeTy::F16) => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fptrunc {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F64, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let f = self.vreg();
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {v} to float");
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::F32, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {v})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::F16, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let f = self.vreg();
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext half {v} to float");
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::Bf16, NativeTy::F16) => {
                let f = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext bfloat {v} to float");
                let _ = writeln!(out, "  {r} = fptrunc float {f} to half");
                Ok(r)
            }
            _ if from.is_int() && to.is_float() => {
                let op = if from.is_unsigned() { "uitofp" } else { "sitofp" };
                if matches!(to, NativeTy::F16) {
                    let f = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {f} = {op} {} {v} to float", from.llty());
                    let _ = writeln!(out, "  {r} = fptrunc float {f} to half");
                    Ok(r)
                } else if matches!(to, NativeTy::Bf16) {
                    self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                    let f = self.vreg();
                    let u = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {f} = {op} {} {v} to float", from.llty());
                    let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                    let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                    Ok(r)
                } else {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = {op} {} {v} to {}", from.llty(), to.llty());
                    Ok(r)
                }
            }
            _ if from.is_float() && to.is_int() => {
                let v = if matches!(from, NativeTy::F16 | NativeTy::Bf16) {
                    let f = self.vreg();
                    let _ = writeln!(out, "  {f} = fpext {} {v} to float", from.llty());
                    f
                } else {
                    v.to_string()
                };
                let from = if matches!(from, NativeTy::F64) { "double" } else { "float" };
                Ok(self.ng_whole(&v, from, to, out))
            }
            _ => Err(format!(
                "this place in a `@nogc` function needs `{}`, and the value is `{}`",
                crate::typecheck::fmt_ty(&to.to_ast()),
                crate::typecheck::fmt_ty(&from.to_ast())
            )),
        }
    }

    pub(super) fn ng_expr(
        &mut self,
        e: &Expr,
        hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match e {
            Expr::Int(n) => {
                let ty = match hint {
                    Some(t) if t.is_int() || t.is_ptr() => t.clone(),
                    _ => NativeTy::I64,
                };
                if ty.is_ptr() {
                    if *n == 0 {
                        return Ok(("null".into(), ty));
                    }
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = inttoptr i64 {n} to ptr");
                    return Ok((r, ty));
                }
                Ok((ty.cut(*n).to_string(), ty))
            }
            Expr::Float(f) => match hint {
                Some(NativeTy::F32) => {
                    let f32v = *f as f32;
                    let bits = (f32v as f64).to_bits();
                    Ok((format!("0x{bits:016X}"), NativeTy::F32))
                }
                Some(NativeTy::F16) => {
                    let f32v = *f as f32;
                    let bits = (f32v as f64).to_bits();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fptrunc float 0x{bits:016X} to half");
                    Ok((r, NativeTy::F16))
                }
                Some(NativeTy::Bf16) => {
                    let u = crate::builtins::f32_to_bf16_bits(*f as f32);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                    Ok((r, NativeTy::Bf16))
                }
                _ => Ok((format!("0x{:016X}", f.to_bits()), NativeTy::F64)),
            },
            Expr::Bool(b) => Ok((if *b { "1" } else { "0" }.into(), NativeTy::Bool)),
            Expr::Nil => Ok(("null".into(), NativeTy::Ptr(None))),
            Expr::ByteStr(bytes) => {
                let g = self.add_bytes_global(bytes);
                Ok((g, NativeTy::Ptr(Some(Box::new(NativeTy::U8)))))
            }
            Expr::Utf16Str(units) => {
                let g = self.add_utf16_global(units);
                Ok((g, NativeTy::Ptr(Some(Box::new(NativeTy::U16)))))
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "@nogc: invalid layout intrinsic".to_string())?;
                let ty = match hint {
                    Some(t) if t.is_int() => t.clone(),
                    _ => NativeTy::I64,
                };
                Ok((ty.cut(n).to_string(), ty))
            }
            Expr::SelfExpr => {
                if let Some((slot, nty)) = ctx.locals.get("self").cloned() {
                    let r = self.vreg();
                    let align = nty.align(&self.cabi);
                    let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", nty.llty());
                    Ok((r, nty))
                } else {
                    Err("@nogc: `self` outside method".into())
                }
            }
            Expr::Ident(n) => {
                if let Some((slot, nty)) = ctx.locals.get(n).cloned() {
                    if nty.is_aggregate() {
                        return Ok((slot, nty));
                    }
                    let align = nty.align(&self.cabi);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    if nty.is_aggregate() {
                        return Ok((format!("@{sym}"), nty));
                    }
                    let align = nty.align(&self.cabi);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load {}, ptr @{sym}, align {align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some(f) = self.fns.get(n).cloned() {
                    let sym = if Self::fn_is_nogc(&f) {
                        Self::nogc_sym(n)
                    } else {
                        Self::sym(n)
                    };
                    return Ok((format!("@{sym}"), NativeTy::FnPtr));
                }
                Err(format!("@nogc: unknown identifier '{n}'"))
            }
            Expr::AddrOf(inner) => {
                if let Expr::Ident(n) = &**inner {
                    if let Some((slot, nty)) = ctx.locals.get(n) {
                        return Ok((
                            slot.clone(),
                            NativeTy::Ptr(Some(Box::new(nty.clone()))),
                        ));
                    }
                    if let Some((sym, _, nty)) = self.statics.get(n) {
                        return Ok((
                            format!("@{sym}"),
                            NativeTy::Ptr(Some(Box::new(nty.clone()))),
                        ));
                    }
                    if let Some(f) = self.fns.get(n).cloned() {
                        let sym = if Self::fn_is_nogc(&f) {
                            Self::nogc_sym(n)
                        } else {
                            Self::sym(n)
                        };
                        return Ok((format!("@{sym}"), NativeTy::FnPtr));
                    }
                    if let Some(ef) = self.externs.get(n).cloned() {
                        self.declare_nogc_extern(&ef)?;
                        return Ok((format!("@{}", ef.name), NativeTy::FnPtr));
                    }
                }
                if let Some(acc) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types)? {
                    let a = self.ng_caccess_addr(&acc, ctx, out)?;
                    let pt = NativeTy::from_ctype(&acc.ty);
                    return Ok((a, NativeTy::Ptr(Some(Box::new(pt)))));
                }
                Err("@nogc: cannot take address `&` of non-lvalue".into())
            }
            Expr::Cast { expr, ty } => {
                let to_ty = NativeTy::from_ast(ty, &self.cabi)?;
                let (v, fty) = self.ng_expr(expr, Some(&to_ty), ctx, out)?;
                let cv = self.ng_coerce(&v, &fty, &to_ty, out)?;
                Ok((cv, to_ty))
            }
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                if let Expr::Field { obj, name } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        let (sv, _) =
                            self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                        if name == "len" {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 1");
                            return Ok((r, NativeTy::I64));
                        }
                        if name == "ptr" {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 0");
                            return Ok((r, NativeTy::Ptr(Some(elem))));
                        }
                    }
                }
                if let Expr::Index { obj, index } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        let (sv, _) =
                            self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                        let sp = self.vreg();
                        let _ = writeln!(out, "  {sp} = extractvalue {{ ptr, i64 }} {sv}, 0");
                        let (iv, it) = self.ng_expr(index, Some(&NativeTy::I64), ctx, out)?;
                        let idx = self.ng_coerce(&iv, &it, &NativeTy::I64, out)?;
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr {}, ptr {sp}, i64 {idx}",
                            elem.stride(&self.cabi)
                        );
                        if elem.is_aggregate() {
                            return Ok((ep, *elem));
                        }
                        let align = elem.align(&self.cabi);
                        if matches!(*elem, NativeTy::Bool) {
                            let b = self.vreg();
                            let _ = writeln!(out, "  {b} = load i8, ptr {ep}, align 1");
                            let c = self.vreg();
                            let _ = writeln!(out, "  {c} = icmp ne i8 {b}, 0");
                            return Ok((c, NativeTy::Bool));
                        }
                        let r = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {r} = load {}, ptr {ep}, align {align}",
                            elem.llty()
                        );
                        return Ok((r, *elem));
                    }
                }
                let acc = crate::cabi::resolve_value(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| ng_no_access(e))?;
                self.ng_caccess_load(&acc, ctx, out)
            }
            Expr::Unary { op, expr } => {
                let (v, ty) = self.ng_expr(expr, hint, ctx, out)?;
                match op {
                    UnOp::Neg => {
                        let r = self.vreg();
                        let is_fvec = matches!(&ty, NativeTy::Vec(el, _) if el.is_float());
                        if ty.is_float() || is_fvec {
                            let fm = if ctx.fastmath { " fast" } else { "" };
                            let _ = writeln!(out, "  {r} = fneg{fm} {} {v}", ty.llty());
                        } else if ty.is_vec() {
                            let _ = writeln!(
                                out,
                                "  {r} = sub {} zeroinitializer, {v}",
                                ty.llty()
                            );
                        } else {
                            let _ = writeln!(out, "  {r} = sub {} 0, {v}", ty.llty());
                        }
                        Ok((r, ty))
                    }
                    UnOp::BitNot => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = xor {} {v}, -1", ty.llty());
                        Ok((r, ty))
                    }
                    UnOp::Not => {
                        let c = self.ng_to_i1(&v, &ty, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = xor i1 {c}, true");
                        Ok((r, NativeTy::Bool))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.ng_binary(*op, lhs, rhs, hint, ctx, out),
            Expr::IfElse { cond, then, els } => {
                let ty = match (self.ng_infer_ty(then, ctx)?, hint) {
                    (made @ NativeTy::Struct(_), _) => {
                        let slot = self.ng_slot("#pick", &made, ctx, out);
                        self.ng_init_slot(&slot, &made, e, ctx, out)?;
                        return Ok((slot, made));
                    }
                    (made, hint) => NativeTy::either(made, &self.ng_infer_ty(els, ctx)?, hint),
                };
                let (cv, cty) = self.ng_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.ng_to_i1(&cv, &cty, out)?;
                let tl = self.label("ng.tern.t");
                let fl = self.label("ng.tern.f");
                let el = self.label("ng.tern.end");
                let slot = self.vreg();
                let _ = writeln!(out, "  {slot} = alloca {}, align {}", ty.llty(), ty.align(&self.cabi));
                let _ = writeln!(out, "  br i1 {c1}, label %{tl}, label %{fl}");
                let _ = writeln!(out, "{tl}:");
                let (tv, tty) = self.ng_expr(then, Some(&ty), ctx, out)?;
                let tv2 = self.ng_coerce(&tv, &tty, &ty, out)?;
                let _ = writeln!(out, "  store {} {tv2}, ptr {slot}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{fl}:");
                let (fv, fty) = self.ng_expr(els, Some(&ty), ctx, out)?;
                let fv2 = self.ng_coerce(&fv, &fty, &ty, out)?;
                let _ = writeln!(out, "  store {} {fv2}, ptr {slot}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{el}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {slot}", ty.llty());
                Ok((r, ty))
            }
            Expr::InlineAsm {
                template,
                constraints,
                inputs,
                has_output,
            } => {
                let out_count = constraints
                    .split(',')
                    .filter(|c| c.trim_start().starts_with('='))
                    .count();
                if *has_output && out_count > 1 {
                    let extra_outs = out_count - 1;
                    if inputs.len() < extra_outs {
                        return Err(format!(
                            "@nogc: multi-output asm has {out_count} outputs but only {} args (pass trailing *i64 out pointers)",
                            inputs.len()
                        ));
                    }
                    let split_at = inputs.len() - extra_outs;
                    let mut arg_strs = Vec::with_capacity(split_at);
                    for a in &inputs[..split_at] {
                        let (v, ty) = self.ng_expr(a, Some(&NativeTy::I64), ctx, out)?;
                        let v64 = self.ng_coerce(&v, &ty, &NativeTy::I64, out)?;
                        arg_strs.push(format!("i64 {v64}"));
                    }
                    let ret_agg = format!("{{ {} }}", vec!["i64"; out_count].join(", "));
                    let agg = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {agg} = call {ret_agg} asm sideeffect \"{template}\", \"{constraints}\"({})",
                        arg_strs.join(", ")
                    );
                    let r0 = self.vreg();
                    let _ = writeln!(out, "  {r0} = extractvalue {ret_agg} {agg}, 0");
                    for (idx, out_ptr_expr) in inputs[split_at..].iter().enumerate() {
                        let (pv, pt) =
                            self.ng_expr(out_ptr_expr, Some(&NativeTy::Ptr(None)), ctx, out)?;
                        let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                        let rv = self.vreg();
                        let _ = writeln!(out, "  {rv} = extractvalue {ret_agg} {agg}, {}", idx + 1);
                        let _ = writeln!(out, "  store i64 {rv}, ptr {p}, align 8");
                    }
                    Ok((r0, NativeTy::I64))
                } else {
                    let mut arg_strs = Vec::with_capacity(inputs.len());
                    for a in inputs {
                        let (v, ty) = self.ng_expr(a, Some(&NativeTy::I64), ctx, out)?;
                        let v64 = self.ng_coerce(&v, &ty, &NativeTy::I64, out)?;
                        arg_strs.push(format!("i64 {v64}"));
                    }
                    if *has_output {
                        let r = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {r} = call i64 asm sideeffect \"{template}\", \"{constraints}\"({})",
                            arg_strs.join(", ")
                        );
                        Ok((r, NativeTy::I64))
                    } else {
                        let _ = writeln!(
                            out,
                            "  call void asm sideeffect \"{template}\", \"{constraints}\"({})",
                            arg_strs.join(", ")
                        );
                        Ok(("0".into(), NativeTy::Void))
                    }
                }
            }
            Expr::Slice { obj, lo, hi } => {
                let (ov, oty) = self.ng_expr(obj, None, ctx, out)?;
                let (base_p, total_len, elem) = match oty {
                    NativeTy::Array(el, n) => (ov, Some(n.to_string()), *el),
                    NativeTy::Slice(el) => {
                        let p = self.vreg();
                        let l = self.vreg();
                        let _ = writeln!(out, "  {p} = extractvalue {{ ptr, i64 }} {ov}, 0");
                        let _ = writeln!(out, "  {l} = extractvalue {{ ptr, i64 }} {ov}, 1");
                        (p, Some(l), *el)
                    }
                    NativeTy::Ptr(Some(el)) => (ov, None, *el),
                    NativeTy::Ptr(None) => (ov, None, NativeTy::U8),
                    _ => return Err("@nogc: slicing requires array, slice, or typed pointer".into()),
                };
                let lo64 = if let Some(l) = lo {
                    let (lv, lt) = self.ng_expr(l, Some(&NativeTy::I64), ctx, out)?;
                    self.ng_coerce(&lv, &lt, &NativeTy::I64, out)?
                } else {
                    "0".to_string()
                };
                let hi64 = if let Some(h) = hi {
                    let (hv, ht) = self.ng_expr(h, Some(&NativeTy::I64), ctx, out)?;
                    self.ng_coerce(&hv, &ht, &NativeTy::I64, out)?
                } else if let Some(tot) = total_len {
                    tot
                } else {
                    return Err("@nogc: pointer slice requires explicit end index `p[lo:hi]`".into());
                };
                let sub_p = if lo64 == "0" {
                    base_p
                } else if elem.is_aggregate() {
                    let bo = self.vreg();
                    let p = self.vreg();
                    let _ = writeln!(out, "  {bo} = mul i64 {lo64}, {}", elem.elem_size(&self.cabi));
                    let _ = writeln!(out, "  {p} = getelementptr i8, ptr {base_p}, i64 {bo}");
                    p
                } else {
                    let p = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {p} = getelementptr {}, ptr {base_p}, i64 {lo64}",
                        elem.llty()
                    );
                    p
                };
                let slen = self.vreg();
                let _ = writeln!(out, "  {slen} = sub i64 {hi64}, {lo64}");
                let s0 = self.vreg();
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s0} = insertvalue {{ ptr, i64 }} zeroinitializer, ptr {sub_p}, 0");
                let _ = writeln!(out, "  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {slen}, 1");
                Ok((s1, NativeTy::Slice(Box::new(elem))))
            }
            Expr::NamedCall { callee, .. } => {
                if let Expr::Ident(sname) = &**callee {
                    if self.cabi.get(sname).is_some() {
                        let nty = NativeTy::Struct(sname.clone());
                        let slot = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {slot} = alloca {}, align {}",
                            nty.slot_llty(&self.cabi),
                            nty.align(&self.cabi)
                        );
                        self.ng_init_slot(&slot, &nty, e, ctx, out)?;
                        return Ok((slot, nty));
                    }
                }
                Err("@nogc: named call requires a repr(C) struct".into())
            }
            Expr::Call { callee, args } => self.ng_call(callee, args, hint, ctx, out),
            Expr::Method { obj, name, args } => self.ng_method(obj, name, args, hint, ctx, out),
            _ => Err("this expression is not possible in a `@nogc` function; do it in ordinary code".into()),
        }
    }

    pub(super) fn ng_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if op == BinOp::Coalesce {
            return Err("@nogc: `??` is not supported on unboxed @nogc values".into());
        }
        if matches!(op, BinOp::And | BinOp::Or) {
            let is_and = op == BinOp::And;
            let (lv, lty) = self.ng_expr(lhs, Some(&NativeTy::Bool), ctx, out)?;
            let l1 = self.ng_to_i1(&lv, &lty, out)?;
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i1");
            let rhs_l = self.label("ng.sc.rhs");
            let short_l = self.label("ng.sc.short");
            let end_l = self.label("ng.sc.end");
            if is_and {
                let _ = writeln!(out, "  br i1 {l1}, label %{rhs_l}, label %{short_l}");
            } else {
                let _ = writeln!(out, "  br i1 {l1}, label %{short_l}, label %{rhs_l}");
            }
            let _ = writeln!(out, "{short_l}:");
            let _ = writeln!(out, "  store i1 {}, ptr {slot}", if is_and { "false" } else { "true" });
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let (rv, rty) = self.ng_expr(rhs, Some(&NativeTy::Bool), ctx, out)?;
            let r1 = self.ng_to_i1(&rv, &rty, out)?;
            let _ = writeln!(out, "  store i1 {r1}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = load i1, ptr {slot}");
            return Ok((r, NativeTy::Bool));
        }

        let lt_guess = self.ng_infer_ty(lhs, ctx)?;
        let rt_guess = self.ng_infer_ty(rhs, ctx)?;
        let common = if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            NativeTy::promote(&lt_guess, &rt_guess)
        } else if let Some(h) = hint {
            if h.is_float() || h.is_int() {
                NativeTy::promote(h, &NativeTy::promote(&lt_guess, &rt_guess))
            } else {
                NativeTy::promote(&lt_guess, &rt_guess)
            }
        } else {
            NativeTy::promote(&lt_guess, &rt_guess)
        };

        // Pointer + integer offset arithmetic (advances by sizeof(T)).
        if matches!(op, BinOp::Add | BinOp::AddAssign | BinOp::Sub) && lt_guess.is_ptr() && !rt_guess.is_ptr() {
            let (pv, _) = self.ng_expr(lhs, Some(&lt_guess), ctx, out)?;
            let (iv, ity) = self.ng_expr(rhs, Some(&NativeTy::I64), ctx, out)?;
            let i64v = self.ng_coerce(&iv, &ity, &NativeTy::I64, out)?;
            let stride = if let NativeTy::Ptr(Some(inner)) = &lt_guess {
                self.cabi
                    .resolve_type(&inner.to_ast())
                    .map(|c| c.size(&self.cabi) as i64)
                    .unwrap_or(1)
            } else {
                1
            };
            let delta = if op == BinOp::Sub {
                let neg = self.vreg();
                let _ = writeln!(out, "  {neg} = sub i64 0, {i64v}");
                neg
            } else {
                i64v
            };
            let off = if stride == 1 {
                delta
            } else {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = mul i64 {delta}, {stride}");
                s
            };
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = getelementptr i8, ptr {pv}, i64 {off}");
            return Ok((r, lt_guess));
        }

        let (lv, lactual) = self.ng_expr(lhs, Some(&common), ctx, out)?;
        let (rv, ractual) = self.ng_expr(rhs, Some(&common), ctx, out)?;
        if let (NativeTy::Vec(le, ln), NativeTy::Vec(re, rn)) = (&lactual, &ractual) {
            if le == re && ln == rn {
                let r = self.vreg();
                if le.is_float() {
                    let fm = if ctx.fastmath { " fast" } else { "" };
                    let inst = match op {
                        BinOp::Add | BinOp::AddAssign => "fadd",
                        BinOp::Sub => "fsub",
                        BinOp::Mul => "fmul",
                        BinOp::Div => "fdiv",
                        _ => return Err(format!("@nogc: unsupported float-vector operator {op:?}")),
                    };
                    let _ = writeln!(out, "  {r} = {inst}{fm} {} {lv}, {rv}", lactual.llty());
                } else {
                    let uns = le.is_unsigned();
                    let inst = match op {
                        BinOp::Add | BinOp::AddAssign => "add",
                        BinOp::Sub => "sub",
                        BinOp::Mul => "mul",
                        BinOp::Div if uns => "udiv",
                        BinOp::Div => "sdiv",
                        BinOp::BitAnd => "and",
                        BinOp::BitOr => "or",
                        BinOp::BitXor => "xor",
                        _ => return Err(format!("@nogc: unsupported int-vector operator {op:?}")),
                    };
                    let _ = writeln!(out, "  {r} = {inst} {} {lv}, {rv}", lactual.llty());
                }
                return Ok((r, lactual));
            }
        }
        let work_ty = if lactual.is_ptr() && ractual.is_ptr() {
            NativeTy::Ptr(None)
        } else {
            NativeTy::promote(&lactual, &ractual)
        };
        let a = self.ng_coerce(&lv, &lactual, &work_ty, out)?;
        let b = self.ng_coerce(&rv, &ractual, &work_ty, out)?;

        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            let r = self.vreg();
            if work_ty.is_float() {
                let cc = match op {
                    BinOp::Eq => "oeq",
                    BinOp::Ne => "une",
                    BinOp::Lt => "olt",
                    BinOp::Le => "ole",
                    BinOp::Gt => "ogt",
                    BinOp::Ge => "oge",
                    _ => unreachable!(),
                };
                let fm = if ctx.fastmath { " fast" } else { "" };
                let _ = writeln!(out, "  {r} = fcmp{fm} {cc} {} {a}, {b}", work_ty.llty());
            } else if work_ty.is_ptr() {
                let cc = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt => "ult",
                    BinOp::Le => "ule",
                    BinOp::Gt => "ugt",
                    BinOp::Ge => "uge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = icmp {cc} ptr {a}, {b}");
            } else {
                let uns = work_ty.is_unsigned();
                let cc = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt if uns => "ult",
                    BinOp::Lt => "slt",
                    BinOp::Le if uns => "ule",
                    BinOp::Le => "sle",
                    BinOp::Gt if uns => "ugt",
                    BinOp::Gt => "sgt",
                    BinOp::Ge if uns => "uge",
                    BinOp::Ge => "sge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = icmp {cc} {} {a}, {b}", work_ty.llty());
            }
            return Ok((r, NativeTy::Bool));
        }

        let r = self.vreg();
        if work_ty.is_float() {
            let fm = if ctx.fastmath { " fast" } else { "" };
            let inst = match op {
                BinOp::Add | BinOp::AddAssign => "fadd",
                BinOp::Sub => "fsub",
                BinOp::Mul => "fmul",
                BinOp::Div => "fdiv",
                BinOp::Mod => "frem",
                BinOp::FloorDiv => "fdiv",
                _ => return Err(ng_no_operator(op, &work_ty)),
            };
            let _ = writeln!(out, "  {r} = {inst}{fm} {} {a}, {b}", work_ty.llty());
            if op == BinOp::FloorDiv {
                let lt = work_ty.llty();
                let name = match work_ty {
                    NativeTy::F64 => "llvm.floor.f64",
                    NativeTy::F32 => "llvm.floor.f32",
                    NativeTy::F16 => "llvm.floor.f16",
                    _ => return Err(ng_no_operator(op, &work_ty)),
                };
                self.need(name, &format!("{lt} @{name}({lt})"));
                let down = self.vreg();
                let _ = writeln!(out, "  {down} = call {lt} @{name}({lt} {r})");
                return Ok((down, work_ty));
            }
            return Ok((r, work_ty));
        }

        let uns = work_ty.is_unsigned();
        if work_ty.is_int() && matches!(op, BinOp::Div | BinOp::Mod) {
            return Ok((self.ng_divide(op == BinOp::Div, &work_ty, &a, &b, ctx, out), work_ty));
        }
        if work_ty.is_int() && op == BinOp::FloorDiv {
            return Ok((self.ng_floor_divide(&work_ty, &a, &b, ctx, out), work_ty));
        }
        if work_ty.is_int() && matches!(op, BinOp::Shl | BinOp::Shr) {
            return Ok((self.ng_shift(op == BinOp::Shl, &work_ty, &a, &b, out), work_ty));
        }
        let inst = match op {
            BinOp::Add | BinOp::AddAssign => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div if uns => "udiv",
            BinOp::Div => "sdiv",
            BinOp::Mod if uns => "urem",
            BinOp::Mod => "srem",
            BinOp::BitAnd => "and",
            BinOp::BitOr => "or",
            BinOp::BitXor => "xor",
            BinOp::Shl => "shl",
            BinOp::Shr if uns => "lshr",
            BinOp::Shr => "ashr",
            _ => return Err(ng_no_operator(op, &work_ty)),
        };
        let _ = writeln!(out, "  {r} = {inst} {} {a}, {b}", work_ty.llty());
        Ok((r, work_ty))
    }

    /// The IR signature of a `@nogc` call or definition. Definitions follow the
    /// C ABI too, so C can call them through a function pointer.
    pub(super) fn ng_signature(&self, abi: Option<&str>, ret: &NativeTy, params: &[NativeTy]) -> NgSignature {
        let target = crate::struct_abi::abi_target(&self.target_triple, abi);
        let c_struct = |ty: &NativeTy| match ty {
            NativeTy::Struct(name) => self.cabi.get(name),
            _ => None,
        };
        let ret_regs = target
            .zip(c_struct(ret))
            .and_then(|(t, st)| crate::struct_abi::return_type(t, st, &self.cabi));
        let sret = (ret.is_aggregate() && ret_regs.is_none())
            .then(|| format!("ptr sret({}) align {}", ret.slot_llty(&self.cabi), ret.align(&self.cabi)));
        let mut placer = crate::struct_abi::ArgPlacer::new(target.unwrap_or_default(), sret.is_some());
        let params = params
            .iter()
            .map(|ty| {
                if !ty.is_aggregate() {
                    placer.scalar(ty.llty());
                    return NgParam { llty: ty.llty().to_string(), in_registers: false };
                }
                let llty = match target.and(c_struct(ty)) {
                    Some(st) => placer.structure(st, &self.cabi),
                    // Arrays, and targets without struct rules here: a stack copy.
                    None => format!("ptr byval({}) align {}", ty.slot_llty(&self.cabi), ty.align(&self.cabi)),
                };
                NgParam { in_registers: !llty.starts_with("ptr"), llty }
            })
            .collect();
        let ret_llty = match (&sret, &ret_regs) {
            (Some(_), _) => "void".to_string(),
            (None, Some(ty)) => ty.clone(),
            (None, None) => ret.llty().to_string(),
        };
        NgSignature { sret, ret_regs, ret_llty, params }
    }

    /// How a C call or result widens a narrow integer.
    pub(super) fn c_extension(&self, ty: &NativeTy) -> &'static str {
        let name = match ty {
            NativeTy::Bool => "bool",
            NativeTy::I8 => "i8",
            NativeTy::U8 => "u8",
            NativeTy::I16 => "i16",
            NativeTy::U16 => "u16",
            NativeTy::I32 => "i32",
            NativeTy::U32 => "u32",
            _ => "",
        };
        crate::struct_abi::extension(&self.target_triple, name)
    }

    /// Type and alignment of a buffer for `ty` that whole registers can be stored
    /// to or loaded from.
    pub(super) fn ng_reg_buffer(&self, ty: &NativeTy) -> String {
        let words = ty.elem_size(&self.cabi).div_ceil(8).max(1);
        format!("[{words} x i64], align {}", ty.align(&self.cabi).max(8))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ng_finish_abi_call(
        &mut self,
        callee_ref: &str,
        decl_sym: Option<&str>,
        abi: Option<&str>,
        ret_ty: NativeTy,
        args: Vec<(String, NativeTy)>,
        out: &mut String,
    ) -> (String, NativeTy) {
        let cconv = Self::ll_cconv(abi);
        let arg_tys: Vec<NativeTy> = args.iter().map(|(_, t)| t.clone()).collect();
        let sig = self.ng_signature(abi, &ret_ty, &arg_tys);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        let res_slot = sig.sret.as_ref().map(|hidden| {
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = alloca {}, align {}",
                ret_ty.slot_llty(&self.cabi),
                ret_ty.align(&self.cabi)
            );
            call_args.push(format!("{hidden} {slot}"));
            slot
        });
        for ((val, pt), pass) in args.iter().zip(&sig.params) {
            // LLVM makes the copy for `byval`. Everywhere else the callee gets
            // registers, or a pointer to a copy that it may overwrite.
            if !pt.is_aggregate() || pass.llty.contains("byval") {
                call_args.push(format!("{}{} {val}", pass.llty, self.c_extension(pt)));
                continue;
            }
            let copy = self.vreg();
            let _ = writeln!(out, "  {copy} = alloca {}", self.ng_reg_buffer(pt));
            self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
            let _ = writeln!(
                out,
                "  call void @llvm.memcpy.p0.p0.i64(ptr align 8 {copy}, ptr align {} {val}, i64 {}, i1 false)",
                pt.align(&self.cabi),
                pt.elem_size(&self.cabi)
            );
            if pass.in_registers {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {copy}, align 8", pass.llty);
                call_args.push(format!("{} {r}", pass.llty));
            } else {
                call_args.push(format!("ptr {copy}"));
            }
        }
        let ir_ret = sig.ret_llty.as_str();
        if let Some(sym) = decl_sym {
            self.need(sym, &format!("{cconv}{ir_ret} @{sym}({})", sig.param_list()));
        }
        if let Some(ty) = &sig.ret_regs {
            let r = self.vreg();
            let slot = self.vreg();
            let _ = writeln!(out, "  {r} = call {cconv}{ty} {callee_ref}({})", call_args.join(", "));
            let _ = writeln!(out, "  {slot} = alloca {}", self.ng_reg_buffer(&ret_ty));
            let _ = writeln!(out, "  store {ty} {r}, ptr {slot}, align 8");
            return (slot, ret_ty);
        }
        if sig.sret.is_some() {
            let _ = writeln!(
                out,
                "  call {cconv}void {callee_ref}({})",
                call_args.join(", ")
            );
            return (res_slot.unwrap(), ret_ty);
        }
        if matches!(ret_ty, NativeTy::Void) {
            let _ = writeln!(
                out,
                "  call {cconv}void {callee_ref}({})",
                call_args.join(", ")
            );
            return ("0".into(), NativeTy::Void);
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call {cconv}{ir_ret} {callee_ref}({})",
            call_args.join(", ")
        );
        (r, ret_ty)
    }

    pub(crate) fn declare_nogc_extern(&mut self, ef: &ExternFn) -> Result<(NativeTy, Vec<NativeTy>), String> {
        let ret_ty = if matches!(ef.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&ef.ret, &self.cabi)?
        };
        let ptys = ef
            .params
            .iter()
            .map(|p| NativeTy::from_ast(&p.ty, &self.cabi))
            .collect::<Result<Vec<_>, _>>()?;
        let abi = self.extern_abis.get(&ef.local).map(|s| s.as_str());
        let cconv = Self::ll_cconv(abi);
        let sig = self.ng_signature(abi, &ret_ty, &ptys);
        self.need(
            &ef.name,
            &format!("{cconv}{} @{}({})", sig.ret_llty, ef.name, sig.param_list()),
        );
        Ok((ret_ty, ptys))
    }

    pub(super) fn ng_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        _hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let name = match callee {
            Expr::Ident(name) => name,
            _ => {
                if let Some((abi, params, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
                    return self.ng_call_fnptr(
                        callee,
                        "fn_table",
                        abi.as_deref(),
                        &params,
                        &ret,
                        args,
                        ctx,
                        out,
                    );
                }
                return Err("@nogc: indirect calls require a local function pointer or typed dispatch table".into());
            }
        };
        if (name == "likely" || name == "unlikely") && args.len() == 1 {
            let (v, ty) = self.ng_expr(&args[0], Some(&NativeTy::Bool), ctx, out)?;
            let c1 = self.ng_to_i1(&v, &ty, out)?;
            self.need("llvm.expect.i1", "i1 @llvm.expect.i1(i1, i1)");
            let expected = if name == "likely" { "true" } else { "false" };
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i1 @llvm.expect.i1(i1 {c1}, i1 {expected})");
            return Ok((r, NativeTy::Bool));
        }
        if matches!(name.as_str(), "min" | "max") && !self.fns.contains_key(name) {
            // `min(a, b, c)` is `min(min(a, b), c)`.
            if let [first @ .., last] = args {
                if first.len() > 1 {
                    let first = Expr::Call { callee: Box::new(Expr::Ident(name.clone())), args: first.to_vec() };
                    return self.ng_math_call(name, &[first, last.clone()], ctx, out);
                }
                if first.len() == 1 {
                    return self.ng_math_call(name, args, ctx, out);
                }
            }
            return Err(format!("@nogc: `{name}` compares two or more numbers here; it takes no list"));
        }
        if name == "slice" && args.len() == 2 {
            let (pv, pt) = self.ng_expr(&args[0], None, ctx, out)?;
            let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
            let (lv, lt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
            let len64 = self.ng_coerce(&lv, &lt, &NativeTy::I64, out)?;
            let elem = match _hint {
                Some(NativeTy::Slice(el)) => (**el).clone(),
                _ => match pt {
                    NativeTy::Ptr(Some(inner)) => *inner,
                    _ => NativeTy::U8,
                },
            };
            let s0 = self.vreg();
            let s1 = self.vreg();
            let _ = writeln!(out, "  {s0} = insertvalue {{ ptr, i64 }} zeroinitializer, ptr {p}, 0");
            let _ = writeln!(out, "  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {len64}, 1");
            return Ok((s1, NativeTy::Slice(Box::new(elem))));
        }
        if name == "len" && args.len() == 1 {
            if let Ok(NativeTy::Slice(_)) = self.ng_infer_ty(&args[0], ctx) {
                let (sv, _) = self.ng_expr(&args[0], None, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 1");
                return Ok((r, NativeTy::I64));
            }
            if let Ok(NativeTy::Array(_, n)) = self.ng_infer_ty(&args[0], ctx) {
                return Ok((n.to_string(), NativeTy::I64));
            }
        }
        if !self.fns.contains_key(name)
            && !self.externs.contains_key(name)
            && self.cabi.get(name).is_none()
            && name != "int"
            && name != "float"
        {
            if let Some(Type::FnPtr {
                abi, params, ret, ..
            }) = ctx.var_types.get(name).cloned()
            {
                return self.ng_call_fnptr(
                    callee,
                    name,
                    abi.as_deref(),
                    &params,
                    &ret,
                    args,
                    ctx,
                    out,
                );
            }
        }
        if name == "int" && args.len() == 1 {
            let (v, fty) = self.ng_expr(&args[0], None, ctx, out)?;
            let cv = self.ng_coerce(&v, &fty, &NativeTy::I64, out)?;
            return Ok((cv, NativeTy::I64));
        }
        if name == "float" && args.len() == 1 {
            let (v, fty) = self.ng_expr(&args[0], None, ctx, out)?;
            let cv = self.ng_coerce(&v, &fty, &NativeTy::F64, out)?;
            return Ok((cv, NativeTy::F64));
        }
        if self.cabi.get(name).is_some() {
            let nty = NativeTy::Struct(name.clone());
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = alloca {}, align {}",
                nty.slot_llty(&self.cabi),
                nty.align(&self.cabi)
            );
            let call_e = Expr::Call {
                callee: Box::new(Expr::Ident(name.clone())),
                args: args.to_vec(),
            };
            self.ng_init_slot(&slot, &nty, &call_e, ctx, out)?;
            return Ok((slot, nty));
        }
        if let Some(f) = self.fns.get(name).cloned() {
            if args.len() != f.params.len() {
                return Err(format!(
                    "@nogc: '{}' expects {} arg(s), got {}",
                    name,
                    f.params.len(),
                    args.len()
                ));
            }
            let sym = Self::nogc_sym(name);
            let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
                NativeTy::Void
            } else {
                NativeTy::from_ast(&f.ret, &self.cabi)?
            };
            let mut eval_args = Vec::with_capacity(args.len());
            for (a, p) in args.iter().zip(f.params.iter()) {
                let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                let cv = if pt.is_aggregate() {
                    av
                } else {
                    self.ng_coerce(&av, &aty, &pt, out)?
                };
                eval_args.push((cv, pt));
            }
            return Ok(self.ng_finish_abi_call(
                &format!("@{sym}"),
                Some(&sym),
                f.abi.as_deref(),
                ret_ty,
                eval_args,
                out,
            ));
        }
        if let Some(ef) = self.externs.get(name).cloned() {
            if args.len() != ef.params.len() {
                return Err(format!(
                    "@nogc: extern '{}' expects {} arg(s), got {}",
                    name,
                    ef.params.len(),
                    args.len()
                ));
            }
            let (ret_ty, ptys) = self.declare_nogc_extern(&ef)?;
            let mut eval_args = Vec::with_capacity(args.len());
            for (a, pt) in args.iter().zip(ptys.iter()) {
                let (av, aty) = self.ng_expr(a, Some(pt), ctx, out)?;
                let cv = if pt.is_aggregate() {
                    av
                } else {
                    self.ng_coerce(&av, &aty, pt, out)?
                };
                eval_args.push((cv, pt.clone()));
            }
            let abi = self.extern_abis.get(&ef.local).cloned();
            return Ok(self.ng_finish_abi_call(
                &format!("@{}", ef.name),
                Some(&ef.name),
                abi.as_deref(),
                ret_ty,
                eval_args,
                out,
            ));
        }
        Err(format!("`{name}` cannot be called in a `@nogc` function; call it in ordinary code"))
    }

    pub(super) fn ng_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        _hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if let Expr::Ident(m) = obj {
            if m == "mem" {
                return self.ng_mem_call(name, args, ctx, out);
            }
            if m == "atomic" {
                return self.ng_atomic_call(name, args, ctx, out);
            }
            if m == "math" {
                return self.ng_math_call(name, args, ctx, out);
            }
            if m == "simd" {
                return self.ng_simd_call(name, args, ctx, out);
            }
            if m == "bits" {
                return self.ng_bits_call(name, args, ctx, out);
            }
            if m == "arena" {
                return self.ng_arena_call(name, args, ctx, out);
            }
            if m == "sync" {
                return self.ng_sync_call(name, args, ctx, out);
            }
            if m == "parallel" && name == "for_range" {
                if args.len() != 4 {
                    return Err("@nogc: parallel.for_range expects 4 args (start, end, fn_ptr, ctx)".into());
                }
                self.need("lumen_raw_parallel_for", "void @lumen_raw_parallel_for(i64, i64, ptr, ptr)");
                let (s, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&s, &st, &NativeTy::I64, out)?;
                let (e, et) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let e64 = self.ng_coerce(&e, &et, &NativeTy::I64, out)?;
                let (f, ft) = self.ng_expr(&args[2], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let fp = self.ng_coerce(&f, &ft, &NativeTy::Ptr(None), out)?;
                let (c, ct) = self.ng_expr(&args[3], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let cp = self.ng_coerce(&c, &ct, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_parallel_for(i64 {s64}, i64 {e64}, ptr {fp}, ptr {cp})");
                return Ok(("0".into(), NativeTy::Void));
            }
            if m == "thread" {
                return self.ng_thread_call(name, args, ctx, out);
            }
            if crate::builtins::is_module(m)
                && !ctx.locals.contains_key(m)
                && !self.statics.contains_key(m)
            {
                return Err(format!(
                    "`{name}` of `{m}` is not possible in a `@nogc` function; call it in ordinary code"
                ));
            }
        }
        if let Some(sname) = self.ng_recv_struct(obj, ctx) {
            if let Some(m) = self.methods.get(&(sname.clone(), name.to_string())).cloned() {
                if args.len() + 1 != m.params.len() {
                    return Err(format!(
                        "@nogc: {sname}.{name} expects {} arg(s), got {}",
                        m.params.len().saturating_sub(1),
                        args.len()
                    ));
                }
                let sym = Self::nogc_msym(&sname, name);
                let ret_ty = if matches!(m.ret, Type::Unknown | Type::Nil) {
                    NativeTy::Void
                } else {
                    NativeTy::from_ast(&m.ret, &self.cabi)?
                };
                let self_ty = NativeTy::Ptr(Some(Box::new(NativeTy::Struct(sname.clone()))));
                let (sv, sty) = if let Expr::Ident(vn) = obj {
                    if let Some((slot, vty)) = ctx.locals.get(vn).cloned() {
                        if vty.is_aggregate() {
                            (slot, self_ty.clone())
                        } else {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = load ptr, ptr {slot}, align 8");
                            (r, self_ty.clone())
                        }
                    } else {
                        self.ng_expr(obj, Some(&self_ty), ctx, out)?
                    }
                } else {
                    self.ng_expr(obj, Some(&self_ty), ctx, out)?
                };
                // A struct is its address already.
                let sc = match sty {
                    NativeTy::Struct(_) => sv,
                    _ => self.ng_coerce(&sv, &sty, &self_ty, out)?,
                };
                let mut eval_args = vec![(sc, NativeTy::Ptr(None))];
                for (a, p) in args.iter().zip(m.params.iter().skip(1)) {
                    let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                    let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                    let cv = if pt.is_aggregate() {
                        av
                    } else {
                        self.ng_coerce(&av, &aty, &pt, out)?
                    };
                    eval_args.push((cv, pt));
                }
                return Ok(self.ng_finish_abi_call(
                    &format!("@{sym}"),
                    Some(&sym),
                    m.abi.as_deref(),
                    ret_ty,
                    eval_args,
                    out,
                ));
            }
        }
        Err(format!("`{name}` is not a `@nogc` method of this value, which a `@nogc` function needs; call it in ordinary code"))
    }

    pub(super) fn ng_resolve_fnptr(
        expr: &Expr,
        var_types: &HashMap<String, Type>,
    ) -> Option<(Option<String>, Vec<Type>, Box<Type>)> {
        match expr {
            Expr::Ident(n) => match var_types.get(n) {
                Some(Type::FnPtr {
                    abi, params, ret, ..
                }) => Some((abi.clone(), params.clone(), ret.clone())),
                _ => None,
            },
            Expr::Index { obj, .. } => match &**obj {
                Expr::Ident(n) => match var_types.get(n) {
                    Some(Type::Array(inner, _)) | Some(Type::Ptr(inner)) => {
                        if let Type::FnPtr {
                            abi, params, ret, ..
                        } = &**inner
                        {
                            Some((abi.clone(), params.clone(), ret.clone()))
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ng_call_fnptr(
        &mut self,
        callee: &Expr,
        label: &str,
        abi: Option<&str>,
        params: &[Type],
        ret: &Type,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if args.len() != params.len() {
            return Err(format!(
                "@nogc: fn pointer '{label}' expects {} arg(s), got {}",
                params.len(),
                args.len()
            ));
        }
        let (fn_val, fn_ty) = self.ng_expr(callee, Some(&NativeTy::FnPtr), ctx, out)?;
        if !matches!(fn_ty, NativeTy::FnPtr | NativeTy::Ptr(_)) {
            return Err(format!("@nogc: '{label}' is not a function pointer"));
        }
        let ret_ty = if matches!(ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(ret, &self.cabi)?
        };
        let mut eval_args = Vec::with_capacity(args.len());
        for (a, pty) in args.iter().zip(params.iter()) {
            let pt = NativeTy::from_ast(pty, &self.cabi)?;
            let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
            let cv = if pt.is_aggregate() {
                av
            } else {
                self.ng_coerce(&av, &aty, &pt, out)?
            };
            eval_args.push((cv, pt));
        }
        Ok(self.ng_finish_abi_call(&fn_val, None, abi, ret_ty, eval_args, out))
    }

    /// A float without its fraction, cut to the width of `to` as `casts.rs`
    /// says. This code cannot raise: a number that does not fit in 32 bits, or
    /// in 64 for `u32` and the types of 64 bits, gives the nearest one that
    /// does. The narrowest conversion that is exact lets LLVM use SIMD.
    fn ng_whole(&mut self, v: &str, from: &str, to: &NativeTy, out: &mut String) -> String {
        let bits = to.bit_width();
        let width = if bits < 32 || (bits == 32 && !to.is_unsigned()) { 32 } else { bits.max(64) };
        let mut convert = |g: &mut Self, op: &str| {
            let r = g.vreg();
            let short = match from {
                "half" => "f16",
                "bfloat" => "bf16",
                "float" => "f32",
                _ => "f64",
            };
            let name = format!("llvm.{op}.sat.i{width}.{short}");
            g.need(&name, &format!("i{width} @{name}({from})"));
            let _ = writeln!(out, "  {r} = call i{width} @{name}({from} {v})");
            r
        };
        let mut r = convert(self, "fptosi");
        if to.is_unsigned() && bits >= 64 {
            let large = convert(self, "fptoui");
            let (negative, either) = (self.vreg(), self.vreg());
            let _ = writeln!(out, "  {negative} = fcmp olt {from} {v}, 0.0");
            let _ = writeln!(out, "  {either} = select i1 {negative}, i{width} {r}, i{width} {large}");
            r = either;
        }
        if bits < width {
            let cut = self.vreg();
            let _ = writeln!(out, "  {cut} = trunc i{width} {r} to {}", to.llty());
            r = cut;
        }
        r
    }
}
