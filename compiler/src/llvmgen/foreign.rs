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
        let lib = self.extern_libs.get(&ef.local).cloned().unwrap_or_default();
        // The value and the raw bits of every variadic argument.
        let mut tail: Vec<(String, String)> = Vec::new();
        let mut kinds_known = true;
        for (i, a) in args.iter().enumerate() {
            let av = self.gen_expr(a, ctx, out)?;
            let what = crate::ffi_descriptor::argument_text(&lib, ef, i);
            let (llty, reg): (String, String) = if let Some(p) = ef.params.get(i) {
                match &p.ty {
                    Type::Named(n) if n == "f16" => {
                        self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                        let raw = self.ffi_arg("argf32", &av, &what, out);
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_f16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "bf16" => {
                        self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                        let raw = self.ffi_arg("argf32", &av, &what, out);
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "f32" => {
                        let raw = self.ffi_arg("argf32", &av, &what, out);
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        ("float".into(), f)
                    }
                    Type::Named(n) if n == "f64" => {
                        let raw = self.ffi_arg("argdouble", &av, &what, out);
                        let d = self.vreg();
                        let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                        ("double".into(), d)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => {
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i8");
                        ("i8".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => {
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i16");
                        ("i16".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => {
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i32");
                        ("i32".into(), x)
                    }
                    Type::Ptr(_) => {
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
                        let ptr_r = self.vreg();
                        let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                        ("ptr".into(), ptr_r)
                    }
                    Type::Named(n) if matches!(n.as_str(), "ptr" | "str") => {
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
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
                        let raw = self.ffi_arg(crate::ffi_descriptor::argument_converter(&p.ty), &av, &what, out);
                        ("i64".into(), raw)
                    }
                }
            } else if self.known_float(a, ctx) {
                let raw = self.ffi_arg("argdouble", &av, &what, out);
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                tail.push((av, raw));
                ("double".into(), d)
            } else if matches!(a, Expr::Str(_) | Expr::FStr(_)) {
                let raw = self.ffi_arg("argvar", &av, &what, out);
                let ptr_r = self.vreg();
                let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                tail.push((av, raw));
                ("ptr".into(), ptr_r)
            } else {
                // A float goes as its bits, which is right where a variadic
                // argument has one place for both kinds.
                let raw = self.ffi_arg("argvar", &av, &what, out);
                tail.push((av, raw.clone()));
                kinds_known = false;
                ("i64".into(), raw)
            };
            let by_value = matches!(ef.params.get(i).map(|p| &p.ty), Some(Type::Named(n)) if self.cabi.get(n).is_some());
            if !by_value && i < ef.params.len() {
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
        if let (false, Some(registers)) = (kinds_known, placer.variadic_registers()) {
            call_args.truncate(fixed_count);
            call_args.extend(self.sort_variadic(&tail, registers, out));
        }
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
            let who = self.dyn_str(&crate::ffi_descriptor::c_name(&lib, &ef.name));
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

    /// The variadic arguments `tail` for a target that passes integers and
    /// floats in separate registers, when only the running program knows which
    /// of them are floats. The runtime sorts them. The call then fills every
    /// free register of both kinds, so that the rest goes on the stack in order.
    fn sort_variadic(
        &mut self,
        tail: &[(String, String)],
        (ints, floats): (usize, usize),
        out: &mut String,
    ) -> Vec<String> {
        let n = tail.len();
        let words = ints + floats + n.saturating_sub(ints.min(floats));
        let (values, bits, sorted) = (self.vreg(), self.vreg(), self.vreg());
        let _ = writeln!(out, "  {values} = alloca [{n} x i64], align 8");
        let _ = writeln!(out, "  {bits} = alloca [{n} x i64], align 8");
        let _ = writeln!(out, "  {sorted} = alloca [{words} x i64], align 8");
        for (i, (value, raw)) in tail.iter().enumerate() {
            for (array, word) in [(&values, value), (&bits, raw)] {
                let slot = self.vreg();
                let _ = writeln!(out, "  {slot} = getelementptr i64, ptr {array}, i64 {i}");
                let _ = writeln!(out, "  store i64 {word}, ptr {slot}, align 8");
            }
        }
        self.need("lumen_ffi_sort_variadic", "void @lumen_ffi_sort_variadic(ptr, ptr, i64, ptr, i64, i64, i64)");
        let _ = writeln!(
            out,
            "  call void @lumen_ffi_sort_variadic(ptr {values}, ptr {bits}, i64 {n}, ptr {sorted}, i64 {words}, i64 {ints}, i64 {floats})"
        );
        let mut args = Vec::with_capacity(words);
        for i in 0..words {
            let (slot, word) = (self.vreg(), self.vreg());
            let ty = if (ints..ints + floats).contains(&i) { "double" } else { "i64" };
            let _ = writeln!(out, "  {slot} = getelementptr i64, ptr {sorted}, i64 {i}");
            let _ = writeln!(out, "  {word} = load {ty}, ptr {slot}, align 8");
            args.push(format!("{ty} {word}"));
        }
        args
    }

    /// The value of an argument, checked and converted by the runtime function
    /// `lumen_ffi_<how>_of`.
    fn ffi_arg(&mut self, how: &str, value: &str, what: &str, out: &mut String) -> String {
        self.checked(&format!("lumen_ffi_{how}_of"), "i64", value, what, out)
    }

    /// `value` as an LLVM `ty`, from a function of the runtime that refuses a
    /// value of the wrong type. `what` begins its message.
    pub(crate) fn checked(&mut self, f: &str, ty: &str, value: &str, what: &str, out: &mut String) -> String {
        self.need(f, &format!("{ty} @{f}(i64, ptr)"));
        let what = self.dyn_str(what);
        let raw = self.vreg();
        let _ = writeln!(out, "  {raw} = call {ty} @{f}(i64 {value}, ptr {what})");
        raw
    }

    /// The managed argument `%a<i>` of a `@nogc` function, converted into `r`.
    /// `what` is given for a number, which is checked.
    pub(crate) fn nogc_argument(&mut self, how: &str, r: &str, i: usize, what: Option<&str>, out: &mut String) {
        let mut f = format!("lumen_ffi_{how}");
        if let Some(what) = what {
            f.push_str("_of");
            self.need(&f, &format!("i64 @{f}(i64, ptr)"));
            let what = self.dyn_str(what);
            let _ = writeln!(out, "  {r} = call i64 @{f}(i64 %a{i}, ptr {what})");
        } else {
            self.need(&f, &format!("i64 @{f}(i64)"));
            let _ = writeln!(out, "  {r} = call i64 @{f}(i64 %a{i})");
        }
    }
}
