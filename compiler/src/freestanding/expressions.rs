//! Expressions.

use super::*;

pub(super) fn i64_to_fp(v: &str, is_f64: bool, ctx: &mut Ctx, out: &mut String) -> String {
    if is_f64 {
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = bitcast i64 {v} to double");
        r
    } else {
        let t = ctx.reg();
        let r = ctx.reg();
        let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
        let _ = writeln!(out, "  {r} = bitcast i32 {t} to float");
        r
    }
}

pub(super) fn fp_to_i64(v: &str, is_f64: bool, ctx: &mut Ctx, out: &mut String) -> String {
    if is_f64 {
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = bitcast double {v} to i64");
        r
    } else {
        let b = ctx.reg();
        let r = ctx.reg();
        let _ = writeln!(out, "  {b} = bitcast float {v} to i32");
        let _ = writeln!(out, "  {r} = zext i32 {b} to i64");
        r
    }
}

fn undefined(name: &str) -> String {
    let name = crate::imports::source_name(name);
    let help = crate::other_languages::undefined_help(name, "assign it before you use it; a top-level value is a `static` with a type");
    format!("undefined variable '{name}'{help}")
}

pub(super) fn gen_expr(e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(n.to_string()),
        Expr::Float(f) => Ok((f.to_bits() as i64).to_string()),
        Expr::Bool(b) => Ok(if *b { "1" } else { "0" }.into()),
        Expr::Nil | Expr::Zeroed => Ok("0".into()),
        Expr::TypeApp { callee, .. } => gen_expr(callee, ctx, out),
        Expr::ByteStr(bytes) => {
            let g = ctx.add_bytes_global(bytes);
            Ok(ptr_to_int(&g, ctx, out))
        }
        Expr::Utf16Str(units) => {
            let g = ctx.add_utf16_global(units);
            Ok(ptr_to_int(&g, ctx, out))
        }
        Expr::SelfExpr => {
            let slot = ctx.slot("self", out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            Ok(r)
        }
        Expr::Ident(n) => {
            if let Some((sym, sty)) = ctx.statics.get(n).cloned() {
                if is_aggregate_type(&sty, ctx.cabi).is_some() {
                    return Ok(ptr_to_int(&format!("@{sym}"), ctx, out));
                }
                let (llty, align) = fs_scalar_llty(&sty)?;
                if llty == "ptr" {
                    let p = ctx.reg();
                    let _ = writeln!(out, "  {p} = load ptr, ptr @{sym}, align {align}");
                    return Ok(ptr_to_int(&p, ctx, out));
                }
                let v = ctx.reg();
                let _ = writeln!(out, "  {v} = load {llty}, ptr @{sym}, align {align}");
                if llty == "i64" {
                    return Ok(v);
                }
                let is_unsigned = matches!(
                    &sty,
                    Type::Named(s) if matches!(s.as_str(), "u8" | "u16" | "u32" | "bool")
                );
                let op = if is_unsigned { "zext" } else { "sext" };
                let r = ctx.reg();
                let _ = writeln!(out, "  {r} = {op} {llty} {v} to i64");
                return Ok(r);
            }
            if !ctx.locals.contains_key(n) {
                if ctx.fns.contains_key(n) {
                    return gen_expr(&Expr::AddrOf(Box::new(e.clone())), ctx, out);
                }
                return Err(undefined(n));
            }
            let slot = ctx.slot(n, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            Ok(r)
        }
        Expr::AddrOf(inner) => {
            if let Expr::Ident(n) = &**inner {
                if let Some((sym, _)) = ctx.statics.get(n) {
                    return Ok(ptr_to_int(&format!("@{sym}"), ctx, out));
                }
                if let Some((ef, dllimport, abi)) = ctx.externs.get(n).cloned() {
                    declare_fs_extern(ef, dllimport, abi.as_deref(), ctx)?;
                    return Ok(ptr_to_int(&format!("@{}", ef.name), ctx, out));
                }
                if ctx.fns.contains_key(n) {
                    ctx.c_wrappers_needed.insert(n.clone());
                    return Ok(ptr_to_int(&format!("@{n}"), ctx, out));
                }
                if let Some(sty) = ctx.var_types.get(n) {
                    if is_aggregate_type(sty, ctx.cabi).is_some() {
                        let slot = ctx.slot(n, out);
                        let r = ctx.reg();
                        let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                        return Ok(r);
                    }
                }
                if !ctx.locals.contains_key(n) {
                    return Err(undefined(n));
                }
                let slot = ctx.slot(n, out);
                return Ok(ptr_to_int(&slot, ctx, out));
            }
            if let Some(acc) = cabi::resolve_addr(inner, ctx.cabi, &ctx.var_types)? {
                let p = gen_caccess_addr(&acc, ctx, out)?;
                return Ok(ptr_to_int(&p, ctx, out));
            }
            Err("freestanding: cannot take address '&' of non-lvalue".into())
        }
        Expr::Cast { expr, ty } => {
            let src_fp = ctx.float_kind(expr);
            let src_uns = ctx.is_unsigned_expr(expr);
            let v = gen_expr(expr, ctx, out)?;
            let r = match ty {
                Type::Named(tn) => match tn.as_str() {
                    "bool" => {
                        let c = ctx.reg();
                        let z = ctx.reg();
                        let _ = writeln!(out, "  {c} = icmp ne i64 {v}, 0");
                        let _ = writeln!(out, "  {z} = zext i1 {c} to i64");
                        z
                    }
                    "f32" => match src_fp {
                        Some(false) => v,
                        Some(true) => {
                            let d = i64_to_fp(&v, true, ctx, out);
                            let f = ctx.reg();
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            fp_to_i64(&f, false, ctx, out)
                        }
                        None => {
                            let f = ctx.reg();
                            let op = if src_uns { "uitofp" } else { "sitofp" };
                            let _ = writeln!(out, "  {f} = {op} i64 {v} to float");
                            fp_to_i64(&f, false, ctx, out)
                        }
                    },
                    "f64" | "float" => match src_fp {
                        Some(true) => v,
                        Some(false) => {
                            let f = i64_to_fp(&v, false, ctx, out);
                            let d = ctx.reg();
                            let _ = writeln!(out, "  {d} = fpext float {f} to double");
                            fp_to_i64(&d, true, ctx, out)
                        }
                        None => {
                            let d = ctx.reg();
                            let op = if src_uns { "uitofp" } else { "sitofp" };
                            let _ = writeln!(out, "  {d} = {op} i64 {v} to double");
                            fp_to_i64(&d, true, ctx, out)
                        }
                    },
                    "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
                    | "usize" | "isize" => {
                        let iv = if let Some(is_f64) = src_fp {
                            let fp = i64_to_fp(&v, is_f64, ctx, out);
                            let ft = if is_f64 { "double" } else { "float" };
                            // The number that is the nearest to one that does
                            // not fit, as `ng_whole` of `llvm_nogc` gives it.
                            let short = if is_f64 { "f64" } else { "f32" };
                            let mut whole = |op: &str, bits: u32| {
                                let name = format!("llvm.{op}.sat.i{bits}.{short}");
                                ctx.need(&name, &format!("i{bits} @{name}({ft})"));
                                let i = ctx.reg();
                                let _ = writeln!(out, "  {i} = call i{bits} @{name}({ft} {fp})");
                                i
                            };
                            match tn.as_str() {
                                "u64" | "usize" => {
                                    let (small, large) = (whole("fptosi", 64), whole("fptoui", 64));
                                    let (negative, i) = (ctx.reg(), ctx.reg());
                                    let _ = writeln!(out, "  {negative} = fcmp olt {ft} {fp}, 0.0");
                                    let _ = writeln!(out, "  {i} = select i1 {negative}, i64 {small}, i64 {large}");
                                    i
                                }
                                "i8" | "u8" | "i16" | "u16" | "i32" => {
                                    let (narrow, i) = (whole("fptosi", 32), ctx.reg());
                                    let _ = writeln!(out, "  {i} = sext i32 {narrow} to i64");
                                    i
                                }
                                _ => whole("fptosi", 64),
                            }
                        } else {
                            v
                        };
                        match tn.as_str() {
                            "i8" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i8");
                                let _ = writeln!(out, "  {x} = sext i8 {t} to i64");
                                x
                            }
                            "u8" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i8");
                                let _ = writeln!(out, "  {x} = zext i8 {t} to i64");
                                x
                            }
                            "i16" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i16");
                                let _ = writeln!(out, "  {x} = sext i16 {t} to i64");
                                x
                            }
                            "u16" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i16");
                                let _ = writeln!(out, "  {x} = zext i16 {t} to i64");
                                x
                            }
                            "i32" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i32");
                                let _ = writeln!(out, "  {x} = sext i32 {t} to i64");
                                x
                            }
                            "u32" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i32");
                                let _ = writeln!(out, "  {x} = zext i32 {t} to i64");
                                x
                            }
                            _ => iv,
                        }
                    }
                    _ => v,
                },
                _ => v,
            };
            Ok(r)
        }
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
            let n = cabi::eval_layout_intrinsic(e, ctx.cabi, &HashMap::new())?
                .ok_or_else(|| "freestanding: failed to evaluate layout intrinsic".to_string())?;
            Ok(n.to_string())
        }
        Expr::Slice { obj, lo, hi } => {
            let (base_ptr, tot_len, elem_ty) = if let Some((el, n)) = infer_fs_array_type(obj, ctx) {
                let addr_i = gen_expr(obj, ctx, out)?;
                (int_to_ptr(&addr_i, ctx, out), n.to_string(), el)
            } else if let Some(el) = infer_fs_slice_elem(obj, ctx) {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                let bp = ctx.reg();
                let lp = ctx.reg();
                let len = ctx.reg();
                let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                (bp, len, el)
            } else {
                return Err("freestanding: slice requires `[T; N]` array or `[]T` slice".into());
            };
            let lo_v = match lo {
                Some(e) => gen_expr(e, ctx, out)?,
                None => "0".to_string(),
            };
            let hi_v = match hi {
                Some(e) => gen_expr(e, ctx, out)?,
                None => tot_len,
            };
            let (_, elem_sz, _) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
            let off = if elem_sz == 1 {
                lo_v.clone()
            } else {
                let m = ctx.reg();
                let _ = writeln!(out, "  {m} = mul i64 {lo_v}, {elem_sz}");
                m
            };
            let sub_ptr = ctx.reg();
            let _ = writeln!(out, "  {sub_ptr} = getelementptr i8, ptr {base_ptr}, i64 {off}");
            let raw_len = ctx.reg();
            let neg_cmp = ctx.reg();
            let sub_len = ctx.reg();
            let _ = writeln!(out, "  {raw_len} = sub i64 {hi_v}, {lo_v}");
            let _ = writeln!(out, "  {neg_cmp} = icmp slt i64 {raw_len}, 0");
            let _ = writeln!(out, "  {sub_len} = select i1 {neg_cmp}, i64 0, i64 {raw_len}");
            let sl_box = ctx.reg();
            let f1 = ctx.reg();
            let _ = writeln!(out, "  {sl_box} = alloca {{ ptr, i64 }}, align 8");
            let _ = writeln!(out, "  store ptr {sub_ptr}, ptr {sl_box}, align 8");
            let _ = writeln!(out, "  {f1} = getelementptr {{ ptr, i64 }}, ptr {sl_box}, i32 0, i32 1");
            let _ = writeln!(out, "  store i64 {sub_len}, ptr {f1}, align 8");
            Ok(ptr_to_int(&sl_box, ctx, out))
        }
        Expr::Deref(_) => match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
            Some(acc) => gen_caccess_load(&acc, ctx, out),
            None => Err("freestanding: dereference '*' requires a typed pointer (*T)".into()),
        },
        Expr::Field { obj, name } => {
            if infer_fs_slice_elem(obj, ctx).is_some() && (name == "ptr" || name == "len") {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                if name == "ptr" {
                    let bp = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    return Ok(ptr_to_int(&bp, ctx, out));
                } else {
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    return Ok(len);
                }
            }
            match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_load(&acc, ctx, out),
                None => Err("freestanding: field/index read requires a typed C pointer (*T)".into()),
            }
        }
        Expr::Index { obj, index } => {
            if let Some(elem_ty) = infer_fs_slice_elem(obj, ctx) {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                let bp = ctx.reg();
                let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                let iv = gen_expr(index, ctx, out)?;
                let (el_llty, elem_sz, el_al) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
                if is_aggregate_type(&elem_ty, ctx.cabi).is_some() {
                    let off = ctx.reg();
                    let gp = ctx.reg();
                    let _ = writeln!(out, "  {off} = mul i64 {iv}, {elem_sz}");
                    let _ = writeln!(out, "  {gp} = getelementptr i8, ptr {bp}, i64 {off}");
                    return Ok(ptr_to_int(&gp, ctx, out));
                }
                let gp = ctx.reg();
                let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {bp}, i64 {iv}");
                if el_llty == "ptr" {
                    let pv = ctx.reg();
                    let _ = writeln!(out, "  {pv} = load ptr, ptr {gp}, align {el_al}");
                    return Ok(ptr_to_int(&pv, ctx, out));
                } else if el_llty == "float" {
                    let fv = ctx.reg();
                    let _ = writeln!(out, "  {fv} = load float, ptr {gp}, align {el_al}");
                    return Ok(fp_to_i64(&fv, false, ctx, out));
                } else if el_llty == "double" {
                    let dv = ctx.reg();
                    let _ = writeln!(out, "  {dv} = load double, ptr {gp}, align {el_al}");
                    return Ok(fp_to_i64(&dv, true, ctx, out));
                } else if el_llty == "i64" {
                    let lv = ctx.reg();
                    let _ = writeln!(out, "  {lv} = load i64, ptr {gp}, align {el_al}");
                    return Ok(lv);
                } else {
                    let lv = ctx.reg();
                    let z = ctx.reg();
                    let is_u = matches!(&elem_ty, Type::Named(n) if n.starts_with('u') || n == "bool");
                    let op = if is_u { "zext" } else { "sext" };
                    let _ = writeln!(out, "  {lv} = load {el_llty}, ptr {gp}, align {el_al}");
                    let _ = writeln!(out, "  {z} = {op} {el_llty} {lv} to i64");
                    return Ok(z);
                }
            }
            match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_load(&acc, ctx, out),
                None => Err("freestanding: field/index read requires a typed C pointer (*T)".into()),
            }
        }
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => {
            let fk = ctx.float_kind(expr);
            let v = gen_expr(expr, ctx, out)?;
            if let Some(is_f64) = fk {
                let fp = i64_to_fp(&v, is_f64, ctx, out);
                let fty = if is_f64 { "double" } else { "float" };
                let r = ctx.reg();
                let _ = writeln!(out, "  {r} = fneg {fty} {fp}");
                return Ok(fp_to_i64(&r, is_f64, ctx, out));
            }
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sub i64 0, {v}");
            Ok(r)
        }
        Expr::Unary {
            op: UnOp::BitNot,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = xor i64 {v}, -1");
            Ok(r)
        }
        Expr::Unary {
            op: UnOp::Not,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let c = ctx.reg();
            let _ = writeln!(out, "  {c} = icmp eq i64 {v}, 0");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i1 {c} to i64");
            Ok(r)
        }
        Expr::Binary { op: BinOp::And, lhs, rhs } => {
            let a = gen_expr(lhs, ctx, out)?;
            let c1 = ctx.reg();
            let _ = writeln!(out, "  {c1} = icmp ne i64 {a}, 0");
            let res_slot = ctx.reg();
            let _ = writeln!(out, "  {res_slot} = alloca i64");
            let rhs_l = ctx.lbl("and.rhs");
            let false_l = ctx.lbl("and.false");
            let end_l = ctx.lbl("and.end");
            let _ = writeln!(out, "  br i1 {c1}, label %{rhs_l}, label %{false_l}");
            let _ = writeln!(out, "{false_l}:");
            let _ = writeln!(out, "  store i64 0, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let b = gen_expr(rhs, ctx, out)?;
            let c2 = ctx.reg();
            let _ = writeln!(out, "  {c2} = icmp ne i64 {b}, 0");
            let z2 = ctx.reg();
            let _ = writeln!(out, "  {z2} = zext i1 {c2} to i64");
            let _ = writeln!(out, "  store i64 {z2}, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {res_slot}");
            Ok(r)
        }
        Expr::Binary { op: BinOp::Or, lhs, rhs } => {
            let a = gen_expr(lhs, ctx, out)?;
            let c1 = ctx.reg();
            let _ = writeln!(out, "  {c1} = icmp ne i64 {a}, 0");
            let res_slot = ctx.reg();
            let _ = writeln!(out, "  {res_slot} = alloca i64");
            let true_l = ctx.lbl("or.true");
            let rhs_l = ctx.lbl("or.rhs");
            let end_l = ctx.lbl("or.end");
            let _ = writeln!(out, "  br i1 {c1}, label %{true_l}, label %{rhs_l}");
            let _ = writeln!(out, "{true_l}:");
            let _ = writeln!(out, "  store i64 1, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let b = gen_expr(rhs, ctx, out)?;
            let c2 = ctx.reg();
            let _ = writeln!(out, "  {c2} = icmp ne i64 {b}, 0");
            let z2 = ctx.reg();
            let _ = writeln!(out, "  {z2} = zext i1 {c2} to i64");
            let _ = writeln!(out, "  store i64 {z2}, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {res_slot}");
            Ok(r)
        }
        Expr::Binary { op, lhs, rhs } => {
            let lf = ctx.float_kind(lhs);
            let rf = ctx.float_kind(rhs);
            if let Some(target_f64) = match (lf, rf) {
                (Some(false), Some(true)) if matches!(&**rhs, Expr::Float(_)) => Some(false),
                (Some(true), Some(false)) if matches!(&**lhs, Expr::Float(_)) => Some(false),
                (Some(a), Some(b)) => Some(a || b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            } {
                if matches!(
                    op,
                    BinOp::Add | BinOp::AddAssign
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                ) {
                    let eval_fp = |e: &Expr, fk: Option<bool>, ctx: &mut Ctx, out: &mut String| -> Result<String, String> {
                        if let Expr::Float(f) = e {
                            let r = ctx.reg();
                            if target_f64 {
                                let bits = f.to_bits() as i64;
                                let _ = writeln!(out, "  {r} = bitcast i64 {bits} to double");
                            } else {
                                let bits = (*f as f32).to_bits() as i32;
                                let _ = writeln!(out, "  {r} = bitcast i32 {bits} to float");
                            }
                            return Ok(r);
                        }
                        let rv = gen_expr(e, ctx, out)?;
                        match fk {
                            Some(src_f64) => {
                                let fp = i64_to_fp(&rv, src_f64, ctx, out);
                                if src_f64 == target_f64 {
                                    Ok(fp)
                                } else if target_f64 {
                                    let d = ctx.reg();
                                    let _ = writeln!(out, "  {d} = fpext float {fp} to double");
                                    Ok(d)
                                } else {
                                    let f = ctx.reg();
                                    let _ = writeln!(out, "  {f} = fptrunc double {fp} to float");
                                    Ok(f)
                                }
                            }
                            None => {
                                let fty = if target_f64 { "double" } else { "float" };
                                let op_c = if ctx.is_unsigned_expr(e) { "uitofp" } else { "sitofp" };
                                let f = ctx.reg();
                                let _ = writeln!(out, "  {f} = {op_c} i64 {rv} to {fty}");
                                Ok(f)
                            }
                        }
                    };
                    let fa = eval_fp(lhs, lf, ctx, out)?;
                    let fb = eval_fp(rhs, rf, ctx, out)?;
                    let fty = if target_f64 { "double" } else { "float" };
                    let r = ctx.reg();
                    return match op {
                        BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                            let opn = match op {
                                BinOp::Add | BinOp::AddAssign => "fadd",
                                BinOp::Sub => "fsub",
                                BinOp::Mul => "fmul",
                                _ => "fdiv",
                            };
                            let _ = writeln!(out, "  {r} = {opn} {fty} {fa}, {fb}");
                            Ok(fp_to_i64(&r, target_f64, ctx, out))
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            let cc = match op {
                                BinOp::Eq => "oeq",
                                BinOp::Ne => "une",
                                BinOp::Lt => "olt",
                                BinOp::Le => "ole",
                                BinOp::Gt => "ogt",
                                _ => "oge",
                            };
                            let _ = writeln!(out, "  {r} = fcmp {cc} {fty} {fa}, {fb}");
                            let z = ctx.reg();
                            let _ = writeln!(out, "  {z} = zext i1 {r} to i64");
                            Ok(z)
                        }
                        _ => unreachable!(),
                    };
                }
            }
            // A shift keeps the sign of what is shifted, whatever the count is.
            let shift = matches!(op, BinOp::Shl | BinOp::Shr);
            let unsigned = ctx.is_unsigned_expr(lhs) || (!shift && ctx.is_unsigned_expr(rhs));
            let a = gen_expr(lhs, ctx, out)?;
            let b = gen_expr(rhs, ctx, out)?;
            let r = ctx.reg();
            match op {
                BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul => {
                    let opn = match op {
                        BinOp::Add | BinOp::AddAssign => "add",
                        BinOp::Sub => "sub",
                        _ => "mul",
                    };
                    let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                    Ok(r)
                }
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                    let opn = match op {
                        BinOp::BitAnd => "and",
                        BinOp::BitOr => "or",
                        _ => "xor",
                    };
                    let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                    Ok(r)
                }
                BinOp::Shl | BinOp::Shr => {
                    let is_shr = matches!(op, BinOp::Shr);
                    let opn = if is_shr {
                        if unsigned { "lshr" } else { "ashr" }
                    } else {
                        "shl"
                    };
                    let in_range = ctx.reg();
                    let _ = writeln!(out, "  {in_range} = icmp ult i64 {b}, 64");
                    let safe_b = ctx.reg();
                    let _ = writeln!(out, "  {safe_b} = select i1 {in_range}, i64 {b}, i64 0");
                    let shifted = ctx.reg();
                    let _ = writeln!(out, "  {shifted} = {opn} i64 {a}, {safe_b}");
                    let fallback = if is_shr && !unsigned {
                        let sgn = ctx.reg();
                        let _ = writeln!(out, "  {sgn} = ashr i64 {a}, 63");
                        sgn
                    } else {
                        "0".to_string()
                    };
                    let _ = writeln!(out, "  {r} = select i1 {in_range}, i64 {shifted}, i64 {fallback}");
                    Ok(r)
                }
                BinOp::Div | BinOp::Mod => Ok(gen_division(matches!(op, BinOp::Div), unsigned, &a, &b, ctx, out)),
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let cc = match (op, unsigned) {
                        (BinOp::Eq, _) => "eq",
                        (BinOp::Ne, _) => "ne",
                        (BinOp::Lt, true) => "ult",
                        (BinOp::Le, true) => "ule",
                        (BinOp::Gt, true) => "ugt",
                        (BinOp::Ge, true) => "uge",
                        (BinOp::Lt, false) => "slt",
                        (BinOp::Le, false) => "sle",
                        (BinOp::Gt, false) => "sgt",
                        (BinOp::Ge, false) => "sge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(out, "  {r} = icmp {cc} i64 {a}, {b}");
                    let z = ctx.reg();
                    let _ = writeln!(out, "  {z} = zext i1 {r} to i64");
                    Ok(z)
                }
                _ => Err(format!(
                    "freestanding subset: operator {:?} is not supported",
                    op
                )),
            }
        }
        Expr::Method { obj, name, args } => {
            if let Expr::Ident(m) = &**obj {
                if matches!(m.as_str(), "mem" | "io" | "cpu" | "atomic" | "bits") {
                    return gen_intrinsic(m, name, args, ctx, out);
                }
            }
            let receiver = match &**obj {
                Expr::Ident(vn) => Some(vn.as_str()),
                Expr::SelfExpr => Some("self"),
                _ => None,
            };
            if let Some(vn) = receiver {
                let sname_opt = match ctx.var_types.get(vn) {
                    Some(Type::Named(s)) if ctx.cabi.get(s).is_some() => Some(s.clone()),
                    Some(Type::Ptr(inner)) => match &**inner {
                        Type::Named(s) if ctx.cabi.get(s).is_some() => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(sname) = sname_opt {
                    if let Some(m) = ctx.methods.get(&(sname.clone(), name.clone())).copied() {
                        if args.len() + 1 != m.params.len() {
                            return Err(format!(
                                "freestanding: {sname}.{name} expects {} arg(s), got {}",
                                m.params.len().saturating_sub(1),
                                args.len()
                            ));
                        }
                        let mut call_args: Vec<String> = fs_result_arg(&m.ret, ctx, out).into_iter().collect();
                        call_args.push(format!("i64 {}", gen_expr(obj, ctx, out)?));
                        for a in args {
                            call_args.push(format!("i64 {}", gen_expr(a, ctx, out)?));
                        }
                        let r = ctx.reg();
                        let _ = writeln!(
                            out,
                            "  {r} = call i64 @{}({})",
                            msym(&sname, name),
                            call_args.join(", ")
                        );
                        return Ok(r);
                    }
                }
            }
            Err("freestanding subset: only `mem.*`, `io.*`, `cpu.*`, `atomic.*`, and `repr(C)` struct methods are supported".into())
        }
        Expr::InlineAsm {
            template,
            constraints,
            inputs,
            has_output,
        } => {
            let mut arg_strs = Vec::with_capacity(inputs.len());
            for inp in inputs {
                let iv = gen_expr(inp, ctx, out)?;
                arg_strs.push(format!("i64 {iv}"));
            }
            if *has_output {
                let r = ctx.reg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 asm sideeffect \"{template}\", \"{constraints}\"({})",
                    arg_strs.join(", ")
                );
                Ok(r)
            } else {
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{template}\", \"{constraints}\"({})",
                    arg_strs.join(", ")
                );
                Ok("0".into())
            }
        }
        Expr::Call { .. } | Expr::NamedCall { .. } if constructed(e, ctx).is_some() => {
            let name = constructed(e, ctx).unwrap_or_default().to_string();
            let address = gen_aggregate(&CType::Struct(name), e, ctx, out)?;
            Ok(ptr_to_int(&address, ctx, out))
        }
        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return Err("freestanding subset: calls require a named function or function-pointer variable".into());
            };
            if name == "slice" && args.len() == 2 {
                let ptr_i = gen_expr(&args[0], ctx, out)?;
                let len_v = gen_expr(&args[1], ctx, out)?;
                let p = int_to_ptr(&ptr_i, ctx, out);
                let sl_box = ctx.reg();
                let f1 = ctx.reg();
                let _ = writeln!(out, "  {sl_box} = alloca {{ ptr, i64 }}, align 8");
                let _ = writeln!(out, "  store ptr {p}, ptr {sl_box}, align 8");
                let _ = writeln!(out, "  {f1} = getelementptr {{ ptr, i64 }}, ptr {sl_box}, i32 0, i32 1");
                let _ = writeln!(out, "  store i64 {len_v}, ptr {f1}, align 8");
                return Ok(ptr_to_int(&sl_box, ctx, out));
            }
            if name == "len" && args.len() == 1 {
                if let Some((_, n)) = infer_fs_array_type(&args[0], ctx) {
                    return Ok(n.to_string());
                }
                if infer_fs_slice_elem(&args[0], ctx).is_some() {
                    let sl_i = gen_expr(&args[0], ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    return Ok(len);
                }
            }
            if let Some(f) = ctx.fns.get(name).copied() {
                if f.params.len() != args.len() {
                    return Err(format!(
                        "freestanding subset: '{name}' expects {} argument(s), got {}",
                        f.params.len(),
                        args.len()
                    ));
                }
                let mut vals: Vec<String> = fs_result_arg(&f.ret, ctx, out).into_iter().collect();
                for (a, p) in args.iter().zip(&f.params) {
                    vals.push(format!("i64 {}", gen_expr_as(a, &p.ty, ctx, out)?));
                }
                let r = ctx.reg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @fs_{}({})",
                    name,
                    vals.join(", ")
                );
                return Ok(r);
            }
            if let Some((ef, dllimport, abi)) = ctx.externs.get(name).cloned() {
                if ef.params.len() != args.len() {
                    return Err(format!(
                        "freestanding subset: extern '{name}' expects {} argument(s), got {}",
                        ef.params.len(),
                        args.len()
                    ));
                }
                let params: Vec<&Type> = ef.params.iter().map(|p| &p.ty).collect();
                let abi = abi.as_deref();
                let sig = declare_fs_extern(ef, dllimport, abi, ctx)?;
                return fs_c_call(&format!("@{}", ef.name), (&params, &ef.ret, abi), &sig, args, ctx, out);
            }
            if let Some(Type::FnPtr { params, ret, abi }) = ctx.var_types.get(name).cloned() {
                if params.len() != args.len() {
                    return Err(format!(
                        "freestanding: fn pointer '{name}' expects {} arg(s), got {}",
                        params.len(),
                        args.len()
                    ));
                }
                let fn_i = gen_expr(callee, ctx, out)?;
                let fn_p = int_to_ptr(&fn_i, ctx, out);
                let params: Vec<&Type> = params.iter().collect();
                let abi = abi.as_deref();
                let sig =
                    fs_signature(&format!("fn pointer '{name}'"), &params, &ret, abi, ctx.target, ctx.cabi)?;
                return fs_c_call(&fn_p, (&params, &ret, abi), &sig, args, ctx, out);
            }
            Err(format!(
                "freestanding subset: call to unknown function '{name}' (runtime builtins are unavailable)"
            ))
        }
        Expr::IfElse { .. } => gen_if_else(e, ctx, out),
        _ => Err(
            "freestanding subset: only integer/bool/pointer expressions, repr(C) accesses, intrinsics, calls, and `if`/`while`/`for` are supported"
                .into(),
        ),
    }
}

