//! Expressions, comprehensions, structs and closures.

use super::*;

impl LlvmGen {
    // ---- expressions: every result is an i64 ssa value ----
    pub(super) fn gen_expr(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Int(n) => {
                if (-(1i64 << 47)..(1i64 << 47)).contains(n) {
                    let bits = ((*n as u64) & 0x0000_FFFF_FFFF_FFFF) | 0x7FF9_0000_0000_0000;
                    Ok(bits.to_string())
                } else {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                    Ok(r)
                }
            }
            Expr::Float(f) => {
                if f.is_nan() {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_from_double(double {})",
                        fmt_double(*f)
                    );
                    Ok(r)
                } else {
                    Ok(f.to_bits().to_string())
                }
            }
            Expr::Bool(b) => Ok(if *b {
                "9221683186994511873".into()
            } else {
                "9221683186994511872".into()
            }),
            Expr::Nil => Ok("9221964661971222528".into()),
            Expr::Str(s) => Ok(self.emit_str_lit(&s.text(), out)),
            Expr::FStr(parts) => self.gen_fstring(parts, ctx, out),
            Expr::Ident(n) => {
                if let Some(slot) = ctx.locals.get(n) {
                    let slot = slot.clone();
                    if ctx.raw_fslots.contains(n) {
                        let rv = self.vreg();
                        let _ = writeln!(out, "  {rv} = load double, ptr {slot}");
                        return Ok(self.box_float(&rv, out));
                    }
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                    // raw-int slot holds a plain i64; a boxed-context read must
                    // re-box it into a NaN-boxed LumenVal.
                    if ctx.raw_slots.contains(n) {
                        Ok(self.box_int(&r, out))
                    } else {
                        Ok(r)
                    }
                } else if let Some(sym) = self.value_static_sym(n) {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load i64, ptr @{sym}, align 8");
                    Ok(r)
                } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    use crate::llvm_nogc::NativeTy;
                    let align = nty.align(&self.cabi);
                    match nty {
                        NativeTy::Struct(_) | NativeTy::Array(_, _) => {
                            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                            let pi = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {pi} = ptrtoint ptr @{sym} to i64");
                            let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {pi})");
                            Ok(b)
                        }
                        NativeTy::Ptr(_) | NativeTy::FnPtr => {
                            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                            let pv = self.vreg();
                            let pi = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {pv} = load ptr, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {pi} = ptrtoint ptr {pv} to i64");
                            let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {pi})");
                            Ok(b)
                        }
                        NativeTy::F16 | NativeTy::Bf16 => {
                            let ht = nty.llty();
                            let hv = self.vreg();
                            let d = self.vreg();
                            let _ = writeln!(out, "  {hv} = load {ht}, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {d} = fpext {ht} {hv} to double");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::F32 => {
                            self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                            let fv = self.vreg();
                            let d = self.vreg();
                            let _ = writeln!(out, "  {fv} = load float, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {d} = fpext float {fv} to double");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::F64 => {
                            let d = self.vreg();
                            let _ = writeln!(out, "  {d} = load double, ptr @{sym}, align {align}");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::Bool => {
                            let bv = self.vreg();
                            let _ = writeln!(out, "  {bv} = load i1, ptr @{sym}, align {align}");
                            Ok(self.box_bool(&bv, out))
                        }
                        _ => {
                            let lv = self.vreg();
                            let _ = writeln!(
                                out,
                                "  {lv} = load {}, ptr @{sym}, align {align}",
                                nty.llty()
                            );
                            let w = nty.bit_width();
                            let i64v = if w > 0 && w < 64 {
                                let ext = if nty.is_unsigned() { "zext" } else { "sext" };
                                let ev = self.vreg();
                                let _ = writeln!(
                                    out,
                                    "  {ev} = {ext} {} {lv} to i64",
                                    nty.llty()
                                );
                                ev
                            } else {
                                lv
                            };
                            Ok(self.box_int(&i64v, out))
                        }
                    }
                } else if self.fns.contains_key(n) {
                    // bare function reference -> closure with 0 captures
                    self.gen_closure(n, &[], ctx, out)
                } else {
                    Err(format!(
                        "undefined variable '{n}'{} (line {})",
                        crate::other_languages::undefined_help(n, "is it spelled correctly and in scope?"),
                        ctx.dbg_line
                    ))
                }
            }
            Expr::SelfExpr => {
                let slot = ctx.self_slot.clone().ok_or("self outside method")?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnOp::BitNot)
                    && !ctx.has_try
                    && !unbox_off()
                    && self.known_int(expr, ctx)
                {
                    let a = self.eval_int(expr, ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = xor i64 {a}, -1");
                    return Ok(self.box_int(&r, out));
                }
                let v = self.gen_expr(expr, ctx, out)?;
                match op {
                    UnOp::Neg => {
                        self.need("lumen_neg", "i64 @lumen_neg(i64)");
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call i64 @lumen_neg(i64 {v})");
                        Ok(r)
                    }
                    UnOp::BitNot => {
                        self.need("lumen_bitnot", "i64 @lumen_bitnot(i64)");
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call i64 @lumen_bitnot(i64 {v})");
                        Ok(r)
                    }
                    UnOp::Not => {
                        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                        let z = self.vreg();
                        let _ = writeln!(out, "  {z} = icmp eq i32 {t}, 0");
                        Ok(self.box_bool(&z, out))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.gen_binary(*op, lhs, rhs, ctx, out),
            Expr::IfElse { cond, then, els } => {
                // value-producing ternary via a slot + branches
                let slot = self.vreg();
                let _ = writeln!(out, "  {slot} = alloca i64");
                let c = self.gen_truthy(cond, ctx, out)?;
                let tl = self.label("tern_t");
                let fl = self.label("tern_f");
                let end = self.label("tern_e");
                let _ = writeln!(out, "  br i1 {c}, label %{tl}, label %{fl}");
                let _ = writeln!(out, "{tl}:");
                let tv = self.gen_expr(then, ctx, out)?;
                let _ = writeln!(out, "  store i64 {tv}, ptr {slot}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{fl}:");
                let fv = self.gen_expr(els, ctx, out)?;
                let _ = writeln!(out, "  store i64 {fv}, ptr {slot}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::List(xs) => {
                // arena-allocate when this is the initializer of a non-escaping
                // local. Clear arena_now first so element sub-expressions (which
                // may themselves allocate) stay on the heap.
                let arena = ctx.arena_now;
                ctx.arena_now = false;
                let ctor = if arena {
                    "lumen_list_new_arena"
                } else {
                    "lumen_list_new"
                };
                self.need(ctor, &format!("i64 @{ctor}(i64)"));
                self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
                let lst = self.vreg();
                let _ = writeln!(out, "  {lst} = call i64 @{ctor}(i64 {})", xs.len());
                let lslot = self.vreg();
                let _ = writeln!(out, "  {lslot} = alloca i64");
                let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
                for x in xs {
                    let v = self.gen_expr(x, ctx, out)?;
                    let l = self.vreg();
                    let _ = writeln!(out, "  {l} = load i64, ptr {lslot}");
                    let _ = writeln!(out, "  call void @lumen_list_push(i64 {l}, i64 {v})");
                }
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {lslot}");
                Ok(r)
            }
            Expr::Map(kvs) => {
                let arena = ctx.arena_now;
                ctx.arena_now = false;
                let ctor = if arena {
                    "lumen_map_new_arena"
                } else {
                    "lumen_map_new"
                };
                self.need(ctor, &format!("i64 @{ctor}()"));
                self.need("lumen_map_set", "void @lumen_map_set(i64, i64, i64)");
                let m = self.vreg();
                let _ = writeln!(out, "  {m} = call i64 @{ctor}()");
                let mslot = self.vreg();
                let _ = writeln!(out, "  {mslot} = alloca i64");
                let _ = writeln!(out, "  store i64 {m}, ptr {mslot}");
                for (k, val) in kvs {
                    let kv = self.gen_expr(k, ctx, out)?;
                    let vv = self.gen_expr(val, ctx, out)?;
                    let mm = self.vreg();
                    let _ = writeln!(out, "  {mm} = load i64, ptr {mslot}");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_map_set(i64 {mm}, i64 {kv}, i64 {vv})"
                    );
                }
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {mslot}");
                Ok(r)
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if self.infer_recv_kind(obj, ctx) == Some(RecvKind::Map) {
                    self.need(
                        "lumen_map_index_get",
                        "i64 @lumen_map_index_get(i64, i64)",
                    );
                    let o = self.gen_expr(obj, ctx, out)?;
                    let k = self.gen_expr(index, ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_map_index_get(i64 {o}, i64 {k})"
                    );
                    return Ok(r);
                }
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let o = self.gen_expr(obj, ctx, out)?;
                let k = self.gen_expr(index, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_index_get(i64 {o}, i64 {k})");
                Ok(r)
            }
            Expr::Slice { obj, lo, hi } => {
                self.need("lumen_slice", "i64 @lumen_slice(i64, i64, i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let o = self.gen_expr(obj, ctx, out)?;
                let lov = match lo {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let hiv = match hi {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @lumen_slice(i64 {o}, i64 {lov}, i64 {hiv})"
                );
                Ok(r)
            }
            Expr::Range { lo, hi } => {
                // range as a value -> build a list [lo, lo+1, .., hi-1]
                self.gen_rangelist(lo, hi, ctx, out)
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if let Some(msg) = crate::cabi::field_on_extern_struct_call(e, &self.struct_sources, &self.cabi) {
                    return Err(format!("{msg} (line {})", ctx.dbg_line));
                }
                let o = self.gen_expr(obj, ctx, out)?;
                let nm = self.add_str(name);
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = {nm}");
                let r = self.vreg();
                let hint = self.field_hint(name);
                if hint >= 0 {
                    self.need("lumen_struct_get_at", "i64 @lumen_struct_get_at(i64, ptr, i64)");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_struct_get_at(i64 {o}, ptr {p}, i64 {hint})");
                } else {
                    self.need("lumen_struct_get", "i64 @lumen_struct_get(i64, ptr)");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_struct_get(i64 {o}, ptr {p})");
                }
                Ok(r)
            }
            Expr::Deref(_) => match crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                Some(acc) => self.gen_caccess_load(&acc, ctx, out),
                None => Err("dereference '*' requires a typed pointer (*T)".into()),
            },
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "internal: failed to evaluate layout intrinsic".to_string())?;
                if (-(1i64 << 47)..(1i64 << 47)).contains(&n) {
                    let bits = ((n as u64) & 0x0000_FFFF_FFFF_FFFF) | 0x7FF9_0000_0000_0000;
                    Ok(bits.to_string())
                } else {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                    Ok(r)
                }
            }
            Expr::ByteStr(bytes) => {
                let g = self.add_bytes_global(bytes);
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {g} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                Ok(r)
            }
            Expr::Utf16Str(units) => {
                let g = self.add_utf16_global(units);
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {g} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                Ok(r)
            }
            Expr::Zeroed => Ok("9221401712017801216".into()),
            Expr::AddrOf(inner) => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                if let Expr::Ident(n) = &**inner {
                    if let Some((sym, _, _)) = self.statics.get(n).cloned() {
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{sym} to i64");
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                    if let Some(f) = self.fns.get(n) {
                        let fsym = if Self::fn_is_nogc(f) {
                            Self::nogc_sym(n)
                        } else {
                            Self::sym(n)
                        };
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{fsym} to i64");
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                    if let Some(ef) = self.externs.get(n).cloned() {
                        self.declare_nogc_extern(&ef)?;
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{} to i64", ef.name);
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                }
                if let Some(acc) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types)? {
                    let a = self.gen_caccess_addr(&acc, ctx, out)?;
                    let pi = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {pi} = ptrtoint ptr {a} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                    return Ok(r);
                }
                Err("address-of '&' in managed functions requires a static, function, or repr(C) field".into())
            }
            Expr::Cast { expr, ty } => {
                let v = self.gen_expr(expr, ctx, out)?;
                match ty {
                    Type::Named(tn) if tn == "f64" => {
                        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                        let d = self.vreg();
                        let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                        Ok(self.box_float(&d, out))
                    }
                    Type::Named(tn) if tn == "f32" => {
                        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                        let d = self.vreg();
                        let f = self.vreg();
                        let d2 = self.vreg();
                        let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                        let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                        let _ = writeln!(out, "  {d2} = fpext float {f} to double");
                        Ok(self.box_float(&d2, out))
                    }
                    Type::Named(tn) if tn == "bool" => {
                        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                        let t = self.vreg();
                        let c = self.vreg();
                        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                        let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                        Ok(self.box_bool(&c, out))
                    }
                    Type::Ptr(_) | Type::FnPtr { .. } => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {v})");
                        Ok(self.box_int(&raw, out))
                    }
                    Type::Named(tn) => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {v})");
                        let out_i = match tn.as_str() {
                            "i8" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i8");
                                let _ = writeln!(out, "  {x} = sext i8 {t} to i64");
                                x
                            }
                            "u8" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i8");
                                let _ = writeln!(out, "  {x} = zext i8 {t} to i64");
                                x
                            }
                            "i16" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i16");
                                let _ = writeln!(out, "  {x} = sext i16 {t} to i64");
                                x
                            }
                            "u16" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i16");
                                let _ = writeln!(out, "  {x} = zext i16 {t} to i64");
                                x
                            }
                            "i32" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i32");
                                let _ = writeln!(out, "  {x} = sext i32 {t} to i64");
                                x
                            }
                            "u32" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i32");
                                let _ = writeln!(out, "  {x} = zext i32 {t} to i64");
                                x
                            }
                            _ => raw,
                        };
                        Ok(self.box_int(&out_i, out))
                    }
                    _ => Ok(v),
                }
            }
            Expr::InlineAsm { .. } => {
                Err("inline asm(...) requires `@nogc` or `--kind freestanding`".into())
            }
            Expr::Call { callee, args } => self.gen_call(callee, args, ctx, out),
            Expr::Method { obj, name, args } => self.gen_method(obj, name, args, ctx, out),
            Expr::Closure { fn_name, captures } => self.gen_closure(fn_name, captures, ctx, out),
            Expr::Lambda { .. } => Err("internal: lambda should be lifted before codegen".into()),
            Expr::Await(_) => Err("internal: await should be lowered before codegen".into()),
            Expr::NamedCall { callee, args } => self.gen_ncall(callee, args, ctx, out),
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => self.gen_listcomp(elem, var, iter, cond, ctx, out),
            Expr::TypeApp { .. } => {
                Err("internal: unmonomorphized type application reached LLVM codegen".into())
            }
        }
    }

    // List comprehension: lower to an accumulator list + a for loop that pushes
    // each (optionally filtered) element. Mirrors codegen.rs:1627 exactly so the
    // result is byte-identical.
    pub(super) fn gen_listcomp(
        &mut self,
        elem: &Expr,
        var: &str,
        iter: &Expr,
        cond: &Option<Box<Expr>>,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // arena-allocate the accumulator when this comp initializes a non-escaping
        // local. Clear arena_now before the body so element allocations stay heap.
        let arena = ctx.arena_now;
        ctx.arena_now = false;
        let ctor = if arena {
            "lumen_list_new_arena"
        } else {
            "lumen_list_new"
        };
        self.need(ctor, &format!("i64 @{ctor}(i64)"));
        let acc = format!("__lc_acc_{}", {
            self.tmp += 1;
            self.tmp
        });
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @{ctor}(i64 0)");
        let accslot = format!("%l.{}", sanitize(&acc));
        let _ = writeln!(out, "  {accslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {accslot}");
        ctx.locals.insert(acc.clone(), accslot.clone());

        let push = Stmt::ExprStmt(Expr::Method {
            obj: Box::new(Expr::Ident(acc.clone())),
            name: "push".to_string(),
            args: vec![elem.clone()],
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
            var: var.to_string(),
            iter: iter.clone(),
            body,
        };
        let mut t = false;
        self.gen_stmt(&for_stmt, ctx, out, &mut t)?;
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {accslot}");
        Ok(r)
    }

    pub(super) fn gen_truthy(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        // fast path: a proven int/float comparison feeding a branch -> emit the
        // icmp/fcmp i1 directly, skipping the lumen_bool box + lumen_truthy unbox
        // round-trip. Big win for if/while conditions (e.g. fib's `n < 2`).
        if !ctx.has_try && !unbox_off() {
            if let Expr::Binary { op, lhs, rhs } = e {
                if is_cmp(*op) {
                    if self.known_int(lhs, ctx) && self.known_int(rhs, ctx) {
                        let a = self.eval_int(lhs, ctx, out)?;
                        let b = self.eval_int(rhs, ctx, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = icmp {} i64 {a}, {b}", icmp_cc(*op));
                        return Ok(r);
                    }
                    if self.known_float(lhs, ctx) && self.known_float(rhs, ctx) {
                        let a = self.eval_float(lhs, ctx, out)?;
                        let b = self.eval_float(rhs, ctx, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = fcmp {} double {a}, {b}", fcmp_cc(*op));
                        return Ok(r);
                    }
                }
            }
        }
        let v = self.gen_expr(e, ctx, out)?;
        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
        let t = self.vreg();
        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
        let b = self.vreg();
        let _ = writeln!(out, "  {b} = icmp ne i32 {t}, 0");
        Ok(b)
    }

    pub(super) fn gen_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if op == BinOp::Coalesce {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i64");
            let l = self.gen_expr(lhs, ctx, out)?;
            let is_nil = self.vreg();
            let _ = writeln!(out, "  {is_nil} = icmp eq i64 {l}, 9221964661971222528");
            let keepl = self.label("coal_keep");
            let rhsl = self.label("coal_rhs");
            let end = self.label("coal_end");
            let _ = writeln!(out, "  br i1 {is_nil}, label %{rhsl}, label %{keepl}");
            let _ = writeln!(out, "{keepl}:");
            let _ = writeln!(out, "  store i64 {l}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{rhsl}:");
            let r = self.gen_expr(rhs, ctx, out)?;
            let _ = writeln!(out, "  store i64 {r}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{end}:");
            let outv = self.vreg();
            let _ = writeln!(out, "  {outv} = load i64, ptr {slot}");
            return Ok(outv);
        }
        // Short-circuit and/or returns a boxed boolean, matching interpreter
        // strict-truthiness semantics rather than returning either operand.
        if op == BinOp::And || op == BinOp::Or {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i64");
            let l = self.gen_expr(lhs, ctx, out)?;
            self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
            let t = self.vreg();
            let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {l})");
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
            let rhsl = self.label("sc_rhs");
            let shortl = self.label("sc_short");
            let end = self.label("sc_end");
            if op == BinOp::And {
                // if l truthy -> eval rhs; else return false
                let _ = writeln!(out, "  br i1 {c}, label %{rhsl}, label %{shortl}");
            } else {
                // or: if l truthy -> return true; else eval rhs
                let _ = writeln!(out, "  br i1 {c}, label %{shortl}, label %{rhsl}");
            }
            let _ = writeln!(out, "{rhsl}:");
            let rv = self.gen_expr(rhs, ctx, out)?;
            let rt = self.vreg();
            let _ = writeln!(out, "  {rt} = call i32 @lumen_truthy(i64 {rv})");
            let rc = self.vreg();
            let _ = writeln!(out, "  {rc} = icmp ne i32 {rt}, 0");
            let rb = self.box_bool(&rc, out);
            let _ = writeln!(out, "  store i64 {rb}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{shortl}:");
            let short: u64 = if op == BinOp::And {
                9221683186994511872
            } else {
                9221683186994511873
            };
            let _ = writeln!(out, "  store i64 {short}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{end}:");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            return Ok(r);
        }

        // unboxed int fast path: both sides proven int -> inline i64 math, no
        // runtime call. Box the result (compares -> bool). Mirrors the asm
        // backend; wrap48 keeps overflow identical. Skipped in try-functions:
        // the custom setjmp/longjmp can clobber raw SSA temps that live across
        // it, so there we stay fully boxed (runtime calls are opaque, safe).
        if !ctx.has_try && !unbox_off() && self.known_int(lhs, ctx) && self.known_int(rhs, ctx) {
            if let Some(res) = self.int_binop(op, lhs, rhs, ctx, out)? {
                return Ok(res);
            }
        }
        // unboxed float fast path: both sides proven float -> inline f64 math
        // (no fast-math flags, so IEEE-identical to the runtime). Box = bitcast.
        if !ctx.has_try && !unbox_off() && self.known_float(lhs, ctx) && self.known_float(rhs, ctx)
        {
            if let Some(res) = self.float_binop(op, lhs, rhs, ctx, out)? {
                return Ok(res);
            }
        }

        let l = self.gen_expr(lhs, ctx, out)?;
        let r = self.gen_expr(rhs, ctx, out)?;
        let f = runtime_op(op);
        self.need_call(f, 2);
        let res = self.vreg();
        let _ = writeln!(out, "  {res} = call i64 @{f}(i64 {l}, i64 {r})");
        Ok(res)
    }

    pub(super) fn gen_fstring(
        &mut self,
        parts: &[FStrPart],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_str_new", "i64 @lumen_str_new(ptr)");
        self.need("lumen_str_concat_n", "i64 @lumen_str_concat_n(ptr, i64)");
        self.need("lumen_to_str", "i64 @lumen_to_str(i64)");
        if parts.is_empty() {
            let empty = self.add_str("");
            let ep = self.vreg();
            let _ = writeln!(out, "  {ep} = {empty}");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_str_new_len(ptr {ep}, i64 0)");
            return Ok(r);
        }
        // Each piece lives in a stack slot until the runtime call, so the
        // conservative GC can see it while later pieces allocate. One runtime
        // call allocates exactly one result string (LB-15); the old chain of
        // binary concats copied the whole prefix on every part (O(n^2)).
        let arr = self.vreg();
        let _ = writeln!(out, "  {arr} = alloca i64, i64 {}", parts.len());
        for (i, p) in parts.iter().enumerate() {
            let piece = match p {
                FStrPart::Lit(l) => self.emit_str_lit(l, out),
                FStrPart::Expr(e) => {
                    let v = self.gen_expr(e, ctx, out)?;
                    let s = self.vreg();
                    let _ = writeln!(out, "  {s} = call i64 @lumen_to_str(i64 {v})");
                    s
                }
            };
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = getelementptr i64, ptr {arr}, i64 {i}"
            );
            let _ = writeln!(out, "  store i64 {piece}, ptr {slot}");
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_str_concat_n(ptr {arr}, i64 {})",
            parts.len()
        );
        Ok(r)
    }

    pub(super) fn gen_rangelist(
        &mut self,
        lo: &Expr,
        hi: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        self.need("lumen_range_check", "void @lumen_range_check(i64, i64)");
        self.need("lumen_list_new", "i64 @lumen_list_new(i64)");
        self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
        let lov = self.gen_expr(lo, ctx, out)?;
        let hiv = self.gen_expr(hi, ctx, out)?;
        let lo_i = self.vreg();
        let _ = writeln!(out, "  {lo_i} = call i64 @lumen_to_int(i64 {lov})");
        let hi_i = self.vreg();
        let _ = writeln!(out, "  {hi_i} = call i64 @lumen_to_int(i64 {hiv})");
        let _ = writeln!(
            out,
            "  call void @lumen_range_check(i64 {lo_i}, i64 {hi_i})"
        );
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @lumen_list_new(i64 0)");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
        let islot = self.vreg();
        let _ = writeln!(out, "  {islot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lo_i}, ptr {islot}");
        let limslot = self.vreg();
        let _ = writeln!(out, "  {limslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hi_i}, ptr {limslot}");
        let top = self.label("rtop");
        let bodyl = self.label("rbody");
        let end = self.label("rend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let i = self.vreg();
        let _ = writeln!(out, "  {i} = load i64, ptr {islot}");
        let lim = self.vreg();
        let _ = writeln!(out, "  {lim} = load i64, ptr {limslot}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp slt i64 {i}, {lim}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        let bx = self.vreg();
        let _ = writeln!(out, "  {bx} = call i64 @lumen_from_int(i64 {i})");
        let ll = self.vreg();
        let _ = writeln!(out, "  {ll} = load i64, ptr {lslot}");
        let _ = writeln!(out, "  call void @lumen_list_push(i64 {ll}, i64 {bx})");
        let i2 = self.vreg();
        let _ = writeln!(out, "  {i2} = add i64 {i}, 1");
        let _ = writeln!(out, "  store i64 {i2}, ptr {islot}");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {lslot}");
        Ok(r)
    }

    // Named-argument call: only valid for struct construction (Point(x=3,y=4)).
    // Fields are evaluated in the order the call writes them, not in declaration
    // order: a field value may change what a later one reads.
    pub(super) fn gen_ncall(
        &mut self,
        callee: &Expr,
        args: &[(String, Expr)],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            _ => return Err("a constructor call must name a struct type".into()),
        };
        let sdef = self
            .structs
            .get(&name)
            .cloned()
            .ok_or_else(|| crate::dispatch::not_a_struct(&name, self.fns.contains_key(&name)))?;
        for (field, _) in args {
            if !sdef.fields.iter().any(|declared| declared.name == *field) {
                return Err(format!("no field '{}' on struct '{}'", field, name));
            }
            if args.iter().filter(|(f, _)| f == field).count() > 1 {
                return Err(format!("duplicate field '{}' on struct '{}'", field, name));
            }
        }
        let given: Vec<(&str, &Expr)> = args.iter().map(|(n, e)| (n.as_str(), e)).collect();
        self.gen_struct_fields(&name, &given, ctx, out)
    }

    pub(super) fn gen_struct(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let sdef = self.structs.get(name).cloned().ok_or("unknown struct")?;
        if args.len() > sdef.fields.len() {
            return Err(format!(
                "too many arguments for struct '{name}': it has {} field(s) but {} were given",
                sdef.fields.len(),
                args.len()
            ));
        }
        let given: Vec<(&str, &Expr)> = sdef.fields.iter().map(|f| f.name.as_str()).zip(args).collect();
        self.gen_struct_fields(name, &given, ctx, out)
    }

    /// Build a struct, setting each given field in turn. Fields left out are nil.
    pub(super) fn gen_struct_fields(
        &mut self,
        name: &str,
        given: &[(&str, &Expr)],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let sdef = self.structs.get(name).cloned().ok_or("unknown struct")?;
        // arena-allocate when this ctor initializes a non-escaping local. Clear
        // arena_now first so field-value sub-expressions stay on the heap.
        let arena = ctx.arena_now;
        ctx.arena_now = false;
        let ctor = if arena {
            "lumen_struct_new_arena"
        } else {
            "lumen_struct_new"
        };
        self.need(ctor, &format!("i64 @{ctor}(ptr, i64, ptr)"));
        self.need("lumen_struct_set", "void @lumen_struct_set(i64, ptr, i64)");
        let nfields = sdef.fields.len();
        // The field-names array MUST outlive this call: lumen_struct_new stores
        // the pointer without copying (rt.c). A stack alloca would dangle once we
        // return (crashes at -O0). So emit a module-level global array of name
        // constants, exactly like the asm backend's .rodata field tables.
        let names: Vec<String> = sdef.fields.iter().map(|f| f.name.clone()).collect();
        let arr = self.field_globals(name, &names);
        let nm = self.add_str(name);
        let np = self.vreg();
        let _ = writeln!(out, "  {np} = {nm}");
        let sv = self.vreg();
        let _ = writeln!(
            out,
            "  {sv} = call i64 @{ctor}(ptr {np}, i64 {nfields}, ptr {arr})"
        );
        let svslot = self.vreg();
        let _ = writeln!(out, "  {svslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {sv}, ptr {svslot}");
        for (field, value) in given {
            let v = self.gen_expr(value, ctx, out)?;
            let g = self.add_str(field);
            let fp = self.vreg();
            let _ = writeln!(out, "  {fp} = {g}");
            let s = self.vreg();
            let _ = writeln!(out, "  {s} = load i64, ptr {svslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_struct_set(i64 {s}, ptr {fp}, i64 {v})"
            );
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {svslot}");
        Ok(r)
    }

    // Emit (once per struct) a module-level `[N x ptr]` global holding pointers
    // to each field-name C-string constant. Returns the global symbol, usable
    // directly as a `ptr` arg. Lives for the whole program, so lumen_struct_new
    // can keep the pointer.
    pub(super) fn field_globals(&mut self, sname: &str, names: &[String]) -> String {
        let gsym = format!("@.fields.{}", sanitize(sname));
        if self.declared.insert(gsym.clone()) {
            // each name needs a private string constant
            // The same string globals that field reads and writes pass:
            // the runtime matches names by pointer before it compares text.
            let mut elems = Vec::new();
            for nm in names {
                let sg = self.str_global(nm);
                elems.push(format!("ptr {sg}"));
            }
            let n = names.len();
            let _ = writeln!(
                self.globals,
                "{gsym} = private unnamed_addr constant [{n} x ptr] [{}]",
                elems.join(", ")
            );
        }
        gsym
    }

    pub(super) fn gen_closure(
        &mut self,
        fn_name: &str,
        captures: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let f = self
            .fns
            .get(fn_name)
            .cloned()
            .ok_or(format!("unknown closure '{fn_name}'"))?;
        let total = f.params.len();
        let ncap = captures.len();
        let user_arity = total - ncap;
        let sym = Self::sym(fn_name);
        // ensure the fn is declared (it's defined elsewhere in this module)
        let dsig = vec!["i64"; total].join(", ");
        self.need(&sym, &format!("i64 @{sym}({dsig})"));
        self.need("lumen_closure_new", "i64 @lumen_closure_new(ptr, i64, i64)");
        self.need(
            "lumen_closure_set_cap",
            "void @lumen_closure_set_cap(i64, i64, i64)",
        );
        let clo = self.vreg();
        let _ = writeln!(
            out,
            "  {clo} = call i64 @lumen_closure_new(ptr @{sym}, i64 {user_arity}, i64 {ncap})"
        );
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {clo}, ptr {cslot}");
        for (i, cap) in captures.iter().enumerate() {
            let v = self.gen_expr(cap, ctx, out)?;
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = load i64, ptr {cslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_closure_set_cap(i64 {c}, i64 {i}, i64 {v})"
            );
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {cslot}");
        Ok(r)
    }
}
