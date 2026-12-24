//! Functions, statements and loops.

use super::*;

impl Codegen {
    pub(super) fn gen_impl(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<String>,
        raw_abi: bool,
    ) -> Result<String, String> {
        self.cur_line = f.start_line();
        // MIR numeric tier (SSA + linear-scan regalloc), opt-in via LUMEN_MIR=1
        // while proven byte-identical against the AST path.
        let mir_on = std::env::var("LUMEN_MIR").as_deref() == Ok("1");
        let mut mir_body: Option<String> = None;
        if mir_on
            && raw_abi
            && crate::mir::mir_eligible_with_sigs(f, &self.int_info, &self.mir_sigs)
        {
            if let Ok(mir) = crate::mir::lower_fn(f, &self.mir_sigs) {
                if Self::mir_allint(&mir) {
                    let ra = crate::mir::regalloc(&mir);

                    let mut mctx = FnCtx {
                        locals: HashMap::new(),
                        local_kinds: HashMap::new(),
                        var_types: HashMap::new(),
                        stack_size: 0,
                        loop_stack: Vec::new(),
            last_expr: std::ptr::null(),
            caller_line: None,
                        try_depth: 0,
                        struct_hint: None,
                        func_name: f.name.clone(),
                        raw_int: self
                            .int_info
                            .int_vars
                            .get(&f.name)
                            .cloned()
                            .unwrap_or_default(),
                        raw_float: Default::default(),
                        raw_return: true,
                        tail_label: None,
                        tail_params: Vec::new(),
                        callee_saves: Vec::new(),
                        next_callee: 0,
                        float_loc: std::collections::HashMap::new(),
                        xmm_saves: Vec::new(),
                        next_xmm: 0,
                        xmm_region: false,
                        int_loc: std::collections::HashMap::new(),
                        escaping_loop_vars: std::collections::HashSet::new(),
                    };

                    // Save slots first, at the top of the frame, where Win64
                    // unwind data can describe them (see seh_prologue).
                    let mut saves: Vec<(&'static str, i32)> = Vec::new();
                    for reg in &ra.saved_regs {
                        mctx.stack_size += 8;
                        saves.push((reg, -mctx.stack_size));
                    }
                    let arg_regs = ["rcx", "rdx", "r8", "r9"];
                    let mut mprologue = String::new();
                    for (i, p) in f.params.iter().enumerate() {
                        mctx.stack_size += 8;
                        let off = -mctx.stack_size;
                        mctx.locals.insert(p.name.clone(), off);
                        if i < 4 {
                            let _ = writeln!(mprologue, "    mov [rbp{}], {}", off, arg_regs[i]);
                        } else {
                            let caller_off = 48 + (i as i32 - 4) * 8;
                            let _ = writeln!(mprologue, "    mov rax, [rbp+{caller_off}]");
                            let _ = writeln!(mprologue, "    mov [rbp{off}], rax");
                        }
                    }
                    if let Ok(body) = self.gen_mirbody(&mir, &ra, f, &mut mctx) {
                        let mut restore = String::new();
                        for (reg, slot) in &saves {
                            let _ = writeln!(restore, "    mov {reg}, {}", rbp_mem(*slot));
                        }
                        let frame = ((mctx.stack_size + 32 + 15) / 16) * 16;
                        let mut out = String::new();
                        fn_name_record(&mut out, &f.name);
                        out.push_str(&seh_prologue(sym, "", frame, &saves, &[]));
                        out.push_str(&mprologue);
                        out.push_str(&body);

                        out.push_str("    xor eax, eax\n    mov rsp, rbp\n    pop rbp\n    ret\n");

                        if !restore.is_empty() {
                            let ret_seq = "    mov rsp, rbp\n    pop rbp\n    ret\n";
                            let replacement = format!("{restore}{ret_seq}");
                            out = out.replace(ret_seq, &replacement);
                        }
                        self.overflow_errors(&mut out);
                        out.push_str("    .seh_endproc\n");
                        mir_body = Some(out);
                    }
                }
            }
        }
        if let Some(asm) = mir_body {
            return Ok(asm);
        }
        let mut ctx = FnCtx {
            locals: HashMap::new(),
            local_kinds: HashMap::new(),
            var_types: HashMap::new(),
            stack_size: 0,
            loop_stack: Vec::new(),
            last_expr: std::ptr::null(),
            caller_line: None,
            try_depth: 0,
            struct_hint,
            func_name: f.name.clone(),

            raw_int: self
                .int_info
                .int_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default(),

            raw_float: self
                .int_info
                .float_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default(),

            raw_return: raw_abi,

            tail_label: None,
            tail_params: Vec::new(),
            callee_saves: Vec::new(),
            next_callee: 0,
            float_loc: std::collections::HashMap::new(),
            xmm_saves: Vec::new(),
            next_xmm: 0,
            xmm_region: false,
            int_loc: std::collections::HashMap::new(),
            escaping_loop_vars: {
                let mut vars = std::collections::BTreeSet::new();
                Self::loop_vars(&f.body, &mut vars);
                vars.into_iter()
                    .filter(|v| Self::reads_here(v, &f.body))
                    .map(str::to_string)
                    .collect()
            },
        };
        // Callee-saved registers are saved where Win64 unwind data can
        // describe them (see seh_prologue): r12-r15 in the home space, xmm6-9
        // in 16-byte slots at the top of the frame, reserved here before any
        // local gets a slot. The XMM pool only holds raw-float loop
        // accumulators, so other functions do not pay for the slots.
        if !ctx.raw_float.is_empty() && Self::stmts_have_loop(&f.body) {
            ctx.xmm_region = true;
            ctx.stack_size = 16 * XMM_POOL.len() as i32;
        }
        let arg_regs = ["rcx", "rdx", "r8", "r9"];
        let mut prologue = String::new();
        for (i, p) in f.params.iter().enumerate() {
            ctx.stack_size += 8;
            let off = -ctx.stack_size;
            ctx.locals.insert(p.name.clone(), off);
            let kind = if p.name == "self" {
                ctx.struct_hint.clone().map(RecvKind::Struct)
            } else {
                crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                    .type_kind(&p.ty)
            };
            if let Some(kind) = kind {
                ctx.local_kinds.insert(p.name.clone(), kind);
            }
            if !matches!(p.ty, Type::Unknown) {
                ctx.var_types.insert(p.name.clone(), p.ty.clone());
            }

            if i < 4 {
                let _ = writeln!(prologue, "    mov [rbp{}], {}", off, arg_regs[i]);
            } else {
                // Args 5+ are passed on the caller's stack. After our push rbp
                // (8) + return addr (8) + the 32-byte Win64 shadow space, the
                // first stack arg sits at rbp+48.
                let caller_off = 48 + (i as i32 - 4) * 8;
                let _ = writeln!(prologue, "    mov rax, [rbp+{caller_off}]");
                let _ = writeln!(prologue, "    mov [rbp{off}], rax");
            }
        }
        if !raw_abi {
            for p in &f.params {
                if ctx.raw_int.contains(&p.name) {
                    let off = *ctx.locals.get(&p.name).unwrap();
                    let _ = writeln!(prologue, "    mov rax, [rbp{off}]");
                    self.emit_unbox_val(&mut prologue);
                    let _ = writeln!(prologue, "    mov [rbp{off}], rax");
                }
            }
        }

        // Self-recursive tail call: overwrite the param slots and jump back to a
        // label after the prologue instead of recursing. Plain functions only (no
        // struct_hint/method) for stable frame layout. Records each slot and rawness.
        if ctx.struct_hint.is_none() && !f.is_method && Self::has_tailcall(&f.body, &f.name) {
            let label = self.new_label("tailtop");
            let tparams: Vec<(i32, bool)> = f
                .params
                .iter()
                .map(|p| (*ctx.locals.get(&p.name).unwrap(), ctx.is_raw(&p.name)))
                .collect();
            ctx.tail_label = Some(label);
            ctx.tail_params = tparams;
        }

        let mut body = String::new();

        if let Some(lbl) = &ctx.tail_label {
            let _ = writeln!(body, "{lbl}:");
        }

        let mut fastpath = String::new();
        let body_start = if ctx.tail_label.is_none() {
            match self.raw_base(f, raw_abi) {
                Some((fast, start)) => {
                    fastpath = fast;
                    start
                }
                None => 0,
            }
        } else {
            0
        };
        if self.cur_line == 0 {
            // The line of the caller, for `store_line`.
            let slot = self.temp(&mut ctx);
            body.push_str("    mov r11, [rip + lumen_line_slot]\n    mov r11d, gs:[r11]\n");
            let _ = writeln!(body, "    mov [rbp{slot}], r11");
            ctx.caller_line = Some(slot);
        }
        for s in &f.body[body_start..] {
            self.gen_stmt(s, &mut ctx, &mut body)?;
        }

        // Round the frame up to a 16-byte multiple. The +32 reserves Win64
        // shadow space for any callee; keeping rsp 16-aligned at call sites is
        // an ABI requirement (movaps and friends fault otherwise).
        let frame = ((ctx.stack_size + 32 + 15) / 16) * 16;
        let mut out = String::new();
        fn_name_record(&mut out, &f.name);
        out.push_str(&seh_prologue(sym, &fastpath, frame, &ctx.callee_saves, &ctx.xmm_saves));
        out.push_str(&prologue);
        out.push_str(&body);

        if raw_abi {
            out.push_str("    xor eax, eax\n    mov rsp, rbp\n    pop rbp\n    ret\n");
        } else {
            out.push_str("    call lumen_nil\n    mov rsp, rbp\n    pop rbp\n    ret\n");
        }

        if !ctx.callee_saves.is_empty() || !ctx.xmm_saves.is_empty() {
            let mut restore = String::new();
            for (reg, slot) in ctx.callee_saves.iter().rev() {
                let _ = writeln!(restore, "    mov {reg}, {}", rbp_mem(*slot));
            }

            for (reg, slot) in ctx.xmm_saves.iter().rev() {
                let _ = writeln!(restore, "    movdqu {reg}, {}", rbp_mem(*slot));
            }
            let ret_seq = "    mov rsp, rbp\n    pop rbp\n    ret\n";
            let replacement = format!("{restore}{ret_seq}");
            out = out.replace(ret_seq, &replacement);
        }
        self.overflow_errors(&mut out);
        out.push_str("    .seh_endproc\n");
        Ok(out)
    }

    pub(super) fn slot(&self, ctx: &mut FnCtx, name: &str) -> i32 {
        if let Some(&o) = ctx.locals.get(name) {
            return o;
        }
        ctx.stack_size += 8;
        let off = -ctx.stack_size;
        ctx.locals.insert(name.to_string(), off);
        off
    }

    pub(super) fn temp(&self, ctx: &mut FnCtx) -> i32 {
        ctx.stack_size += 8;
        -ctx.stack_size
    }

    /// Reserve `n` contiguous 8-byte slots and return the lowest address. Used
    /// for argument vectors passed to runtime dispatch.
    pub(super) fn temp_array(&self, ctx: &mut FnCtx, n: usize) -> i32 {
        ctx.stack_size += 8 * n as i32;
        -ctx.stack_size
    }

    pub(super) fn take_callee(&self, ctx: &mut FnCtx) -> Option<&'static str> {
        if ctx.next_callee >= CALLEE_POOL.len() {
            return None;
        }
        let reg = CALLEE_POOL[ctx.next_callee];
        // The caller-allocated home space above the return address
        // (rbp+16..rbp+48); this backend keeps nothing else there.
        let slot = 16 + 8 * ctx.next_callee as i32;
        ctx.next_callee += 1;
        ctx.callee_saves.push((reg, slot));
        Some(reg)
    }

