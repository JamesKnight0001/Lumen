//! C field and pointer access.

use super::*;

impl Codegen {
    pub(super) fn gen_caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<i32, String> {
        self.gen_expr(&acc.base, ctx, out)?;
        self.emit_unbox_addr(out);
        let addr_slot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{addr_slot}], rax");
        for (idx_expr, stride) in &acc.dyn_terms {
            if self.is_kint(idx_expr, ctx) {
                self.eval_raw(idx_expr, ctx, out)?;
            } else {
                self.gen_expr(idx_expr, ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_int\n");
            }
            if *stride != 1 {
                let _ = writeln!(out, "    mov rcx, {}", *stride as i64);
                out.push_str("    imul rax, rcx\n");
            }
            let _ = writeln!(out, "    add [rbp{addr_slot}], rax");
        }
        if acc.const_offset != 0 {
            let _ = writeln!(out, "    mov rax, {}", acc.const_offset);
            let _ = writeln!(out, "    add [rbp{addr_slot}], rax");
        }
        Ok(addr_slot)
    }

    /// Run `c` when a by-value C variable holds C memory, and otherwise
    /// `ordinary` with the variable treated as unannotated.
    pub(super) fn gen_by_what_it_holds(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        root: &str,
        ctx: &mut FnCtx,
        out: &mut String,
        c: impl FnOnce(&mut Self, &mut FnCtx, &mut String) -> Result<(), String>,
        ordinary: impl FnOnce(&mut Self, &mut FnCtx, &mut String) -> Result<(), String>,
    ) -> Result<(), String> {
        let (value, done) = (self.new_label("c_val"), self.new_label("c_done"));
        self.gen_expr(&acc.base, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_is_c_memory\n    test eax, eax\n");
        let _ = writeln!(out, "    je {value}");
        c(self, ctx, out)?;
        let _ = writeln!(out, "    jmp {done}\n{value}:");
        let ty = ctx.var_types.remove(root);
        let res = ordinary(self, ctx, out);
        if let Some(ty) = ty {
            ctx.var_types.insert(root.to_string(), ty);
        }
        res?;
        let _ = writeln!(out, "{done}:");
        Ok(())
    }

    /// Read the expression `e`, which resolved to the C access `acc`.
    pub(super) fn gen_caccess_read(
        &mut self,
        e: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_load(acc, ctx, out);
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_load(acc, ctx, out),
            |g, ctx, out| g.gen_expr(e, ctx, out),
        )
    }

