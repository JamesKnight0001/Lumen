//! Functions exported to C.

use super::*;

impl Codegen {
    /// Emit a C-ABI wrapper over the boxed internal function. The flattened C
    /// signature comes from `ExportPlan` (strings occupy two slots; fallible
    /// exports append an out pointer). Fallible calls install a per-call guard,
    /// so no Lumen error longjmps into C.
    pub(super) fn gen_export_wrapper(&mut self, f: &ExportFn) -> Result<String, String> {
        const IREGS: [&str; 4] = ["rcx", "rdx", "r8", "r9"];
        const XREGS: [&str; 4] = ["xmm0", "xmm1", "xmm2", "xmm3"];

        let ncomp = f.c_params.len();
        let n = f.params.len();
        let has_sret = f.sret_size.is_some();
        let sret_shift = usize::from(has_sret);
        let sret_slot = -8 * (ncomp as i32 + 1);
        let out_stack = n.saturating_sub(4);
        // Two more slots below the parameters hold the C result (rax, xmm0)
        // across the lumen_export_leave call on the way out.
        let save_rax = -8 * (ncomp as i32 + 2);
        let save_xmm = -8 * (ncomp as i32 + 3);
        let frame = (32 + 8 * (ncomp + 3) + 8 * out_stack).div_ceil(16) * 16;

        let mut out = String::new();
        let _ = writeln!(out, "    .globl {}", f.symbol);
        out.push_str(&seh_prologue(&f.symbol, "", frame as i32, &[], &[]));

        if has_sret {
            let _ = writeln!(out, "    mov [rbp{sret_slot}], rcx");
        }

        // Save every incoming C component before any call clobbers a register.
        // Win64 assigns GP and XMM registers by argument position, so each
        // component's index selects both its register class and its stack slot.
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let is_float = matches!(p.kind, AbiParamKind::Scalar(s) if s.is_float());
            let is_f32 = matches!(p.kind, AbiParamKind::Scalar(AbiScalar::F32));
            for k in 0..f.slots[i].1 {
                let comp = start + k;
                let eff_comp = comp + sret_shift;
                let slot = -8 * (comp as i32 + 1);
                if eff_comp < 4 {
                    if is_float && k == 0 {
                        if is_f32 {
                            let _ = writeln!(out, "    movss [rbp{slot}], {}", XREGS[eff_comp]);
                        } else {
                            let _ = writeln!(out, "    movsd [rbp{slot}], {}", XREGS[eff_comp]);
                        }
                    } else {
                        let _ = writeln!(out, "    mov [rbp{slot}], {}", IREGS[eff_comp]);
                    }
                } else {
                    let off = 48 + (eff_comp as i32 - 4) * 8;
                    let _ = writeln!(out, "    mov rax, [rbp+{off}]");
                    let _ = writeln!(out, "    mov [rbp{slot}], rax");
                }
            }
        }
        // The fallible out-parameter is appended after the logical parameters;
        // save it too, or the success path writes through a stale slot.
        if let Some(oi) = f.out_index {
            let slot = -8 * (oi as i32 + 1);
            let eff_oi = oi + sret_shift;
            if eff_oi < 4 {
                let _ = writeln!(out, "    mov [rbp{slot}], {}", IREGS[eff_oi]);
            } else {
                let off = 48 + (eff_oi as i32 - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp+{off}]");
                let _ = writeln!(out, "    mov [rbp{slot}], rax");
            }
        }

        // Fallible: install the guard before initialization so a top-level
        // initializer error is also reported as a status.
        if f.fallible {
            out.push_str("    call lumen_try_push\n    mov rcx, rax\n    call lumen_setjmp\n");
            out.push_str("    test eax, eax\n");
            let _ = writeln!(out, "    jne {}", Self::exp_err(f));
        }

        // Lazy initialization: first call initializes the collector and runs
        // top-level library statements exactly once. Never DllMain.
        out.push_str("    mov rcx, rbp\n    call lumen_export_enter\n    test eax, eax\n");
        let ready = format!(".Lexp_{}_ready", f.name);
        let _ = writeln!(out, "    je {ready}");
        if self
            .methods
            .keys()
            .any(|(_, mname)| crate::ast::dunder_op_id(mname).is_some())
        {
            out.push_str("    call lumen_register_all_ops\n");
        }
        out.push_str("    call lumen_library_init\n");
        let _ = writeln!(out, "{ready}:");