    /// Notes the line that an error reports from here on. In a function
    /// without lines, that is the line of its caller.
    fn store_line(&self, ctx: &FnCtx, out: &mut String) {
        match ctx.caller_line {
            Some(slot) if self.cur_line == 0 => {
                let _ = writeln!(out, "    mov r11, [rbp{slot}]\n    push rax\n    mov rax, [rip + lumen_line_slot]");
                out.push_str("    mov gs:[rax], r11d\n    pop rax\n");
            }
            _ => Self::store_line_number(self.cur_line, out),
        }
    }

    /// See `lumen_line_slot` in the runtime (values.c). It uses only r11.
    pub(super) fn store_line_number(line: u32, out: &mut String) {
        out.push_str("    mov r11, [rip + lumen_line_slot]\n");
        let _ = writeln!(out, "    mov dword ptr gs:[r11], {line}");
    }

    /// Stores the line of the statement again after the call `e`.
    pub(super) fn line_after(&self, e: &Expr, ctx: &FnCtx, out: &mut String) {
        let is_variable = |name: &str| ctx.locals.contains_key(name);
        if !std::ptr::eq(e, ctx.last_expr)
            && crate::lines::calls_program(e, &self.fns, &self.methods, is_variable)
        {
            self.store_line(ctx, out);
        }
    }

