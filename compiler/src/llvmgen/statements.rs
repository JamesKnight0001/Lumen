//! Functions, statements, loops and assignment.

use super::*;

impl LlvmGen {
    pub(crate) fn gen_fn(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<String>,
        raw_var: bool,
    ) -> Result<String, String> {
        self.tmp = 0;
        self.lbl = 0;
        let no_raw = has_trybody(&f.body) || std::env::var("LUMEN_NO_RAWSLOT").is_ok();
        let raw_slots: std::collections::HashSet<String> = if no_raw {
            std::collections::HashSet::new()
        } else {
            self.info.int_vars.get(&f.name).cloned().unwrap_or_default()
        };
        let raw_fslots: std::collections::HashSet<String> = if no_raw {
            std::collections::HashSet::new()
        } else {
            self.info
                .float_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|n| !raw_slots.contains(n) && n != "self")
                .collect()
        };
        let infallible = self.dbg.is_none()
            && raw_var
            && !has_trybody(&f.body)
            && stmts_infallible(&f.body, &f.name, &raw_slots, &raw_fslots);
        let fn_line = match f.start_line() {
            0 => first_src_line(&f.body),
            n => n as usize,
        };
        let dbg_sp = self.dbg.as_mut().map(|d| d.function(f, struct_hint.as_deref(), sym));
        let mut ctx = Ctx {
            local_kinds: HashMap::new(),
            var_types: HashMap::new(),
            locals: HashMap::new(),
            func: f.name.clone(),
            loops: Vec::new(),
            try_depth: 0,
            self_slot: None,
            has_try: has_trybody(&f.body),
            arena_now: false,
            // arena only if this fn has at least one eligible local AND no try
            // (an exception unwinds past our ret-time reset; v1 plays safe).
            has_arena: !has_trybody(&f.body)
                && self.arena.iter().any(|(fname, _)| fname == &f.name),
            // Raw-int slots: proven-int locals held unboxed. Off for try-functions
            // (setjmp/volatile-slot hazard) and when LUMEN_NO_RAWSLOT is set.
            raw_slots,
            raw_fslots,
            raw_var,
            infallible,
            last_expr: std::ptr::null(),
            caller_line: None,
            dbg_sp,
            dbg_line: fn_line,
            dbg_vars: Vec::new(),
        };

        // signature: i64 (i64 %a0, ...). `self` is already a regular param named
        // "self" in f.params for methods (the parser puts it there), so we do NOT
        // add an extra one - just lower every param uniformly.
        let mut params: Vec<String> = Vec::new();
        let mut prologue = String::new();
        for (i, p) in f.params.iter().enumerate() {
            let slot = format!("%p{i}.slot");
            if ctx.raw_var {
                params.push(format!("i64 %a{i}"));
                let _ = writeln!(prologue, "  {slot} = alloca i64");
                let _ = writeln!(prologue, "  store i64 %a{i}, ptr {slot}");
            } else {
                params.push(format!("i64 %a{i}"));
                if ctx.raw_fslots.contains(&p.name) {
                    let _ = writeln!(prologue, "  {slot} = alloca double");
                    let fp = self.vreg();
                    let _ = writeln!(prologue, "  {fp} = bitcast i64 %a{i} to double");
                    let _ = writeln!(prologue, "  store double {fp}, ptr {slot}");
                } else {
                    let _ = writeln!(prologue, "  {slot} = alloca i64");
                    // A raw-int param arrives boxed on the boxed entry ABI: unbox once
                    // here so the slot holds a plain i64 like other raw slots.
                    if ctx.raw_slots.contains(&p.name) && p.name != "self" {
                        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                        let sa = self.vreg();
                        let _ = writeln!(prologue, "  {sa} = call i64 @lumen_to_int(i64 %a{i})");
                        let _ = writeln!(prologue, "  store i64 {sa}, ptr {slot}");
                    } else {
                        let _ = writeln!(prologue, "  store i64 %a{i}, ptr {slot}");
                    }
                }
            }
            ctx.bind_local(&p.name, &slot);
            if let Some(kind) = self.type_recv_kind(&p.ty) {
                ctx.local_kinds.insert(p.name.clone(), kind);
            }
            if !matches!(p.ty, Type::Unknown) {
                ctx.var_types.insert(p.name.clone(), p.ty.clone());
            }
            if p.name == "self" {
                ctx.self_slot = Some(slot);
            }
        }
        // `self` is always an instance of the enclosing struct, regardless of
        // the declared parameter type.
        if let Some(hint) = struct_hint {
            ctx.local_kinds.insert("self".into(), RecvKind::Struct(hint));
        }

        let sig = params.join(", ");
        let fn_attrs = self.llvm_fn_attrs(f, sym == "lm_main");
        // Windows and Linux: unwind tables on every function, as Clang emits them, so
        // stack walkers can get through functions LLVM proves cannot throw;
        // and the function's name before its entry for error traces
        // (codegen::FN_NAME_MAGIC). An explicit alignment would move the
        // entry off the aligned address, so those functions go unnamed.
        let (unwind, name_prefix) = if ["windows", "linux"].iter().any(|os| self.target_triple.contains(os)) {
            let prefix = if f.attr_arg("align").is_none() {
                fn_name_prefix(&f.name)
            } else {
                String::new()
            };
            (" uwtable", prefix)
        } else {
            ("", String::new())
        };
        let dbg_fn = match ctx.dbg_sp {
            Some(sp) => format!(" !dbg !{sp}"),
            None => String::new(),
        };
        let mut b = String::new();
        if ctx.raw_var {
            let _ = writeln!(b, "define internal fastcc i64 @{sym}({sig}){unwind}{fn_attrs}{name_prefix}{dbg_fn} {{");
        } else {
            let _ = writeln!(b, "define i64 @{sym}({sig}){unwind}{fn_attrs}{name_prefix}{dbg_fn} {{");
        }
        b.push_str("entry:\n");
        let annotated_prologue = match (ctx.dbg_sp, self.dbg.as_mut()) {
            (Some(sp), Some(dbg)) => dbg.annotate(&prologue, f.line as usize, sp),
            _ => prologue,
        };
        b.push_str(&annotated_prologue);
        // Arena frame: mark on entry, reset before every ret. The token lives in
        // a fixed alloca so all rets can load it.
        if ctx.has_arena {
            self.need("lumen_arena_mark", "i64 @lumen_arena_mark()");
            self.need("lumen_arena_reset", "void @lumen_arena_reset(i64)");
            b.push_str("  %arena.tok = alloca i64\n");
            let mdbg = match (ctx.dbg_sp, self.dbg.as_mut()) {
                (Some(sp), Some(dbg)) => format!(", !dbg !{}", dbg.location(f.line as usize, sp)),
                _ => String::new(),
            };
            let _ = writeln!(b, "  %arena.m = call i64 @lumen_arena_mark(){mdbg}");
            b.push_str("  store i64 %arena.m, ptr %arena.tok\n");
        }

