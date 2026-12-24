//! Calls to `extern` functions.

use super::*;

impl Codegen {
    pub(super) fn gen_ffi(
        &mut self,
        _name: &str,
        ef: &ExternFn,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if ef.is_variadic {
            if args.len() < ef.params.len() {
                return Err(self.err(format!(
                    "{} expects at least {} argument(s), got {}",
                    ef.name,
                    ef.params.len(),
                    args.len()
                )));
            }
        } else {
            self.check_arity(&ef.name, args.len(), ef.params.len())?;
        }
        let ret_struct_sz = match &ef.ret {
            Type::Named(n) => self.cabi.get(n).map(|cs| cs.size),
            _ => None,
        };
        let ret_sret = ret_struct_sz.is_some_and(struct_uses_sret);
        let total_abi_args = args.len() + usize::from(ret_sret);
        if total_abi_args > 16 {
            return Err(self.err("FFI: at most 16 arguments are supported"));
        }

        let mut arg_kind: Vec<u8> = Vec::with_capacity(total_abi_args); // 0=gp, 32=f32, 64=f64, 255=variadic both
        let mut slots = Vec::with_capacity(total_abi_args);
        let mut _pin_slots = Vec::new();
        let sret_cbuf_slot = if let Some(sz) = ret_struct_sz.filter(|_| ret_sret) {
            let _ = writeln!(out, "    mov rcx, {}", sz.max(1));
            out.push_str("    call lumen_from_int\n    mov rcx, rax\n    call lumen_cbuf\n");
            let cs = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{cs}], rax");
            out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n");
            let st = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{st}], rax");
            arg_kind.push(0);
            slots.push(st);
            Some((cs, sz))
        } else {
            None
        };

        let lib = self.extern_libs.get(&ef.name).cloned().unwrap_or_default();
        for (i, a) in args.iter().enumerate() {
            self.gen_expr(a, ctx, out)?;
            let what = self.add_string(&crate::ffi_descriptor::argument_text(&lib, ef, i));
            // The value in rax, checked and converted.
            let checked = |how: &str| format!("    mov rcx, rax\n    lea rdx, [rip + {what}]\n    call lumen_ffi_{how}_of\n");
            if let Some(p) = ef.params.get(i) {
                match &p.ty {
                    Type::Named(n) if n == "f16" => {
                        out.push_str(&checked("argf32"));
                        out.push_str("    movd xmm0, eax\n    call lumen_raw_f32_to_f16\n    movzx eax, ax\n");
                        arg_kind.push(0);
                    }
                    Type::Named(n) if n == "bf16" => {
                        out.push_str(&checked("argf32"));
                        out.push_str("    movd xmm0, eax\n    call lumen_raw_f32_to_bf16\n    movzx eax, ax\n");
                        arg_kind.push(0);
                    }
                    Type::Named(n) if n == "f32" => {
                        out.push_str(&checked("argf32"));
                        arg_kind.push(32);
                    }
                    Type::Named(n) if n == "f64" => {
                        out.push_str(&checked("argdouble"));
                        arg_kind.push(64);
                    }
                    Type::Named(n) if self.cabi.get(n).is_some() => {
                        let sz = self.cabi.get(n).unwrap().size;
                        let pin = self.temp(ctx);
                        let src_slot = self.temp(ctx);
                        let _ = writeln!(out, "    mov [rbp{src_slot}], rax");
                        let _ = writeln!(
                            out,
                            "    mov rcx, {}\n    call lumen_from_int\n    mov rcx, rax\n    call lumen_cbuf\n    mov [rbp{pin}], rax",
                            sz.max(8)
                        );
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n    mov rdx, rax\n");
                        // A Lumen struct value is packed field by field; a cbuf
                        // or pointer is copied.
                        let desc = match self.struct_desc(n) {
                            Some(l) => format!("lea r9, [rip + {l}]"),
                            None => "xor r9d, r9d".to_string(),
                        };
                        let _ = writeln!(
                            out,
                            "    mov rcx, [rbp{src_slot}]\n    mov r8, {sz}\n    {desc}\n    call lumen_ffi_struct_arg"
                        );
                        let _ = writeln!(out, "    mov rcx, [rbp{pin}]\n    call lumen_ffi_argint");
                        _pin_slots.push(pin);
                        if !struct_uses_sret(sz) {
                            match sz {
                                1 => out.push_str("    movzx eax, byte ptr [rax]\n"),
                                2 => out.push_str("    movzx eax, word ptr [rax]\n"),
                                4 => out.push_str("    mov eax, dword ptr [rax]\n"),
                                _ => out.push_str("    mov rax, [rax]\n"),
                            }
                        }
                        arg_kind.push(0);
                    }
                    _ => {
                        out.push_str(&checked(crate::ffi_descriptor::argument_converter(&p.ty)));
                        arg_kind.push(0);
                    }
                }
            } else {
                out.push_str(&checked("argvar"));
                arg_kind.push(255);
            }
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }
        let gp = ["rcx", "rdx", "r8", "r9"];
        let xmm = ["xmm0", "xmm1", "xmm2", "xmm3"];

        let stack_args = slots.len().saturating_sub(4);
        if stack_args > 0 {
            let bytes = 32 + stack_args * 8;
            let bytes = (bytes + 15) & !15;
            let _ = writeln!(out, "    sub rsp, {bytes}");
            for (i, sl) in slots.iter().enumerate().skip(4) {
                let off = 32 + (i - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                let _ = writeln!(out, "    mov [rsp+{off}], rax");
            }
            for (i, sl) in slots.iter().enumerate().take(4) {
                if arg_kind[i] == 255 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                } else if arg_kind[i] != 0 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                } else {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                }
            }
            let _ = writeln!(out, "    call {}", ef.name);
            let _ = writeln!(out, "    add rsp, {bytes}");
        } else {
            for (i, sl) in slots.iter().enumerate() {
                if arg_kind[i] == 255 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                } else if arg_kind[i] != 0 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                } else {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                }
            }

            let _ = writeln!(out, "    call {}", ef.name);
        }

        if let Some((cs, _)) = sret_cbuf_slot {
            let _ = writeln!(out, "    mov rax, [rbp{cs}]");
            return Ok(());
        }
        if let Some(sz) = ret_struct_sz {
            let rtmp = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{rtmp}], rax");
            let _ = writeln!(out, "    lea rcx, [rbp{rtmp}]");
            let _ = writeln!(out, "    mov rdx, {sz}");
            out.push_str("    call lumen_cbuf_new_copy\n");
            return Ok(());
        }
        if let Some(nullable) = crate::cabi::extern_str_return(&ef.ret) {
            let who = self.add_string(&crate::ffi_descriptor::c_name(&lib, &ef.name));
            let _ = writeln!(
                out,
                "    mov rcx, rax\n    lea rdx, [rip + {who}]\n    mov r8d, {}\n    call lumen_ffi_retstr",
                u8::from(nullable)
            );
            return Ok(());
        }
        match &ef.ret {
            Type::Nil => out.push_str("    call lumen_nil\n"),
            Type::Named(n) if n == "f16" => {
                out.push_str(
                    "    movzx ecx, ax\n    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            Type::Named(n) if n == "bf16" => {
                out.push_str(
                    "    movzx ecx, ax\n    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            Type::Named(n) if n == "f32" => {
                out.push_str("    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n");
            }
            Type::Named(n) if n == "f64" => {
                out.push_str("    call lumen_from_double\n");
            }
            // Win64 leaves the bits above a narrow result undefined: extend
            // from the declared width, as the LLVM backend does.
            Type::Named(n) if n == "bool" => {
                out.push_str("    test al, al\n    setne cl\n    movzx ecx, cl\n    call lumen_bool\n");
            }
            Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32") => {
                out.push_str(match n.as_str() {
                    "i8" => "    movsx rcx, al\n",
                    "u8" => "    movzx ecx, al\n",
                    "i16" => "    movsx rcx, ax\n",
                    "u16" => "    movzx ecx, ax\n",
                    "i32" => "    movsxd rcx, eax\n",
                    _ => "    mov ecx, eax\n",
                });
                out.push_str("    call lumen_from_int\n");
            }
            _ => out.push_str("    mov rcx, rax\n    call lumen_from_int\n"),
        }
        Ok(())
    }
}
