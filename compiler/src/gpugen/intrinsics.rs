//! GPU built-in functions and math.

use super::*;

impl NvptxGen {
    pub(super) fn gen_gpu_intrinsic(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut GpuCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if name == "sync_threads" {
            if self.backend == GpuBackend::Rocm {
                self.need("llvm.amdgcn.s.barrier", "void @llvm.amdgcn.s.barrier()");
                out.push_str("  call void @llvm.amdgcn.s.barrier()\n");
            } else {
                self.need("llvm.nvvm.barrier0", "void @llvm.nvvm.barrier0()");
                out.push_str("  call void @llvm.nvvm.barrier0()\n");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if let Some(elem_ty) = match name {
            "dynamic_shared_f32" => Some(NativeTy::F32),
            "dynamic_shared_i32" => Some(NativeTy::I32),
            "dynamic_shared_f64" => Some(NativeTy::F64),
            "dynamic_shared_f16" => Some(NativeTy::F16),
            "dynamic_shared_bf16" => Some(NativeTy::Bf16),
            "dynamic_shared_u8" => Some(NativeTy::U8),
            _ => None,
        } {
            if !args.is_empty() {
                return Err(format!("@gpu: gpu.{name}() expects 0 arguments"));
            }
            if !self.has_dyn_shared {
                self.has_dyn_shared = true;
                let _ = writeln!(
                    self.shared_globals,
                    "@__lumen_dyn_shm = external addrspace(3) global [0 x i8], align 16"
                );
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = addrspacecast ptr addrspace(3) @__lumen_dyn_shm to ptr"
            );
            return Ok((r, NativeTy::Ptr(Some(Box::new(elem_ty)))));
        }
        if let Some(elem_ty) = match name {
            "shared_f32" => Some(NativeTy::F32),
            "shared_i32" => Some(NativeTy::I32),
            "shared_f64" => Some(NativeTy::F64),
            "shared_f16" => Some(NativeTy::F16),
            "shared_bf16" => Some(NativeTy::Bf16),
            "shared_u8" => Some(NativeTy::U8),
            _ => None,
        } {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name} expects 1 constant size arg"));
            }
            let Expr::Int(n) = args[0] else {
                return Err(format!("@gpu: gpu.{name}(N) requires constant integer length"));
            };
            if n <= 0 {
                return Err(format!("@gpu: gpu.{name}(N) requires N > 0"));
            }
            self.shared_seq += 1;
            let sym = format!("__lumen_shm_{}", self.shared_seq);
            let llty = elem_ty.llty();
            let _ = writeln!(
                self.shared_globals,
                "@{sym} = internal addrspace(3) global [{n} x {llty}] undef, align 16"
            );
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = addrspacecast ptr addrspace(3) @{sym} to ptr"
            );
            return Ok((r, NativeTy::Ptr(Some(Box::new(elem_ty)))));
        }
        if name == "sync_warp" {
            if args.len() != 1 {
                return Err("@gpu: gpu.sync_warp(mask) expects 1 arg".into());
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            if self.backend == GpuBackend::Rocm {
                self.need("llvm.amdgcn.wave.barrier", "void @llvm.amdgcn.wave.barrier()");
                out.push_str("  call void @llvm.amdgcn.wave.barrier()\n");
            } else {
                out.push_str(&format!(
                    "  call void asm sideeffect \"bar.warp.sync $0;\", \"r\"(i32 {m32})\n"
                ));
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "shfl_down_f32" || name == "shfl_xor_f32" {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(mask, val, lane_or_delta) expects 3 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (v, vt) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
            let vf = self.coerce(&v, &vt, &NativeTy::F32, out)?;
            let (d, dt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let d32 = self.coerce(&d, &dt, &NativeTy::I32, out)?;
            let r = self.vreg();
            let op = if name == "shfl_down_f32" { "down" } else { "bfly" };
            let _ = writeln!(
                out,
                "  {r} = call float asm sideeffect \"shfl.sync.{op}.b32 $0, $1, $2, 31, $3;\", \"=f,f,r,r\"(float {vf}, i32 {d32}, i32 {m32})"
            );
            return Ok((r, NativeTy::F32));
        }
        if matches!(name, "shfl_sync" | "shfl_up_sync" | "shfl_down_sync" | "shfl_xor_sync") {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(mask, val, lane_or_delta) expects 3 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (v, vt) = self.gen_expr(&args[1], None, ctx, out)?;
            let (d, dt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let d32 = self.coerce(&d, &dt, &NativeTy::I32, out)?;
            let mode = match name {
                "shfl_sync" => "idx",
                "shfl_up_sync" => "up",
                "shfl_down_sync" => "down",
                _ => "bfly",
            };
            let clamp = if mode == "up" { "0" } else { "31" };
            let r = self.vreg();
            if matches!(vt, NativeTy::F32) {
                let _ = writeln!(
                    out,
                    "  {r} = call float asm sideeffect \"shfl.sync.{mode}.b32 $0, $1, $2, {clamp}, $3;\", \"=f,f,r,r\"(float {v}, i32 {d32}, i32 {m32})"
                );
                return Ok((r, NativeTy::F32));
            }
            let v32 = self.coerce(&v, &vt, &NativeTy::I32, out)?;
            let _ = writeln!(
                out,
                "  {r} = call i32 asm sideeffect \"shfl.sync.{mode}.b32 $0, $1, $2, {clamp}, $3;\", \"=r,r,r,r\"(i32 {v32}, i32 {d32}, i32 {m32})"
            );
            return Ok((r, NativeTy::I32));
        }
        if name == "ballot_sync" || name == "match_any_sync" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(mask, val) expects 2 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let r = self.vreg();
            if name == "ballot_sync" {
                let (p, pt) = self.gen_expr(&args[1], Some(&NativeTy::Bool), ctx, out)?;
                let pb = self.coerce(&p, &pt, &NativeTy::Bool, out)?;
                let p32 = self.vreg();
                let _ = writeln!(out, "  {p32} = zext i1 {pb} to i32");
                let _ = writeln!(
                    out,
                    "  {r} = call i32 asm sideeffect \"{{ .reg .pred %p; setp.ne.u32 %p, $1, 0; vote.sync.ballot.b32 $0, %p, $2; }}\", \"=r,r,r\"(i32 {p32}, i32 {m32})"
                );
            } else {
                let (v, vt) = self.gen_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let v32 = self.coerce(&v, &vt, &NativeTy::I32, out)?;
                let _ = writeln!(
                    out,
                    "  {r} = call i32 asm sideeffect \"match.any.sync.b32 $0, $1, $2;\", \"=r,r,r\"(i32 {v32}, i32 {m32})"
                );
            }
            return Ok((r, NativeTy::U32));
        }
        if name == "any_sync" || name == "all_sync" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(mask, pred) expects 2 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (p, pt) = self.gen_expr(&args[1], Some(&NativeTy::Bool), ctx, out)?;
            let pb = self.coerce(&p, &pt, &NativeTy::Bool, out)?;
            let p32 = self.vreg();
            let tmp32 = self.vreg();
            let b = self.vreg();
            let op = if name == "any_sync" { "any" } else { "all" };
            let _ = writeln!(out, "  {p32} = zext i1 {pb} to i32");
            let _ = writeln!(
                out,
                "  {tmp32} = call i32 asm sideeffect \"{{ .reg .pred %p, %q; setp.ne.u32 %p, $1, 0; vote.sync.{op}.pred %q, %p, $2; selp.b32 $0, 1, 0, %q; }}\", \"=r,r,r\"(i32 {p32}, i32 {m32})"
            );
            let _ = writeln!(out, "  {b} = icmp ne i32 {tmp32}, 0");
            return Ok((b, NativeTy::Bool));
        }
        if name == "activemask" {
            if !args.is_empty() {
                return Err("@gpu: gpu.activemask() expects 0 args".into());
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call i32 asm sideeffect \"activemask.b32 $0;\", \"=r\"()"
            );
            return Ok((r, NativeTy::U32));
        }
        if name == "mma_sync_m16n8k16_f16" || name == "mma_sync_m16n8k16_bf16" {
            if args.len() != 11 {
                return Err(format!("@gpu: gpu.{name}(d_ptr, a0..a3, b0, b1, c0..c3) expects 11 args"));
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let d_ptr = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let mut reg_args = Vec::with_capacity(10);
            for (i, arg) in args[1..].iter().enumerate() {
                let want = if i < 6 { NativeTy::U32 } else { NativeTy::F32 };
                let (v, vt) = self.gen_expr(arg, Some(&want), ctx, out)?;
                let cv = self.coerce(&v, &vt, &want, out)?;
                reg_args.push(format!("{} {cv}", want.llty()));
            }
            let ty_tag = if name.ends_with("_bf16") { "bf16" } else { "f16" };
            let agg = self.vreg();
            let _ = writeln!(
                out,
                "  {agg} = call {{ float, float, float, float }} asm sideeffect \"mma.sync.aligned.m16n8k16.row.col.f32.{ty_tag}.{ty_tag}.f32 {{$0,$1,$2,$3}}, {{$4,$5,$6,$7}}, {{$8,$9}}, {{$10,$11,$12,$13}};\", \"=f,=f,=f,=f,r,r,r,r,r,r,f,f,f,f\"({})",
                reg_args.join(", ")
            );
            let mut d0 = String::new();
            for k in 0..4 {
                let dk = self.vreg();
                let gp = self.vreg();
                let _ = writeln!(out, "  {dk} = extractvalue {{ float, float, float, float }} {agg}, {k}");
                let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {d_ptr}, i64 {k}");
                let _ = writeln!(out, "  store float {dk}, ptr {gp}, align 4");
                if k == 0 {
                    d0 = dk;
                }
            }
            return Ok((d0, NativeTy::F32));
        }
        if matches!(name, "wmma_load_a" | "wmma_load_b" | "wmma_load_c" | "wmma_store") {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(frag, mem_ptr, ldm) expects 3 args"));
            }
            let (fp, fpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let fptr = self.coerce(&fp, &fpt, &NativeTy::Ptr(None), out)?;
            let (mp, mpt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let mptr = self.coerce(&mp, &mpt, &NativeTy::Ptr(None), out)?;
            let (lv, lvt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let ldm = self.coerce(&lv, &lvt, &NativeTy::I32, out)?;
            let (ptx_op, reg_c, is_load) = match name {
                "wmma_load_a" => ("wmma.load.a.sync.aligned.row.m16n16k16.f16", "r", true),
                "wmma_load_b" => ("wmma.load.b.sync.aligned.col.m16n16k16.f16", "r", true),
                "wmma_load_c" => ("wmma.load.c.sync.aligned.row.m16n16k16.f32", "f", true),
                _ => ("wmma.store.d.sync.aligned.row.m16n16k16.f32", "f", false),
            };
            let ll = if reg_c == "f" { "float" } else { "i32" };
            if is_load {
                let agg = self.vreg();
                let out_c = vec![format!("={reg_c}"); 8].join(",");
                let agg_ty = format!("{{ {} }}", [ll; 8].join(", "));
                let _ = writeln!(
                    out,
                    "  {agg} = call {agg_ty} asm sideeffect \"{ptx_op} {{$0,$1,$2,$3,$4,$5,$6,$7}}, [$8], $9;\", \"{out_c},l,r\"(ptr {mptr}, i32 {ldm})"
                );
                for k in 0..8 {
                    let ek = self.vreg();
                    let gp = self.vreg();
                    let _ = writeln!(out, "  {ek} = extractvalue {agg_ty} {agg}, {k}");
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds {ll}, ptr {fptr}, i64 {k}");
                    let _ = writeln!(out, "  store {ll} {ek}, ptr {gp}, align 4");
                }
            } else {
                let mut fargs = vec![format!("ptr {mptr}")];
                let mut cs = vec!["l".to_string()];
                for k in 0..8 {
                    let gp = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {fptr}, i64 {k}");
                    let _ = writeln!(out, "  {ev} = load float, ptr {gp}, align 4");
                    fargs.push(format!("float {ev}"));
                    cs.push("f".into());
                }
                fargs.push(format!("i32 {ldm}"));
                cs.push("r".into());
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{ptx_op} [$0], {{$1,$2,$3,$4,$5,$6,$7,$8}}, $9;\", \"{}\"({})",
                    cs.join(","),
                    fargs.join(", ")
                );
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "wmma_mma" {
            if args.len() != 4 {
                return Err("@gpu: gpu.wmma_mma(d_frag, a_frag, b_frag, c_frag) expects 4 args".into());
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let dptr = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let (ap, apt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let aptr = self.coerce(&ap, &apt, &NativeTy::Ptr(None), out)?;
            let (bp, bpt) = self.gen_expr(&args[2], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let bptr = self.coerce(&bp, &bpt, &NativeTy::Ptr(None), out)?;
            let (cp, cpt) = self.gen_expr(&args[3], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let cptr = self.coerce(&cp, &cpt, &NativeTy::Ptr(None), out)?;
            let mut in_args = Vec::with_capacity(24);
            let mut in_cs = Vec::with_capacity(24);
            for (ptr_v, ll, c) in [(aptr, "i32", "r"), (bptr, "i32", "r"), (cptr, "float", "f")] {
                for k in 0..8 {
                    let gp = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds {ll}, ptr {ptr_v}, i64 {k}");
                    let _ = writeln!(out, "  {ev} = load {ll}, ptr {gp}, align 4");
                    in_args.push(format!("{ll} {ev}"));
                    in_cs.push(c);
                }
            }
            let agg_ty = format!("{{ {} }}", ["float"; 8].join(", "));
            let agg = self.vreg();
            let _ = writeln!(
                out,
                "  {agg} = call {agg_ty} asm sideeffect \"wmma.mma.sync.aligned.row.col.m16n16k16.f32.f32 {{$0,$1,$2,$3,$4,$5,$6,$7}}, {{$8,$9,$10,$11,$12,$13,$14,$15}}, {{$16,$17,$18,$19,$20,$21,$22,$23}}, {{$24,$25,$26,$27,$28,$29,$30,$31}};\", \"=f,=f,=f,=f,=f,=f,=f,=f,{}\"({})",
                in_cs.join(","),
                in_args.join(", ")
            );
            for k in 0..8 {
                let ek = self.vreg();
                let gp = self.vreg();
                let _ = writeln!(out, "  {ek} = extractvalue {agg_ty} {agg}, {k}");
                let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {dptr}, i64 {k}");
                let _ = writeln!(out, "  store float {ek}, ptr {gp}, align 4");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "f32_to_f8e4m3" || name == "f32_to_f8e5m2" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(x: f32) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
            let f = self.coerce(&v, &vt, &NativeTy::F32, out)?;
            let bits = self.vreg();
            let sign = self.vreg();
            let exp32 = self.vreg();
            let mant32 = self.vreg();
            let _ = writeln!(out, "  {bits} = bitcast float {f} to i32");
            let _ = writeln!(out, "  {sign} = lshr i32 {bits}, 24");
            let s_bit = self.vreg();
            let _ = writeln!(out, "  {s_bit} = and i32 {sign}, 128");
            let e_raw = self.vreg();
            let _ = writeln!(out, "  {e_raw} = lshr i32 {bits}, 23");
            let _ = writeln!(out, "  {exp32} = and i32 {e_raw}, 255");
            let (bias_diff, exp_max, mant_shift, mant_bits, sat_val) = if name == "f32_to_f8e4m3" {
                (120, 15, 20, 7, 126) // bias 127 - 7 = 120
            } else {
                (112, 31, 21, 3, 127) // bias 127 - 15 = 112
            };
            let _ = writeln!(out, "  {mant32} = and i32 {bits}, 8388607");
            let e_sub = self.vreg();
            let e_zero = self.vreg();
            let e_ovf = self.vreg();
            let m_sh = self.vreg();
            let _ = writeln!(out, "  {e_sub} = sub nsw i32 {exp32}, {bias_diff}");
            let _ = writeln!(out, "  {e_zero} = icmp sle i32 {e_sub}, 0");
            let _ = writeln!(out, "  {e_ovf} = icmp sge i32 {e_sub}, {exp_max}");
            let _ = writeln!(out, "  {m_sh} = lshr i32 {mant32}, {mant_shift}");
            let e_sh = self.vreg();
            let norm = self.vreg();
            let m_and = self.vreg();
            let _ = writeln!(out, "  {m_and} = and i32 {m_sh}, {mant_bits}");
            let e_shift_amt = if name == "f32_to_f8e4m3" { 3 } else { 2 };
            let _ = writeln!(out, "  {e_sh} = shl i32 {e_sub}, {e_shift_amt}");
            let _ = writeln!(out, "  {norm} = or i32 {e_sh}, {m_and}");
            let b1 = self.vreg();
            let b2 = self.vreg();
            let out32 = self.vreg();
            let out8 = self.vreg();
            let _ = writeln!(out, "  {b1} = select i1 {e_zero}, i32 0, i32 {norm}");
            let _ = writeln!(out, "  {b2} = select i1 {e_ovf}, i32 {sat_val}, i32 {b1}");
            let _ = writeln!(out, "  {out32} = or i32 {b2}, {s_bit}");
            let _ = writeln!(out, "  {out8} = trunc i32 {out32} to i8");
            return Ok((out8, NativeTy::U8));
        }
        if name == "f8e4m3_to_f32" || name == "f8e5m2_to_f32" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(b: u8) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::U8), ctx, out)?;
            let b8 = self.coerce(&v, &vt, &NativeTy::U8, out)?;
            let b32 = self.vreg();
            let _ = writeln!(out, "  {b32} = zext i8 {b8} to i32");
            let sign = self.vreg();
            let _ = writeln!(out, "  {sign} = shl i32 {b32}, 24");
            let s32 = self.vreg();
            let _ = writeln!(out, "  {s32} = and i32 {sign}, -2147483648");
            let (e_shift, e_mask, bias_diff, m_mask, m_shift) = if name == "f8e4m3_to_f32" {
                (3, 15, 120, 7, 20)
            } else {
                (2, 31, 112, 3, 21)
            };
            let es = self.vreg();
            let eb = self.vreg();
            let is_z = self.vreg();
            let e_add = self.vreg();
            let e_pos = self.vreg();
            let m_raw = self.vreg();
            let m_pos = self.vreg();
            let body = self.vreg();
            let full = self.vreg();
            let z_full = self.vreg();
            let f = self.vreg();
            let _ = writeln!(out, "  {es} = lshr i32 {b32}, {e_shift}");
            let _ = writeln!(out, "  {eb} = and i32 {es}, {e_mask}");
            let _ = writeln!(out, "  {is_z} = icmp eq i32 {eb}, 0");
            let _ = writeln!(out, "  {e_add} = add i32 {eb}, {bias_diff}");
            let _ = writeln!(out, "  {e_pos} = shl i32 {e_add}, 23");
            let _ = writeln!(out, "  {m_raw} = and i32 {b32}, {m_mask}");
            let _ = writeln!(out, "  {m_pos} = shl i32 {m_raw}, {m_shift}");
            let _ = writeln!(out, "  {body} = or i32 {e_pos}, {m_pos}");
            let _ = writeln!(out, "  {full} = select i1 {is_z}, i32 0, i32 {body}");
            let _ = writeln!(out, "  {z_full} = or i32 {full}, {s32}");
            let _ = writeln!(out, "  {f} = bitcast i32 {z_full} to float");
            return Ok((f, NativeTy::F32));
        }
        if name == "pack_i4" {
            if args.len() != 2 {
                return Err("@gpu: gpu.pack_i4(lo, hi) expects 2 args".into());
            }
            let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let a32 = self.coerce(&a, &at, &NativeTy::I32, out)?;
            let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
            let b32 = self.coerce(&b, &bt, &NativeTy::I32, out)?;
            let lo = self.vreg();
            let hi = self.vreg();
            let hs = self.vreg();
            let pk = self.vreg();
            let res = self.vreg();
            let _ = writeln!(out, "  {lo} = and i32 {a32}, 15");
            let _ = writeln!(out, "  {hi} = and i32 {b32}, 15");
            let _ = writeln!(out, "  {hs} = shl i32 {hi}, 4");
            let _ = writeln!(out, "  {pk} = or i32 {lo}, {hs}");
            let _ = writeln!(out, "  {res} = trunc i32 {pk} to i8");
            return Ok((res, NativeTy::U8));
        }
        if name == "unpack_i4_lo" || name == "unpack_i4_hi" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(packed: u8) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::U8), ctx, out)?;
            let b8 = self.coerce(&v, &vt, &NativeTy::U8, out)?;
            let b32 = self.vreg();
            let sh = self.vreg();
            let res = self.vreg();
            let sh_amt = if name == "unpack_i4_lo" { 28 } else { 24 };
            let _ = writeln!(out, "  {b32} = zext i8 {b8} to i32");
            let _ = writeln!(out, "  {sh} = shl i32 {b32}, {sh_amt}");
            let _ = writeln!(out, "  {res} = ashr i32 {sh}, 28");
            return Ok((res, NativeTy::I32));
        }
        if name == "load_f32x4" || name == "store_f32x4" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(ptr_a, ptr_b) expects 2 args"));
            }
            let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pa = self.coerce(&a, &at, &NativeTy::Ptr(None), out)?;
            let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pb = self.coerce(&b, &bt, &NativeTy::Ptr(None), out)?;
            let vec = self.vreg();
            if name == "load_f32x4" {
                let _ = writeln!(out, "  {vec} = load <4 x float>, ptr {pa}, align 16");
                let _ = writeln!(out, "  store <4 x float> {vec}, ptr {pb}, align 16");
            } else {
                let _ = writeln!(out, "  {vec} = load <4 x float>, ptr {pb}, align 16");
                let _ = writeln!(out, "  store <4 x float> {vec}, ptr {pa}, align 16");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "load_f16x2" {
            if args.len() != 2 {
                return Err("@gpu: gpu.load_f16x2(src: *f16, dst2: *f32) expects 2 args".into());
            }
            let (s, st) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let ps = self.coerce(&s, &st, &NativeTy::Ptr(None), out)?;
            let (d, dt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pd = self.coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
            let hv = self.vreg();
            let fv = self.vreg();
            let _ = writeln!(out, "  {hv} = load <2 x half>, ptr {ps}, align 4");
            let _ = writeln!(out, "  {fv} = fpext <2 x half> {hv} to <2 x float>");
            let _ = writeln!(out, "  store <2 x float> {fv}, ptr {pd}, align 8");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "store_f16x2" {
            if args.len() != 3 {
                return Err("@gpu: gpu.store_f16x2(dst: *f16, a: f32, b: f32) expects 3 args".into());
            }
            let (d, dt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pd = self.coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
            let (a, at) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
            let af = self.coerce(&a, &at, &NativeTy::F32, out)?;
            let (b, bt) = self.gen_expr(&args[2], Some(&NativeTy::F32), ctx, out)?;
            let bf = self.coerce(&b, &bt, &NativeTy::F32, out)?;
            let ha = self.vreg();
            let hb = self.vreg();
            let v0 = self.vreg();
            let v1 = self.vreg();
            let _ = writeln!(out, "  {ha} = fptrunc float {af} to half");
            let _ = writeln!(out, "  {hb} = fptrunc float {bf} to half");
            let _ = writeln!(out, "  {v0} = insertelement <2 x half> undef, half {ha}, i32 0");
            let _ = writeln!(out, "  {v1} = insertelement <2 x half> {v0}, half {hb}, i32 1");
            let _ = writeln!(out, "  store <2 x half> {v1}, ptr {pd}, align 4");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_ca" || name == "cp_async_cg" {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(smem_dst, gmem_src, bytes) expects 3 args"));
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let dst = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let (sp, spt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let src = self.coerce(&sp, &spt, &NativeTy::Ptr(None), out)?;
            let nbytes = if let Expr::Int(n) = args[2] { n } else { 16 };
            let cache = if name == "cp_async_cg" { "cg" } else { "ca" };
            let sreg = self.vreg();
            let _ = writeln!(
                out,
                "  {sreg} = call i32 asm \"cvta.to.shared.u64 $0, $1;\", \"=l,l\"(ptr {dst})"
            );
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"cp.async.{cache}.shared.global [$0], [$1], {nbytes};\", \"r,l\"(i32 {sreg}, ptr {src})"
            );
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_commit" {
            if !args.is_empty() {
                return Err("@gpu: gpu.cp_async_commit() expects 0 args".into());
            }
            out.push_str("  call void asm sideeffect \"cp.async.commit_group;\", \"\"()\n");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_wait" {
            if args.len() != 1 {
                return Err("@gpu: gpu.cp_async_wait(n) expects 1 arg".into());
            }
            if let Expr::Int(0) = args[0] {
                out.push_str("  call void asm sideeffect \"cp.async.wait_all;\", \"\"()\n");
            } else if let Expr::Int(n) = args[0] {
                let _ = writeln!(out, "  call void asm sideeffect \"cp.async.wait_group {n};\", \"\"()");
            } else {
                out.push_str("  call void asm sideeffect \"cp.async.wait_all;\", \"\"()\n");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if let Some(rest) = name.strip_prefix("atomic_") {
            if let Some((op_raw, ty_raw)) = rest.rsplit_once('_') {
                let elem = match ty_raw {
                    "i32" => NativeTy::I32,
                    "u32" => NativeTy::U32,
                    "i64" => NativeTy::I64,
                    "u64" => NativeTy::U64,
                    "f32" => NativeTy::F32,
                    "f64" => NativeTy::F64,
                    _ => return Err(format!("@gpu: unsupported atomic type '{ty_raw}' in gpu.{name}")),
                };
                if op_raw == "cas" {
                    if args.len() != 3 {
                        return Err(format!("@gpu: gpu.{name}(ptr, cmp, new) expects 3 args"));
                    }
                    let (p, pt) = self.gen_expr(&args[0], None, ctx, out)?;
                    let ptr = self.coerce(&p, &pt, &NativeTy::Ptr(Some(Box::new(elem.clone()))), out)?;
                    let (c, ct) = self.gen_expr(&args[1], Some(&elem), ctx, out)?;
                    let cv = self.coerce(&c, &ct, &elem, out)?;
                    let (n, nt) = self.gen_expr(&args[2], Some(&elem), ctx, out)?;
                    let nv = self.coerce(&n, &nt, &elem, out)?;
                    let pair = self.vreg();
                    let old = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {pair} = cmpxchg ptr {ptr}, {} {cv}, {} {nv} monotonic monotonic",
                        elem.llty(),
                        elem.llty()
                    );
                    let _ = writeln!(out, "  {old} = extractvalue {{ {}, i1 }} {pair}, 0", elem.llty());
                    return Ok((old, elem));
                }
                let llvm_op = match (op_raw, elem.is_float(), elem.is_unsigned()) {
                    ("add", true, _) => "fadd",
                    ("add", false, _) => "add",
                    ("sub", true, _) => "fsub",
                    ("sub", false, _) => "sub",
                    ("min", false, false) => "min",
                    ("min", false, true) => "umin",
                    ("max", false, false) => "max",
                    ("max", false, true) => "umax",
                    ("and", false, _) => "and",
                    ("or", false, _) => "or",
                    ("xor", false, _) => "xor",
                    ("xchg", false, _) => "xchg",
                    _ => return Err(format!("@gpu: unsupported atomic intrinsic 'gpu.{name}'")),
                };
                if args.len() != 2 {
                    return Err(format!("@gpu: gpu.{name}(ptr, val) expects 2 args"));
                }
                let (p, pt) = self.gen_expr(&args[0], None, ctx, out)?;
                let ptr = self.coerce(&p, &pt, &NativeTy::Ptr(Some(Box::new(elem.clone()))), out)?;
                let (v, vt) = self.gen_expr(&args[1], Some(&elem), ctx, out)?;
                let cv = self.coerce(&v, &vt, &elem, out)?;
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = atomicrmw {llvm_op} ptr {ptr}, {} {cv} monotonic",
                    elem.llty()
                );
                return Ok((r, elem));
            }
        }
        if self.backend == GpuBackend::Rocm {
            let amd = match name {
                "thread_x" => "llvm.amdgcn.workitem.id.x",
                "thread_y" => "llvm.amdgcn.workitem.id.y",
                "thread_z" => "llvm.amdgcn.workitem.id.z",
                "block_x" => "llvm.amdgcn.workgroup.id.x",
                "block_y" => "llvm.amdgcn.workgroup.id.y",
                "block_z" => "llvm.amdgcn.workgroup.id.z",
                "warp_size" => {
                    return Ok(("64".into(), NativeTy::I32));
                }
                "lane_id" => {
                    self.need("llvm.amdgcn.mbcnt.lo", "i32 @llvm.amdgcn.mbcnt.lo(i32, i32) readnone");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i32 @llvm.amdgcn.mbcnt.lo(i32 -1, i32 0)");
                    return Ok((r, NativeTy::I32));
                }
                "block_dim_x" | "block_dim_y" | "block_dim_z" | "grid_dim_x" | "grid_dim_y"
                | "grid_dim_z" => {
                    return Ok(("1".into(), NativeTy::I32));
                }
                _ => return Err(format!("@gpu(rocm): unknown intrinsic gpu.{name}")),
            };
            self.need(amd, &format!("i32 @{amd}() readnone"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i32 @{amd}()");
            return Ok((r, NativeTy::I32));
        }
        let sreg = match name {
            "thread_x" => "llvm.nvvm.read.ptx.sreg.tid.x",
            "thread_y" => "llvm.nvvm.read.ptx.sreg.tid.y",
            "thread_z" => "llvm.nvvm.read.ptx.sreg.tid.z",
            "block_x" => "llvm.nvvm.read.ptx.sreg.ctaid.x",
            "block_y" => "llvm.nvvm.read.ptx.sreg.ctaid.y",
            "block_z" => "llvm.nvvm.read.ptx.sreg.ctaid.z",
            "block_dim_x" => "llvm.nvvm.read.ptx.sreg.ntid.x",
            "block_dim_y" => "llvm.nvvm.read.ptx.sreg.ntid.y",
            "block_dim_z" => "llvm.nvvm.read.ptx.sreg.ntid.z",
            "grid_dim_x" => "llvm.nvvm.read.ptx.sreg.nctaid.x",
            "grid_dim_y" => "llvm.nvvm.read.ptx.sreg.nctaid.y",
            "grid_dim_z" => "llvm.nvvm.read.ptx.sreg.nctaid.z",
            "lane_id" => "llvm.nvvm.read.ptx.sreg.laneid",
            "warp_size" => "llvm.nvvm.read.ptx.sreg.warpsize",
            _ => return Err(format!("@gpu: unknown intrinsic gpu.{name}")),
        };
        self.need(sreg, &format!("i32 @{sreg}() readnone"));
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = call i32 @{sreg}()");
        Ok((r, NativeTy::I32))
    }

    pub(super) fn asm_ret_ty(constraints: &str) -> NativeTy {
        let first = constraints.split(',').next().unwrap_or("").trim();
        if first.starts_with("=f") {
            NativeTy::F32
        } else if first.starts_with("=d") {
            NativeTy::F64
        } else if first.starts_with("=h") {
            NativeTy::U16
        } else if first.starts_with("=l") {
            NativeTy::I64
        } else {
            NativeTy::I32
        }
    }

    pub(super) fn gen_gpu_math(
        &mut self,
        name: &str,
        args: &[Expr],
        hint: Option<&NativeTy>,
        ctx: &mut GpuCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let arg0_f64 = args
            .first()
            .is_some_and(|a| matches!(self.infer_ty(a, ctx), Ok(NativeTy::F64)));
        let is_f64 = matches!(hint, Some(NativeTy::F64)) || arg0_f64;
        let ty = if is_f64 { NativeTy::F64 } else { NativeTy::F32 };
        let ll = ty.llty();
        let suf = if is_f64 { "f64" } else { "f32" };
        let fm = if ctx.fastmath { " fast" } else { "" };
        match name {
            "fma" if args.len() == 3 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&ty), ctx, out)?;
                let (c, ct) = self.gen_expr(&args[2], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let bc = self.coerce(&b, &bt, &ty, out)?;
                let cc = self.coerce(&c, &ct, &ty, out)?;
                let sym = format!("llvm.fma.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll}, {ll}, {ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac}, {ll} {bc}, {ll} {cc})");
                Ok((r, ty))
            }
            "min" | "max" if args.len() == 2 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let bc = self.coerce(&b, &bt, &ty, out)?;
                let op = if name == "min" { "minnum" } else { "maxnum" };
                let sym = format!("llvm.{op}.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll}, {ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac}, {ll} {bc})");
                Ok((r, ty))
            }
            "rsqrt" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                if !is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call float asm \"rsqrt.approx.f32 $0, $1;\", \"=f,f\"(float {ac})"
                    );
                    Ok((r, NativeTy::F32))
                } else {
                    self.need("llvm.sqrt.f64", "double @llvm.sqrt.f64(double)");
                    let s = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {s} = call{fm} double @llvm.sqrt.f64(double {ac})");
                    let _ = writeln!(out, "  {r} = fdiv{fm} double 1.0, {s}");
                    Ok((r, NativeTy::F64))
                }
            }
            "pow" if args.len() == 2 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                let bc = self.coerce(&b, &bt, &NativeTy::F32, out)?;
                let l2 = self.vreg();
                let prod = self.vreg();
                let e2 = self.vreg();
                let _ = writeln!(out, "  {l2} = call float asm \"lg2.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                let _ = writeln!(out, "  {prod} = fmul{fm} float {bc}, {l2}");
                let _ = writeln!(out, "  {e2} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {prod})");
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {e2} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((e2, NativeTy::F32))
                }
            }
            "tanh" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                self.need("llvm.fabs.f32", "float @llvm.fabs.f32(float)");
                let ax = self.vreg();
                let sc = self.vreg();
                let ex = self.vreg();
                let num = self.vreg();
                let den = self.vreg();
                let q = self.vreg();
                let is_neg = self.vreg();
                let neg_q = self.vreg();
                let res32 = self.vreg();
                let _ = writeln!(out, "  {ax} = call{fm} float @llvm.fabs.f32(float {ac})");
                let _ = writeln!(out, "  {sc} = fmul{fm} float {ax}, 0xC007154760000000");
                let _ = writeln!(out, "  {ex} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {sc})");
                let _ = writeln!(out, "  {num} = fsub{fm} float 1.0, {ex}");
                let _ = writeln!(out, "  {den} = fadd{fm} float 1.0, {ex}");
                let _ = writeln!(out, "  {q} = fdiv{fm} float {num}, {den}");
                let _ = writeln!(out, "  {is_neg} = fcmp olt float {ac}, 0.0");
                let _ = writeln!(out, "  {neg_q} = fneg{fm} float {q}");
                let _ = writeln!(out, "  {res32} = select i1 {is_neg}, float {neg_q}, float {q}");
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {res32} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((res32, NativeTy::F32))
                }
            }
            "sin" | "cos" | "exp" | "log" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                let res32 = match name {
                    "sin" => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call float asm \"sin.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        r
                    }
                    "cos" => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call float asm \"cos.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        r
                    }
                    "exp" => {
                        let scaled = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {scaled} = fmul{fm} float {ac}, 0x3FF7154760000000");
                        let _ = writeln!(out, "  {r} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {scaled})");
                        r
                    }
                    _ => {
                        let l2 = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {l2} = call float asm \"lg2.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        let _ = writeln!(out, "  {r} = fmul{fm} float {l2}, 0x3FE62E4300000000");
                        r
                    }
                };
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {res32} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((res32, NativeTy::F32))
                }
            }
            "sqrt" | "abs" | "floor" | "ceil" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let intr = match name {
                    "sqrt" => "sqrt",
                    "abs" => "fabs",
                    "floor" => "floor",
                    _ => "ceil",
                };
                let sym = format!("llvm.{intr}.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac})");
                Ok((r, ty))
            }
            _ => Err(format!("@gpu: unsupported math.{name}")),
        }
    }
}