        // Box each logical parameter for the internal ABI.
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let slot = -8 * (start as i32 + 1);
            match &p.kind {
                AbiParamKind::Scalar(s) => match s {
                    AbiScalar::F16 => {
                        let _ = writeln!(out, "    movzx ecx, word ptr [rbp{slot}]");
                        out.push_str(
                            "    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                        );
                    }
                    AbiScalar::Bf16 => {
                        let _ = writeln!(out, "    movzx ecx, word ptr [rbp{slot}]");
                        out.push_str(
                            "    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                        );
                    }
                    AbiScalar::F32 => {
                        let _ = writeln!(out, "    movss xmm0, dword ptr [rbp{slot}]");
                        out.push_str("    cvtss2sd xmm0, xmm0\n");
                        out.push_str("    call lumen_from_double\n");
                    }
                    AbiScalar::F64 => {
                        let _ = writeln!(out, "    movsd xmm0, [rbp{slot}]");
                        out.push_str("    call lumen_from_double\n");
                    }
                    AbiScalar::Bool => {
                        let _ = writeln!(out, "    movzx ecx, byte ptr [rbp{slot}]");
                        out.push_str("    call lumen_bool\n");
                    }
                    AbiScalar::I8 => {
                        let _ = writeln!(out, "    movsx rax, byte ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I16 => {
                        let _ = writeln!(out, "    movsx rax, word ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I32 => {
                        let _ = writeln!(out, "    movsxd rax, dword ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I64 | AbiScalar::Isize | AbiScalar::U64 | AbiScalar::Usize => {
                        let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                        out.push_str("    call lumen_from_int\n");
                    }
                    AbiScalar::U8 => {
                        let _ = writeln!(out, "    movzx eax, byte ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::U16 => {
                        let _ = writeln!(out, "    movzx eax, word ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::U32 => {
                        let _ = writeln!(out, "    mov eax, dword ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                },
                AbiParamKind::Str => {
                    let len_slot = -8 * (start as i32 + 2);
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{len_slot}]");
                    out.push_str("    call lumen_str_new_len\n");
                }
                AbiParamKind::Ptr(_) | AbiParamKind::Handle => {
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    out.push_str("    call lumen_from_int\n");
                }
                AbiParamKind::Struct(_, sz) => {
                    if struct_uses_sret(*sz) {
                        let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    } else {
                        let _ = writeln!(out, "    lea rcx, [rbp{slot}]");
                    }
                    let _ = writeln!(out, "    mov rdx, {sz}");
                    out.push_str("    call lumen_cbuf_new_copy\n");
                }
                AbiParamKind::Slice { elem_size, elem_kind, .. } => {
                    let len_slot = -8 * (start as i32 + 2);
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{len_slot}]");
                    let _ = writeln!(out, "    mov r8, {elem_size}");
                    let _ = writeln!(out, "    mov r9, {elem_kind}");
                    out.push_str("    call lumen_list_from_cbytes\n");
                }
                AbiParamKind::Callback { arity, float_mask, ret_kind, .. } => {
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, {arity}");
                    let _ = writeln!(out, "    mov r8, {}", *float_mask as i64);
                    let _ = writeln!(out, "    mov r9, {ret_kind}");
                    out.push_str("    call lumen_export_cb_wrap\n");
                }
            }
            let _ = writeln!(out, "    mov [rbp{slot}], rax");
        }

        // Internal call: boxed values in normal Win64 argument positions.
        for (i, slot_info) in f.slots.iter().enumerate().take(n) {
            let start = slot_info.0;
            let slot = -8 * (start as i32 + 1);
            if let Some(reg) = IREGS.get(i) {
                let _ = writeln!(out, "    mov {reg}, [rbp{slot}]");
            } else {
                let off = 32 + (i - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp{slot}]");
                let _ = writeln!(out, "    mov [rsp+{off}], rax");
            }
        }
        let _ = writeln!(out, "    call {}", Self::fnsym(&f.name));

        if f.fallible {
            // Validate/convert while the guard is still active: a dynamic
            // return mismatch is an error status, not a host crash.
            self.emit_export_convert(&mut out, &f.ret);
            if let Some(oi) = f.out_index {
                let oslot = -8 * (oi as i32 + 1);
                match &f.ret {
                    AbiRet::Scalar(AbiScalar::F32) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    movss [rdx], xmm0\n");
                    }
                    AbiRet::Scalar(AbiScalar::F64) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    movsd [rdx], xmm0\n");
                    }
                    AbiRet::Scalar(s) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        match s.int_bytes() {
                            1 => out.push_str("    mov [rdx], al\n"),
                            2 => out.push_str("    mov [rdx], ax\n"),
                            4 => out.push_str("    mov [rdx], eax\n"),
                            _ => out.push_str("    mov [rdx], rax\n"),
                        }
                    }
                    AbiRet::Str | AbiRet::Ptr(_) | AbiRet::Handle => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    mov [rdx], rax\n");
                    }
                    AbiRet::Struct(_, sz) => {
                        let _ = writeln!(out, "    mov rcx, rax");
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        let _ = writeln!(out, "    mov r8, {sz}");
                        out.push_str("    call lumen_export_struct_copy\n");
                    }
                    AbiRet::Void => {}
                }
            }
            out.push_str("    call lumen_try_pop\n    call lumen_clear_last_error\n    xor eax, eax\n");
            let _ = writeln!(out, "    jmp {}", Self::exp_done(f));
            let _ = writeln!(out, "{}:", Self::exp_err(f));
            out.push_str("    call lumen_caught_msg\n    mov rcx, rax\n    call lumen_store_last_error\n");
            out.push_str("    mov eax, 1\n");
            let _ = writeln!(out, "    jmp {}", Self::exp_done(f));
        } else if let Some(sz) = f.sret_size {
            let _ = writeln!(out, "    mov rcx, rax");
            let _ = writeln!(out, "    mov rdx, [rbp{sret_slot}]");
            let _ = writeln!(out, "    mov r8, {sz}");
            out.push_str("    call lumen_export_struct_copy\n");
            let _ = writeln!(out, "    mov rax, [rbp{sret_slot}]");
        } else {
            self.emit_export_convert(&mut out, &f.ret);
        }

        let _ = writeln!(out, "{}:", Self::exp_done(f));
        let _ = writeln!(out, "    mov [rbp{save_rax}], rax");
        let _ = writeln!(out, "    movsd [rbp{save_xmm}], xmm0");
        out.push_str("    mov rcx, rbp\n    call lumen_export_leave\n");
        let _ = writeln!(out, "    mov rax, [rbp{save_rax}]");
        let _ = writeln!(out, "    movsd xmm0, [rbp{save_xmm}]");
        out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n    .seh_endproc\n");
        // Static-library consumers link the public name directly; a DLL uses
        // the .def mapping instead, so this alias is inert there.
        let _ = writeln!(out, "    .globl {}", f.name);
        let _ = writeln!(out, "    .set {}, {}", f.name, f.symbol);
        Ok(out)
    }

    pub(super) fn exp_done(f: &ExportFn) -> String {
        format!(".Lexp_{}_done", f.name)
    }

    pub(super) fn exp_err(f: &ExportFn) -> String {
        format!(".Lexp_{}_err", f.name)
    }

    /// Convert the boxed result in rax/xmm0 to the declared C return value.
    pub(super) fn emit_export_convert(&self, out: &mut String, ret: &AbiRet) {
        match ret {
            AbiRet::Void => {}
            AbiRet::Scalar(AbiScalar::F16) => {
                out.push_str(
                    "    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n    call lumen_raw_f32_to_f16\n    movzx eax, ax\n",
                );
            }
            AbiRet::Scalar(AbiScalar::Bf16) => {
                out.push_str(
                    "    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n    call lumen_raw_f32_to_bf16\n    movzx eax, ax\n",
                );
            }
            AbiRet::Scalar(AbiScalar::F32) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n");
            }
            AbiRet::Scalar(AbiScalar::F64) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_f64\n");
            }
            AbiRet::Scalar(AbiScalar::Bool) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_bool\n    movzx eax, al\n");
            }
            AbiRet::Scalar(start) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_i64\n");
                match start.int_bytes() {
                    1 => {
                        if start.is_signed() {
                            out.push_str("    movsx rax, al\n");
                        } else {
                            out.push_str("    movzx eax, al\n");
                        }
                    }
                    2 => {
                        if start.is_signed() {
                            out.push_str("    movsx rax, ax\n");
                        } else {
                            out.push_str("    movzx eax, ax\n");
                        }
                    }
                    4 => {
                        if start.is_signed() {
                            out.push_str("    movsxd rax, eax\n");
                        } else {
                            out.push_str("    mov eax, eax\n");
                        }
                    }
                    _ => {}
                }
            }
            AbiRet::Str => {
                out.push_str("    mov rcx, rax\n    call lumen_export_str\n");
            }
            AbiRet::Ptr(_) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_ptr\n");
            }
            AbiRet::Handle => {
                out.push_str("    mov rcx, rax\n    call lumen_export_handle\n");
            }
            AbiRet::Struct(_, sz) => {
                out.push_str("    sub rsp, 32\n    mov qword ptr [rsp], 0\n    mov rcx, rax\n    mov rdx, rsp\n");
                let _ = writeln!(out, "    mov r8, {sz}");
                out.push_str("    call lumen_export_struct_copy\n    mov rax, [rsp]\n    add rsp, 32\n");
            }
        }
    }
}
