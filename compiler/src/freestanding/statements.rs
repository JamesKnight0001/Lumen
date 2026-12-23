//! Functions and statements.

use super::*;

pub(super) fn gen_naked_fn(f: &FnDef, ctx: &mut Ctx) -> Result<String, String> {
    let cc = fs_abi_cc(f.abi.as_deref(), ctx.target);
    let ret_ty = c_abi_llty(&f.ret);
    let sec = f
        .attr_arg("section")
        .map(|s| format!(" section \"{s}\""))
        .unwrap_or_default();
    let params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{} %a{i}", c_abi_llty(&p.ty)))
        .collect();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "define {cc}{ret_ty} @{}({}) naked{sec} {{",
        f.name,
        params.join(", ")
    );
    out.push_str("entry:\n");
    let mut returned = false;
    fn emit_naked_stmt(st: &Stmt, out: &mut String, returned: &mut bool) -> Result<(), String> {
        match st {
            Stmt::SrcLine(_) => Ok(()),
            Stmt::Unsafe(b) => {
                for s in b {
                    emit_naked_stmt(s, out, returned)?;
                }
                Ok(())
            }
            Stmt::ExprStmt(Expr::InlineAsm {
                template,
                constraints,
                inputs,
                ..
            }) => {
                if !inputs.is_empty() {
                    return Err("freestanding: @naked function asm() cannot take runtime inputs; embed operands in the asm template".into());
                }
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{template}\", \"{constraints}\"()"
                );
                Ok(())
            }
            Stmt::Return(None) => {
                out.push_str("  ret void\n");
                *returned = true;
                Ok(())
            }
            Stmt::Return(Some(Expr::Int(n))) => {
                let _ = writeln!(out, "  ret i64 {n}");
                *returned = true;
                Ok(())
            }
            _ => Err("freestanding: @naked functions only allow inline `asm(...)` and constant `return`".into()),
        }
    }
    for st in &f.body {
        emit_naked_stmt(st, &mut out, &mut returned)?;
    }
    if !returned {
        if ret_ty == "void" {
            out.push_str("  ret void\n");
        } else {
            let _ = writeln!(out, "  ret {ret_ty} 0");
        }
    }
    out.push_str("}\n");
    Ok(out)
}

