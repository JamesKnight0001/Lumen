//! Threads, locks and atomics.

use super::*;

impl LlvmGen {
    pub(super) fn ng_thread_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "spawn" if args.len() == 2 => {
                self.need("lumen_raw_thread_spawn", "i64 @lumen_raw_thread_spawn(ptr, i64)");
                let (f, ft) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let fp = self.ng_coerce(&f, &ft, &NativeTy::Ptr(None), out)?;
                let (a, at) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let a64 = self.ng_coerce(&a, &at, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_spawn(ptr {fp}, i64 {a64})");
                Ok((r, NativeTy::I64))
            }
            "join" if args.len() == 1 => {
                self.need("lumen_raw_thread_join", "i64 @lumen_raw_thread_join(i64)");
                let (h, ht) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let h64 = self.ng_coerce(&h, &ht, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_join(i64 {h64})");
                Ok((r, NativeTy::I64))
            }
            "cpu_count" if args.is_empty() => {
                self.need("lumen_hw_cpu_count", "i64 @lumen_hw_cpu_count()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_hw_cpu_count()");
                Ok((r, NativeTy::I64))
            }
            "current_id" if args.is_empty() => {
                self.need("lumen_raw_thread_current_id", "i64 @lumen_raw_thread_current_id()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_current_id()");
                Ok((r, NativeTy::I64))
            }
            "yield" if args.is_empty() => {
                self.need("lumen_raw_thread_yield", "void @lumen_raw_thread_yield()");
                out.push_str("  call void @lumen_raw_thread_yield()\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "sleep_ms" if args.len() == 1 => {
                self.need("lumen_raw_thread_sleep_ms", "void @lumen_raw_thread_sleep_ms(i64)");
                let (mv, mt) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let m64 = self.ng_coerce(&mv, &mt, &NativeTy::I64, out)?;
                let _ = writeln!(out, "  call void @lumen_raw_thread_sleep_ms(i64 {m64})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unsupported thread.{name}")),
        }
    }

    pub(super) fn ng_sync_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "mutex_new" if args.is_empty() => {
                self.need("lumen_raw_sync_mutex_new", "ptr @lumen_raw_sync_mutex_new()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_mutex_new()");
                Ok((r, NativeTy::Ptr(None)))
            }
            "spinlock_new" if args.is_empty() => {
                self.need("lumen_raw_sync_spinlock_new", "ptr @lumen_raw_sync_spinlock_new()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_spinlock_new()");
                Ok((r, NativeTy::Ptr(None)))
            }
            "barrier_new" if args.len() == 1 => {
                self.need("lumen_raw_sync_barrier_new", "ptr @lumen_raw_sync_barrier_new(i64)");
                let (cv, ct) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let c64 = self.ng_coerce(&cv, &ct, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_barrier_new(i64 {c64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
            | "spinlock_unlock" | "spinlock_free" | "barrier_wait" | "barrier_free"
                if args.len() == 1 =>
            {
                let sym = format!("lumen_raw_sync_{name}");
                self.need(&sym, &format!("void @{sym}(ptr)"));
                let (hv, ht) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let hp = self.ng_coerce(&hv, &ht, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @{sym}(ptr {hp})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unsupported sync.{name} (unboxed @nogc supports mutex/spinlock/barrier)")),
        }
    }

    pub(super) fn ng_atomic_width_from_name(name: &str) -> NativeTy {
        let base = Self::ng_atomic_split_order(name).0;
        if base.ends_with("_i8") {
            NativeTy::I8
        } else if base.ends_with("_u8") {
            NativeTy::U8
        } else if base.ends_with("_i16") {
            NativeTy::I16
        } else if base.ends_with("_u16") {
            NativeTy::U16
        } else if base.ends_with("_i32") {
            NativeTy::I32
        } else if base.ends_with("_u32") {
            NativeTy::U32
        } else if base.ends_with("_u64") {
            NativeTy::U64
        } else if base.ends_with("_i128") {
            NativeTy::I128
        } else if base.ends_with("_u128") {
            NativeTy::U128
        } else {
            NativeTy::I64
        }
    }

    pub(super) fn ng_atomic_split_order(name: &str) -> (&str, Option<&'static str>) {
        if let Some(b) = name.strip_suffix("_relaxed") {
            (b, Some("monotonic"))
        } else if let Some(b) = name.strip_suffix("_acquire") {
            (b, Some("acquire"))
        } else if let Some(b) = name.strip_suffix("_release") {
            (b, Some("release"))
        } else if let Some(b) = name.strip_suffix("_acq_rel") {
            (b, Some("acq_rel"))
        } else if let Some(b) = name.strip_suffix("_seq_cst") {
            (b, Some("seq_cst"))
        } else {
            (name, None)
        }
    }

    pub(super) fn ng_atomic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "fence_relaxed" => {
                // compiler_fence-equivalent or monotonic fence (no LLVM fence instruction for monotonic)
                out.push_str("  fence acquire\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_acquire" => {
                out.push_str("  fence acquire\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_release" => {
                out.push_str("  fence release\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_acq_rel" => {
                out.push_str("  fence acq_rel\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_seq_cst" | "fence" => {
                out.push_str("  fence seq_cst\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            _ => {}
        }
        let (base, explicit_ord) = Self::ng_atomic_split_order(name);
        let wty = Self::ng_atomic_width_from_name(name);
        let align = wty.align(&self.cabi);
        let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
        let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;

        // 128-bit atomics route through `lumen_raw_atomic_*_128` using split (lo, hi)
        // so Windows x64 GNU never fails to link missing `__atomic_*_16`.
        if matches!(wty, NativeTy::I128 | NativeTy::U128) {
            let split_128 = |v: &str, out: &mut String, s: &mut LlvmGen| -> (String, String) {
                let lo = s.vreg();
                let sh = s.vreg();
                let hi = s.vreg();
                let _ = writeln!(out, "  {lo} = trunc i128 {v} to i64");
                let _ = writeln!(out, "  {sh} = lshr i128 {v}, 64");
                let _ = writeln!(out, "  {hi} = trunc i128 {sh} to i64");
                (lo, hi)
            };
            let join_128 = |lo_p: &str, hi_p: &str, out: &mut String, s: &mut LlvmGen| -> String {
                let lo = s.vreg();
                let hi = s.vreg();
                let lo128 = s.vreg();
                let hi128 = s.vreg();
                let hi_sh = s.vreg();
                let joined = s.vreg();
                let _ = writeln!(out, "  {lo} = load i64, ptr {lo_p}, align 8");
                let _ = writeln!(out, "  {hi} = load i64, ptr {hi_p}, align 8");
                let _ = writeln!(out, "  {lo128} = zext i64 {lo} to i128");
                let _ = writeln!(out, "  {hi128} = zext i64 {hi} to i128");
                let _ = writeln!(out, "  {hi_sh} = shl i128 {hi128}, 64");
                let _ = writeln!(out, "  {joined} = or i128 {hi_sh}, {lo128}");
                joined
            };
            if base.starts_with("load_") {
                self.need("lumen_raw_atomic_load_128", "void @lumen_raw_atomic_load_128(ptr, ptr, ptr)");
                let lop = self.vreg();
                let hip = self.vreg();
                let _ = writeln!(out, "  {lop} = alloca i64, align 8");
                let _ = writeln!(out, "  {hip} = alloca i64, align 8");
                let _ = writeln!(out, "  call void @lumen_raw_atomic_load_128(ptr {p}, ptr {lop}, ptr {hip})");
                return Ok((join_128(&lop, &hip, out, self), wty));
            }
            if base.starts_with("store_") {
                self.need("lumen_raw_atomic_store_128", "void @lumen_raw_atomic_store_128(ptr, i64, i64)");
                let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                let val = self.ng_coerce(&vv, &vt, &wty, out)?;
                let (vlo, vhi) = split_128(&val, out, self);
                let _ = writeln!(out, "  call void @lumen_raw_atomic_store_128(ptr {p}, i64 {vlo}, i64 {vhi})");
                return Ok(("0".into(), NativeTy::Void));
            }
            if base.starts_with("cas_") {
                self.need("lumen_raw_atomic_cas_128", "i32 @lumen_raw_atomic_cas_128(ptr, i64, i64, i64, i64)");
                let (ev, et) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                let exp = self.ng_coerce(&ev, &et, &wty, out)?;
                let (dv, dt) = self.ng_expr(&args[2], Some(&wty), ctx, out)?;
                let des = self.ng_coerce(&dv, &dt, &wty, out)?;
                let (elo, ehi) = split_128(&exp, out, self);
                let (dlo, dhi) = split_128(&des, out, self);
                let i = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {i} = call i32 @lumen_raw_atomic_cas_128(ptr {p}, i64 {elo}, i64 {ehi}, i64 {dlo}, i64 {dhi})");
                let _ = writeln!(out, "  {b} = icmp ne i32 {i}, 0");
                return Ok((b, NativeTy::Bool));
            }
            let op_id = if base.starts_with("xchg_") {
                0
            } else if base.starts_with("fetch_add_") || base.starts_with("add_") {
                1
            } else if base.starts_with("fetch_sub_") || base.starts_with("sub_") {
                2
            } else if base.starts_with("fetch_and_") {
                3
            } else if base.starts_with("fetch_or_") {
                4
            } else if base.starts_with("fetch_xor_") {
                5
            } else {
                return Err(format!("@nogc: unknown atomic.{name}"));
            };
            self.need("lumen_raw_atomic_rmw_128", "void @lumen_raw_atomic_rmw_128(ptr, i32, i64, i64, ptr, ptr)");
            let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let val = self.ng_coerce(&vv, &vt, &wty, out)?;
            let (vlo, vhi) = split_128(&val, out, self);
            let lop = self.vreg();
            let hip = self.vreg();
            let _ = writeln!(out, "  {lop} = alloca i64, align 8");
            let _ = writeln!(out, "  {hip} = alloca i64, align 8");
            let _ = writeln!(out, "  call void @lumen_raw_atomic_rmw_128(ptr {p}, i32 {op_id}, i64 {vlo}, i64 {vhi}, ptr {lop}, ptr {hip})");
            return Ok((join_128(&lop, &hip, out, self), wty));
        }

        if base.starts_with("load_") {
            let ord = match explicit_ord {
                Some("release") | Some("acq_rel") => return Err(format!("@nogc: invalid load ordering in atomic.{name}")),
                Some(o) => o,
                None => "acquire",
            };
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = load atomic {}, ptr {p} {ord}, align {align}",
                wty.llty()
            );
            return Ok((r, wty));
        }
        if base.starts_with("store_") {
            let ord = match explicit_ord {
                Some("acquire") | Some("acq_rel") => return Err(format!("@nogc: invalid store ordering in atomic.{name}")),
                Some(o) => o,
                None => "release",
            };
            let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let val = self.ng_coerce(&vv, &vt, &wty, out)?;
            let _ = writeln!(
                out,
                "  store atomic {} {val}, ptr {p} {ord}, align {align}",
                wty.llty()
            );
            return Ok(("0".into(), NativeTy::Void));
        }
        if base.starts_with("cas_") {
            let succ_ord = match explicit_ord {
                Some("release") => "release",
                Some("acquire") => "acquire",
                Some("monotonic") => "monotonic",
                Some("seq_cst") => "seq_cst",
                _ => "acq_rel",
            };
            let fail_ord = match succ_ord {
                "monotonic" | "release" => "monotonic",
                "seq_cst" => "seq_cst",
                _ => "acquire",
            };
            let (ev, et) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let exp = self.ng_coerce(&ev, &et, &wty, out)?;
            let (dv, dt) = self.ng_expr(&args[2], Some(&wty), ctx, out)?;
            let des = self.ng_coerce(&dv, &dt, &wty, out)?;
            let pair = self.vreg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {} {exp}, {} {des} {succ_ord} {fail_ord}, align {align}",
                wty.llty(),
                wty.llty()
            );
            let ok = self.vreg();
            let _ = writeln!(out, "  {ok} = extractvalue {{ {}, i1 }} {pair}, 1", wty.llty());
            return Ok((ok, NativeTy::Bool));
        }
        let op = if base.starts_with("xchg_") {
            "xchg"
        } else if base.starts_with("fetch_add_") || base.starts_with("add_") {
            "add"
        } else if base.starts_with("fetch_sub_") || base.starts_with("sub_") {
            "sub"
        } else if base.starts_with("fetch_and_") {
            "and"
        } else if base.starts_with("fetch_or_") {
            "or"
        } else if base.starts_with("fetch_xor_") {
            "xor"
        } else {
            return Err(format!("@nogc: unknown atomic.{name}"));
        };
        let ord = explicit_ord.unwrap_or("seq_cst");
        let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
        let val = self.ng_coerce(&vv, &vt, &wty, out)?;
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = atomicrmw {op} ptr {p}, {} {val} {ord}, align {align}",
            wty.llty()
        );
        Ok((r, wty))
    }
}