    pub(super) fn gen_stmt(&mut self, s: &Stmt, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        ctx.last_expr = crate::lines::last_expr(s);
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let kind = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                    .infer(value, &ctx.local_kinds);
                let off = self.slot(ctx, name);
                if ctx.is_raw(name) {
                    self.eval_raw(value, ctx, out)?;
                    let _ = writeln!(out, "    mov [rbp{off}], rax");
                } else if ctx.raw_fval(name) {
                    self.eval_rfloat(value, ctx, out)?;

                    if let Some(reg) = ctx.float_loc.get(name) {
                        let _ = writeln!(out, "    movapd {reg}, xmm0");
                    } else {
                        let _ = writeln!(out, "    movsd [rbp{off}], xmm0");
                    }
                } else {
                    self.gen_expr(value, ctx, out)?;
                    let _ = writeln!(out, "    mov [rbp{off}], rax");
                }
                match kind {
                    Some(kind) => {
                        ctx.local_kinds.insert(name.clone(), kind);
                    }
                    None => {
                        ctx.local_kinds.remove(name);
                    }
                }
                if !matches!(ty, Type::Unknown) {
                    ctx.var_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    ctx.var_types.insert(name.clone(), cast_ty.clone());
                } else if let Some(st) =
                    crate::cabi::extern_struct_return(value, &self.externs, &self.cabi)
                {
                    ctx.var_types.insert(name.clone(), st);
                } else {
                    ctx.var_types.remove(name);
                }
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                match crate::cabi::resolve_access(&deref, &self.cabi, &ctx.var_types)
                    .map_err(|e| self.err(e))?
                {
                    Some(acc) => self.gen_caccess_store(&acc, value, ctx, out)?,
                    None => {
                        return Err(
                            self.err("dereference assignment requires a typed pointer (*T)")
                        );
                    }
                }
            }
            Stmt::Assign { target, value } => match target {
                Expr::Ident(n) => {
                    let kind = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                        .infer(value, &ctx.local_kinds);
                    match kind {
                        Some(kind) => {
                            ctx.local_kinds.insert(n.clone(), kind);
                        }
                        None => {
                            ctx.local_kinds.remove(n);
                        }
                    }
                    let off = self.slot(ctx, n);
                    if ctx.is_raw(n) {
                        self.eval_raw(value, ctx, out)?;
                        if let Some(reg) = ctx.int_loc.get(n) {
                            let _ = writeln!(out, "    mov {reg}, rax");
                        } else {
                            let _ = writeln!(out, "    mov [rbp{off}], rax");
                        }
                    } else if ctx.raw_fval(n) {
                        self.eval_rfloat(value, ctx, out)?;

                        if let Some(reg) = ctx.float_loc.get(n) {
                            let _ = writeln!(out, "    movapd {reg}, xmm0");
                        } else {
                            let _ = writeln!(out, "    movsd [rbp{off}], xmm0");
                        }
                    } else {
                        self.gen_expr(value, ctx, out)?;
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                }
                Expr::Field { obj, name } => {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)
                            .map_err(|e| self.err(e))?
                    {
                        return self.gen_caccess_assign(&acc, target, value, ctx, out);
                    }
                    self.gen_expr(value, ctx, out)?;
                    let v = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{v}], rax");
                    self.gen_expr(obj, ctx, out)?;
                    let o = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{o}], rax");
                    let lbl = self.add_string(name);
                    let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                    let _ = writeln!(out, "    lea rdx, [rip + {lbl}]");
                    let hint = self.field_hint(name);
                    if hint >= 0 {
                        let _ = writeln!(out, "    mov r8, {hint}");
                        let _ = writeln!(out, "    mov r9, [rbp{v}]");
                        out.push_str("    call lumen_struct_set_at\n");
                    } else {
                        let _ = writeln!(out, "    mov r8, [rbp{v}]");
                        out.push_str("    call lumen_struct_set\n");
                    }
                }
                Expr::Index { obj, index } => {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)
                            .map_err(|e| self.err(e))?
                    {
                        return self.gen_caccess_assign(&acc, target, value, ctx, out);
                    }
                    // The right side runs first, then the object, then the index.
                    self.gen_expr(value, ctx, out)?;
                    let v = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{v}], rax");
                    self.gen_expr(obj, ctx, out)?;
                    let o = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{o}], rax");
                    self.gen_expr(index, ctx, out)?;
                    let i = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{i}], rax");

                    let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{i}]");
                    let _ = writeln!(out, "    mov r8, [rbp{v}]");
                    out.push_str("    call lumen_index_set\n");
                }
                _ => return Err("native: invalid assignment target".into()),
            },
            Stmt::ExprStmt(e) => {
                self.gen_expr(e, ctx, out)?;
            }
            Stmt::Return(opt) => {
                if let Some(lbl) = ctx.tail_label.clone() {
                    if let Some(Expr::Call { callee, args }) = opt {
                        if matches!(&**callee, Expr::Ident(n) if *n == ctx.func_name)
                            && args.len() == ctx.tail_params.len()
                        {
                            let tparams = ctx.tail_params.clone();
                            let mut tmps = Vec::with_capacity(args.len());
                            // Evaluate all args into temps first, then write them
                            // back into param slots: two passes avoid clobbering a
                            // param we still need to read (e.g. f(b, a) swap).
                            for (a, (_slot, is_raw)) in args.iter().zip(tparams.iter()) {
                                if *is_raw {
                                    self.eval_raw(a, ctx, out)?;
                                } else {
                                    self.gen_expr(a, ctx, out)?;
                                }
                                let t = self.temp(ctx);
                                let _ = writeln!(out, "    mov [rbp{t}], rax");
                                tmps.push(t);
                            }
                            for (t, (slot, _)) in tmps.iter().zip(tparams.iter()) {
                                let _ = writeln!(out, "    mov rax, [rbp{t}]");
                                let _ = writeln!(out, "    mov [rbp{slot}], rax");
                            }

                            self.emit_poll(out);
                            for _ in 0..ctx.try_depth {
                                out.push_str("    call lumen_try_pop\n");
                            }
                            let _ = writeln!(out, "    jmp {lbl}");
                            return Ok(());
                        }
                    }
                }
                if let Some(e) = opt {
                    if ctx.raw_return {
                        self.eval_raw(e, ctx, out)?;
                    } else {
                        self.gen_expr(e, ctx, out)?;
                    }
                } else if ctx.raw_return {
                    out.push_str("    xor eax, eax\n");
                } else {
                    out.push_str("    call lumen_nil\n");
                }
                if ctx.try_depth > 0 {
                    let ret_tmp = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{ret_tmp}], rax");
                    for _ in 0..ctx.try_depth {
                        out.push_str("    call lumen_try_pop\n");
                    }
                    let _ = writeln!(out, "    mov rax, [rbp{ret_tmp}]");
                }
                out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n");
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let line = self.cur_line;
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let mut arm_kinds: Vec<HashMap<String, RecvKind>> = Vec::new();
                let mut arm_types: Vec<HashMap<String, Type>> = Vec::new();
                let end = self.new_label("ifend");
                let next = self.new_label("ifnext");
                self.cond_false(cond, ctx, out, &next)?;
                for st in then {
                    self.gen_stmt(st, ctx, out)?;
                }
                arm_kinds.push(ctx.local_kinds.clone());
                arm_types.push(ctx.var_types.clone());
                let _ = writeln!(out, "    jmp {end}\n{next}:");
                for (c, body) in elifs {
                    let (own, body) = crate::ast::elif_line(body);
                    match own {
                        Some(n) => self.gen_stmt(&Stmt::SrcLine(n), ctx, out)?,
                        None => self.cur_line = line,
                    }
                    // Sibling arms do not see each other's locals (P3-06 in the
                    // backend kind map; the optimizer used to hide this by
                    // deleting `if false` arms).
                    ctx.local_kinds = before_kinds.clone();
                    ctx.var_types = before_types.clone();
                    let n2 = self.new_label("ifnext");
                    self.cond_false(c, ctx, out, &n2)?;
                    for st in body {
                        self.gen_stmt(st, ctx, out)?;
                    }
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                    let _ = writeln!(out, "    jmp {end}\n{n2}:");
                }
                if let Some(body) = els {
                    ctx.local_kinds = before_kinds.clone();
                    ctx.var_types = before_types.clone();
                    for st in body {
                        self.gen_stmt(st, ctx, out)?;
                    }
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                } else {
                    arm_kinds.push(before_kinds);
                    arm_types.push(before_types);
                }
                let _ = writeln!(out, "{end}:");
                ctx.local_kinds = crate::dispatch::intersect_map(&arm_kinds);
                ctx.var_types = crate::dispatch::intersect_map(&arm_types);
            }
            Stmt::While { cond, body } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // Hoist raw-float accumulators into callee-saved xmm regs for the
                // loop so the hot body avoids movsd spills. Only safe when the var
                // isn't read before its first write each iteration and isn't aliased;
                // flushed back to its slot at loop end.
                let mut promoted_active: Vec<(String, &'static str, i32)> = Vec::new();
                let may_promote = Self::may_promote(body, ctx);
                {
                    let mut promoted: Vec<String> = Vec::new();
                    let mut seen: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    for st in body.iter() {
                        if let Stmt::Assign {
                            target: Expr::Ident(v),
                            ..
                        } = st
                        {
                            if may_promote
                                && ctx.raw_fval(v)
                                && !ctx.float_loc.contains_key(v)
                                && !seen.contains(v)
                                && !Self::used_expr(v, cond)
                                && Self::faccum_safe(v, body)
                            {
                                seen.insert(v.clone());
                                promoted.push(v.clone());
                            }
                        }
                    }
                    promoted.sort();
                    for v in &promoted {
                        if let Some(reg) = self.take_xmm(ctx) {
                            let off = *ctx.locals.get(v).expect("raw-float local has a slot");
                            let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                            let _ = writeln!(out, "    movapd {reg}, xmm0");
                            ctx.float_loc.insert(v.clone(), reg);
                            promoted_active.push((v.clone(), reg, off));
                        }
                    }
                }

                let top = self.new_label("wtop");
                let end = self.new_label("wend");
                let _ = writeln!(out, "{top}:");
                if !crate::lines::is_plain_condition(cond) {
                    self.store_line(ctx, out);
                }
                self.cond_false(cond, ctx, out, &end)?;
                self.poll_cond(body, out);
                ctx.loop_stack
                    .push((top.clone(), end.clone(), ctx.try_depth));
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
                ctx.loop_stack.pop();
                let _ = writeln!(out, "    jmp {top}\n{end}:");

                for (v, reg, off) in &promoted_active {
                    let _ = writeln!(out, "    movsd qword ptr [rbp{off}], {reg}");
                    ctx.float_loc.remove(v);
                }
                ctx.local_kinds
                    .retain(|name, kind| before_kinds.get(name) == Some(kind));
                ctx.var_types
                    .retain(|name, ty| before_types.get(name) == Some(&*ty));
            }
            Stmt::For { var, iter, body } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // `range(n)` / `range(lo, hi)` are the same counter loop as
                // `lo..hi` (LB-07 step 1); only value-position range() needs a
                // materialized list.
                let step_bounds = match iter {
                    Expr::Call { callee, args } => match &**callee {
                        Expr::Ident(n) if n == "range" && args.len() == 3 => {
                            Some((&args[0], &args[1], &args[2]))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((lo, hi, st)) = step_bounds {
                    self.gen_range_step(var, lo, hi, st, body, ctx, out)?;
                } else {
                    let bounds = match iter {
                        Expr::Range { lo, hi } => Some((Some(lo.as_ref()), hi.as_ref())),
                        Expr::Call { callee, args } => match &**callee {
                            Expr::Ident(n) if n == "range" => match args.as_slice() {
                                [hi] => Some((None, hi)),
                                [lo, hi] => Some((Some(lo), hi)),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((lo, hi)) = bounds {
                        let zero = Expr::Int(0);
                        self.gen_range(var, lo.unwrap_or(&zero), hi, body, ctx, out)?;
                    } else {
                        self.gen_forlist(var, iter, body, ctx, out)?;
                    }
                }
                ctx.local_kinds
                    .retain(|name, kind| before_kinds.get(name) == Some(kind));
                ctx.var_types
                    .retain(|name, ty| before_types.get(name) == Some(&*ty));
            }
            Stmt::Break => {
                let (_, end, target_try_depth) =
                    ctx.loop_stack.last().cloned().ok_or("break outside loop")?;
                for _ in target_try_depth..ctx.try_depth {
                    out.push_str("    call lumen_try_pop\n");
                }
                let _ = writeln!(out, "    jmp {end}");
            }
            Stmt::Continue => {
                let (cont, _, target_try_depth) = ctx
                    .loop_stack
                    .last()
                    .cloned()
                    .ok_or("continue outside loop")?;
                for _ in target_try_depth..ctx.try_depth {
                    out.push_str("    call lumen_try_pop\n");
                }
                let _ = writeln!(out, "    jmp {cont}");
            }
            Stmt::Raise(e) => {
                self.gen_expr(e, ctx, out)?;
                if crate::desugar::is_cleanup_reraise(e) {
                    out.push_str("    mov rcx, rax\n    call lumen_reraise\n");
                } else {
                    out.push_str("    mov rcx, rax\n    call lumen_raise\n");
                }
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let catch_lbl = self.new_label("catch");
                let end_lbl = self.new_label("tryend");
                let cleanup = crate::desugar::is_cleanup_var(catch_var);
                let push = if cleanup { "lumen_try_push_cleanup" } else { "lumen_try_push" };
                let _ = writeln!(out, "    call {push}");

                out.push_str("    mov rcx, rax\n");
                out.push_str("    call lumen_setjmp\n");
                out.push_str("    test eax, eax\n");
                let _ = writeln!(out, "    jnz {catch_lbl}");

                let outer_try_depth = ctx.try_depth;
                ctx.try_depth += 1;
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
                ctx.try_depth = outer_try_depth;
                let after_body_kinds = ctx.local_kinds.clone();
                let after_body_types = ctx.var_types.clone();

                out.push_str("    call lumen_try_pop\n");
                let _ = writeln!(out, "    jmp {end_lbl}");

                let _ = writeln!(out, "{catch_lbl}:");
                out.push_str("    call lumen_try_unwind_arena\n");
                let _ = before_kinds;
                ctx.local_kinds.clear();
                ctx.var_types = before_types.clone();
                ctx.var_types.remove(catch_var);
                let off = self.slot(ctx, catch_var);
                let caught = if cleanup { "lumen_caught_cleanup" } else { "lumen_caught" };
                let _ = writeln!(out, "    call {caught}");
                let _ = writeln!(out, "    mov [rbp{off}], rax");
                for st in catch_body {
                    self.gen_stmt(st, ctx, out)?;
                }
                let _ = writeln!(out, "{end_lbl}:");
                ctx.local_kinds =
                    crate::dispatch::intersect_map(&[after_body_kinds, ctx.local_kinds.clone()]);
                ctx.var_types =
                    crate::dispatch::intersect_map(&[after_body_types, ctx.var_types.clone()]);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
            }
            Stmt::SrcLine(n) => {
                self.cur_line = *n;
                self.store_line(ctx, out);
            }
            Stmt::Yield(_) => return Err(self.err("internal: unlowered yield in codegen")),
        }
        Ok(())
    }

    /// Emits a `for` body. A nested loop over the same name changes what the rest
    /// of this body reads, so the name escapes that loop.
    pub(super) fn gen_loop_body(
        &mut self,
        var: &str,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let added = Self::loop_binds(var, body)
            && Self::reads_here(var, body)
            && ctx.escaping_loop_vars.insert(var.to_string());
        for st in body {
            self.gen_stmt(st, ctx, out)?;
        }
        if added {
            ctx.escaping_loop_vars.remove(var);
        }
        Ok(())
    }

    pub(super) fn gen_range(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let ci = self.take_callee(ctx);
        let li = self.take_callee(ctx);

        let (counter, limit, use_regs): (String, String, bool) = match (ci, li) {
            (Some(c), Some(l)) => (c.to_string(), l.to_string(), true),
            _ => {
                let rawi = self.temp(ctx);
                let rawhi = self.temp(ctx);
                (format!("[rbp{rawi}]"), format!("[rbp{rawhi}]"), false)
            }
        };

        self.gen_expr(lo, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let _ = writeln!(out, "    mov {counter}, rax");
        self.gen_expr(hi, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let _ = writeln!(out, "    mov {limit}, rax");
        let ioff = self.slot(ctx, var);
        let var_raw = ctx.is_raw(var);
        ctx.var_types.remove(var);

        let may_promote = Self::may_promote(body, ctx);
        let mut promoted: Vec<String> = Vec::new();
        {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for st in body.iter() {
                if let Stmt::Assign {
                    target: Expr::Ident(v),
                    ..
                } = st
                {
                    if may_promote
                        && v != var
                        && ctx.raw_fval(v)
                        && !ctx.float_loc.contains_key(v)
                        && !seen.contains(v)
                        && Self::faccum_safe(v, body)
                    {
                        seen.insert(v.clone());
                        promoted.push(v.clone());
                    }
                }
            }
        }
        promoted.sort();

        let mut promoted_active: Vec<(String, &'static str, i32)> = Vec::new();
        for v in &promoted {
            if let Some(reg) = self.take_xmm(ctx) {
                let off = *ctx.locals.get(v).expect("raw-float local has a slot");

                let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                let _ = writeln!(out, "    movapd {reg}, xmm0");
                ctx.float_loc.insert(v.clone(), reg);
                promoted_active.push((v.clone(), reg, off));
            }
        }

        // Int accumulators: hoist a raw-int var read+written every iteration into a
        // callee-saved GPR for the loop, so the body uses register arithmetic instead
        // of load/store to its slot. Safety (as floats): var must be raw-int, not the
        // loop var, not already register-mapped, and only read-as-value (iaccum_safe).
        // Flushed to its slot at loop exit. Callee-saved so it survives any call in
        // the body (e.g. an index slow path). Reuses int_loc, honored by ident/eval_raw.
        let mut int_promoted: Vec<String> = Vec::new();
        {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for st in body.iter() {
                if let Stmt::Assign {
                    target: Expr::Ident(v),
                    ..
                } = st
                {
                    if may_promote
                        && v != var
                        && ctx.is_raw(v)
                        && !ctx.int_loc.contains_key(v)
                        && !seen.contains(v)
                        && Self::iaccum_safe(v, body)
                        && !Self::loop_binds(v, body)
                    {
                        seen.insert(v.clone());
                        int_promoted.push(v.clone());
                    }
                }
            }
        }
        int_promoted.sort();
        let mut promo_on: Vec<(String, &'static str, i32)> = Vec::new();
        for v in &int_promoted {
            if let Some(reg) = self.take_callee(ctx) {
                let off = *ctx.locals.get(v).expect("raw-int local has a slot");
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
                ctx.int_loc.insert(v.clone(), reg.to_string());
                promo_on.push((v.clone(), reg, off));
            }
        }

        let top = self.new_label("ftop");
        let end = self.new_label("fend");
        let cont = self.new_label("fcont");
        let _ = writeln!(out, "{top}:");

        if use_regs {
            let _ = writeln!(out, "    cmp {counter}, {limit}");
            let _ = writeln!(out, "    jge {end}");
            let _ = writeln!(out, "    mov rax, {counter}");
        } else {
            let _ = writeln!(out, "    mov rax, {counter}");
            let _ = writeln!(out, "    mov rcx, {limit}");
            out.push_str("    cmp rax, rcx\n");
            let _ = writeln!(out, "    jge {end}");
        }

        let mapped_loopvar =
            var_raw && use_regs && Self::used_body(var, body) && !Self::body_assigns(var, body);
        if mapped_loopvar {
            ctx.int_loc.insert(var.to_string(), counter.clone());
            if ctx.escaping_loop_vars.contains(var) {
                let _ = writeln!(out, "    mov [rbp{ioff}], rax");
            }
        } else if Self::used_body(var, body) || ctx.escaping_loop_vars.contains(var) {
            if !var_raw {
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        }
        self.poll_cond(body, out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        if mapped_loopvar {
            ctx.int_loc.remove(var);
        }
        let _ = writeln!(out, "{cont}:");

        if use_regs {
            let _ = writeln!(out, "    add {counter}, 1");
        } else {
            let _ = writeln!(out, "    mov rax, {counter}");
            out.push_str("    add rax, 1\n");
            let _ = writeln!(out, "    mov {counter}, rax");
        }
        let _ = writeln!(out, "    jmp {top}\n{end}:");

        for (v, reg, off) in &promoted_active {
            let _ = writeln!(out, "    movsd qword ptr [rbp{off}], {reg}");
            ctx.float_loc.remove(v);
        }
        for (v, reg, off) in &promo_on {
            let _ = writeln!(out, "    mov [rbp{off}], {reg}");
            ctx.int_loc.remove(v);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn gen_range_step(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        st: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let rawi = self.temp(ctx);
        let rawhi = self.temp(ctx);
        let rawst = self.temp(ctx);
        self.gen_expr(lo, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let _ = writeln!(out, "    mov [rbp{rawi}], rax");
        self.gen_expr(hi, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let _ = writeln!(out, "    mov [rbp{rawhi}], rax");
        self.gen_expr(st, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_range_bound\n");
        let _ = writeln!(out, "    mov [rbp{rawst}], rax");
        let _ = writeln!(
            out,
            "    mov rcx, rax\n    call lumen_range_step_check"
        );
        let ioff = self.slot(ctx, var);
        let var_raw = ctx.is_raw(var);
        ctx.var_types.remove(var);

        let top = self.new_label("fstop");
        let pos = self.new_label("fspos");
        let go = self.new_label("fsgo");
        let end = self.new_label("fsend");
        let cont = self.new_label("fscont");
        let _ = writeln!(out, "{top}:");
        let _ = writeln!(out, "    mov rax, [rbp{rawi}]");
        let _ = writeln!(out, "    mov rcx, [rbp{rawhi}]");
        let _ = writeln!(out, "    mov rdx, [rbp{rawst}]");
        let _ = writeln!(out, "    cmp rdx, 0\n    jg {pos}");
        let _ = writeln!(out, "    cmp rax, rcx\n    jle {end}\n    jmp {go}");
        let _ = writeln!(out, "{pos}:");
        let _ = writeln!(out, "    cmp rax, rcx\n    jge {end}");
        let _ = writeln!(out, "{go}:");
        if Self::used_body(var, body) || ctx.escaping_loop_vars.contains(var) {
            if !var_raw {
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        }
        self.poll_cond(body, out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "    mov rax, [rbp{rawi}]");
        // A step past the largest int ends the loop.
        let _ = writeln!(out, "    add rax, [rbp{rawst}]\n    jo {end}");
        let _ = writeln!(out, "    mov [rbp{rawi}], rax\n    jmp {top}\n{end}:");
        Ok(())
    }

    pub(super) fn gen_forlist(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        self.gen_expr(iter, ctx, out)?;

        out.push_str("    mov rcx, rax\n    call lumen_iter_start\n");
        let listoff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{listoff}], rax");
        let idxoff = self.temp(ctx);
        let _ = writeln!(out, "    mov qword ptr [rbp{idxoff}], 0");
        let eloff = self.temp(ctx);
        let _ = self.slot(ctx, var);
        ctx.var_types.remove(var);

        let top = self.new_label("ltop");
        let end = self.new_label("lend");
        let cont = self.new_label("lcont");
        let _ = writeln!(out, "{top}:");

        let _ = writeln!(out, "    mov rcx, [rbp{listoff}]");
        let _ = writeln!(out, "    lea rdx, [rbp{idxoff}]");
        let _ = writeln!(out, "    lea r8, [rbp{eloff}]");
        out.push_str("    call lumen_iter_next\n    test rax, rax\n");
        let _ = writeln!(out, "    jz {end}");
        let _ = writeln!(out, "    mov rax, [rbp{eloff}]");
        let voff = *ctx.locals.get(var).unwrap();
        let _ = writeln!(out, "    mov [rbp{voff}], rax");
        self.emit_poll(out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "    jmp {top}\n{end}:");
        Ok(())
    }

    pub(super) fn cond_false(
        &mut self,
        cond: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
        target: &str,
    ) -> Result<(), String> {
        if let Expr::Binary { op, lhs, rhs } = cond {
            let cc_false: Option<&str> = match op {
                BinOp::Lt => Some("jge"),
                BinOp::Le => Some("jg"),
                BinOp::Gt => Some("jle"),
                BinOp::Ge => Some("jl"),
                BinOp::Eq => Some("jne"),
                BinOp::Ne => Some("je"),
                _ => None,
            };
            if let Some(jcc) = cc_false {
                if self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx) {
                    let lhs_simple = self.simple_rop(lhs, ctx);
                    let rhs_simple = self.simple_rop(rhs, ctx);
                    match (&lhs_simple, &rhs_simple) {
                        (Some(l), Some(r)) => {
                            let _ = writeln!(out, "    mov r8, {l}");
                            let _ = writeln!(out, "    mov r9, {r}");
                        }
                        (_, Some(r)) => {
                            self.eval_raw(lhs, ctx, out)?;
                            out.push_str("    mov r8, rax\n");
                            let _ = writeln!(out, "    mov r9, {r}");
                        }
                        (Some(l), None) => {
                            self.eval_raw(rhs, ctx, out)?;
                            out.push_str("    mov r9, rax\n");
                            let _ = writeln!(out, "    mov r8, {l}");
                        }
                        (None, None) => {
                            self.eval_raw(lhs, ctx, out)?;
                            let lt = self.temp(ctx);
                            let _ = writeln!(out, "    mov [rbp{lt}], rax");
                            self.eval_raw(rhs, ctx, out)?;
                            let _ = writeln!(out, "    mov r9, rax");
                            let _ = writeln!(out, "    mov r8, [rbp{lt}]");
                        }
                    }
                    out.push_str("    cmp r8, r9\n");
                    let _ = writeln!(out, "    {jcc} {target}");
                    return Ok(());
                }
            }
        }
        self.gen_expr(cond, ctx, out)?;
        if Self::is_bool(cond) {
            out.push_str("    test al, 1\n");
            let _ = writeln!(out, "    jz {target}");
            return Ok(());
        }
        out.push_str("    mov rcx, rax\n    call lumen_truthy\n");
        out.push_str("    cmp rax, 0\n");
        let _ = writeln!(out, "    je {target}");
        Ok(())
    }
}