pub(super) fn gen_fn(f: &FnDef, struct_hint: Option<&str>, ctx: &mut Ctx) -> Result<String, String> {
    if f.is_method && struct_hint.is_none() {
        return Err("freestanding subset: methods only supported inside `impl Struct:` blocks".into());
    }
    require_fs_type(&f.ret, ctx.cabi, &format!("fn '{}' return type", f.name))?;
    let mut head = String::new();
    let mut params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, _p)| format!("i64 %a{i}"))
        .collect();
    ctx.returned_struct = fs_c_struct(&f.ret, ctx.cabi).map(|st| (st.size, st.align.max(1)));
    if ctx.returned_struct.is_some() {
        params.insert(0, "i64 %ret_to".to_string());
    }
    let fn_sym = match struct_hint {
        Some(sh) => msym(sh, &f.name),
        None => format!("fs_{}", f.name),
    };
    let inline_attr = if f.has_attr("inline") {
        " alwaysinline"
    } else {
        ""
    };
    let fn_line = crate::llvmgen::first_src_line(&f.body);
    ctx.dbg_line = fn_line;
    ctx.dbg_vars.clear();
    ctx.dbg_sp = ctx.dbg.as_mut().map(|d| d.alloc_subprogram(&fn_sym, fn_line));
    let dbg_attr = match ctx.dbg_sp {
        Some(sp) => format!(" !dbg !{sp}"),
        None => String::new(),
    };
    let _ = writeln!(
        head,
        "define i64 @{fn_sym}({}){NO_BUILTINS}{inline_attr}{dbg_attr} {{",
        params.join(", ")
    );
    head.push_str("entry:\n");

    let mut body = String::new();
    for (sname, (_, sty)) in ctx.statics.iter() {
        if !matches!(sty, Type::Unknown) {
            ctx.var_types.insert(sname.clone(), sty.clone());
        }
    }
    for (i, p) in f.params.iter().enumerate() {
        let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self") {
            if let Some(sh) = struct_hint {
                Type::Ptr(Box::new(Type::Named(sh.to_string())))
            } else {
                p.ty.clone()
            }
        } else {
            p.ty.clone()
        };
        require_fs_type(
            &effective_ty,
            ctx.cabi,
            &format!("fn '{}' parameter '{}'", f.name, p.name),
        )?;
        let s = ctx.slot(&p.name, &mut body);
        let _ = writeln!(body, "  store i64 %a{i}, ptr {s}");
        if !matches!(effective_ty, Type::Unknown) {
            ctx.var_types.insert(p.name.clone(), effective_ty);
        }
    }
    let terminated = gen_block(&f.body, ctx, &mut body)?;
    if !terminated {
        fs_return_zero(ctx, &mut body);
    }

    // Hoist alloca instructions into entry block so loops/branches stay valid SSA.
    let mut hoisted = String::new();
    let mut rest = String::new();
    for line in body.lines() {
        if line.trim_start().contains(" = alloca ") {
            hoisted.push_str(line);
            hoisted.push('\n');
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    head.push_str(&hoisted);
    if let Some(sp) = ctx.dbg_sp {
        if !ctx.dbg_vars.is_empty() {
            ctx.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
            let vars = std::mem::take(&mut ctx.dbg_vars);
            if let Some(dbg) = ctx.dbg.as_mut() {
                for (vname, slot, vline) in vars {
                    let var_id = dbg.local_var(&vname, vline, sp);
                    let loc_id = dbg.loc(vline, sp);
                    let _ = writeln!(
                        head,
                        "  call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{var_id}, metadata !DIExpression()), !dbg !{loc_id}"
                    );
                }
            }
        }
        if let Some(dbg) = ctx.dbg.as_mut() {
            rest = dbg.annotate_calls(&rest, fn_line, sp);
        }
    }
    head.push_str(&rest);
    head.push_str("}\n");
    Ok(head)
}

pub(super) fn gen_block(stmts: &[Stmt], ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    for s in stmts {
        if gen_stmt(s, ctx, out)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn gen_stmt(s: &Stmt, ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    match s {
        Stmt::SrcLine(n) => {
            ctx.dbg_line = (*n).max(1) as usize;
            if ctx.dbg.is_some() {
                let _ = writeln!(out, "  ; dbg_line: {}", ctx.dbg_line);
            }
            Ok(false)
        }
        Stmt::Let { name, ty, value, .. } => {
            // `let s = call()` takes a struct or function pointer type from the
            // declaration.
            let returned = fs_returned_type(value, ctx);
            let ty = match (ty, &returned) {
                (Type::Unknown, Some(ret)) => ret,
                _ => ty,
            };
            require_fs_type(ty, ctx.cabi, &format!("local '{name}'"))?;
            if let Some((sz, align)) = is_aggregate_type(ty, ctx.cabi) {
                let buf = ctx.reg();
                let _ = writeln!(out, "  {buf} = alloca [{sz} x i8], align {align}");
                match (ty, value) {
                    (_, Expr::Zeroed) => {
                        let pty = ctx.ptr_int_ty();
                        let sym = format!("llvm.memset.p0.{pty}");
                        ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
                        let _ = writeln!(
                            out,
                            "  call void @{sym}(ptr {buf}, i8 0, {pty} {sz}, i1 false)"
                        );
                    }
                    (Type::Array(elem, ArrayLen::Lit(n)), Expr::List(items)) => {
                        if items.len() != *n {
                            return Err("freestanding: array literal length mismatch".into());
                        }
                        let (el_llty, el_al) = fs_scalar_llty(elem)?;
                        for (idx, item) in items.iter().enumerate() {
                            let v = gen_expr(item, ctx, out)?;
                            let gp = ctx.reg();
                            let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {buf}, i64 {idx}");
                            if el_llty == "ptr" {
                                let pv = int_to_ptr(&v, ctx, out);
                                let _ = writeln!(out, "  store ptr {pv}, ptr {gp}, align {el_al}");
                            } else if el_llty == "i64" {
                                let _ = writeln!(out, "  store i64 {v}, ptr {gp}, align {el_al}");
                            } else {
                                let t = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {v} to {el_llty}");
                                let _ = writeln!(out, "  store {el_llty} {t}, ptr {gp}, align {el_al}");
                            }
                        }
                    }
                    _ if returned.as_ref() == Some(ty) => {
                        let from = gen_expr(value, ctx, out)?;
                        let from = int_to_ptr(&from, ctx, out);
                        fs_copy_struct(&buf, &from, sz, align, ctx, out);
                    }
                    _ => {
                        return Err(format!(
                            "freestanding: local aggregate '{name}' must be initialized with zeroed(), [...] or a call \
                             that returns it"
                        ));
                    }
                }
                let addr_i = ptr_to_int(&buf, ctx, out);
                let slot = ctx.slot(name, out);
                let _ = writeln!(out, "  store i64 {addr_i}, ptr {slot}");
                ctx.var_types.insert(name.clone(), ty.clone());
                return Ok(false);
            }
            let inferred_slice = infer_fs_slice_elem(value, ctx);
            let v = if matches!(ty, Type::Named(tn) if tn == "f32") {
                match value {
                    Expr::Float(f) => ((*f as f32).to_bits() as u64 as i64).to_string(),
                    _ => gen_expr(value, ctx, out)?,
                }
            } else {
                gen_expr(value, ctx, out)?
            };
            if !matches!(ty, Type::Unknown) {
                ctx.var_types.insert(name.clone(), ty.clone());
            } else if let Some(el) = inferred_slice {
                ctx.var_types.insert(name.clone(), Type::Slice(Box::new(el)));
            } else {
                ctx.var_types.remove(name);
            }
            let slot = ctx.slot(name, out);
            let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
            Ok(false)
        }
        Stmt::DerefAssign { ptr, value } => {
            let v = gen_expr(value, ctx, out)?;
            let deref = Expr::Deref(Box::new(ptr.clone()));
            match cabi::resolve_access(&deref, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_store(&acc, &v, ctx, out)?,
                None => return Err("freestanding: dereference assignment requires a typed pointer (*T)".into()),
            }
            Ok(false)
        }
        Stmt::Assign { target, value } => match target {
            Expr::Ident(name) => {
                let v = gen_expr(value, ctx, out)?;
                if let Some((sym, sty)) = ctx.statics.get(name).cloned() {
                    let (llty, align) = fs_scalar_llty(&sty)?;
                    if llty == "ptr" {
                        let pv = int_to_ptr(&v, ctx, out);
                        let _ = writeln!(out, "  store ptr {pv}, ptr @{sym}, align {align}");
                    } else if llty == "i64" {
                        let _ = writeln!(out, "  store i64 {v}, ptr @{sym}, align {align}");
                    } else {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to {llty}");
                        let _ = writeln!(out, "  store {llty} {t}, ptr @{sym}, align {align}");
                    }
                    return Ok(false);
                }
                let slot = ctx.slot(name, out);
                let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
                Ok(false)
            }
            Expr::Index { obj, index } => {
                if let Some(elem_ty) = infer_fs_slice_elem(obj, ctx) {
                    let sl_i = gen_expr(obj, ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let bp = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    let iv = gen_expr(index, ctx, out)?;
                    let (el_llty, _, el_al) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
                    let gp = ctx.reg();
                    let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {bp}, i64 {iv}");
                    let v = gen_expr(value, ctx, out)?;
                    if el_llty == "ptr" {
                        let pv = int_to_ptr(&v, ctx, out);
                        let _ = writeln!(out, "  store ptr {pv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "float" {
                        let t32 = ctx.reg();
                        let fv = ctx.reg();
                        let _ = writeln!(out, "  {t32} = trunc i64 {v} to i32");
                        let _ = writeln!(out, "  {fv} = bitcast i32 {t32} to float");
                        let _ = writeln!(out, "  store float {fv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "double" {
                        let fv = ctx.reg();
                        let _ = writeln!(out, "  {fv} = bitcast i64 {v} to double");
                        let _ = writeln!(out, "  store double {fv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "i64" {
                        let _ = writeln!(out, "  store i64 {v}, ptr {gp}, align {el_al}");
                    } else {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to {el_llty}");
                        let _ = writeln!(out, "  store {el_llty} {t}, ptr {gp}, align {el_al}");
                    }
                    return Ok(false);
                }
                let v = gen_expr(value, ctx, out)?;
                match cabi::resolve_access(target, ctx.cabi, &ctx.var_types)? {
                    Some(acc) => {
                        gen_caccess_store(&acc, &v, ctx, out)?;
                        Ok(false)
                    }
                    None => Err("freestanding: field/index assignment requires a typed C pointer (*T) or slice".into()),
                }
            }
            Expr::Field { .. } => {
                let v = gen_expr(value, ctx, out)?;
                match cabi::resolve_access(target, ctx.cabi, &ctx.var_types)? {
                    Some(acc) => {
                        gen_caccess_store(&acc, &v, ctx, out)?;
                        Ok(false)
                    }
                    None => Err("freestanding: field/index assignment requires a typed C pointer (*T)".into()),
                }
            }
            _ => Err("freestanding subset: invalid assignment target".into()),
        },
        Stmt::ExprStmt(e @ (Expr::Call { .. } | Expr::Method { .. } | Expr::InlineAsm { .. })) => {
            gen_expr(e, ctx, out)?;
            Ok(false)
        }
        Stmt::ExprStmt(_) => {
            Err("freestanding subset: only function, hardware-intrinsic, or `asm` calls are allowed as statements".into())
        }
        Stmt::Return(Some(e)) => {
            let v = match ctx.returned_struct {
                Some(_) if matches!(e, Expr::Zeroed) => {
                    fs_return_zero(ctx, out);
                    return Ok(true);
                }
                Some(_) if matches!(e, Expr::Int(_) | Expr::Nil | Expr::Bool(_) | Expr::Float(_)) => {
                    return Err("freestanding: this function returns a struct, so `return` needs one".into());
                }
                // The value may be a local, which ends with this call.
                Some((size, align)) => {
                    let from = gen_expr(e, ctx, out)?;
                    let from = int_to_ptr(&from, ctx, out);
                    let to = int_to_ptr("%ret_to", ctx, out);
                    fs_copy_struct(&to, &from, size, align, ctx, out);
                    "%ret_to".to_string()
                }
                None => gen_expr(e, ctx, out)?,
            };
            let _ = writeln!(out, "  ret i64 {v}");
            Ok(true)
        }
        Stmt::Return(None) => {
            fs_return_zero(ctx, out);
            Ok(true)
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let before_types = ctx.var_types.clone();
            let mut branches: Vec<(&Expr, &Vec<Stmt>)> = vec![(cond, then)];
            for (c, b) in elifs {
                branches.push((c, b));
            }
            let end = ctx.lbl("if.end");
            let mut all_term = true;
            for (i, (c, body)) in branches.iter().enumerate() {
                if i > 0 {
                    ctx.var_types = before_types.clone();
                }
                let v = gen_expr(c, ctx, out)?;
                let nz = ctx.reg();
                let _ = writeln!(out, "  {nz} = icmp ne i64 {v}, 0");
                let this = ctx.lbl("if.then");
                let next = ctx.lbl("if.next");
                let _ = writeln!(out, "  br i1 {nz}, label %{this}, label %{next}");
                let _ = writeln!(out, "{this}:");
                let term = gen_block(body, ctx, out)?;
                if !term {
                    let _ = writeln!(out, "  br label %{end}");
                    all_term = false;
                }
                let _ = writeln!(out, "{next}:");
                if i + 1 == branches.len() {
                    ctx.var_types = before_types.clone();
                    match els {
                        Some(b) => {
                            let term = gen_block(b, ctx, out)?;
                            if !term {
                                let _ = writeln!(out, "  br label %{end}");
                                all_term = false;
                            }
                        }
                        None => {
                            let _ = writeln!(out, "  br label %{end}");
                            all_term = false;
                        }
                    }
                }
            }
            // Nothing follows when every branch leaves, and an empty block at the
            // end of a function is not valid IR.
            if !all_term {
                let _ = writeln!(out, "{end}:");
            }
            ctx.keep_only_stable_var_types(&before_types);
            Ok(all_term)
        }
        Stmt::While { cond, body } => {
            let before_types = ctx.var_types.clone();
            let head = ctx.lbl("while.head");
            let body_l = ctx.lbl("while.body");
            let end = ctx.lbl("while.end");
            let _ = writeln!(out, "  br label %{head}");
            let _ = writeln!(out, "{head}:");
            let v = gen_expr(cond, ctx, out)?;
            let nz = ctx.reg();
            let _ = writeln!(out, "  {nz} = icmp ne i64 {v}, 0");
            let _ = writeln!(out, "  br i1 {nz}, label %{body_l}, label %{end}");
            let _ = writeln!(out, "{body_l}:");
            ctx.break_lbl.push(end.clone());
            ctx.cont_lbl.push(head.clone());
            let term = gen_block(body, ctx, out)?;
            ctx.break_lbl.pop();
            ctx.cont_lbl.pop();
            if !term {
                let _ = writeln!(out, "  br label %{head}");
            }
            let _ = writeln!(out, "{end}:");
            ctx.keep_only_stable_var_types(&before_types);
            Ok(false)
        }
        Stmt::For { var, iter, body } => {
            let before_types = ctx.var_types.clone();
            let (base_reg, lim_reg, iter_elem): (Option<String>, String, Option<Type>) =
                if let Expr::Range { lo, hi } = iter {
                    let lov = gen_expr(lo, ctx, out)?;
                    let hiv = gen_expr(hi, ctx, out)?;
                    let cslot = ctx.reg();
                    let _ = writeln!(out, "  {cslot} = alloca i64");
                    let _ = writeln!(out, "  store i64 {lov}, ptr {cslot}");
                    let lslot = ctx.reg();
                    let _ = writeln!(out, "  {lslot} = alloca i64");
                    let _ = writeln!(out, "  store i64 {hiv}, ptr {lslot}");
                    (None, format!("{cslot}|{lslot}"), None)
                } else if let Some((arr_elem, n)) = infer_fs_array_type(iter, ctx) {
                    let addr = gen_expr(iter, ctx, out)?;
                    let bp = int_to_ptr(&addr, ctx, out);
                    (Some(bp), n.to_string(), Some(arr_elem))
                } else if let Some(sl_elem) = infer_fs_slice_elem(iter, ctx) {
                    let sl_i = gen_expr(iter, ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let bp = ctx.reg();
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    (Some(bp), len, Some(sl_elem))
                } else {
                    return Err("freestanding: `for` requires a `lo..hi` range, `[T; N]` array, or `[]T` slice".into());
                };
            if let Some(base_ptr) = base_reg {
                let elem_ty = iter_elem.unwrap();
                let cslot = ctx.reg();
                let _ = writeln!(out, "  {cslot} = alloca i64");
                let _ = writeln!(out, "  store i64 0, ptr {cslot}");
                let vslot = ctx.slot(var, out);
                let top = ctx.lbl("for.top");
                let body_l = ctx.lbl("for.body");
                let cont = ctx.lbl("for.cont");
                let end = ctx.lbl("for.end");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{top}:");
                let idx = ctx.reg();
                let cmp = ctx.reg();
                let _ = writeln!(out, "  {idx} = load i64, ptr {cslot}");
                let _ = writeln!(out, "  {cmp} = icmp slt i64 {idx}, {lim_reg}");
                let _ = writeln!(out, "  br i1 {cmp}, label %{body_l}, label %{end}");
                let _ = writeln!(out, "{body_l}:");
                let (el_llty, el_al) = fs_scalar_llty(&elem_ty)?;
                let gp = ctx.reg();
                let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {base_ptr}, i64 {idx}");
                let val_i64 = if el_llty == "ptr" {
                    let pv = ctx.reg();
                    let _ = writeln!(out, "  {pv} = load ptr, ptr {gp}, align {el_al}");
                    ptr_to_int(&pv, ctx, out)
                } else if el_llty == "i64" {
                    let lv = ctx.reg();
                    let _ = writeln!(out, "  {lv} = load i64, ptr {gp}, align {el_al}");
                    lv
                } else {
                    let lv = ctx.reg();
                    let z = ctx.reg();
                    let is_u = matches!(&elem_ty, Type::Named(n) if n.starts_with('u') || n == "bool");
                    let op = if is_u { "zext" } else { "sext" };
                    let _ = writeln!(out, "  {lv} = load {el_llty}, ptr {gp}, align {el_al}");
                    let _ = writeln!(out, "  {z} = {op} {el_llty} {lv} to i64");
                    z
                };
                let _ = writeln!(out, "  store i64 {val_i64}, ptr {vslot}");
                ctx.var_types.insert(var.clone(), elem_ty);
                ctx.break_lbl.push(end.clone());
                ctx.cont_lbl.push(cont.clone());
                let term = gen_block(body, ctx, out)?;
                ctx.break_lbl.pop();
                ctx.cont_lbl.pop();
                if !term {
                    let _ = writeln!(out, "  br label %{cont}");
                }
                let _ = writeln!(out, "{cont}:");
                let cur2 = ctx.reg();
                let nxt = ctx.reg();
                let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
                let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
                let _ = writeln!(out, "  store i64 {nxt}, ptr {cslot}");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{end}:");
                ctx.keep_only_stable_var_types(&before_types);
                return Ok(false);
            }
            let (cslot, lslot) = lim_reg.split_once('|').unwrap();
            let vslot = ctx.slot(var, out);

            let top = ctx.lbl("for.top");
            let body_l = ctx.lbl("for.body");
            let cont = ctx.lbl("for.cont");
            let end = ctx.lbl("for.end");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{top}:");
            let cur = ctx.reg();
            let lim = ctx.reg();
            let cmp = ctx.reg();
            let _ = writeln!(out, "  {cur} = load i64, ptr {cslot}");
            let _ = writeln!(out, "  {lim} = load i64, ptr {lslot}");
            let _ = writeln!(out, "  {cmp} = icmp slt i64 {cur}, {lim}");
            let _ = writeln!(out, "  br i1 {cmp}, label %{body_l}, label %{end}");
            let _ = writeln!(out, "{body_l}:");
            let _ = writeln!(out, "  store i64 {cur}, ptr {vslot}");
            ctx.break_lbl.push(end.clone());
            ctx.cont_lbl.push(cont.clone());
            let term = gen_block(body, ctx, out)?;
            ctx.break_lbl.pop();
            ctx.cont_lbl.pop();
            if !term {
                let _ = writeln!(out, "  br label %{cont}");
            }
            let _ = writeln!(out, "{cont}:");
            let nxt = ctx.reg();
            let cur2 = ctx.reg();
            let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
            let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
            let _ = writeln!(out, "  store i64 {nxt}, ptr {cslot}");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{end}:");
            ctx.keep_only_stable_var_types(&before_types);
            Ok(false)
        }
        Stmt::Break => {
            let l = ctx
                .break_lbl
                .last()
                .ok_or_else(|| "freestanding subset: `break` outside a loop".to_string())?;
            let _ = writeln!(out, "  br label %{l}");
            Ok(true)
        }
        Stmt::Continue => {
            let l = ctx
                .cont_lbl
                .last()
                .ok_or_else(|| "freestanding subset: `continue` outside a loop".to_string())?;
            let _ = writeln!(out, "  br label %{l}");
            Ok(true)
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            gen_block(body, ctx, out)
        }
        Stmt::Raise(msg) => {
            if let Some(ph) = ctx.panic_handler {
                let mv = gen_expr(msg, ctx, out)?;
                let _ = writeln!(out, "  call i64 @fs_{ph}(i64 {mv})");
                out.push_str("  unreachable\n");
                Ok(true)
            } else {
                Err("freestanding subset: `raise` requires a `@panic_handler` function".into())
            }
        }
        Stmt::Try { .. } | Stmt::Yield(_) => {
            Err("freestanding subset does not support exceptions or generators".into())
        }
    }
}
