//! Functions exported to C, and the values they exchange.

use super::*;

impl LlvmGen {
    pub(super) fn gen_export_wrapper(&mut self, f: &ExportFn) -> String {
        self.need("llvm.frameaddress.p0", "ptr @llvm.frameaddress.p0(i32)");
        self.need("lumen_export_enter", "i32 @lumen_export_enter(ptr)");
        self.need("lumen_export_leave", "void @lumen_export_leave(ptr)");
        self.need("lumen_library_init", "i64 @lumen_library_init()");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        self.need("lumen_from_double", "i64 @lumen_from_double(double)");
        self.need("lumen_export_i64", "i64 @lumen_export_i64(i64)");
        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");

        let mut params: Vec<String> = Vec::new();
        let mut alias_params: Vec<String> = Vec::new();
        if let Some(sz) = f.sret_size {
            let arr_sz = sz.max(1);
            params.push(format!("ptr sret([{arr_sz} x i8]) %__sret"));
            alias_params.push("ptr".to_string());
        }
        for (i, p) in f.c_params.iter().enumerate() {
            params.push(format!("{} %p{i}", p.llvm_type));
            if p.llvm_type.starts_with("ptr ") {
                alias_params.push("ptr".to_string());
            } else {
                alias_params.push(p.llvm_type.clone());
            }
        }
        let ret_ty = if f.fallible {
            "i32".to_string()
        } else if f.sret_size.is_some() {
            "void".to_string()
        } else {
            match &f.ret {
                AbiRet::Void => "void".to_string(),
                AbiRet::Scalar(s) => s.llvm_name().to_string(),
                AbiRet::Str => "ptr".to_string(),
                AbiRet::Ptr(_) => "ptr".to_string(),
                AbiRet::Handle => "i64".to_string(),
                AbiRet::Struct(n, sz) => self.struct_return_type(n, *sz),
            }
        };
        let extension = match &f.ret {
            AbiRet::Scalar(s) if !f.fallible => {
                crate::struct_abi::extension(&self.target_triple, s.lumen_name())
            }
            _ => "",
        };
        let mut s = String::new();
        let export_attr = if self.target_triple.starts_with("wasm32") {
            format!(" \"wasm-export-name\"=\"{}\"", f.name)
        } else if self.target_triple.contains("windows") {
            " uwtable".to_string()
        } else {
            String::new()
        };
        let _ = writeln!(
            s,
            "define {}{} @{}({}){} {{",
            crate::struct_abi::before_result(extension),
            ret_ty,
            f.symbol,
            params.join(", "),
            export_attr
        );
        s.push_str("entry:\n");
        if f.fallible {
            self.need("lumen_try_push", "ptr @lumen_try_push()");
            self.need("lumen_setjmp", "i32 @lumen_setjmp(ptr) returns_twice");
            self.need("lumen_caught_msg", "i64 @lumen_caught_msg()");
            self.need("lumen_clear_last_error", "void @lumen_clear_last_error()");
            self.need(
                "lumen_store_last_error",
                "void @lumen_store_last_error(i64)",
            );
            self.need("lumen_try_pop", "void @lumen_try_pop()");
            s.push_str("  %guard = alloca [256 x i8], align 16\n");
            s.push_str("  %gbuf = call ptr @lumen_try_push()\n");
            s.push_str("  %gjmp = call i32 @lumen_setjmp(ptr %gbuf)\n");
            s.push_str("  %gfailed = icmp ne i32 %gjmp, 0\n");
            s.push_str("  br i1 %gfailed, label %caught, label %guarded\n");
            s.push_str("guarded:\n");
        }
        s.push_str("  %fb = call ptr @llvm.frameaddress.p0(i32 0)\n");
        s.push_str("  %first = call i32 @lumen_export_enter(ptr %fb)\n");
        s.push_str("  %needs_init = icmp ne i32 %first, 0\n");
        s.push_str("  br i1 %needs_init, label %init, label %ready\n");
        s.push_str("init:\n");
        s.push_str("  %_libinit = call i64 @lumen_library_init()\n");
        s.push_str("  br label %ready\n");
        s.push_str("ready:\n");

        let mut args = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let b = format!("%b{i}");
            match &p.kind {
                AbiParamKind::Scalar(sc) => match sc {
                    AbiScalar::F16 => {
                        self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                        let f32v = format!("%hf{i}");
                        let f64v = format!("%hd{i}");
                        let _ = writeln!(s, "  {f32v} = call float @lumen_raw_f16_to_f32(i16 %p{start})");
                        let _ = writeln!(s, "  {f64v} = fpext float {f32v} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {f64v})");
                    }
                    AbiScalar::Bf16 => {
                        self.need("lumen_raw_bf16_to_f32", "float @lumen_raw_bf16_to_f32(i16)");
                        let f32v = format!("%bf{i}");
                        let f64v = format!("%bd{i}");
                        let _ = writeln!(s, "  {f32v} = call float @lumen_raw_bf16_to_f32(i16 %p{start})");
                        let _ = writeln!(s, "  {f64v} = fpext float {f32v} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {f64v})");
                    }
                    AbiScalar::F32 => {
                        let d = format!("%fd{i}");
                        let _ = writeln!(s, "  {d} = fpext float %p{start} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {d})");
                    }
                    AbiScalar::F64 => {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_from_double(double %p{start})"
                        );
                    }
                    AbiScalar::Bool => {
                        self.need("lumen_bool", "i64 @lumen_bool(i32)");
                        let c = format!("%c{i}");
                        let z = format!("%z{i}");
                        let _ = writeln!(s, "  {c} = icmp ne i8 %p{start}, 0");
                        let _ = writeln!(s, "  {z} = zext i1 {c} to i32");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_bool(i32 {z})");
                    }
                    AbiScalar::I64 | AbiScalar::Isize | AbiScalar::U64 | AbiScalar::Usize => {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_from_int(i64 %p{start})"
                        );
                    }
                    other => {
                        let ty = other.llvm_name();
                        let x = format!("%x{i}");
                        let op = if other.is_signed() { "sext" } else { "zext" };
                        let _ = writeln!(s, "  {x} = {op} {ty} %p{start} to i64");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_int(i64 {x})");
                    }
                },
                AbiParamKind::Str => {
                    self.need("lumen_str_new_len", "i64 @lumen_str_new_len(ptr, i64)");
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_str_new_len(ptr %p{start}, i64 %p{})",
                        start + 1
                    );
                }
                AbiParamKind::Ptr(_) => {
                    let _ = writeln!(s, "  %q{i} = ptrtoint ptr %p{start} to i64");
                    let _ = writeln!(s, "  {b} = call i64 @lumen_from_int(i64 %q{i})");
                }
                AbiParamKind::Handle => {
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_from_int(i64 %p{start})"
                    );
                }
                AbiParamKind::Struct(_, sz) => {
                    self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
                    if f.c_params[start].llvm_type.starts_with("ptr") {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_cbuf_new_copy(ptr %p{start}, i64 {sz})"
                        );
                    } else {
                        let ity = &f.c_params[start].llvm_type;
                        let sb = format!("%sb{i}");
                        let _ = writeln!(s, "  {sb} = alloca {ity}, align 8");
                        let _ = writeln!(s, "  store {ity} %p{start}, ptr {sb}, align 8");
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_cbuf_new_copy(ptr {sb}, i64 {sz})"
                        );
                    }
                }
                AbiParamKind::Slice { elem_size, elem_kind, .. } => {
                    self.need(
                        "lumen_list_from_cbytes",
                        "i64 @lumen_list_from_cbytes(ptr, i64, i64, i64)",
                    );
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_list_from_cbytes(ptr %p{start}, i64 %p{}, i64 {elem_size}, i64 {elem_kind})",
                        start + 1
                    );
                }
                AbiParamKind::Callback { arity, float_mask, ret_kind, .. } => {
                    self.need(
                        "lumen_export_cb_wrap",
                        "i64 @lumen_export_cb_wrap(ptr, i64, i64, i64)",
                    );
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_export_cb_wrap(ptr %p{start}, i64 {arity}, i64 {}, i64 {ret_kind})",
                        *float_mask as i64
                    );
                }
            }
            args.push(format!("i64 {b}"));
        }

        let _ = writeln!(
            s,
            "  %r = call i64 @lm_{}({})",
            f.name,
            args.join(", ")
        );

        if f.fallible {
            if let (AbiRet::Struct(_, sz), Some(oi)) = (&f.ret, f.out_index) {
                self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
                let _ = writeln!(
                    s,
                    "  call void @lumen_export_struct_copy(i64 %r, ptr %p{oi}, i64 {sz})"
                );
            } else {
                let converted = self.gen_export_value(&f.ret, &mut s);
                if let (Some((val, ty)), Some(oi)) = (converted, f.out_index) {
                    let _ = writeln!(s, "  store {ty} {val}, ptr %p{oi}");
                }
            }
            s.push_str("  call void @lumen_try_pop()\n  call void @lumen_clear_last_error()\n");
            s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret i32 0\n");
            s.push_str("caught:\n");
            s.push_str("  %emsg = call i64 @lumen_caught_msg()\n");
            s.push_str("  call void @lumen_store_last_error(i64 %emsg)\n");
            // %fb is defined after the guard; the frame address is the same.
            s.push_str("  %fb_caught = call ptr @llvm.frameaddress.p0(i32 0)\n");
            s.push_str("  call void @lumen_export_leave(ptr %fb_caught)\n");
            s.push_str("  ret i32 1\n");
        } else if let Some(sz) = f.sret_size {
            self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
            let _ = writeln!(
                s,
                "  call void @lumen_export_struct_copy(i64 %r, ptr %__sret, i64 {sz})"
            );
            s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret void\n");
        } else {
            match self.gen_export_value(&f.ret, &mut s) {
                Some((val, ty)) => {
                    s.push_str("  call void @lumen_export_leave(ptr %fb)\n");
                    let _ = writeln!(s, "  ret {ty} {val}");
                }
                None => s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret void\n"),
            }
        }
        s.push_str("}\n");
        // Static-library consumers link the public name directly. The DLL uses
        // the .def mapping (public -> lumen_export_<name>) instead, so the alias
        // is inert there.
        let alias_sig = format!("{} ({})", ret_ty, alias_params.join(", "));
        let _ = writeln!(s, "@{0} = alias {1}, ptr @{2}", f.name, alias_sig, f.symbol);
        s
    }

    /// Convert the boxed `%r` result into the declared C return type, emitting
    /// the validating runtime call. Returns (value, LLVM type).
    pub(super) fn gen_export_value(&mut self, ret: &AbiRet, s: &mut String) -> Option<(String, String)> {
        match ret {
            AbiRet::Void => None,
            AbiRet::Scalar(AbiScalar::F16) => {
                self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %outf = fptrunc double %outd to float\n");
                s.push_str("  %out = call i16 @lumen_raw_f32_to_f16(float %outf)\n");
                Some(("%out".into(), "i16".into()))
            }
            AbiRet::Scalar(AbiScalar::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %outf = fptrunc double %outd to float\n");
                s.push_str("  %out = call i16 @lumen_raw_f32_to_bf16(float %outf)\n");
                Some(("%out".into(), "i16".into()))
            }
            AbiRet::Scalar(AbiScalar::F32) => {
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %out = fptrunc double %outd to float\n");
                Some(("%out".into(), "float".into()))
            }
            AbiRet::Scalar(AbiScalar::F64) => {
                s.push_str("  %out = call double @lumen_export_f64(i64 %r)\n");
                Some(("%out".into(), "double".into()))
            }
            AbiRet::Scalar(AbiScalar::Bool) => {
                self.need("lumen_export_bool", "i8 @lumen_export_bool(i64)");
                s.push_str("  %out = call i8 @lumen_export_bool(i64 %r)\n");
                Some(("%out".into(), "i8".into()))
            }
            AbiRet::Scalar(sc) => {
                s.push_str("  %out = call i64 @lumen_export_i64(i64 %r)\n");
                if sc.int_bytes() == 8 {
                    Some(("%out".into(), "i64".into()))
                } else {
                    let ty = sc.llvm_name();
                    let _ = writeln!(s, "  %outi = trunc i64 %out to {ty}");
                    Some(("%outi".into(), ty.into()))
                }
            }
            AbiRet::Str => {
                self.need("lumen_export_str", "ptr @lumen_export_str(i64)");
                s.push_str("  %out = call ptr @lumen_export_str(i64 %r)\n");
                Some(("%out".into(), "ptr".into()))
            }
            AbiRet::Ptr(_) => {
                self.need("lumen_export_ptr", "i64 @lumen_export_ptr(i64)");
                s.push_str("  %outp = call i64 @lumen_export_ptr(i64 %r)\n");
                s.push_str("  %out = inttoptr i64 %outp to ptr\n");
                Some(("%out".into(), "ptr".into()))
            }
            AbiRet::Handle => {
                self.need("lumen_export_handle", "i64 @lumen_export_handle(i64)");
                s.push_str("  %out = call i64 @lumen_export_handle(i64 %r)\n");
                Some(("%out".into(), "i64".into()))
            }
            AbiRet::Struct(n, sz) => {
                self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
                let ity = self.struct_return_type(n, *sz);
                // Whole registers are loaded, so the buffer is rounded up.
                let alloc_ty = format!("[{} x i64]", sz.div_ceil(8).max(1));
                let _ = writeln!(s, "  %sretb = alloca {alloc_ty}, align 8");
                let _ = writeln!(s, "  store {alloc_ty} zeroinitializer, ptr %sretb, align 8");
                let _ = writeln!(s, "  call void @lumen_export_struct_copy(i64 %r, ptr %sretb, i64 {sz})");
                let _ = writeln!(s, "  %out = load {ity}, ptr %sretb, align 8");
                Some(("%out".into(), ity))
            }
        }
    }
}
