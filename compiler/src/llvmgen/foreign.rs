//! Calls to `extern` functions.

use super::*;

impl LlvmGen {
    pub(super) fn gen_ffi(
        &mut self,
        _name: &str,
        ef: &ExternFn,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if ef.is_variadic {
            if args.len() < ef.params.len() {
                return Err(format!(
                    "{} expects at least {} argument(s), got {}",
                    ef.name,
                    ef.params.len(),
                    args.len()
                ));
            }
        } else {
            self.check_arity(&ef.name, args.len(), ef.params.len())?;
        }
        let ret_struct = match &ef.ret {
            Type::Named(n) => self.cabi.get(n),
            _ => None,
        };
        let ret_struct_sz = ret_struct.map(|cs| cs.size);
        // None for a struct returned through a hidden pointer.
        let ret_struct_ty = ret_struct
            .and_then(|cs| crate::struct_abi::return_type(&self.target_triple, cs, &self.cabi));
        let sret_sz = ret_struct_sz.filter(|_| ret_struct_ty.is_none());
        let mut placer = crate::struct_abi::ArgPlacer::new(&self.target_triple, sret_sz.is_some());
        let mut param_lltys: Vec<String> = Vec::with_capacity(args.len() + 1);
        let mut call_args: Vec<String> = Vec::with_capacity(args.len() + 1);
        let sret_reg = if let Some(sz) = sret_sz {
            let sr = self.vreg();
            let arr_sz = sz.max(1);
            let _ = writeln!(out, "  {sr} = alloca [{arr_sz} x i8], align 8");
            param_lltys.push(format!("ptr sret([{arr_sz} x i8])"));
            call_args.push(format!("ptr sret([{arr_sz} x i8]) {sr}"));
            Some((sr, sz))
        } else {
            None
        };
        for (i, a) in args.iter().enumerate() {
            let av = self.gen_expr(a, ctx, out)?;
            let (llty, reg): (String, String) = if let Some(p) = ef.params.get(i) {
                match &p.ty {
                    Type::Named(n) if n == "f16" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_f16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "bf16" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "f32" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        ("float".into(), f)
                    }
                    Type::Named(n) if n == "f64" => {
                        self.need("lumen_ffi_argdouble", "i64 @lumen_ffi_argdouble(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argdouble(i64 {av})");
                        let d = self.vreg();
                        let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                        ("double".into(), d)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i8");
                        ("i8".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i16");
                        ("i16".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i32");
                        ("i32".into(), x)
                    }
                    Type::Ptr(_) => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let ptr_r = self.vreg();
                        let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                        ("ptr".into(), ptr_r)
                    }
                    Type::Named(n) if matches!(n.as_str(), "ptr" | "str") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let ptr_r = self.vreg();
                        let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                        ("ptr".into(), ptr_r)
                    }
                    Type::Named(n) if self.cabi.get(n).is_some() => {
                        let st = self.cabi.get(n).unwrap();
                        let sz = st.size;
                        let pty = placer.structure(st, &self.cabi);
                        self.need("lumen_ffi_struct_arg", "void @lumen_ffi_struct_arg(i64, ptr, i64, ptr)");
                        // A Lumen struct value is packed field by field; a cbuf
                        // or pointer is copied.
                        let desc = self.struct_desc(n).unwrap_or_else(|| "null".to_string());
                        let tmp = self.vreg();
                        let arr_sz = sz.max(16);
                        let _ = writeln!(out, "  {tmp} = alloca [{arr_sz} x i8], align 8");
                        if !pty.starts_with("ptr") {
                            let _ = writeln!(out, "  store {{ i64, i64 }} zeroinitializer, ptr {tmp}, align 8");
                        }
                        let _ = writeln!(
                            out,
                            "  call void @lumen_ffi_struct_arg(i64 {av}, ptr {tmp}, i64 {sz}, ptr {desc})"
                        );
                        if pty.starts_with("ptr") {
                            (pty, tmp)
                        } else {
                            let loaded = self.vreg();
                            let _ = writeln!(out, "  {loaded} = load {pty}, ptr {tmp}, align 8");
                            (pty, loaded)
                        }
                    }
                    _ => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        ("i64".into(), raw)
                    }
                }
            } else if self.known_float(a, ctx) {
                self.need("lumen_ffi_argdouble", "i64 @lumen_ffi_argdouble(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argdouble(i64 {av})");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                ("double".into(), d)
            } else if matches!(a, Expr::Str(_) | Expr::FStr(_)) {
                self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                let ptr_r = self.vreg();
                let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                ("ptr".into(), ptr_r)
            } else {
                self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                ("i64".into(), raw)
            };
            let by_value = matches!(ef.params.get(i).map(|p| &p.ty), Some(Type::Named(n)) if self.cabi.get(n).is_some());
            if !by_value {
                placer.scalar(&llty);
            }
            let extension = ef
                .params
                .get(i)
                .map_or("", |p| crate::struct_abi::type_extension(&self.target_triple, &p.ty));
            call_args.push(format!("{llty}{extension} {reg}"));
            param_lltys.push(llty);
        }

        let fixed_count = ef.params.len() + usize::from(sret_reg.is_some());
        let ret_llty: String = if sret_reg.is_some() {
            "void".into()
        } else if let Some(ty) = ret_struct_ty {
            ty
        } else {
            match &ef.ret {
                Type::Nil => "void",
                Type::Named(n) if matches!(n.as_str(), "f16" | "bf16") => "i16",
                Type::Named(n) if n == "f32" => "float",
                Type::Named(n) if n == "f64" => "double",
                Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => "i8",
                Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => "i16",
                Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => "i32",
                Type::Ptr(_) => "ptr",
                Type::Named(n) if n == "ptr" => "ptr",
                _ => "i64",
            }
            .into()
        };

        let decl_sig = if ef.is_variadic {
            let fixed_slice = &param_lltys[..fixed_count.min(param_lltys.len())];
            if fixed_slice.is_empty() {
                "...".to_string()
            } else {
                format!("{}, ...", fixed_slice.join(", "))
            }
        } else {
            param_lltys.join(", ")
        };
        self.need(&ef.name, &format!("{ret_llty} @{}({decl_sig})", ef.name));

        let args_str = call_args.join(", ");
        let call_head = if ef.is_variadic {
            format!("{ret_llty} ({decl_sig})")
        } else {
            ret_llty.clone()
        };

        if let Some((sr, sz)) = sret_reg {
            self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
            let _ = writeln!(out, "  call {call_head} @{}({args_str})", ef.name);
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_cbuf_new_copy(ptr {sr}, i64 {sz})");
            return Ok(r);
        }

        if ret_llty == "void" {
            let _ = writeln!(out, "  call void @{}({args_str})", ef.name);
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }

        let raw_ret = self.vreg();
        let _ = writeln!(out, "  {raw_ret} = call {call_head} @{}({args_str})", ef.name);
        if let Some(sz) = ret_struct_sz {
            self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
            let tmp = self.vreg();
            let _ = writeln!(out, "  {tmp} = alloca [{} x i64], align 8", sz.div_ceil(8).max(1));
            let _ = writeln!(out, "  store {ret_llty} {raw_ret}, ptr {tmp}, align 8");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_cbuf_new_copy(ptr {tmp}, i64 {sz})");
            return Ok(r);
        }
        if let Some(nullable) = crate::cabi::extern_str_return(&ef.ret) {
            self.need("lumen_ffi_retstr", "i64 @lumen_ffi_retstr(i64, ptr, i64)");
            let lib = self.extern_libs.get(&ef.name).map_or("", String::as_str);
            let who = self.dyn_str(&format!("{lib}!{}", ef.name));
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call i64 @lumen_ffi_retstr(i64 {raw_ret}, ptr {who}, i64 {})",
                i64::from(nullable)
            );
            return Ok(r);
        }
        let r = self.vreg();
        match &ef.ret {
            Type::Named(n) if n == "f16" => {
                self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let f = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {f} = call float @lumen_raw_f16_to_f32(i16 {raw_ret})");
                let _ = writeln!(out, "  {d} = fpext float {f} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "bf16" => {
                self.need("lumen_raw_bf16_to_f32", "float @lumen_raw_bf16_to_f32(i16)");
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let f = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {f} = call float @lumen_raw_bf16_to_f32(i16 {raw_ret})");
                let _ = writeln!(out, "  {d} = fpext float {f} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "f32" => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext float {raw_ret} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "f64" => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {raw_ret})");
            }
            Type::Named(n) if matches!(n.as_str(), "i8" | "i16" | "i32") => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let ext = self.vreg();
                let _ = writeln!(out, "  {ext} = sext {ret_llty} {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {ext})");
            }
            Type::Named(n) if matches!(n.as_str(), "u8" | "u16" | "u32") => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let ext = self.vreg();
                let _ = writeln!(out, "  {ext} = zext {ret_llty} {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {ext})");
            }
            Type::Named(n) if n == "bool" => {
                self.need("lumen_bool", "i64 @lumen_bool(i32)");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i8 {raw_ret}, 0");
                let z = self.vreg();
                let _ = writeln!(out, "  {z} = zext i1 {c} to i32");
                let _ = writeln!(out, "  {r} = call i64 @lumen_bool(i32 {z})");
            }
            Type::Ptr(_) => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
            }
            Type::Named(n) if n == "ptr" => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
            }
            _ => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {raw_ret})");
            }
        }
        Ok(r)
    }
}
