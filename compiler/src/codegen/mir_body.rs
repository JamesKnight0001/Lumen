//! Functions generated from the mid-level representation.

use super::*;
use crate::int_ops::IntOp;

impl Codegen {
    pub(super) fn mir_allint(mir: &crate::mir::MirFn) -> bool {
        use crate::mir::Inst;
        if mir.ret_float || mir.param_float.iter().any(|&f| f) {
            return false;
        }
        for b in &mir.blocks {
            for i in &b.insts {
                match i {
                    Inst::Bin { op, .. } if op.is_float() => return false,
                    Inst::Un {
                        op: crate::mir::UnKind::FNeg,
                        ..
                    } => return false,
                    Inst::Call { is_float, .. } if *is_float => return false,
                    crate::mir::Inst::Move { src, .. } => {
                        if matches!(src, crate::mir::Val::FloatConst(_)) {
                            return false;
                        }
                    }
                    crate::mir::Inst::Phi { srcs, .. }
                        if srcs
                            .iter()
                            .any(|(_, v)| matches!(v, crate::mir::Val::FloatConst(_))) =>
                    {
                        return false;
                    }
                    _ => {}
                }
            }
        }
        true
    }

    pub(super) fn gen_mirbody(
        &mut self,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        f: &FnDef,
        ctx: &mut FnCtx,
    ) -> Result<String, String> {
        use crate::mir::{Inst, UnKind};
        use std::collections::HashMap;

        let mut vslot: HashMap<u32, i32> = HashMap::new();

        let mut pslot: HashMap<u32, i32> = HashMap::new();
        for (i, p) in f.params.iter().enumerate() {
            let off = *ctx
                .locals
                .get(&p.name)
                .ok_or_else(|| format!("mir: param {} has no slot", p.name))?;
            pslot.insert(i as u32, off);
        }

        let mut blabel: HashMap<u32, String> = HashMap::new();
        for b in &mir.blocks {
            blabel.insert(b.id, self.new_label("mb"));
        }

        fn store_dst(
            ra: &crate::mir::RegAlloc,
            vslot: &mut HashMap<u32, i32>,
            ctx: &mut FnCtx,
            out: &mut String,
            v: u32,
        ) {
            if let Some(reg) = ra.reg_of(v) {
                let _ = writeln!(out, "    mov {reg}, rax");
            } else {
                let s = if let Some(&s) = vslot.get(&v) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(v, s);
                    s
                };
                let _ = writeln!(out, "    mov [rbp{s}], rax");
            }
        }

        let mut out = String::new();