/// `a / b` or `a % b`. LLVM leaves a zero divisor, and the smallest number
/// divided by -1, undefined and may remove the code around them. Here the first
/// stops with the CPU's divide error (a trap on other CPUs), and the second
/// wraps, as in a hosted program.
fn gen_division(quotient: bool, unsigned: bool, a: &str, b: &str, ctx: &mut Ctx, out: &mut String) -> String {
    let name = match (quotient, unsigned) {
        (true, true) => "udiv",
        (true, false) => "sdiv",
        (false, true) => "urem",
        (false, false) => "srem",
    };
    let known = b.parse::<i64>().ok();
    if !known.is_some_and(|n| n != 0) {
        let zero = ctx.reg();
        let (stop, go) = (ctx.lbl("div.zero"), ctx.lbl("div.go"));
        let _ = writeln!(out, "  {zero} = icmp eq i64 {b}, 0");
        let _ = writeln!(out, "  br i1 {zero}, label %{stop}, label %{go}");
        let _ = writeln!(out, "{stop}:");
        if ctx.target.starts_with("x86_64") || ctx.target.starts_with("i686") {
            out.push_str("  call void asm sideeffect \"int $$0\", \"~{memory}\"()\n");
        }
        ctx.need("llvm.trap", "void @llvm.trap()");
        out.push_str("  call void @llvm.trap()\n  unreachable\n");
        let _ = writeln!(out, "{go}:");
    }
    let r = ctx.reg();
    if unsigned || known.is_some_and(|n| n != -1) {
        let _ = writeln!(out, "  {r} = {name} i64 {a}, {b}");
        return r;
    }
    let (minus, by, q) = (ctx.reg(), ctx.reg(), ctx.reg());
    let _ = writeln!(out, "  {minus} = icmp eq i64 {b}, -1");
    let _ = writeln!(out, "  {by} = select i1 {minus}, i64 1, i64 {b}");
    let _ = writeln!(out, "  {q} = {name} i64 {a}, {by}");
    if quotient {
        let negated = ctx.reg();
        let _ = writeln!(out, "  {negated} = sub i64 0, {q}");
        let _ = writeln!(out, "  {r} = select i1 {minus}, i64 {negated}, i64 {q}");
        return r;
    }
    q
}
