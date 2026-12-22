//! C memory, `mem` calls and arenas.

use super::*;

impl LlvmGen {
    pub(super) fn ng_caccess_addr(
        &mut self,
        acc: &ResolvedCAccess,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<String, String> {
        let mut p = if acc.is_stack_val {
            match &acc.base {
                Expr::Ident(n) => {
                    if let Some((slot, _)) = ctx.locals.get(n) {
                        slot.clone()
                    } else if let Some((sym, _, _)) = self.statics.get(n) {
                        format!("@{sym}")
                    } else {
                        return Err(format!("@nogc: unknown struct/array '{n}'"));
                    }
                }
                _ => return Err("@nogc: unsupported aggregate base".into()),
            }
        } else {
            let (bv, bty) = self.ng_expr(&acc.base, Some(&NativeTy::Ptr(None)), ctx, out)?;
            self.ng_coerce(&bv, &bty, &NativeTy::Ptr(None), out)?
        };

        for (idx_expr, stride) in &acc.dyn_terms {
            let (iv, ity) = self.ng_expr(idx_expr, Some(&NativeTy::I64), ctx, out)?;
            let idx = self.ng_coerce(&iv, &ity, &NativeTy::I64, out)?;
            let step = if *stride == 1 {
                idx
            } else {
                let st = self.vreg();
                let _ = writeln!(out, "  {st} = mul i64 {idx}, {}", *stride as i64);
                st
            };
            let next = self.vreg();
            let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, i64 {step}");
            p = next;
        }
        if acc.const_offset != 0 {
            let next = self.vreg();
            let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, i64 {}", acc.const_offset);
            p = next;
        }
        Ok(p)
    }

    pub(super) fn ng_caccess_load(
        &mut self,
        acc: &ResolvedCAccess,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let nty = NativeTy::from_ctype(&acc.ty);
        let a = self.ng_caccess_addr(acc, ctx, out)?;
        if nty.is_aggregate() {
            return Ok((a, nty));
        }
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align_str = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(nty, NativeTy::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let raw = self.vreg();
            let _ = writeln!(out, "  {raw} = load{vol} {llty}, ptr {a}{align_str}");
            let z = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {raw} to i64");
                r
            } else {
                raw
            };
            let sh = if bit_pos != 0 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = lshr i64 {z}, {bit_pos}");
                r
            } else {
                z
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let masked = self.vreg();
            let _ = writeln!(out, "  {masked} = and i64 {sh}, {mask}");
            if matches!(nty, NativeTy::Bool) {
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i64 {masked}, 0");
                return Ok((c, NativeTy::Bool));
            }
            let signed_ext = if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s1} = shl i64 {masked}, {shift}");
                let s2 = self.vreg();
                let _ = writeln!(out, "  {s2} = ashr i64 {s1}, {shift}");
                s2
            } else {
                masked
            };
            let res = if nty.llty() == "i64" {
                signed_ext
            } else {
                let tr = self.vreg();
                let _ = writeln!(out, "  {tr} = trunc i64 {signed_ext} to {}", nty.llty());
                tr
            };
            return Ok((res, nty));
        }
        if matches!(nty, NativeTy::Bool) {
            let b = self.vreg();
            let _ = writeln!(out, "  {b} = load{vol} i8, ptr {a}{align_str}");
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = icmp ne i8 {b}, 0");
            return Ok((c, NativeTy::Bool));
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load{vol} {}, ptr {a}{align_str}", nty.llty());
        Ok((r, nty))
    }

    pub(super) fn ng_caccess_store(
        &mut self,
        acc: &ResolvedCAccess,
        value: &Expr,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let target_ty = NativeTy::from_ctype(&acc.ty);
        let a = self.ng_caccess_addr(acc, ctx, out)?;
        if target_ty.is_aggregate() {
            return self.ng_init_slot(&a, &target_ty, value, ctx, out);
        }
        let (rv, rty) = self.ng_expr(value, Some(&target_ty), ctx, out)?;
        let cv = self.ng_coerce(&rv, &rty, &target_ty, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align_str = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(target_ty, NativeTy::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let cv64 = if matches!(target_ty, NativeTy::Bool) {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext i1 {cv} to i64");
                r
            } else if target_ty.llty() == "i64" {
                cv
            } else if !target_ty.is_unsigned() {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = sext {} {cv} to i64", target_ty.llty());
                r
            } else {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {} {cv} to i64", target_ty.llty());
                r
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            let mval = self.vreg();
            let _ = writeln!(out, "  {mval} = and i64 {cv64}, {mask}");
            let sval = if bit_pos != 0 {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = shl i64 {mval}, {bit_pos}");
                s
            } else {
                mval
            };
            let cur_raw = self.vreg();
            let _ = writeln!(out, "  {cur_raw} = load{vol} {llty}, ptr {a}{align_str}");
            let cur64 = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {cur_raw} to i64");
                r
            } else {
                cur_raw
            };
            let cleared = self.vreg();
            let _ = writeln!(out, "  {cleared} = and i64 {cur64}, {}", clear_mask as i64);
            let combined = self.vreg();
            let _ = writeln!(out, "  {combined} = or i64 {cleared}, {sval}");
            let to_store = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = trunc i64 {combined} to {llty}");
                r
            } else {
                combined
            };
            let _ = writeln!(out, "  store{vol} {llty} {to_store}, ptr {a}{align_str}");
            return Ok(());
        }
        if matches!(target_ty, NativeTy::Bool) {
            let b = self.vreg();
            let _ = writeln!(out, "  {b} = zext i1 {cv} to i8");
            let _ = writeln!(out, "  store{vol} i8 {b}, ptr {a}{align_str}");
        } else {
            let _ = writeln!(
                out,
                "  store{vol} {} {cv}, ptr {a}{align_str}",
                target_ty.llty()
            );
        }
        Ok(())
    }

    pub(super) fn ng_mem_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "null" => Ok(("null".into(), NativeTy::Ptr(None))),
            "fence" => {
                out.push_str("  fence seq_cst\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc" => {
                self.need("malloc", "ptr @malloc(i64)");
                let (sz, ty) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let sz64 = self.ng_coerce(&sz, &ty, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @malloc(i64 {sz64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free" => {
                self.need("free", "void @free(ptr)");
                let (pv, pty) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pty, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @free(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc_aligned" if args.len() == 2 => {
                self.need("lumen_raw_mem_alloc_aligned", "ptr @lumen_raw_mem_alloc_aligned(i64, i64)");
                let (sv, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (av, at) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let a64 = self.ng_coerce(&av, &at, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_alloc_aligned(i64 {s64}, i64 {a64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free_aligned" if args.len() == 1 => {
                self.need("lumen_raw_mem_free_aligned", "void @lumen_raw_mem_free_aligned(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_free_aligned(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "realloc" if args.len() == 2 => {
                self.need("lumen_raw_mem_realloc", "ptr @lumen_raw_mem_realloc(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_realloc(ptr {p}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "cmp" if args.len() == 3 => {
                self.need("lumen_raw_mem_cmp", "i64 @lumen_raw_mem_cmp(ptr, ptr, i64)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (bv, bt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let bp = self.ng_coerce(&bv, &bt, &NativeTy::Ptr(None), out)?;
                let (nv, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&nv, &nt, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_mem_cmp(ptr {ap}, ptr {bp}, i64 {n64})");
                Ok((r, NativeTy::I64))
            }
            "virtual_alloc" if args.len() == 2 => {
                self.need("lumen_raw_mem_virtual_alloc", "ptr @lumen_raw_mem_virtual_alloc(i64, i64)");
                let (sv, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (pv, pt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let p64 = self.ng_coerce(&pv, &pt, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_virtual_alloc(i64 {s64}, i64 {p64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "virtual_free" if args.len() == 2 => {
                self.need("lumen_raw_mem_virtual_free", "void @lumen_raw_mem_virtual_free(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_virtual_free(ptr {p}, i64 {s64})");
                Ok(("0".into(), NativeTy::Void))
            }
            "protect" if args.len() == 3 => {
                self.need("lumen_raw_mem_protect", "i32 @lumen_raw_mem_protect(ptr, i64, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (rv, rt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let r64 = self.ng_coerce(&rv, &rt, &NativeTy::I64, out)?;
                let i = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {i} = call i32 @lumen_raw_mem_protect(ptr {p}, i64 {s64}, i64 {r64})");
                let _ = writeln!(out, "  {b} = icmp ne i32 {i}, 0");
                Ok((b, NativeTy::Bool))
            }
            "mmap_ro" if args.len() == 1 => {
                self.need("lumen_raw_mem_mmap_ro", "ptr @lumen_raw_mem_mmap_ro(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_mmap_ro(ptr {p})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mmap_rw" if args.len() == 2 => {
                self.need("lumen_raw_mem_mmap_rw", "ptr @lumen_raw_mem_mmap_rw(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_mmap_rw(ptr {p}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mmap_size" if args.len() == 1 => {
                self.need("lumen_raw_mem_mmap_size", "i64 @lumen_raw_mem_mmap_size(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_mem_mmap_size(ptr {p})");
                Ok((r, NativeTy::I64))
            }
            "munmap" if args.len() == 1 => {
                self.need("lumen_raw_mem_munmap", "void @lumen_raw_mem_munmap(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_munmap(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc_with" if args.len() == 2 => {
                let (fv, ft) = self.ng_expr(&args[0], Some(&NativeTy::FnPtr), ctx, out)?;
                let fp = self.ng_coerce(&fv, &ft, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr {fp}(i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free_with" if args.len() == 2 => {
                let (fv, ft) = self.ng_expr(&args[0], Some(&NativeTy::FnPtr), ctx, out)?;
                let fp = self.ng_coerce(&fv, &ft, &NativeTy::Ptr(None), out)?;
                let (pv, pt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void {fp}(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "copy" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (s, st) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let sp = self.ng_coerce(&s, &st, &NativeTy::Ptr(None), out)?;
                let (n, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need(
                    "llvm.memmove.p0.p0.i64",
                    "void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memmove.p0.p0.i64(ptr {dp}, ptr {sp}, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "set" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&NativeTy::U8), ctx, out)?;
                let b8 = self.ng_coerce(&b, &bt, &NativeTy::U8, out)?;
                let (n, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 {b8}, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "zero" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (n, nt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 0, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "ptr_add" => {
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (ov, ot) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let o64 = self.ng_coerce(&ov, &ot, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = getelementptr i8, ptr {p}, i64 {o64}");
                Ok((r, NativeTy::Ptr(None)))
            }
            "ptr_sub" => {
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (bv, bt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let bp = self.ng_coerce(&bv, &bt, &NativeTy::Ptr(None), out)?;
                let ai = self.vreg();
                let bi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {ai} = ptrtoint ptr {ap} to i64");
                let _ = writeln!(out, "  {bi} = ptrtoint ptr {bp} to i64");
                let _ = writeln!(out, "  {r} = sub i64 {ai}, {bi}");
                Ok((r, NativeTy::I64))
            }
            _ => {
                if let Some(ty_s) = name.strip_prefix("vread_").or_else(|| name.strip_prefix("read_"))
                {
                    let vol = if name.starts_with("vread_") {
                        " volatile"
                    } else {
                        ""
                    };
                    let align = if name.starts_with("vread_") {
                        ""
                    } else {
                        ", align 1"
                    };
                    let (pv, pt) =
                        self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                    let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                    let nty = match ty_s {
                        "i8" => NativeTy::I8,
                        "u8" => NativeTy::U8,
                        "i16" => NativeTy::I16,
                        "u16" => NativeTy::U16,
                        "i32" => NativeTy::I32,
                        "u32" => NativeTy::U32,
                        "i64" => NativeTy::I64,
                        "u64" => NativeTy::U64,
                        "f32" => NativeTy::F32,
                        "f64" => NativeTy::F64,
                        "ptr" => NativeTy::Ptr(None),
                        _ => return Err(format!("@nogc: unknown mem.{name}")),
                    };
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load{vol} {}, ptr {p}{align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some(ty_s) = name
                    .strip_prefix("vwrite_")
                    .or_else(|| name.strip_prefix("write_"))
                {
                    let vol = if name.starts_with("vwrite_") {
                        " volatile"
                    } else {
                        ""
                    };
                    let align = if name.starts_with("vwrite_") {
                        ""
                    } else {
                        ", align 1"
                    };
                    let (pv, pt) =
                        self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                    let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                    let nty = match ty_s {
                        "i8" => NativeTy::I8,
                        "u8" => NativeTy::U8,
                        "i16" => NativeTy::I16,
                        "u16" => NativeTy::U16,
                        "i32" => NativeTy::I32,
                        "u32" => NativeTy::U32,
                        "i64" => NativeTy::I64,
                        "u64" => NativeTy::U64,
                        "f32" => NativeTy::F32,
                        "f64" => NativeTy::F64,
                        "ptr" => NativeTy::Ptr(None),
                        _ => return Err(format!("@nogc: unknown mem.{name}")),
                    };
                    let (vv, vt) = self.ng_expr(&args[1], Some(&nty), ctx, out)?;
                    let val = self.ng_coerce(&vv, &vt, &nty, out)?;
                    let _ = writeln!(out, "  store{vol} {} {val}, ptr {p}{align}", nty.llty());
                    return Ok(("0".into(), NativeTy::Void));
                }
                Err(format!("@nogc: unsupported mem.{name}"))
            }
        }
    }

    pub(super) fn ng_arena_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "new" if args.len() == 1 => {
                self.need("lumen_raw_arena_new", "ptr @lumen_raw_arena_new(i64)");
                let (cv, ct) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let c64 = self.ng_coerce(&cv, &ct, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_arena_new(i64 {c64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "alloc" if args.len() == 2 => {
                self.need("lumen_raw_arena_alloc", "ptr @lumen_raw_arena_alloc(ptr, i64)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_arena_alloc(ptr {ap}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "reset" if args.len() == 1 => {
                self.need("lumen_raw_arena_reset", "void @lumen_raw_arena_reset(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_arena_reset(ptr {ap})");
                Ok(("0".into(), NativeTy::Void))
            }
            "used" if args.len() == 1 => {
                self.need("lumen_raw_arena_used", "i64 @lumen_raw_arena_used(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_arena_used(ptr {ap})");
                Ok((r, NativeTy::I64))
            }
            "free" if args.len() == 1 => {
                self.need("lumen_raw_arena_free", "void @lumen_raw_arena_free(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_arena_free(ptr {ap})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unknown or arity-mismatched arena.{name}")),
        }
    }
}