        for b in &mir.blocks {
            let _ = writeln!(out, "{}:", blabel[&b.id]);
            for inst in &b.insts {
                match inst {
                    Inst::Phi { .. } => {}
                    Inst::Move { dst, src } => {
                        self.load_val(src, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Un { dst, op, a, wrap } => {
                        let _ = wrap;
                        self.load_val(a, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        match op {
                            UnKind::INeg => {
                                out.push_str("    neg rax\n");
                                if let Some(line) = mir.fault_lines.get(dst) {
                                    self.raise_on_overflow(IntOp::Neg, *line, &mut out);
                                }
                            }
                            UnKind::FNeg => unreachable!("int-only MIR has no FNeg"),
                        }
                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Bin {
                        dst,
                        op,
                        a,
                        b: bb,
                        wrap,
                    } => {
                        self.mir_bin(
                            *op, a, bb, *wrap, *dst, mir, ra, &mut vslot, &pslot, ctx, &mut out,
                        );
                    }
                    Inst::Call {
                        dst, callee, args, ..
                    } => {
                        let callee_fn = self.fns.get(callee).ok_or_else(|| {
                            format!("mir: callee '{callee}' has no raw-callable definition")
                        })?;
                        if !self.raw_fns.contains(callee) || callee_fn.params.len() != args.len() {
                            return Err(format!(
                                "mir: callee '{callee}' is not raw-callable for {} argument(s)",
                                args.len()
                            ));
                        }
                        let regs = ["rcx", "rdx", "r8", "r9"];
                        let mut argslots = Vec::with_capacity(args.len());
                        for a in args {
                            self.load_val(a, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                            let t = self.temp(ctx);
                            let _ = writeln!(out, "    mov [rbp{t}], rax");
                            argslots.push(t);
                        }
                        let sym = Self::fnsym_raw(callee);
                        let n = argslots.len();
                        if n <= 4 {
                            for (i, sl) in argslots.iter().enumerate() {
                                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
                            }
                            let _ = writeln!(out, "    call {sym}");
                        } else {
                            let stack_args = n - 4;
                            let mut bytes = 32 + stack_args * 8;
                            if bytes % 16 != 0 {
                                bytes += 8;
                            }
                            let _ = writeln!(out, "    sub rsp, {bytes}");
                            #[allow(clippy::needless_range_loop)]
                            for i in 4..n {
                                let dstoff = 32 + (i - 4) * 8;
                                let _ = writeln!(out, "    mov rax, [rbp{}]", argslots[i]);
                                let _ = writeln!(out, "    mov [rsp+{dstoff}], rax");
                            }
                            for i in 0..4 {
                                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], argslots[i]);
                            }
                            let _ = writeln!(out, "    call {sym}");
                            let _ = writeln!(out, "    add rsp, {bytes}");
                        }

                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Ret(opt) => {
                        if let Some(v) = opt {
                            self.load_val(v, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        } else {
                            out.push_str("    xor eax, eax\n");
                        }

                        out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n");
                    }
                    Inst::Jmp(t) => {
                        self.edge_phis(b.id, *t, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[t]);
                    }
                    Inst::Br { cond, t, f: fb } => {
                        self.load_val(cond, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        out.push_str("    test rax, rax\n");
                        let tramp_t = self.new_label("mbt");
                        let tramp_f = self.new_label("mbf");
                        let _ = writeln!(out, "    jne {tramp_t}");
                        let _ = writeln!(out, "    jmp {tramp_f}");
                        let _ = writeln!(out, "{tramp_t}:");
                        self.edge_phis(b.id, *t, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[t]);
                        let _ = writeln!(out, "{tramp_f}:");
                        self.edge_phis(b.id, *fb, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[fb]);
                    }
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn edge_phis(
        &mut self,
        from: u32,
        to: u32,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::Inst;
        let dst_block = mir.block(to);

        let mut moves: Vec<(u32, crate::mir::Val)> = Vec::new();
        for inst in &dst_block.insts {
            if let Inst::Phi { dst, srcs } = inst {
                if let Some((_, v)) = srcs.iter().find(|(pb, _)| *pb == from) {
                    moves.push((*dst, *v));
                }
            }
        }
        if moves.is_empty() {
            return;
        }

        let mut temps = Vec::with_capacity(moves.len());
        for (_, v) in &moves {
            self.load_val(v, "rax", ra, vslot, pslot, ctx, out);
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            temps.push(t);
        }
        for ((dst, _), t) in moves.iter().zip(temps.iter()) {
            let _ = writeln!(out, "    mov rax, [rbp{t}]");
            if let Some(reg) = ra.reg_of(*dst) {
                let _ = writeln!(out, "    mov {reg}, rax");
            } else {
                let d = if let Some(&s) = vslot.get(dst) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(*dst, s);
                    s
                };
                let _ = writeln!(out, "    mov [rbp{d}], rax");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn load_val(
        &mut self,
        v: &crate::mir::Val,
        reg: &str,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::Val;
        match v {
            Val::IntConst(n) => {
                let _ = writeln!(out, "    movabs {reg}, {n}");
            }
            Val::FloatConst(_) => unreachable!("int-only MIR has no float consts"),
            Val::Param(i) => {
                let off = pslot[i];
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
            }
            Val::Vreg(r) => {
                if let Some(phys) = ra.reg_of(*r) {
                    if phys != reg {
                        let _ = writeln!(out, "    mov {reg}, {phys}");
                    }
                    return;
                }
                let off = if let Some(&s) = vslot.get(r) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(*r, s);
                    s
                };
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mir_bin(
        &mut self,
        op: crate::mir::BinKind,
        a: &crate::mir::Val,
        b: &crate::mir::Val,
        wrap: bool,
        dst: u32,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::BinKind::*;

        let store =
            |out: &mut String, vslot: &mut std::collections::HashMap<u32, i32>, ctx: &mut FnCtx| {
                if let Some(reg) = ra.reg_of(dst) {
                    let _ = writeln!(out, "    mov {reg}, rax");
                } else {
                    let d = if let Some(&s) = vslot.get(&dst) {
                        s
                    } else {
                        ctx.stack_size += 8;
                        let s = -ctx.stack_size;
                        vslot.insert(dst, s);
                        s
                    };
                    let _ = writeln!(out, "    mov [rbp{d}], rax");
                }
            };

        match op {
            IAdd | ISub | IMul => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let at = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{at}], rax");
                self.load_val(b, "rcx", ra, vslot, pslot, ctx, out);
                let _ = writeln!(out, "    mov rax, [rbp{at}]");
                match op {
                    IAdd => out.push_str("    add rax, rcx\n"),
                    ISub => out.push_str("    sub rax, rcx\n"),
                    IMul => out.push_str("    imul rax, rcx\n"),
                    _ => unreachable!(),
                }
                // The step of a `for` has no line, it cannot overflow. Nor has `math.wrapping_*`.
                if let Some(line) = mir.fault_lines.get(&dst) {
                    let what = match op {
                        IAdd => IntOp::Add,
                        ISub => IntOp::Sub,
                        _ => IntOp::Mul,
                    };
                    self.raise_on_overflow(what, *line, out);
                }
                let _ = wrap;
                store(out, vslot, ctx);
            }
            DivConst(d) => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                self.const_div(d, out);
                store(out, vslot, ctx);
            }
            ModConst(d) => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let nt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                self.const_div(d, out);
                let _ = writeln!(out, "    movabs rcx, {d}");
                out.push_str("    imul rax, rcx\n");
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                out.push_str("    sub rax, rcx\n");
                store(out, vslot, ctx);
            }
            IDiv | IMod => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let nt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                self.load_val(b, "rax", ra, vslot, pslot, ctx, out);
                if let Some(line) = mir.fault_lines.get(&dst).filter(|line| **line != 0) {
                    Self::store_line_number(*line, out);
                }
                let nz = self.new_label("mdivnz");
                let slow = self.new_label("mdivslow");
                let done = self.new_label("mdivdone");
                out.push_str("    test rax, rax\n");
                let _ = writeln!(out, "    jz {slow}");
                out.push_str("    cmp rax, -1\n");
                let _ = writeln!(out, "    jne {nz}");
                let _ = writeln!(out, "{slow}:");

                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                self.emit_box_val(out);
                out.push_str("    mov rcx, rax\n");
                let runtime = if matches!(op, IDiv) {
                    "lumen_div"
                } else {
                    "lumen_mod"
                };
                let _ = writeln!(out, "    call {runtime}");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{nz}:");
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                out.push_str("    cqo\n    idiv rcx\n");
                if matches!(op, IMod) {
                    out.push_str("    mov rax, rdx\n");
                }
                let _ = writeln!(out, "{done}:");
                store(out, vslot, ctx);
            }
            IEq | INe | ILt | ILe | IGt | IGe => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let at = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{at}], rax");
                self.load_val(b, "rcx", ra, vslot, pslot, ctx, out);
                let _ = writeln!(out, "    mov rax, [rbp{at}]");
                out.push_str("    cmp rax, rcx\n");
                let cc = match op {
                    IEq => "sete",
                    INe => "setne",
                    ILt => "setl",
                    ILe => "setle",
                    IGt => "setg",
                    IGe => "setge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "    {cc} al");
                out.push_str("    movzx rax, al\n");
                store(out, vslot, ctx);
            }

            FAdd | FSub | FMul | FDiv | FEq | FNe | FLt | FLe | FGt | FGe => {
                unreachable!("int-only MIR emitter reached a float op")
            }
        }
    }
}
