//! C memory: field and pointer access, `mem` calls and atomics.

use super::*;

impl LlvmGen {
    /// Compute the effective byte address of a resolved C pointer/struct/array
    /// access: 64-bit base + dynamic scaled indices + constant offset.
    pub(super) fn gen_caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let b = self.gen_expr(&acc.base, ctx, out)?;
        let addr_i = self.unbox_addr(&b, out);
        // A null base reports `null pointer dereference`, as in the
        // interpreter. Without the check a provably null load is UB that
        // LLVM deletes, and the program carried on silently (SYS-12).
        self.need("lumen_null_deref", "void @lumen_null_deref() noreturn cold");
        let isnull = self.vreg();
        let bad = self.label("pn_null");
        let ok = self.label("pn_ok");
        let _ = writeln!(out, "  {isnull} = icmp eq i64 {addr_i}, 0");
        let _ = writeln!(out, "  br i1 {isnull}, label %{bad}, label %{ok}");
        let _ = writeln!(out, "{bad}:\n  call void @lumen_null_deref()\n  unreachable\n{ok}:");
        let mut p = self.vreg();
        let _ = writeln!(out, "  {p} = inttoptr i64 {addr_i} to ptr");
        for (idx_expr, stride) in &acc.dyn_terms {
            let idx = if self.known_int(idx_expr, ctx) {
                self.eval_int(idx_expr, ctx, out)?
            } else {
                let iv = self.gen_expr(idx_expr, ctx, out)?;
                self.unbox_int(&iv, out)
            };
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
            let _ = writeln!(
                out,
                "  {next} = getelementptr i8, ptr {p}, i64 {}",
                acc.const_offset
            );
            p = next;
        }
        Ok(p)
    }

    pub(super) fn resolve_caccess_ty(&self, e: &Expr, ctx: &Ctx) -> Option<crate::cabi::CType> {
        crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
            .ok()
            .flatten()
            .filter(|acc| acc.bit_offset.is_none() && acc.by_value_root().is_none())
            .map(|acc| acc.ty)
    }

    pub(super) fn ctype_is_int_scalar(ty: &crate::cabi::CType) -> bool {
        use crate::cabi::CType;
        matches!(
            ty,
            CType::I8
                | CType::I16
                | CType::I32
                | CType::I64
                | CType::U8
                | CType::U16
                | CType::U32
                | CType::U64
                | CType::Ptr(_)
        )
    }

    /// `i1` that says whether a by-value C variable holds C memory.
    pub(super) fn gen_is_c_memory(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_is_c_memory", "i32 @lumen_is_c_memory(i64)");
        let base = self.gen_expr(&acc.base, ctx, out)?;
        let held = self.vreg();
        let bit = self.vreg();
        let _ = writeln!(out, "  {held} = call i32 @lumen_is_c_memory(i64 {base})");
        let _ = writeln!(out, "  {bit} = icmp ne i32 {held}, 0");
        Ok(bit)
    }

    /// Run `c` when a by-value C variable holds C memory, and otherwise
    /// `ordinary` with the variable treated as unannotated.
    pub(super) fn gen_by_what_it_holds(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        root: &str,
        ctx: &mut Ctx,
        out: &mut String,
        c: impl FnOnce(&mut Self, &mut Ctx, &mut String) -> Result<(), String>,
        ordinary: impl FnOnce(&mut Self, &mut Ctx, &mut String) -> Result<(), String>,
    ) -> Result<(), String> {
        let bit = self.gen_is_c_memory(acc, ctx, out)?;
        let (memory, value, done) = (self.label("c_mem"), self.label("c_val"), self.label("c_done"));
        let _ = writeln!(out, "  br i1 {bit}, label %{memory}, label %{value}\n{memory}:");
        c(self, ctx, out)?;
        let _ = writeln!(out, "  br label %{done}\n{value}:");
        let ty = ctx.var_types.remove(root);
        let res = ordinary(self, ctx, out);
        if let Some(ty) = ty {
            ctx.var_types.insert(root.to_string(), ty);
        }
        res?;
        let _ = writeln!(out, "  br label %{done}\n{done}:");
        Ok(())
    }

    /// Read the expression `e`, which resolved to the C access `acc`.
    pub(super) fn gen_caccess_read(
        &mut self,
        e: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_load(acc, ctx, out);
        };
        let slot = self.vreg();
        let _ = writeln!(out, "  {slot} = alloca i64");
        let store = |v: String, out: &mut String| {
            let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_load(acc, ctx, out).map(|v| store(v, out)),
            |g, ctx, out| g.gen_expr(e, ctx, out).map(|v| store(v, out)),
        )?;
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
        Ok(r)
    }

    pub(super) fn gen_caccess_load(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot read C aggregate as scalar".into());
        }
        let a = self.gen_caccess_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let raw = self.vreg();
            let _ = writeln!(out, "  {raw} = load{vol} {llty}, ptr {a}{align}");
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
            if matches!(acc.ty, CType::Bool) {
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i64 {masked}, 0");
                return Ok(self.box_bool(&c, out));
            }
            let final_v = if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s1} = shl i64 {masked}, {shift}");
                let s2 = self.vreg();
                let _ = writeln!(out, "  {s2} = ashr i64 {s1}, {shift}");
                s2
            } else {
                masked
            };
            return Ok(self.box_int(&final_v, out));
        }
        match &acc.ty {
            CType::I8 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i8 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I16 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i16 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I32 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i32 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U8 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i8 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U16 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i16 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U32 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i32 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I64 | CType::U64 | CType::Ptr(_) | CType::FnPtr => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i64, ptr {a}{align}");
                Ok(self.box_int(&v, out))
            }
            CType::F16 | CType::Bf16 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let ht = if matches!(acc.ty, CType::F16) { "half" } else { "bfloat" };
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} {ht}, ptr {a}{align}");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext {ht} {v} to double");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                Ok(r)
            }
            CType::F32 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} float, ptr {a}{align}");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext float {v} to double");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                Ok(r)
            }
            CType::F64 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} double, ptr {a}{align}");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {v})");
                Ok(r)
            }
            CType::Bool => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i8 {v}, 0");
                Ok(self.box_bool(&c, out))
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
    }

    pub(super) fn gen_caccess_store(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot write C aggregate as scalar".into());
        }
        let a = self.gen_caccess_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let nval = if matches!(acc.ty, CType::Bool) {
                self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                let z = self.vreg();
                let _ = writeln!(out, "  {z} = zext i1 {c} to i64");
                z
            } else {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                n
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            let mval = self.vreg();
            let _ = writeln!(out, "  {mval} = and i64 {nval}, {mask}");
            let sval = if bit_pos != 0 {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = shl i64 {mval}, {bit_pos}");
                s
            } else {
                mval
            };
            let cur_raw = self.vreg();
            let _ = writeln!(out, "  {cur_raw} = load{vol} {llty}, ptr {a}{align}");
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
            let _ = writeln!(out, "  store{vol} {llty} {to_store}, ptr {a}{align}");
            return Ok(());
        }
        match &acc.ty {
            CType::F16 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let h = self.vreg();
                let _ = writeln!(out, "  {h} = fptrunc float {f} to half");
                let _ = writeln!(out, "  store{vol} half {h}, ptr {a}{align}");
            }
            CType::Bf16 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let u = self.vreg();
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let h = self.vreg();
                let _ = writeln!(out, "  {h} = bitcast i16 {u} to bfloat");
                let _ = writeln!(out, "  store{vol} bfloat {h}, ptr {a}{align}");
            }
            CType::F32 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let _ = writeln!(out, "  store{vol} float {f}, ptr {a}{align}");
            }
            CType::F64 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let _ = writeln!(out, "  store{vol} double {d}, ptr {a}{align}");
            }
            CType::Bool => {
                self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                let b = self.vreg();
                let _ = writeln!(out, "  {b} = zext i1 {c} to i8");
                let _ = writeln!(out, "  store{vol} i8 {b}, ptr {a}{align}");
            }
            CType::I8 | CType::I16 | CType::I32 | CType::U8 | CType::U16 | CType::U32 => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let llty = match &acc.ty {
                    CType::I8 | CType::U8 => "i8",
                    CType::I16 | CType::U16 => "i16",
                    _ => "i32",
                };
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = trunc i64 {n} to {llty}");
                let _ = writeln!(out, "  store{vol} {llty} {t}, ptr {a}{align}");
            }
            CType::I64 | CType::U64 => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
            }
            CType::Ptr(_) | CType::FnPtr => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }

    /// Store the boxed value `v` to `target`, which resolved to `acc`.
    pub(super) fn gen_caccess_write(
        &mut self,
        target: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_store(acc, v, ctx, out);
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_store(acc, v, ctx, out),
            |g, ctx, out| g.gen_assign(target, v, ctx, out),
        )
    }

    pub(super) fn gen_caccess_store_expr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        value: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot write C aggregate as scalar".into());
        }
        if acc.bit_offset.is_some() {
            let v = self.gen_expr(value, ctx, out)?;
            return self.gen_caccess_store(acc, &v, ctx, out);
        }
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        match &acc.ty {
            CType::F32 | CType::F64 if self.known_float(value, ctx) => {
                let d = self.eval_float(value, ctx, out)?;
                let a = self.gen_caccess_addr(acc, ctx, out)?;
                if matches!(acc.ty, CType::F32) {
                    let f = self.vreg();
                    let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                    let _ = writeln!(out, "  store{vol} float {f}, ptr {a}{align}");
                } else {
                    let _ = writeln!(out, "  store{vol} double {d}, ptr {a}{align}");
                }
                Ok(())
            }
            ty if Self::ctype_is_int_scalar(ty) && self.known_int(value, ctx) => {
                let n = self.eval_int(value, ctx, out)?;
                let a = self.gen_caccess_addr(acc, ctx, out)?;
                match ty {
                    CType::I8 | CType::U8 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i8");
                        let _ = writeln!(out, "  store{vol} i8 {t}, ptr {a}{align}");
                    }
                    CType::I16 | CType::U16 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i16");
                        let _ = writeln!(out, "  store{vol} i16 {t}, ptr {a}{align}");
                    }
                    CType::I32 | CType::U32 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i32");
                        let _ = writeln!(out, "  store{vol} i32 {t}, ptr {a}{align}");
                    }
                    CType::I64 | CType::U64 | CType::Ptr(_) => {
                        let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
                    }
                    _ => unreachable!(),
                }
                Ok(())
            }
            _ => {
                let v = self.gen_expr(value, ctx, out)?;
                self.gen_caccess_store(acc, &v, ctx, out)
            }
        }
    }

    pub(super) fn gen_mem_ptr(&mut self, addr: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        let av = self.gen_expr(addr, ctx, out)?;
        let raw_addr = self.unbox_int(&av, out);
        let p = self.vreg();
        let _ = writeln!(out, "  {p} = inttoptr i64 {raw_addr} to ptr");
        Ok(p)
    }

    pub(super) fn gen_mem_int_arg(
        &mut self,
        e: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if self.known_int(e, ctx) {
            self.eval_int(e, ctx, out)
        } else {
            let v = self.gen_expr(e, ctx, out)?;
            Ok(self.unbox_int(&v, out))
        }
    }

    pub(super) fn gen_mem_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        match name {
            "alloc" | "realloc" | "free" | "cmp" | "alloc_aligned" | "free_aligned"
            | "virtual_alloc" | "virtual_free" | "protect" | "mmap_ro" | "mmap_rw"
            | "mmap_size" | "munmap" => {
                let mut argvals = Vec::with_capacity(args.len());
                for a in args {
                    argvals.push(self.gen_expr(a, ctx, out)?);
                }
                let sym = format!("lumen_mem_{name}");
                self.need_call(&sym, argvals.len());
                let sig = argvals
                    .iter()
                    .map(|v| format!("i64 {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
                return Ok(r);
            }
            "zero" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memset.p0.i64",
                    "void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 0, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "ptr_add" => {
                let bv = self.gen_expr(&args[0], ctx, out)?;
                let base = self.unbox_int(&bv, out);
                let off = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let sum = self.vreg();
                let _ = writeln!(out, "  {sum} = add i64 {base}, {off}");
                return Ok(self.box_int(&sum, out));
            }
            "ptr_sub" => {
                let av = self.gen_expr(&args[0], ctx, out)?;
                let bv = self.gen_expr(&args[1], ctx, out)?;
                let a_raw = self.unbox_int(&av, out);
                let b_raw = self.unbox_int(&bv, out);
                let diff = self.vreg();
                let _ = writeln!(out, "  {diff} = sub i64 {a_raw}, {b_raw}");
                return Ok(self.box_int(&diff, out));
            }
            "null" => return Ok("9221401712017801216".to_string()),
            "fence" => {
                out.push_str("  fence seq_cst\n");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "copy" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let sp = self.gen_mem_ptr(&args[1], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[2], ctx, out)?;
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memmove.p0.p0.i64",
                    "void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memmove.p0.p0.i64(ptr {dp}, ptr {sp}, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "set" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let b = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[2], ctx, out)?;
                let b8 = self.vreg();
                let _ = writeln!(out, "  {b8} = trunc i64 {b} to i8");
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memset.p0.i64",
                    "void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 {b8}, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            _ => {}
        }

        if let Some(ty) = name
            .strip_prefix("vread_")
            .or_else(|| name.strip_prefix("read_"))
        {
            let volatile = name.starts_with("vread_");
            let vol = if volatile { " volatile" } else { "" };
            let align = if volatile { "" } else { ", align 1" };
            let p = self.gen_mem_ptr(&args[0], ctx, out)?;
            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
            let r = self.vreg();
            match ty {
                "i8" | "u8" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i8, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i8" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i8 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i16" | "u16" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i16, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i16" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i16 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i32" | "u32" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i32, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i32" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i32 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i64" | "u64" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {v})");
                }
                "ptr" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {v})");
                }
                "f32" => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} float, ptr {p}{align}");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext float {v} to double");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                }
                "f64" => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} double, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {v})");
                }
                _ => return Err(format!("native mem: no fn '{name}'")),
            }
            return Ok(r);
        }

        if let Some(ty) = name
            .strip_prefix("vwrite_")
            .or_else(|| name.strip_prefix("write_"))
        {
            let volatile = name.starts_with("vwrite_");
            let vol = if volatile { " volatile" } else { "" };
            let align = if volatile { "" } else { ", align 1" };
            let p = self.gen_mem_ptr(&args[0], ctx, out)?;
            let val = self.gen_expr(&args[1], ctx, out)?;
            match ty {
                "i8" | "u8" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i8");
                    let _ = writeln!(out, "  store{vol} i8 {t}, ptr {p}{align}");
                }
                "i16" | "u16" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i16");
                    let _ = writeln!(out, "  store{vol} i16 {t}, ptr {p}{align}");
                }
                "i32" | "u32" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i32");
                    let _ = writeln!(out, "  store{vol} i32 {t}, ptr {p}{align}");
                }
                "i64" | "u64" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let _ = writeln!(out, "  store{vol} i64 {n}, ptr {p}{align}");
                }
                "ptr" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let _ = writeln!(out, "  store{vol} i64 {n}, ptr {p}{align}");
                }
                "f32" => {
                    self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {val})");
                    let f = self.vreg();
                    let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                    let _ = writeln!(out, "  store{vol} float {f}, ptr {p}{align}");
                }
                "f64" => {
                    self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {val})");
                    let _ = writeln!(out, "  store{vol} double {d}, ptr {p}{align}");
                }
                _ => return Err(format!("native mem: no fn '{name}'")),
            }
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }

        Err(format!("native mem: no fn '{name}'"))
    }

    pub(super) fn gen_atomic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if matches!(name, "fence" | "fence_seq_cst") {
            out.push_str("  fence seq_cst\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "fence_acquire" {
            out.push_str("  fence acquire\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "fence_release" {
            out.push_str("  fence release\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        let is32 = name.ends_with("_u32") || name.ends_with("_i32");
        let is_unsigned = name.ends_with("_u32") || name.ends_with("_u64");
        let llty = if is32 { "i32" } else { "i64" };
        let align = if is32 { 4 } else { 8 };
        let p = self.gen_mem_ptr(&args[0], ctx, out)?;
        if name.starts_with("load_") {
            let v = self.vreg();
            let _ = writeln!(out, "  {v} = load atomic {llty}, ptr {p} acquire, align {align}");
            let r64 = if is32 {
                let x = self.vreg();
                let ext = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {x} = {ext} i32 {v} to i64");
                x
            } else {
                v
            };
            return Ok(self.box_int(&r64, out));
        }
        if name.starts_with("store_") {
            let v64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
            let sv = if is32 {
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = trunc i64 {v64} to i32");
                t
            } else {
                v64
            };
            let _ = writeln!(out, "  store atomic {llty} {sv}, ptr {p} release, align {align}");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name.starts_with("cas_") {
            let e64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
            let d64 = self.gen_mem_int_arg(&args[2], ctx, out)?;
            let (ev, dv) = if is32 {
                let t1 = self.vreg();
                let t2 = self.vreg();
                let _ = writeln!(out, "  {t1} = trunc i64 {e64} to i32");
                let _ = writeln!(out, "  {t2} = trunc i64 {d64} to i32");
                (t1, t2)
            } else {
                (e64, d64)
            };
            let pair = self.vreg();
            let ok = self.vreg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {llty} {ev}, {llty} {dv} seq_cst seq_cst, align {align}"
            );
            let _ = writeln!(out, "  {ok} = extractvalue {{ {llty}, i1 }} {pair}, 1");
            return Ok(self.box_bool(&ok, out));
        }
        let op = if name.starts_with("xchg_") {
            "xchg"
        } else if name.starts_with("add_") || name.starts_with("fetch_add_") {
            "add"
        } else if name.starts_with("sub_") || name.starts_with("fetch_sub_") {
            "sub"
        } else if name.starts_with("fetch_and_") {
            "and"
        } else if name.starts_with("fetch_or_") {
            "or"
        } else if name.starts_with("fetch_xor_") {
            "xor"
        } else {
            return Err(format!("native atomic: no fn '{name}'"));
        };
        let v64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
        let av = if is32 {
            let t = self.vreg();
            let _ = writeln!(out, "  {t} = trunc i64 {v64} to i32");
            t
        } else {
            v64
        };
        let old = self.vreg();
        let _ = writeln!(
            out,
            "  {old} = atomicrmw {op} ptr {p}, {llty} {av} seq_cst, align {align}"
        );
        let r64 = if is32 {
            let x = self.vreg();
            let ext = if is_unsigned { "zext" } else { "sext" };
            let _ = writeln!(out, "  {x} = {ext} i32 {old} to i64");
            x
        } else {
            old
        };
        Ok(self.box_int(&r64, out))
    }
}