    /// `target = value` where `target` resolved to the C access `acc`.
    pub(super) fn gen_caccess_assign(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        target: &Expr,
        value: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_store(acc, value, ctx, out);
        };
        let assign = Stmt::Assign { target: target.clone(), value: value.clone() };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_store(acc, value, ctx, out),
            |g, ctx, out| g.gen_stmt(&assign, ctx, out),
        )
    }

    pub(super) fn gen_caccess_load(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err(self.err("cannot read C aggregate as scalar"));
        }
        if matches!(acc.ty, CType::Slice(_)) {
            return Err(self.err("slices require the LLVM backend (`--backend llvm`)"));
        }
        let addr_slot = self.gen_caccess_addr(acc, ctx, out)?;
        let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
        if acc.is_volatile {
            out.push_str("    # volatile MMIO load (this backend emits no reordering passes)\n");
        }
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            match ubytes {
                1 => out.push_str("    movzx eax, byte ptr [rdx]\n"),
                2 => out.push_str("    movzx eax, word ptr [rdx]\n"),
                4 => out.push_str("    mov eax, dword ptr [rdx]\n"),
                _ => out.push_str("    mov rax, qword ptr [rdx]\n"),
            }
            if bit_pos != 0 {
                let _ = writeln!(out, "    shr rax, {bit_pos}");
            }
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            if width < 64 {
                let _ = writeln!(out, "    mov rcx, {mask}");
                out.push_str("    and rax, rcx\n");
            }
            if matches!(acc.ty, CType::Bool) {
                out.push_str("    test rax, rax\n    setne cl\n    movzx rcx, cl\n    call lumen_bool\n");
                return Ok(());
            }
            if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let _ = writeln!(out, "    shl rax, {shift}\n    sar rax, {shift}");
            }
            out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
            return Ok(());
        }
        match &acc.ty {
            CType::I8 => {
                out.push_str(
                    "    movsx rax, byte ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I16 => {
                out.push_str(
                    "    movsx rax, word ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I32 => {
                out.push_str(
                    "    movsxd rax, dword ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U8 => {
                out.push_str(
                    "    movzx eax, byte ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U16 => {
                out.push_str(
                    "    movzx eax, word ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U32 => {
                out.push_str(
                    "    mov eax, dword ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I64 | CType::U64 => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::Ptr(_) => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::F16 => {
                out.push_str(
                    "    movzx ecx, word ptr [rdx]\n    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::Bf16 => {
                out.push_str(
                    "    movzx ecx, word ptr [rdx]\n    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::F32 => {
                out.push_str(
                    "    movss xmm0, dword ptr [rdx]\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::F64 => {
                out.push_str("    movsd xmm0, qword ptr [rdx]\n    call lumen_from_double\n");
            }
            CType::Bool => {
                out.push_str(
                    "    movzx eax, byte ptr [rdx]\n    test eax, eax\n    setne cl\n    movzx rcx, cl\n    call lumen_bool\n",
                );
            }
            CType::FnPtr => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn gen_caccess_store(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        value: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err(self.err("cannot write C aggregate as scalar"));
        }
        if matches!(acc.ty, CType::Slice(_)) {
            return Err(self.err("slices require the LLVM backend (`--backend llvm`)"));
        }
        self.gen_expr(value, ctx, out)?;
        let v_slot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{v_slot}], rax");
        let addr_slot = self.gen_caccess_addr(acc, ctx, out)?;
        if acc.is_volatile {
            out.push_str("    # volatile MMIO store (this backend emits no reordering passes)\n");
        }
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
            if matches!(acc.ty, CType::Bool) {
                out.push_str("    call lumen_truthy\n    test eax, eax\n    setne cl\n    movzx rax, cl\n");
            } else {
                out.push_str("    call lumen_to_int\n");
            }
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            if width < 64 {
                let _ = writeln!(out, "    mov rcx, {mask}");
                out.push_str("    and rax, rcx\n");
            }
            if bit_pos != 0 {
                let _ = writeln!(out, "    shl rax, {bit_pos}");
            }
            let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
            let _ = writeln!(out, "    mov rcx, rax");
            match ubytes {
                1 => out.push_str("    movzx eax, byte ptr [rdx]\n"),
                2 => out.push_str("    movzx eax, word ptr [rdx]\n"),
                4 => out.push_str("    mov eax, dword ptr [rdx]\n"),
                _ => out.push_str("    mov rax, qword ptr [rdx]\n"),
            }
            let _ = writeln!(out, "    mov r8, {}", clear_mask as i64);
            out.push_str("    and rax, r8\n    or rax, rcx\n");
            match ubytes {
                1 => out.push_str("    mov [rdx], al\n"),
                2 => out.push_str("    mov [rdx], ax\n"),
                4 => out.push_str("    mov [rdx], eax\n"),
                _ => out.push_str("    mov [rdx], rax\n"),
            }
            return Ok(());
        }
        // Reload rdx after every conversion helper call (rdx is caller-saved).
        match &acc.ty {
            CType::F16 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                out.push_str("    call lumen_raw_f32_to_f16\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov word ptr [rdx], ax\n");
            }
            CType::Bf16 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                out.push_str("    call lumen_raw_f32_to_bf16\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov word ptr [rdx], ax\n");
            }
            CType::F32 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    movss dword ptr [rdx], xmm0\n");
            }
            CType::F64 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    movsd qword ptr [rdx], xmm0\n");
            }
            CType::Bool => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_truthy\n");
                out.push_str("    test eax, eax\n    setne al\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov byte ptr [rdx], al\n");
            }
            CType::I8 | CType::I16 | CType::I32 | CType::I64 | CType::U8 | CType::U16 | CType::U32
            | CType::U64 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_to_int\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                match acc.ty.int_bytes() {
                    1 => out.push_str("    mov [rdx], al\n"),
                    2 => out.push_str("    mov [rdx], ax\n"),
                    4 => out.push_str("    mov [rdx], eax\n"),
                    _ => out.push_str("    mov [rdx], rax\n"),
                }
            }
            CType::Ptr(_) | CType::FnPtr => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_to_int\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov [rdx], rax\n");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }
}