        let mut bodytext = String::new();
        let mut terminated = false;
        if f.start_line() == 0 && first_src_line(&f.body) == 1 && !ctx.infallible {
            let (address, line) = (self.line_address(&mut bodytext), self.vreg());
            let _ = writeln!(bodytext, "  {line} = load i32, {address}");
            ctx.caller_line = Some(line);
        }
        for st in &f.body {
            self.gen_stmt(st, &mut ctx, &mut bodytext, &mut terminated)
                .map_err(|e| crate::srcmap::with_line(e, if f.start_line() == 0 { 0 } else { ctx.dbg_line }))?;
            if terminated {
                break;
            }
        }
        // Hoist every `alloca` out of the body into the entry block. LLVM requires
        // an alloca to dominate all its uses; emitting them lazily inside branch
        // blocks breaks that. Our allocas never depend on runtime values, so
        // moving them to entry is always safe.
        let mut hoisted = String::new();
        let mut rest = String::new();
        for line in bodytext.lines() {
            if line.trim_start().contains(" = alloca ") {
                hoisted.push_str(line);
                hoisted.push('\n');
            } else if self.keep_frames {
                rest.push_str(&keep_frame_across_call(line, sym));
                rest.push('\n');
            } else {
                rest.push_str(line);
                rest.push('\n');
            }
        }
        // setjmp hazard: our custom lumen_longjmp restores callee-saved regs +
        // rsp, so any value LLVM keeps in a register across the setjmp is stale
        // after a catch. The C-standard fix is `volatile` on locals live across
        // setjmp. We apply it to every slot load/store in functions that contain
        // a try - this blocks mem2reg from promoting them into clobbered regs.
        // Functions with no try are untouched, so they keep full -O2 speed.
        if has_trybody(&f.body) {
            rest = rest
                .replace("  store i64 ", "  store volatile i64 ")
                .replace(" = load i64, ptr ", " = load volatile i64, ptr ");
        }
        if self.unoptimized {
            rest = reuse_own_frame(&rest, sym);
        }
        b.push_str(&hoisted);
        if let Some(sp) = ctx.dbg_sp {
            if !ctx.dbg_vars.is_empty() {
                self.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
                if let Some(dbg) = &mut self.dbg {
                    b.push_str(&dbg.declare(&ctx.dbg_vars, sp));
                }
            }
            if let Some(dbg) = &mut self.dbg {
                rest = dbg.annotate(&rest, f.line as usize, sp);
            }
        }
        b.push_str(&rest);
        if !terminated {
            if ctx.raw_var {
                // unreachable: raw variants are only emitted for functions the
                // types fixpoint proved end in a Return. Keep the IR valid.
                b.push_str("  ret i64 0\n");
            } else {
                // implicit `return nil`
                if ctx.has_arena {
                    b.push_str("  %arena.r0 = load i64, ptr %arena.tok\n");
                    b.push_str("  call void @lumen_arena_reset(i64 %arena.r0)\n");
                }
                b.push_str("  ret i64 9221964661971222528\n");
            }
        }
        b.push_str("}\n\n");
        Ok(b)
    }

    // ---- statements ----
    /// Notes the line that an error reports from here on.
    fn store_line(&mut self, ctx: &Ctx, out: &mut String) {
        if ctx.infallible {
            return;
        }
        let line = ctx.caller_line.clone().unwrap_or_else(|| ctx.dbg_line.to_string());
        // Store it directly instead of calling lumen_set_line - a call is an
        // optimization barrier on every statement. `lumen_line_slot` in the
        // runtime (values.c) says why Windows has a way of its own.
        // In try-functions we keep the CALL: a bare store can be sunk or
        // reordered across the custom setjmp/longjmp, scrambling which
        // line a fault reports. The call is opaque, so it stays put.
        if ctx.has_try {
            self.need("lumen_set_line", "void @lumen_set_line(i32)");
            let _ = writeln!(out, "  call void @lumen_set_line(i32 {line})");
            return;
        }
        let address = self.line_address(out);
        let _ = writeln!(out, "  store i32 {line}, {address}");
    }

    /// The typed address of the line that an error reports.
    fn line_address(&mut self, out: &mut String) -> String {
        if self.is_windows_target() && !self.target_triple.starts_with("aarch64") {
            if self.declared.insert("@lumen_line_slot".into()) {
                self.decls.push_str("@lumen_line_slot = external constant i64\n");
            }
            let (slot, at) = (self.vreg(), self.vreg());
            let _ = writeln!(out, "  {slot} = load i64, ptr @lumen_line_slot");
            let _ = writeln!(out, "  {at} = inttoptr i64 {slot} to ptr addrspace(256)");
            format!("ptr addrspace(256) {at}")
        } else {
            if self.declared.insert("@lumen_current_line".into()) {
                self.decls
                    .push_str("@lumen_current_line = external thread_local(initialexec) global i32\n");
            }
            "ptr @lumen_current_line".to_string()
        }
    }

    /// Stores the line of the statement again after the call `e`.
    pub(super) fn line_after(&mut self, e: &Expr, ctx: &Ctx, out: &mut String) {
        let is_variable = |name: &str| {
            ctx.locals.contains_key(name)
                || self.statics.contains_key(name)
                || self.value_statics.iter().any(|(n, _)| n == name)
        };
        if !std::ptr::eq(e, ctx.last_expr)
            && crate::lines::calls_program(e, &self.fns, &self.methods, is_variable)
        {
            self.store_line(ctx, out);
        }
    }

    pub(super) fn gen_stmt(
        &mut self,
        s: &Stmt,
        ctx: &mut Ctx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        ctx.last_expr = crate::lines::last_expr(s);
        match s {
            Stmt::SrcLine(n) => {
                ctx.dbg_line = (*n).max(1) as usize;
                ctx.caller_line = None;
                if ctx.infallible {
                    return Ok(());
                }
                if ctx.dbg_sp.is_some() {
                    debug_info::mark(out, ctx.dbg_line);
                }
                self.store_line(ctx, out);
            }
            Stmt::Let { name, ty, value, .. } => {
                let has_parts = match ty {
                    Type::Array(..) => true,
                    Type::Named(n) => self.structs.contains_key(n),
                    _ => false,
                };
                if has_parts && matches!(value, Expr::Zeroed) {
                    return Err(format!(
                        "'{name}' cannot be zeroed(): that makes raw memory, which only `@nogc` functions can hold; write `@nogc` above the function, or a list, or the struct with its fields"
                    ));
                }
                // Evaluate RHS before updating var_types so `let p = p.x` sees the old type.
                if ctx.raw_slots.contains(name) {
                    let rv = self.eval_int(value, ctx, out)?;
                    if !matches!(ty, Type::Unknown) {
                        ctx.var_types.insert(name.clone(), ty.clone());
                    } else {
                        ctx.var_types.remove(name);
                    }
                    let slot = match ctx.locals.get(name) {
                        Some(s) => s.clone(),
                        None => {
                            let s = format!("%l.{}", sanitize(name));
                            let _ = writeln!(out, "  {s} = alloca i64");
                            ctx.bind_local(name, &s);
                            s
                        }
                    };
                    let _ = writeln!(out, "  store i64 {rv}, ptr {slot}");
                    return Ok(());
                }
                if ctx.raw_fslots.contains(name) {
                    let fv = self.eval_float(value, ctx, out)?;
                    if !matches!(ty, Type::Unknown) {
                        ctx.var_types.insert(name.clone(), ty.clone());
                    } else {
                        ctx.var_types.remove(name);
                    }
                    let slot = match ctx.locals.get(name) {
                        Some(s) => s.clone(),
                        None => {
                            let s = format!("%l.{}", sanitize(name));
                            let _ = writeln!(out, "  {s} = alloca double");
                            ctx.bind_local(name, &s);
                            s
                        }
                    };
                    let _ = writeln!(out, "  store double {fv}, ptr {slot}");
                    return Ok(());
                }
                // If this local is arena-eligible, flag the upcoming literal so it
                // emits the _arena constructor. Reset right after the initializer.
                let was = ctx.arena_now;
                ctx.arena_now =
                    ctx.has_arena && self.arena.contains(&(ctx.func.clone(), name.clone()));
                let v = self.gen_expr(value, ctx, out)?;
                ctx.arena_now = was;
                if !matches!(ty, Type::Unknown) {
                    ctx.var_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    ctx.var_types.insert(name.clone(), cast_ty.clone());
                } else if let Some(st) =
                    crate::cabi::extern_struct_return(value, &self.struct_sources, &self.cabi)
                {
                    ctx.var_types.insert(name.clone(), st);
                } else {
                    ctx.var_types.remove(name);
                }
                match self.infer_recv_kind(value, ctx) {
                    Some(kind) => {
                        ctx.local_kinds.insert(name.clone(), kind);
                    }
                    None => {
                        ctx.local_kinds.remove(name);
                    }
                }
                let slot = match ctx.locals.get(name) {
                    Some(s) => s.clone(),
                    None => {
                        let s = format!("%l.{}", sanitize(name));
                        let _ = writeln!(out, "  {s} = alloca i64");
                        ctx.bind_local(name, &s);
                        s
                    }
                };
                let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                match crate::cabi::resolve_access(&deref, &self.cabi, &ctx.var_types)? {
                    Some(acc) => self.gen_caccess_store_expr(&acc, value, ctx, out)?,
                    None => {
                        return Err(
                            "dereference assignment requires a typed pointer (*T)".into(),
                        );
                    }
                }
            }
            Stmt::Assign { target, value } => {
                // Raw-int or raw-float slot target: store the unboxed value directly.
                // A `static` that no local shadows is not a slot: the type
                // analysis may still call it an int, but the store must reach
                // the global through the general path below.
                let static_target = matches!(target, Expr::Ident(n)
                    if !ctx.locals.contains_key(n)
                        && (self.statics.contains_key(n) || self.value_static_sym(n).is_some()));
                if let Expr::Ident(n) = target.clone() {
                    let n = &n;
                    if static_target {
                    } else if ctx.raw_slots.contains(n) {
                        let rv = self.eval_int(value, ctx, out)?;
                        let slot = match ctx.locals.get(n) {
                            Some(s) => s.clone(),
                            None => {
                                let s = format!("%l.{}", sanitize(n));
                                let _ = writeln!(out, "  {s} = alloca i64");
                                ctx.bind_local(n, &s);
                                s
                            }
                        };
                        let _ = writeln!(out, "  store i64 {rv}, ptr {slot}");
                        return Ok(());
                    }
                    if !static_target && ctx.raw_fslots.contains(n) {
                        let fv = self.eval_float(value, ctx, out)?;
                        let slot = match ctx.locals.get(n) {
                            Some(s) => s.clone(),
                            None => {
                                let s = format!("%l.{}", sanitize(n));
                                let _ = writeln!(out, "  {s} = alloca double");
                                ctx.bind_local(n, &s);
                                s
                            }
                        };
                        let _ = writeln!(out, "  store double {fv}, ptr {slot}");
                        return Ok(());
                    }
                }
                if matches!(target, Expr::Index { .. } | Expr::Field { .. }) {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)?
                    {
                        let Some(root) = acc.by_value_root() else {
                            self.gen_caccess_store_expr(&acc, value, ctx, out)?;
                            return Ok(());
                        };
                        self.gen_by_what_it_holds(
                            &acc,
                            root,
                            ctx,
                            out,
                            |g, ctx, out| g.gen_caccess_store_expr(&acc, value, ctx, out),
                            |g, ctx, out| {
                                let v = g.gen_expr(value, ctx, out)?;
                                g.gen_assign(target, &v, ctx, out)
                            },
                        )?;
                        return Ok(());
                    }
                }
                let v = self.gen_expr(value, ctx, out)?;
                if let Expr::Ident(n) = target {
                    match self.infer_recv_kind(value, ctx) {
                        Some(kind) => {
                            ctx.local_kinds.insert(n.clone(), kind);
                        }
                        None => {
                            ctx.local_kinds.remove(n);
                        }
                    }
                }
                self.gen_assign(target, &v, ctx, out)?;
            }
            Stmt::ExprStmt(e) => {
                let _ = self.gen_expr(e, ctx, out)?;
            }
            Stmt::Return(opt) => {
                let v = match opt {
                    Some(e) if ctx.raw_var => {
                        // raw variant: compute directly in i64 and return i64.
                        self.eval_int(e, ctx, out)?
                    }
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None if ctx.raw_var => "0".to_string(),
                    None => {
                        self.need("lumen_nil", "i64 @lumen_nil()");
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                if ctx.try_depth > 0 {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in 0..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                }
                // free this frame's arena objects before returning. Safe: escape
                // analysis guarantees no arena local is the returned value.
                if ctx.has_arena {
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = load i64, ptr %arena.tok");
                    let _ = writeln!(out, "  call void @lumen_arena_reset(i64 {t})");
                }
                let _ = writeln!(out, "  ret i64 {v}");
                *term = true;
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.gen_if(cond, then, elifs, els, ctx, out, term)?;
            }
            Stmt::While { cond, body } => {
                let before = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let top = self.label("wtop");
                let bodyl = self.label("wbody");
                let end = self.label("wend");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{top}:");
                if !crate::lines::is_plain_condition(cond) {
                    self.store_line(ctx, out);
                }
                let c = self.gen_truthy(cond, ctx, out)?;
                let _ = writeln!(out, "  br i1 {c}, label %{bodyl}, label %{end}");
                let _ = writeln!(out, "{bodyl}:");
                if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
                    self.gc_poll(out);
                }
                ctx.loops.push((top.clone(), end.clone(), ctx.try_depth));
                let mut t = false;
                for st in body {
                    self.gen_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{top}");
                }
                let _ = writeln!(out, "{end}:");
                Self::keep_only_stable_local_kinds(&before, &before_types, ctx);
            }
            Stmt::For { var, iter, body } => {
                let before = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // `for i in range(n)` and `for i in range(lo, hi)` have the same
                // iteration semantics as `lo..hi`. Lower them to the counter loop
                // instead of materializing a boxed list and then copying it
                // (LB-07 step 1). `range(...)` used as a value still allocates.
                let step_bounds = match iter {
                    Expr::Call { callee, args } => match &**callee {
                        Expr::Ident(n) if n == "range" => match args.as_slice() {
                            [lo, hi, st] => Some((lo, hi, st)),
                            _ => None,
                        },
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
                Self::keep_only_stable_local_kinds(&before, &before_types, ctx);
            }
            Stmt::Break => {
                if let Some((_, end, target_try_depth)) = ctx.loops.last().cloned() {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in target_try_depth..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                    let _ = writeln!(out, "  br label %{end}");
                    *term = true;
                } else {
                    return Err("break outside loop".into());
                }
            }
            Stmt::Continue => {
                if let Some((cont, _, target_try_depth)) = ctx.loops.last().cloned() {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in target_try_depth..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                    let _ = writeln!(out, "  br label %{cont}");
                    *term = true;
                } else {
                    return Err("continue outside loop".into());
                }
            }
            Stmt::Raise(e) => {
                let v = self.gen_expr(e, ctx, out)?;
                self.need("lumen_raise", "i64 @lumen_raise(i64)");
                self.need("lumen_reraise", "i64 @lumen_reraise(i64)");
                let reraise = crate::desugar::is_cleanup_reraise(e);
                let raise = if reraise { "lumen_reraise" } else { "lumen_raise" };
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{raise}(i64 {v})");
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.gen_try(body, catch_var, catch_body, ctx, out, term)?;
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for st in body {
                    if *term {
                        break;
                    }
                    self.gen_stmt(st, ctx, out, term)?;
                }
            }
            Stmt::Yield(_) => return Err("internal: unlowered yield in llvmgen".into()),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn gen_if(
        &mut self,
        cond: &Expr,
        then: &[Stmt],
        elifs: &[(Expr, Vec<Stmt>)],
        els: &Option<Vec<Stmt>>,
        ctx: &mut Ctx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        // Build a chain: cond -> then; elif... ; else. Branch-local bindings are
        // not visible in sibling arms, so each arm starts from the pre-if kind
        // environment; sharing one evolving map let a `let x = [...]` in a dead
        // `then` make an `elif`'s struct receiver look like a list (the backend
        // counterpart of P3-06, visible only with the optimizer off).
        let end = self.label("ifend");
        let base = ctx.local_kinds.clone();
        let base_types = ctx.var_types.clone();
        let mut arm_kinds: Vec<HashMap<String, RecvKind>> = Vec::new();
        let mut arm_types: Vec<HashMap<String, Type>> = Vec::new();
        let mut branches: Vec<(&Expr, &[Stmt])> = vec![(cond, then)];
        for (c, b) in elifs {
            branches.push((c, b));
        }
        let mut all_term = true;
        let line = ctx.dbg_line;
        for (i, (c, b)) in branches.iter_mut().enumerate() {
            if i > 0 {
                let (own, body) = crate::ast::elif_line(b);
                match own {
                    Some(n) => self.gen_stmt(&Stmt::SrcLine(n), ctx, out, &mut false)?,
                    None => ctx.dbg_line = line,
                }
                *b = body;
                ctx.local_kinds = base.clone();
                ctx.var_types = base_types.clone();
            }
            let thenl = self.label("then");
            let nextl = self.label("next");
            let cv = self.gen_truthy(c, ctx, out)?;
            let _ = writeln!(out, "  br i1 {cv}, label %{thenl}, label %{nextl}");
            let _ = writeln!(out, "{thenl}:");
            let mut t = false;
            for st in *b {
                self.gen_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                let _ = writeln!(out, "  br label %{end}");
                all_term = false;
                arm_kinds.push(ctx.local_kinds.clone());
                arm_types.push(ctx.var_types.clone());
            }
            let _ = writeln!(out, "{nextl}:");
        }
        // else
        ctx.local_kinds = base.clone();
        ctx.var_types = base_types.clone();
        match els {
            Some(b) => {
                let mut t = false;
                for st in b {
                    self.gen_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                if !t {
                    let _ = writeln!(out, "  br label %{end}");
                    all_term = false;
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                }
            }
            None => {
                let _ = writeln!(out, "  br label %{end}");
                all_term = false;
                arm_kinds.push(base);
                arm_types.push(base_types);
            }
        }
        let _ = writeln!(out, "{end}:");
        ctx.local_kinds = crate::dispatch::intersect_map(&arm_kinds);
        ctx.var_types = crate::dispatch::intersect_map(&arm_types);
        // only mark terminated if every branch + else terminated AND there is no
        // fallthrough end use - we keep `end:` labeled so emit a no-op landing.
        // Conservatively never mark terminated (end: is reachable label).
        let _ = all_term;
        let _ = term;
        Ok(())
    }

    pub(super) fn gen_range(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        // i = lo; while i < hi: var = box(i); body; i += 1
        let ci = if self.known_int(lo, ctx) {
            self.eval_int(lo, ctx, out)?
        } else {
            self.need("lumen_range_bound", "i64 @lumen_range_bound(i64)");
            let lov = self.gen_expr(lo, ctx, out)?;
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_range_bound(i64 {lov})");
            r
        };
        let hiu = if self.known_int(hi, ctx) {
            self.eval_int(hi, ctx, out)?
        } else {
            self.need("lumen_range_bound", "i64 @lumen_range_bound(i64)");
            let hiv = self.gen_expr(hi, ctx, out)?;
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_range_bound(i64 {hiv})");
            r
        };
        // counter + limit in allocas (simple, correct; LLVM promotes to regs)
        ctx.var_types.remove(var);
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {ci}, ptr {cslot}");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hiu}, ptr {lslot}");
        // var slot
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.bind_local(var, &s);
                s
            }
        };
        let top = self.label("ftop");
        let bodyl = self.label("fbody");
        let cont = self.label("fcont");
        let end = self.label("fend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let curi = self.vreg();
        let _ = writeln!(out, "  {curi} = load i64, ptr {cslot}");
        let limi = self.vreg();
        let _ = writeln!(out, "  {limi} = load i64, ptr {lslot}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp slt i64 {curi}, {limi}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        // raw-int loop var: store the raw counter (curi is already a plain i64),
        // skipping the per-iteration lumen_from_int box. Boxed-context reads of
        // the var re-box on demand (gen_expr Ident).
        if ctx.raw_slots.contains(var) {
            let _ = writeln!(out, "  store i64 {curi}, ptr {vslot}");
        } else {
            let boxed = self.box_int(&curi, out);
            let _ = writeln!(out, "  store i64 {boxed}, ptr {vslot}");
        }
        // skip the GC poll when the body provably can't allocate (tight numeric loop)
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let cur2 = self.vreg();
        let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
        let inc = self.vreg();
        let _ = writeln!(out, "  {inc} = add i64 {cur2}, 1");
        let _ = writeln!(out, "  store i64 {inc}, ptr {cslot}");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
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
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        let to_i64 = |this: &mut Self, e: &Expr, ctx: &mut Ctx, out: &mut String| -> Result<String, String> {
            if this.known_int(e, ctx) {
                this.eval_int(e, ctx, out)
            } else {
                this.need("lumen_range_bound", "i64 @lumen_range_bound(i64)");
                let v = this.gen_expr(e, ctx, out)?;
                let r = this.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_range_bound(i64 {v})");
                Ok(r)
            }
        };
        let ci = to_i64(self, lo, ctx, out)?;
        let hiu = to_i64(self, hi, ctx, out)?;
        let sti = to_i64(self, st, ctx, out)?;
        self.need(
            "lumen_range_step_check",
            "void @lumen_range_step_check(i64)",
        );
        let _ = writeln!(out, "  call void @lumen_range_step_check(i64 {sti})");

        ctx.var_types.remove(var);
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {ci}, ptr {cslot}");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hiu}, ptr {lslot}");
        let sslot = self.vreg();
        let _ = writeln!(out, "  {sslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {sti}, ptr {sslot}");
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.bind_local(var, &s);
                s
            }
        };
        let top = self.label("fstop");
        let bodyl = self.label("fsbody");
        let cont = self.label("fscont");
        let end = self.label("fsend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let curi = self.vreg();
        let _ = writeln!(out, "  {curi} = load i64, ptr {cslot}");
        let limi = self.vreg();
        let _ = writeln!(out, "  {limi} = load i64, ptr {lslot}");
        let stepi = self.vreg();
        let _ = writeln!(out, "  {stepi} = load i64, ptr {sslot}");
        let pos = self.vreg();
        let _ = writeln!(out, "  {pos} = icmp sgt i64 {stepi}, 0");
        let cmp_lt = self.vreg();
        let _ = writeln!(out, "  {cmp_lt} = icmp slt i64 {curi}, {limi}");
        let cmp_gt = self.vreg();
        let _ = writeln!(out, "  {cmp_gt} = icmp sgt i64 {curi}, {limi}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = select i1 {pos}, i1 {cmp_lt}, i1 {cmp_gt}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        if ctx.raw_slots.contains(var) {
            let _ = writeln!(out, "  store i64 {curi}, ptr {vslot}");
        } else {
            let boxed = self.box_int(&curi, out);
            let _ = writeln!(out, "  store i64 {boxed}, ptr {vslot}");
        }
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st_node in body {
            self.gen_stmt(st_node, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let cur2 = self.vreg();
        let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
        let step2 = self.vreg();
        let _ = writeln!(out, "  {step2} = load i64, ptr {sslot}");
        // A step past the largest int ends the loop.
        self.need("llvm.sadd.with.overflow.i64", "{ i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64)");
        let [pair, inc, over] = [self.vreg(), self.vreg(), self.vreg()];
        let _ = writeln!(out, "  {pair} = call {{ i64, i1 }} @llvm.sadd.with.overflow.i64(i64 {cur2}, i64 {step2})");
        let _ = writeln!(out, "  {inc} = extractvalue {{ i64, i1 }} {pair}, 0");
        let _ = writeln!(out, "  {over} = extractvalue {{ i64, i1 }} {pair}, 1");
        let _ = writeln!(out, "  store i64 {inc}, ptr {cslot}");
        let _ = writeln!(out, "  br i1 {over}, label %{end}, label %{top}");
        let _ = writeln!(out, "{end}:");
        Ok(())
    }

    pub(super) fn llvm_fn_attrs(&self, f: &FnDef, is_main: bool) -> String {
        let mut out = String::new();
        // Error traces: `main` keeps its frame in every build, and every
        // function does when the optimizer is off. A frame also goes missing
        // when its last call becomes a jump (see `keep_frame_across_call`).
        if is_main {
            out.push_str(" noinline \"disable-tail-calls\"=\"true\"");
        } else if f.has_attr("inline") {
            out.push_str(" alwaysinline");
        } else if f.has_attr("cold") {
            out.push_str(" cold noinline");
        } else if self.keep_frames {
            out.push_str(" noinline");
        }
        if let Some(a) = f.attr_arg("align") {
            if let Ok(n) = a.parse::<usize>() {
                if n.is_power_of_two() {
                    let _ = write!(out, " align {n}");
                }
            }
        }
        out
    }

    pub(super) fn readonly_list_ident(iter: &Expr, body: &[Stmt]) -> Option<String> {
        let Expr::Ident(list_var) = iter else {
            return None;
        };
        if Self::stmts_readonly_for_list(list_var, body) {
            Some(list_var.clone())
        } else {
            None
        }
    }

    pub(super) fn stmts_readonly_for_list(list_var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| Self::stmt_readonly_for_list(list_var, s))
    }

    pub(super) fn stmt_readonly_for_list(list_var: &str, s: &Stmt) -> bool {
        match s {
            Stmt::Let { name, value, .. } => {
                name != list_var && Self::expr_readonly_for_list(list_var, value)
            }
            Stmt::Assign { target, value } => {
                let lhs_ok = match target {
                    Expr::Ident(n) => n != list_var,
                    Expr::Index { obj, index } => {
                        !matches!(obj.as_ref(), Expr::Ident(n) if n == list_var)
                            && Self::expr_readonly_for_list(list_var, obj)
                            && Self::expr_readonly_for_list(list_var, index)
                    }
                    Expr::Field { obj, .. } => {
                        !matches!(obj.as_ref(), Expr::Ident(n) if n == list_var)
                            && Self::expr_readonly_for_list(list_var, obj)
                    }
                    _ => false,
                };
                lhs_ok && Self::expr_readonly_for_list(list_var, value)
            }
            Stmt::DerefAssign { .. }
            | Stmt::Try { .. }
            | Stmt::Raise(_)
            | Stmt::Unsafe(_)
            | Stmt::Defer(_)
            | Stmt::ErrDefer(_)
            | Stmt::Yield(_) => false,
            Stmt::ExprStmt(e) => Self::expr_readonly_for_list(list_var, e),
            Stmt::Return(Some(e)) => Self::expr_readonly_for_list(list_var, e),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => true,
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::stmts_readonly_for_list(list_var, then)
                    && elifs.iter().all(|(c, b)| {
                        Self::expr_readonly_for_list(list_var, c)
                            && Self::stmts_readonly_for_list(list_var, b)
                    })
                    && els
                        .as_ref()
                        .map(|b| Self::stmts_readonly_for_list(list_var, b))
                        .unwrap_or(true)
            }
            Stmt::While { cond, body } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::stmts_readonly_for_list(list_var, body)
            }
            Stmt::For { var, iter, body } => {
                var != list_var
                    && Self::expr_readonly_for_list(list_var, iter)
                    && Self::stmts_readonly_for_list(list_var, body)
            }
        }
    }

    pub(super) fn is_safe_readonly_callee(callee: &Expr) -> bool {
        match callee {
            Expr::Ident(n) => matches!(
                n.as_str(),
                "len"
                    | "abs"
                    | "min"
                    | "max"
                    | "int"
                    | "float"
                    | "str"
                    | "ord"
                    | "chr"
                        | "byte"
                    | "round"
                    | "print"
                    | "assert"
                    | "is_digit"
                    | "is_alpha"
                    | "is_space"
            ),
            Expr::Field { obj, .. } => matches!(obj.as_ref(), Expr::Ident(m) if m == "math"),
            _ => false,
        }
    }

    pub(super) fn expr_readonly_for_list(list_var: &str, e: &Expr) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::Ident(_)
            | Expr::SelfExpr => true,
            Expr::Unary { expr, .. } => Self::expr_readonly_for_list(list_var, expr),
            Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
                Self::expr_readonly_for_list(list_var, lhs)
                    && Self::expr_readonly_for_list(list_var, rhs)
            }
            Expr::Index { obj, index } => {
                Self::expr_readonly_for_list(list_var, obj)
                    && Self::expr_readonly_for_list(list_var, index)
            }
            Expr::Call { callee, args } => {
                Self::is_safe_readonly_callee(callee)
                    && args
                        .iter()
                        .all(|a| Self::expr_readonly_for_list(list_var, a))
            }
            Expr::Method { obj, name, args } => {
                let on_target = matches!(obj.as_ref(), Expr::Ident(n) if n == list_var);
                if name == "len"
                    || (!on_target
                        && !matches!(
                            name.as_str(),
                            "push" | "pop" | "insert" | "remove" | "sort" | "reverse"
                        ))
                {
                    let allow_builtin_module =
                        matches!(obj.as_ref(), Expr::Ident(m) if m == "math");
                    if on_target || allow_builtin_module {
                        args.iter()
                            .all(|a| Self::expr_readonly_for_list(list_var, a))
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            Expr::IfElse { cond, then, els } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::expr_readonly_for_list(list_var, then)
                    && Self::expr_readonly_for_list(list_var, els)
            }
            Expr::FStr(parts) => parts.iter().all(|p| match p {
                FStrPart::Lit(_) => true,
                FStrPart::Expr(x) => Self::expr_readonly_for_list(list_var, x),
            }),
            _ => false,
        }
    }

    pub(super) fn gen_forlist(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        // An operator method such as `__str__` may change the list that the
        // loop goes over, and a loop does not show which one runs.
        let user_code = self.methods.keys().any(|(_, m)| crate::ast::dunder_op_id(m).is_some());
        let fast_readonly = !user_code
            && Self::readonly_list_ident(iter, body).is_some()
            && std::env::var("LUMEN_NO_FAST_ITER").is_err();

        if fast_readonly {
            self.need("lumen_iter_start", "i64 @lumen_iter_start(i64)");
            self.need("lumen_iter_next", "i64 @lumen_iter_next(i64, ptr, ptr)");
            self.need("lumen_list_len_fast", "i64 @lumen_list_len_fast(i64)");
            self.need("lumen_list_items_ptr", "ptr @lumen_list_items_ptr(i64)");

            let it = self.gen_expr(iter, ctx, out)?;
            let flen = self.vreg();
            let _ = writeln!(out, "  {flen} = call i64 @lumen_list_len_fast(i64 {it})");
            let is_lst = self.vreg();
            let _ = writeln!(out, "  {is_lst} = icmp sge i64 {flen}, 0");

            let fast_prep = self.label("fprep");
            let slow_prep = self.label("sprep");
            let prep_join = self.label("pjoin");
            let _ = writeln!(out, "  br i1 {is_lst}, label %{fast_prep}, label %{slow_prep}");

            // The loop below reads elements through the raw items pointer
            // only, so after this point LLVM treats the list value itself as
            // dead and may keep it in no register or stack slot. The
            // conservative GC would then free the list (and its items) at a
            // safepoint inside the loop. A volatile store into a stack slot
            // keeps a NaN-boxed reference visible to the stack scan for the
            // whole loop. The slow path's prepared copy has no other owner
            // at all, so it is pinned the same way.
            //
            // Only a list is read through its items. Any other value (a map,
            // a string, a generator) is stepped by the runtime, as in the
            // general loop below. Both kinds share one copy of the body.
            let keep = self.vreg();
            let _ = writeln!(out, "  {keep} = alloca i64");

            let _ = writeln!(out, "{fast_prep}:");
            let _ = writeln!(out, "  store volatile i64 {it}, ptr {keep}");
            let fptr = self.vreg();
            let _ = writeln!(out, "  {fptr} = call ptr @lumen_list_items_ptr(i64 {it})");
            let _ = writeln!(out, "  br label %{prep_join}");

            let _ = writeln!(out, "{slow_prep}:");
            let slst = self.vreg();
            let _ = writeln!(out, "  {slst} = call i64 @lumen_iter_start(i64 {it})");
            let _ = writeln!(out, "  store volatile i64 {slst}, ptr {keep}");
            let _ = writeln!(out, "  br label %{prep_join}");

            let _ = writeln!(out, "{prep_join}:");
            let data_ptr = self.vreg();
            let _ = writeln!(
                out,
                "  {data_ptr} = phi ptr [ {fptr}, %{fast_prep} ], [ null, %{slow_prep} ]"
            );

            let islot = self.vreg();
            let _ = writeln!(out, "  {islot} = alloca i64");
            let _ = writeln!(out, "  store i64 0, ptr {islot}");
            ctx.var_types.remove(var);
            let vslot = match ctx.locals.get(var) {
                Some(s) => s.clone(),
                None => {
                    let s = format!("%l.{}", sanitize(var));
                    let _ = writeln!(out, "  {s} = alloca i64");
                    ctx.bind_local(var, &s);
                    s
                }
            };
            let top = self.label("ltop");
            let bodyl = self.label("lbody");
            let cont = self.label("lcont");
            let end = self.label("lend");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{top}:");
            let i = self.vreg();
            let _ = writeln!(out, "  {i} = load i64, ptr {islot}");
            let list_test = self.label("llist");
            let list_get = self.label("lget");
            let step_test = self.label("lstep");
            let _ = writeln!(out, "  br i1 {is_lst}, label %{list_test}, label %{step_test}");

            let _ = writeln!(out, "{step_test}:");
            let stepped = self.vreg();
            let _ = writeln!(out, "  {stepped} = load volatile i64, ptr {keep}");
            let ok = self.vreg();
            let _ = writeln!(
                out,
                "  {ok} = call i64 @lumen_iter_next(i64 {stepped}, ptr {islot}, ptr {vslot})"
            );
            let more = self.vreg();
            let _ = writeln!(out, "  {more} = icmp ne i64 {ok}, 0");
            if ctx.raw_slots.contains(var) {
                let unbox = self.label("lunbox");
                let _ = writeln!(out, "  br i1 {more}, label %{unbox}, label %{end}");
                let _ = writeln!(out, "{unbox}:");
                let boxed = self.vreg();
                let _ = writeln!(out, "  {boxed} = load i64, ptr {vslot}");
                let u = self.unbox_int(&boxed, out);
                let _ = writeln!(out, "  store i64 {u}, ptr {vslot}");
                let _ = writeln!(out, "  br label %{bodyl}");
            } else {
                let _ = writeln!(out, "  br i1 {more}, label %{bodyl}, label %{end}");
            }

            let _ = writeln!(out, "{list_test}:");
            let cmp = self.vreg();
            let _ = writeln!(out, "  {cmp} = icmp slt i64 {i}, {flen}");
            let _ = writeln!(out, "  br i1 {cmp}, label %{list_get}, label %{end}");
            let _ = writeln!(out, "{list_get}:");
            let ep = self.vreg();
            let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {data_ptr}, i64 {i}");
            let el = self.vreg();
            let _ = writeln!(out, "  {el} = load i64, ptr {ep}");
            if ctx.raw_slots.contains(var) {
                let u = self.unbox_int(&el, out);
                let _ = writeln!(out, "  store i64 {u}, ptr {vslot}");
            } else {
                let _ = writeln!(out, "  store i64 {el}, ptr {vslot}");
            }
            let _ = writeln!(out, "  br label %{bodyl}");
            let _ = writeln!(out, "{bodyl}:");
            if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
                self.gc_poll(out);
            }
            ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
            let mut t = false;
            for st in body {
                self.gen_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            ctx.loops.pop();
            if !t {
                let _ = writeln!(out, "  br label %{cont}");
            }
            let _ = writeln!(out, "{cont}:");
            // The runtime moves the index of a stepped value itself.
            let by = self.vreg();
            let _ = writeln!(out, "  {by} = zext i1 {is_lst} to i64");
            let i2 = self.vreg();
            let _ = writeln!(out, "  {i2} = load i64, ptr {islot}");
            let inc = self.vreg();
            let _ = writeln!(out, "  {inc} = add i64 {i2}, {by}");
            let _ = writeln!(out, "  store i64 {inc}, ptr {islot}");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{end}:");
            return Ok(());
        }

        self.need("lumen_iter_start", "i64 @lumen_iter_start(i64)");
        self.need("lumen_iter_next", "i64 @lumen_iter_next(i64, ptr, ptr)");
        let it = self.gen_expr(iter, ctx, out)?;
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @lumen_iter_start(i64 {it})");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
        let islot = self.vreg();
        let _ = writeln!(out, "  {islot} = alloca i64");
        let _ = writeln!(out, "  store i64 0, ptr {islot}");
        let elslot = self.vreg();
        let _ = writeln!(out, "  {elslot} = alloca i64");
        ctx.var_types.remove(var);
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.bind_local(var, &s);
                s
            }
        };
        let top = self.label("ltop");
        let bodyl = self.label("lbody");
        let cont = self.label("lcont");
        let end = self.label("lend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let l2 = self.vreg();
        let _ = writeln!(out, "  {l2} = load i64, ptr {lslot}");
        let ok = self.vreg();
        let _ = writeln!(
            out,
            "  {ok} = call i64 @lumen_iter_next(i64 {l2}, ptr {islot}, ptr {elslot})"
        );
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp ne i64 {ok}, 0");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        let el = self.vreg();
        let _ = writeln!(out, "  {el} = load i64, ptr {elslot}");
        // raw-int loop var: the element is a NaN-boxed int; unbox before storing
        // so the slot holds a plain i64 consistent with raw_slots reads.
        if ctx.raw_slots.contains(var) {
            let u = self.unbox_int(&el, out);
            let _ = writeln!(out, "  store i64 {u}, ptr {vslot}");
        } else {
            let _ = writeln!(out, "  store i64 {el}, ptr {vslot}");
        }
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
        Ok(())
    }

    pub(super) fn gen_try(
        &mut self,
        body: &[Stmt],
        catch_var: &str,
        catch_body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
        _term: &mut bool,
    ) -> Result<(), String> {
        // mirror asm: buf = lumen_try_push(); r = lumen_setjmp(buf); if r: catch
        // else body + pop. lumen_setjmp is a custom naked setjmp, so it MUST be
        // marked returns_twice or LLVM will move code illegally across it. All
        // locals live in allocas (and we reload on every read), so values stay
        // valid after the longjmp lands in the catch block.
        let (push, caught) = if crate::desugar::is_cleanup_var(catch_var) {
            ("lumen_try_push_cleanup", "lumen_caught_cleanup")
        } else {
            ("lumen_try_push", "lumen_caught")
        };
        self.need(push, &format!("ptr @{push}()"));
        self.need("lumen_try_pop", "void @lumen_try_pop()");
        self.need("lumen_setjmp", "i32 @lumen_setjmp(ptr) returns_twice");
        self.need(caught, &format!("i64 @{caught}()"));
        let catchl = self.label("catch");
        let bodyl = self.label("trybody");
        let end = self.label("tryend");
        let buf = self.vreg();
        let _ = writeln!(out, "  {buf} = call ptr @{push}()");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = call i32 @lumen_setjmp(ptr {buf})");
        let nz = self.vreg();
        let _ = writeln!(out, "  {nz} = icmp ne i32 {r}, 0");
        let _ = writeln!(out, "  br i1 {nz}, label %{catchl}, label %{bodyl}");
        // body path
        let _ = writeln!(out, "{bodyl}:");
        let outer_try_depth = ctx.try_depth;
        let pre_try_kinds = ctx.local_kinds.clone();
        let pre_try_types = ctx.var_types.clone();
        ctx.try_depth += 1;
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.try_depth = outer_try_depth;
        let after_body_kinds = ctx.local_kinds.clone();
        let after_body_types = ctx.var_types.clone();
        if !t {
            let _ = writeln!(out, "  call void @lumen_try_pop()");
            let _ = writeln!(out, "  br label %{end}");
        }
        // catch path: bind msg, run catch body
        let _ = pre_try_kinds;
        ctx.local_kinds.clear();
        ctx.var_types = pre_try_types;
        ctx.var_types.remove(catch_var);
        let _ = writeln!(out, "{catchl}:");
        self.need("lumen_try_unwind_arena", "void @lumen_try_unwind_arena()");
        let _ = writeln!(out, "  call void @lumen_try_unwind_arena()");
        let msg = self.vreg();
        let _ = writeln!(out, "  {msg} = call i64 @{caught}()");
        let slot = match ctx.locals.get(catch_var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(catch_var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.bind_local(catch_var, &s);
                s
            }
        };
        let _ = writeln!(out, "  store i64 {msg}, ptr {slot}");
        let mut t2 = false;
        for st in catch_body {
            self.gen_stmt(st, ctx, out, &mut t2)?;
            if t2 {
                break;
            }
        }
        let after_catch_kinds = ctx.local_kinds.clone();
        let after_catch_types = ctx.var_types.clone();
        if !t2 {
            let _ = writeln!(out, "  br label %{end}");
        }
        let _ = writeln!(out, "{end}:");
        let mut exit_kinds = Vec::new();
        let mut exit_types = Vec::new();
        if !t {
            exit_kinds.push(after_body_kinds);
            exit_types.push(after_body_types);
        }
        if !t2 {
            exit_kinds.push(after_catch_kinds);
            exit_types.push(after_catch_types);
        }
        ctx.local_kinds = crate::dispatch::intersect_map(&exit_kinds);
        ctx.var_types = crate::dispatch::intersect_map(&exit_types);
        Ok(())
    }

    // assignment target: ident | index | field
    pub(super) fn gen_assign(
        &mut self,
        target: &Expr,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        match target {
            Expr::Ident(n) => {
                if let Some(slot) = ctx.locals.get(n) {
                    let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
                } else if let Some(sym) = self.value_static_sym(n) {
                    self.need("lumen_static_set", "void @lumen_static_set(ptr, i64)");
                    let _ = writeln!(out, "  call void @lumen_static_set(ptr @{sym}, i64 {v})");
                } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    use crate::llvm_nogc::NativeTy;
                    if nty.is_aggregate() {
                        return Err(format!("cannot assign scalar value to static aggregate '{n}'"));
                    }
                    let align = nty.align(&self.cabi);
                    match nty {
                        NativeTy::F16 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let h = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  {h} = fptrunc float {f} to half");
                            let _ = writeln!(out, "  store half {h}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Bf16 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let u = self.vreg();
                            let h = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                            let _ = writeln!(out, "  {h} = bitcast i16 {u} to bfloat");
                            let _ = writeln!(out, "  store bfloat {h}, ptr @{sym}, align {align}");
                        }
                        NativeTy::F32 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  store float {f}, ptr @{sym}, align {align}");
                        }
                        NativeTy::F64 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  store double {d}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Bool => {
                            self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                            let t = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                            let _ = writeln!(out, "  {b} = icmp ne i32 {t}, 0");
                            let _ = writeln!(out, "  store i1 {b}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Ptr(_) | NativeTy::FnPtr => {
                            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                            let raw = self.vreg();
                            let p = self.vreg();
                            let _ = writeln!(out, "  {raw} = call i64 @lumen_to_int(i64 {v})");
                            let _ = writeln!(out, "  {p} = inttoptr i64 {raw} to ptr");
                            let _ = writeln!(out, "  store ptr {p}, ptr @{sym}, align {align}");
                        }
                        _ => {
                            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                            let raw = self.vreg();
                            let _ = writeln!(out, "  {raw} = call i64 @lumen_to_int(i64 {v})");
                            let w = nty.bit_width();
                            if w > 0 && w < 64 {
                                let t = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to {}", nty.llty());
                                let _ = writeln!(
                                    out,
                                    "  store {} {t}, ptr @{sym}, align {align}",
                                    nty.llty()
                                );
                            } else {
                                let _ = writeln!(out, "  store i64 {raw}, ptr @{sym}, align {align}");
                            }
                        }
                    }
                } else {
                    let s = format!("%l.{}", sanitize(n));
                    let _ = writeln!(out, "  {s} = alloca i64");
                    ctx.bind_local(n, &s);
                    let _ = writeln!(out, "  store i64 {v}, ptr {s}");
                }
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_write(target, &acc, v, ctx, out);
                }
                if !ctx.has_try
                    && std::env::var("LUMEN_NO_LISTFAST").is_err()
                    && matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
                {
                    let o = self.gen_expr(obj, ctx, out)?;
                    let i = self.eval_int(index, ctx, out)?;
                    let p = self.vreg();
                    let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                    let lp0 = self.vreg();
                    let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                    let lp = self.vreg();
                    let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                    let len = self.vreg();
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                    let oob = self.vreg();
                    let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                    let slow = self.label("lset_slow");
                    let fast = self.label("lset_fast");
                    let end = self.label("lset_end");
                    let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                    let _ = writeln!(out, "{fast}:");
                    let ip = self.vreg();
                    let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                    let items = self.vreg();
                    let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                    let ep = self.vreg();
                    let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                    let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
                    let _ = writeln!(out, "  br label %{end}");
                    let _ = writeln!(out, "{slow}:");
                    self.need("lumen_index_set", "void @lumen_index_set(i64, i64, i64)");
                    let ib = self.box_int(&i, out);
                    let _ = writeln!(
                        out,
                        "  call void @lumen_index_set(i64 {o}, i64 {ib}, i64 {v})"
                    );
                    let _ = writeln!(out, "  br label %{end}");
                    let _ = writeln!(out, "{end}:");
                    return Ok(());
                }
                if self.infer_recv_kind(obj, ctx) == Some(RecvKind::Map) {
                    self.need("lumen_map_set", "void @lumen_map_set(i64, i64, i64)");
                    let o = self.gen_expr(obj, ctx, out)?;
                    let k = self.gen_expr(index, ctx, out)?;
                    let _ = writeln!(
                        out,
                        "  call void @lumen_map_set(i64 {o}, i64 {k}, i64 {v})"
                    );
                    return Ok(());
                }
                self.need("lumen_index_set", "void @lumen_index_set(i64, i64, i64)");
                let o = self.gen_expr(obj, ctx, out)?;
                let k = self.gen_expr(index, ctx, out)?;
                let _ = writeln!(
                    out,
                    "  call void @lumen_index_set(i64 {o}, i64 {k}, i64 {v})"
                );
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_write(target, &acc, v, ctx, out);
                }
                let o = self.gen_expr(obj, ctx, out)?;
                let nm = self.add_str(name);
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = {nm}");
                let hint = self.field_hint(name);
                if hint >= 0 {
                    self.need("lumen_struct_set_at", "void @lumen_struct_set_at(i64, ptr, i64, i64)");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_struct_set_at(i64 {o}, ptr {p}, i64 {hint}, i64 {v})"
                    );
                } else {
                    self.need("lumen_struct_set", "void @lumen_struct_set(i64, ptr, i64)");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_struct_set(i64 {o}, ptr {p}, i64 {v})"
                    );
                }
            }
            _ => return Err("invalid assignment target".into()),
        }
        Ok(())
    }
}
