//! Function and method calls.

use super::*;

impl LlvmGen {
    pub(super) fn gen_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            other => return self.gen_indirect(other, args, ctx, out),
        };
        // A local or static that holds a callable (shadows global functions/structs).
        if ctx.locals.contains_key(&name)
            || self.statics.contains_key(&name)
            || self.value_statics.iter().any(|(n, _)| *n == name)
        {
            return self.gen_indirect(callee, args, ctx, out);
        }

        // builtins
        match name.as_str() {
            "print" => {
                if args.is_empty() {
                    self.need("lumen_print_nl", "void @lumen_print_nl()");
                    self.need("lumen_nil", "i64 @lumen_nil()");
                    let _ = writeln!(out, "  call void @lumen_print_nl()");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                    return Ok(r);
                }
                if args.len() == 1 {
                    self.need("lumen_print", "void @lumen_print(i64)");
                    self.need("lumen_nil", "i64 @lumen_nil()");
                    let v = self.gen_expr(&args[0], ctx, out)?;
                    let _ = writeln!(out, "  call void @lumen_print(i64 {v})");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                    return Ok(r);
                }
                self.need("lumen_print_part", "void @lumen_print_part(i64)");
                self.need("lumen_print_space", "void @lumen_print_space()");
                self.need("lumen_print_nl", "void @lumen_print_nl()");
                self.need("lumen_nil", "i64 @lumen_nil()");
                // Evaluate every argument before writing any: an argument
                // that raises must not leave the earlier ones printed.
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.gen_expr(a, ctx, out)?);
                }
                for (i, v) in vals.iter().enumerate() {
                    if i > 0 {
                        let _ = writeln!(out, "  call void @lumen_print_space()");
                    }
                    let _ = writeln!(out, "  call void @lumen_print_part(i64 {v})");
                }
                let _ = writeln!(out, "  call void @lumen_print_nl()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "len" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_len", "i64 @lumen_len(i64)");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_len(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                return Ok(r);
            }
            "str" | "int" | "float" => {
                self.check_arity(&name, args.len(), 1)?;
                let sym = match name.as_str() {
                    "str" => "lumen_to_str",
                    "int" => "lumen_to_int_val",
                    _ => "lumen_to_float_val",
                };
                self.need_call(sym, 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}(i64 {v})");
                return Ok(r);
            }
            "range" => {
                if args.len() == 1 {
                    return self.gen_rangelist(&Expr::Int(0), &args[0], ctx, out);
                } else if args.len() == 2 {
                    return self.gen_rangelist(&args[0], &args[1], ctx, out);
                } else if args.len() == 3 {
                    self.need_call("lumen_range_step", 3);
                    let lo = self.gen_expr(&args[0], ctx, out)?;
                    let hi = self.gen_expr(&args[1], ctx, out)?;
                    let st = self.gen_expr(&args[2], ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_range_step(i64 {lo}, i64 {hi}, i64 {st})"
                    );
                    return Ok(r);
                }
                return Err("range() takes 1, 2, or 3 args".into());
            }
            "enumerate" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need_call("lumen_list_enumerate", 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_list_enumerate(i64 {v})");
                return Ok(r);
            }
            "zip" => {
                self.check_arity(&name, args.len(), 2)?;
                self.need_call("lumen_list_zip", 2);
                let a = self.gen_expr(&args[0], ctx, out)?;
                let b = self.gen_expr(&args[1], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_list_zip(i64 {a}, i64 {b})");
                return Ok(r);
            }
            "sum" | "min" | "max" | "abs" | "round" | "type" | "ord" | "chr" | "byte" | "is_digit"
            | "is_alpha" | "is_space" | "likely" | "unlikely" => {
                self.check_arity(&name, args.len(), 1)?;
                let sym = match name.as_str() {
                    "sum" => "lumen_sum",
                    "min" => "lumen_min",
                    "max" => "lumen_max",
                    "abs" => "lumen_abs",
                    "round" => "lumen_round",
                    "type" => "lumen_type",
                    "ord" => "lumen_ord",
                    "chr" => "lumen_chr",
                    "byte" => "lumen_byte",
                    "is_digit" => "lumen_is_digit",
                    "is_alpha" => "lumen_is_alpha",
                    "is_space" => "lumen_is_space",
                    "likely" => "lumen_likely",
                    _ => "lumen_unlikely",
                };
                self.need_call(sym, 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}(i64 {v})");
                return Ok(r);
            }
            "input" => {
                if args.len() > 1 {
                    return Err("function 'input' expects 0 or 1 argument(s)".into());
                }
                self.need_call("lumen_input", 1);
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = match args.first() {
                    Some(a) => self.gen_expr(a, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_input(i64 {v})");
                return Ok(r);
            }
            "assert" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_assert", "void @lumen_assert(i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let _ = writeln!(out, "  call void @lumen_assert(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "handle_get" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_handle_get", "i64 @lumen_handle_get(i64)");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_handle_get(i64 {v})");
                return Ok(r);
            }
            "handle_release" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need(
                    "lumen_handle_release_val",
                    "i64 @lumen_handle_release_val(i64)",
                );
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @lumen_handle_release_val(i64 {v})"
                );
                return Ok(r);
            }
            "drop" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_release", "void @lumen_release(i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let _ = writeln!(out, "  call void @lumen_release(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            _ => {}
        }

        // struct constructor
        if self.structs.contains_key(&name) {
            return self.gen_struct(&name, args, ctx, out);
        }
        // FFI extern
        if let Some(ef) = self.externs.get(&name).cloned() {
            return self.gen_ffi(&name, &ef, args, ctx, out);
        }
        // user function (direct)
        if self.fns.contains_key(&name) {
            let f = self.fns.get(&name).expect("function checked above");
            self.check_arity(&name, args.len(), f.params.len())?;
            let fn_ptr_params: Vec<Option<String>> = if f.has_attr("nogc") {
                f.params
                    .iter()
                    .map(|p| matches!(p.ty, Type::FnPtr { .. }).then(|| p.name.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let sym = Self::sym(&name);
            let mut argvals = Vec::new();
            for (i, a) in args.iter().enumerate() {
                if let (Some(Some(pname)), Expr::Ident(target)) = (fn_ptr_params.get(i), a) {
                    if !ctx.locals.contains_key(target) {
                        if let Some(v) = self.nogc_fn_ptr_arg(&name, pname, target, ctx, out)? {
                            argvals.push(v);
                            continue;
                        }
                    }
                }
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            // declare the user fn signature (all i64)
            let dsig = vec!["i64"; argvals.len()].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }
        Err(format!(
            "undefined function '{name}'{}",
            crate::other_languages::undefined_help(&name, "no such function, method, or builtin")
        ))
    }

    /// A function named as the argument for a function-pointer parameter of a
    /// @nogc function: pass its native entry, boxed as an integer. A managed
    /// function has no such entry and could allocate, so it is a compile
    /// error. None when `target` is not a function (an ordinary value).
    pub(super) fn nogc_fn_ptr_arg(
        &mut self,
        callee: &str,
        param: &str,
        target: &str,
        ctx: &Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        let Some(tf) = self.fns.get(target) else {
            return Ok(None);
        };
        if !tf.has_attr("nogc") {
            return Err(format!(
                "cannot pass '{target}' to parameter '{param}' of @nogc fn '{callee}': '{target}' is not @nogc, so it may allocate; mark it @nogc (line {})",
                ctx.dbg_line
            ));
        }
        let native = Self::nogc_sym(target);
        let addr = self.vreg();
        let _ = writeln!(out, "  {addr} = ptrtoint ptr @{native} to i64");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        let boxed = self.vreg();
        let _ = writeln!(out, "  {boxed} = call i64 @lumen_from_int(i64 {addr})");
        Ok(Some(boxed))
    }

    pub(super) fn gen_indirect(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if args.len() > 12 {
            return Err("indirect call supports up to 12 explicit args".into());
        }
        let f = self.gen_expr(callee, ctx, out)?;
        let mut argvals = Vec::new();
        for a in args {
            argvals.push(self.gen_expr(a, ctx, out)?);
        }
        let n = argvals.len();
        if n <= 4 {
            let sym = format!("lumen_call{n}");
            self.need_call(&sym, n + 1);
            let mut parts = vec![format!("i64 {f}")];
            for v in &argvals {
                parts.push(format!("i64 {v}"));
            }
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({})", parts.join(", "));
            return Ok(r);
        }
        self.need(
            "lumen_call_argv",
            "i64 @lumen_call_argv(i64, ptr, i64)",
        );
        let arr = self.vreg();
        let _ = writeln!(out, "  {arr} = alloca [{n} x i64], align 8");
        for (i, v) in argvals.iter().enumerate() {
            let ep = self.vreg();
            let _ = writeln!(
                out,
                "  {ep} = getelementptr inbounds [{n} x i64], ptr {arr}, i64 0, i64 {i}"
            );
            let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_call_argv(i64 {f}, ptr {arr}, i64 {n})"
        );
        Ok(r)
    }

    pub(super) fn type_recv_kind(&self, ty: &Type) -> Option<RecvKind> {
        match ty {
            Type::Named(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
            Type::Named(n) if n == "list" => Some(RecvKind::List),
            Type::Named(n) if n == "map" => Some(RecvKind::Map),
            Type::Named(n) if n == "str" || n == "string" => Some(RecvKind::Str),
            _ => None,
        }
    }

    /// Conservative static receiver-kind inference. Returning None means "not
    /// proven"; callers must not guess in that case.
    pub(super) fn infer_recv_kind(&self, e: &Expr, ctx: &Ctx) -> Option<RecvKind> {
        match e {
            Expr::SelfExpr => ctx.local_kinds.get("self").cloned(),
            Expr::Ident(n) => {
                if let Some(k) = ctx.local_kinds.get(n) {
                    return Some(k.clone());
                }
                match ctx.var_types.get(n) {
                    Some(Type::Ptr(inner)) => match &**inner {
                        Type::Named(sname) if self.cabi.get(sname).is_some() => {
                            Some(RecvKind::Struct(sname.clone()))
                        }
                        _ => None,
                    },
                    Some(Type::Named(sname)) if self.cabi.get(sname).is_some() => {
                        Some(RecvKind::Struct(sname.clone()))
                    }
                    _ => None,
                }
            }
            Expr::Cast {
                ty: Type::Ptr(inner),
                ..
            } => match &**inner {
                Type::Named(sname) if self.cabi.get(sname).is_some() => {
                    Some(RecvKind::Struct(sname.clone()))
                }
                _ => None,
            },
            Expr::List(_) | Expr::ListComp { .. } => Some(RecvKind::List),
            Expr::Map(_) => Some(RecvKind::Map),
            Expr::Str(_) | Expr::FStr(_) => Some(RecvKind::Str),
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
                Expr::Ident(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
                // A declared return type is a contract; reuse it for calls to
                // ordinary functions. If the return is unannotated, stay
                // unknown rather than guessing.
                Expr::Ident(n) => self
                    .fns
                    .get(n)
                    .and_then(|f| self.type_recv_kind(&f.ret)),
                _ => None,
            },
            Expr::Field { obj, name } => {
                if let Some(RecvKind::Struct(sname)) = self.infer_recv_kind(obj, ctx) {
                    if let Some(sdef) = self.structs.get(&sname) {
                        if let Some(f) = sdef.fields.iter().find(|f| f.name == *name) {
                            return self.type_recv_kind(&f.ty);
                        }
                    }
                }
                None
            }
            Expr::Method { obj, name, .. } => {
                if let Some(RecvKind::Struct(sname)) = self.infer_recv_kind(obj, ctx) {
                    if let Some(m) = self.methods.get(&(sname, name.clone())) {
                        return self.type_recv_kind(&m.ret);
                    }
                }
                None
            }
            Expr::IfElse { then, els, .. } => {
                let a = self.infer_recv_kind(then, ctx);
                let b = self.infer_recv_kind(els, ctx);
                (a == b).then_some(a).flatten()
            }
            _ => None,
        }
    }

    pub(super) fn keep_only_stable_local_kinds(
        before: &HashMap<String, RecvKind>,
        before_types: &HashMap<String, Type>,
        ctx: &mut Ctx,
    ) {
        // A variable that may have been reassigned or newly declared inside a
        // branch/loop no longer has a compile-time-proven kind/type.
        ctx.local_kinds
            .retain(|name, kind| before.get(name) == Some(kind));
        ctx.var_types
            .retain(|name, ty| before_types.get(name) == Some(&*ty));
    }

    pub(super) fn dyn_plans(&self, name: &str, nargs: usize, candidates: &[String]) -> Vec<DynPlan> {
        candidates
            .iter()
            .map(|s| {
                self.methods
                    .get(&(s.clone(), name.to_string()))
                    .and_then(|m| crate::dispatch::plan_method_call(m, nargs))
                    .unwrap_or(DynPlan::ArityError)
            })
            .collect()
    }

    pub(super) fn dyn_eligible(&self, name: &str, nargs: usize, candidates: &[String]) -> bool {
        crate::dispatch::dyn_candidates_eligible(
            &self.methods,
            name,
            nargs,
            candidates,
        )
    }

    pub(super) fn dyn_str(&mut self, s: &str) -> String {
        if let Some(g) = self.dyn_strs.get(s) {
            return g.clone();
        }
        let (enc, n) = encode_cstr(s.as_bytes());
        let g = format!("@.dynstr{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\""
        );
        self.dyn_strs.insert(s.to_string(), g.clone());
        g
    }

    /// Emit the constant LumenDynTable for one call site. `names`, `arities`,
    /// `user_argcs` and `fns` are parallel arrays consumed by the C helper.
    pub(super) fn dyn_table(&mut self, name: &str, candidates: &[String], nargs: usize) -> String {
        let idx = self.dyn_count;
        self.dyn_count += 1;
        let mstr = self.dyn_str(name);
        let mut names = Vec::new();
        let mut arities = Vec::new();
        let mut argcs = Vec::new();
        let mut fns = Vec::new();
        for s in candidates {
            names.push(self.dyn_str(s));
            let method = self.methods.get(&(s.clone(), name.to_string()));
            let arity = method
                .map(|m| m.params.len().saturating_sub(1))
                .unwrap_or(0);
            arities.push(format!("i32 {arity}"));
            let argc = match method.and_then(|m| crate::dispatch::plan_method_call(m, nargs)) {
                Some(DynPlan::Defaults(pad)) => (nargs + pad.len()) as i32,
                Some(DynPlan::Exact) => nargs as i32,
                _ => -1,
            };
            argcs.push(format!("i32 {argc}"));
            let sym = Self::msym(s, name);
            let dsig = vec!["i64"; arity + 1].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            fns.push(format!("ptr @{sym}"));
        }
        let n = candidates.len();
        let _ = writeln!(
            self.globals,
            "@.dyn.names{idx} = private unnamed_addr constant [{n} x ptr] [{}]",
            names.iter().map(|s| format!("ptr {s}")).collect::<Vec<_>>().join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.arities{idx} = private unnamed_addr constant [{n} x i32] [{}]",
            arities.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.argcs{idx} = private unnamed_addr constant [{n} x i32] [{}]",
            argcs.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.fns{idx} = private unnamed_addr constant [{n} x ptr] [{}]",
            fns.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.tbl{idx} = private unnamed_addr constant %LumenDynTable {{ i32 {n}, ptr {mstr}, ptr @.dyn.names{idx}, ptr @.dyn.arities{idx}, ptr @.dyn.argcs{idx}, ptr @.dyn.fns{idx} }}"
        );
        format!("@.dyn.tbl{idx}")
    }

    pub(super) fn gen_dyn_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        candidates: &[String],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // Receiver first, then arguments: the interpreter evaluates in that
        // order and each expression may have side effects.
        let recv = self.gen_expr(obj, ctx, out)?;
        let mut argv = Vec::new();
        for a in args {
            argv.push(self.gen_expr(a, ctx, out)?);
        }
        let n = argv.len();
        let plans = self.dyn_plans(name, n, candidates);
        let table = self.dyn_table(name, candidates, n);
        let fallback = match crate::dispatch::dyn_builtin(name, n) {
            Some(sym) => {
                let sig = vec!["i64"; n + 1].join(", ");
                self.need(sym, &format!("i64 @{sym}({sig})"));
                format!("ptr @{sym}")
            }
            None => "ptr null".to_string(),
        };
        let r = self.vreg();

        // Fixed-arity helpers are cheaper for the common 0-3 argument call.
        if n <= 3 && plans.iter().all(|p| matches!(p, DynPlan::Exact)) {
            let decl = match n {
                0 => "i64 @lumen_dyn0(i64, ptr, ptr)",
                1 => "i64 @lumen_dyn1(i64, ptr, ptr, i64)",
                2 => "i64 @lumen_dyn2(i64, ptr, ptr, i64, i64)",
                _ => "i64 @lumen_dyn3(i64, ptr, ptr, i64, i64, i64)",
            };
            self.need(&format!("lumen_dyn{n}"), decl);
            let mut callargs = vec![format!("i64 {recv}"), format!("ptr {table}"), fallback];
            for v in &argv {
                callargs.push(format!("i64 {v}"));
            }
            let _ = writeln!(
                out,
                "  {r} = call i64 @lumen_dyn{n}({})",
                callargs.join(", ")
            );
            return Ok(r);
        }

        // Vector ABI: also used when a candidate needs literal default padding.
        let bi = if n == 0 {
            "ptr null".to_string()
        } else {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca [{n} x i64]");
            for (i, v) in argv.iter().enumerate() {
                let ep = self.vreg();
                let _ = writeln!(
                    out,
                    "  {ep} = getelementptr [{n} x i64], ptr {slot}, i64 0, i64 {i}"
                );
                let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
            }
            format!("ptr {slot}")
        };

        let mut user_ptrs = Vec::new();
        for plan in &plans {
            match plan {
                DynPlan::Exact => user_ptrs.push(bi.clone()),
                DynPlan::ArityError => user_ptrs.push("ptr null".to_string()),
                DynPlan::Defaults(pad) => {
                    let need = n + pad.len();
                    let slot = self.vreg();
                    let _ = writeln!(out, "  {slot} = alloca [{need} x i64]");
                    for (j, v) in argv.iter().enumerate() {
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr [{need} x i64], ptr {slot}, i64 0, i64 {j}"
                        );
                        let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
                    }
                    for (k, d) in pad.iter().enumerate() {
                        let dv = self.gen_expr(d, ctx, out)?;
                        let j = n + k;
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr [{need} x i64], ptr {slot}, i64 0, i64 {j}"
                        );
                        let _ = writeln!(out, "  store i64 {dv}, ptr {ep}");
                    }
                    user_ptrs.push(format!("ptr {slot}"));
                }
            }
        }

        let k = candidates.len();
        let ups = self.vreg();
        let _ = writeln!(out, "  {ups} = alloca [{k} x ptr]");
        for (i, p) in user_ptrs.iter().enumerate() {
            let ep = self.vreg();
            let _ = writeln!(
                out,
                "  {ep} = getelementptr [{k} x ptr], ptr {ups}, i64 0, i64 {i}"
            );
            let _ = writeln!(out, "  store {p}, ptr {ep}");
        }

        self.need(
            "lumen_dynv",
            "i64 @lumen_dynv(i64, ptr, ptr, i32, ptr, ptr)",
        );
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_dynv(i64 {recv}, ptr {table}, {fallback}, i32 {n}, {bi}, ptr {ups})"
        );
        Ok(r)
    }

    pub(super) fn gen_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // module function call: math.sqrt(x), os.read(p), ...
        if let Expr::Ident(m) = obj {
            if crate::builtins::is_module(m)
                && !ctx.locals.contains_key(m)
                && !ctx.raw_slots.contains(m)
                && !self.statics.contains_key(m)
            {
                let bf = crate::builtins::lookup(m, name)
                    .ok_or_else(|| crate::builtins::unknown_module_fn(m, name))?;
                if !crate::builtins::accepts_arity(m, name, bf.arity, args.len()) {
                    self.check_arity(&format!("{m}.{name}"), args.len(), bf.arity as usize)?;
                }
                let builtin_symbol = if m == "datetime" && name == "parse" && args.len() == 2 {
                    "lumen_datetime_parse_format"
                } else if m == "cffi" && name == "callback" && args.len() == 2 {
                    "lumen_cb_register_typed"
                } else { bf.symbol };
                if m == "mem" {
                    return self.gen_mem_call(name, args, ctx, out);
                }
                if m == "atomic" {
                    return self.gen_atomic_call(name, args, ctx, out);
                }
                if m == "#types" && name == "receiver" {
                    return self.gen_receiver(args, ctx, out);
                }
                if m == "#types" {
                    if let Some(value) = self.gen_type_check(args, ctx, out)? {
                        return Ok(value);
                    }
                }
                let mut argvals = Vec::new();
                for a in args {
                    argvals.push(self.gen_expr(a, ctx, out)?);
                }
                self.need_call(builtin_symbol, argvals.len());
                let sig = argvals
                    .iter()
                    .map(|v| format!("i64 {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{}({sig})", builtin_symbol);
                return Ok(r);
            }
            // struct method on a typed receiver is handled generically below via
            // user method symbols when obj is a known struct instance. The MVP
            // resolves struct methods through field/lookup at runtime is not
            // available, so we support the explicit lm_Struct__method only when
            // the receiver type is statically a struct name (ctor result). For
            // dynamic receivers we fall through to builtin obj-methods.
        }

        // Resolve user methods only for struct receivers (or a single provable
        // candidate when the receiver kind is unknown). Builtin methods belong
        // to list/map/string receivers; a user method with the same name must
        // not hijack them. Ambiguity is a compile error, never HashMap order.
        let recv_kind = self.infer_recv_kind(obj, ctx);
        let candidates = if recv_kind.is_none() { self.methods.candidates(name) } else { Vec::new() };
        // P3-02 Stage B: an unproven receiver with user candidates dispatches on
        // the runtime value's type tag (struct name vs builtin). The static path
        // below stays untouched for proven receivers.
        let is_dynamic = recv_kind.is_none()
            && !candidates.is_empty()
            && args.len() <= crate::dispatch::DYN_MAX_ARGS
            && self.dyn_eligible(name, args.len(), &candidates);
        let checked;
        let mut obj = obj;
        if recv_kind.is_none() {
            checked = crate::dispatch::checked_receiver(&self.methods, obj, name, args.len(), &candidates, is_dynamic);
            obj = &checked;
        }
        if is_dynamic {
            return self.gen_dyn_method(obj, name, args, &candidates, ctx, out);
        }
        let user_sname = match &recv_kind {
            Some(RecvKind::Struct(sname)) => {
                if self
                    .methods
                    .contains_key(&(sname.clone(), name.to_string()))
                {
                    Some(sname.clone())
                } else {
                    let hint = crate::interp::closest_name(
                        name,
                        self.methods
                            .keys()
                            .filter(|(s, _)| s == sname)
                            .map(|(_, m)| m.as_str()),
                    );
                    return Err(match hint {
                        Some(h) => format!("struct '{sname}' has no method '{name}'; did you mean '{h}'?"),
                        None => format!("struct '{sname}' has no method '{name}'"),
                    });
                }
            }
            Some(RecvKind::List | RecvKind::Map | RecvKind::Str) => None,
            None => crate::dispatch::resolve_unknown(name, args.len(), &candidates)?,
        };
        if let Some(sname) = user_sname {
            let method = self
                .methods
                .get(&(sname.clone(), name.to_string()))
                .ok_or_else(|| format!("unknown method '{name}'"))?;
            let call_args = crate::dispatch::pad_method_args(method, args)?;
            self.check_arity(name, call_args.len() + 1, method.params.len())?;
            let recv = self.gen_expr(obj, ctx, out)?;
            let mut argvals = vec![recv];
            for a in &call_args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sym = Self::msym(&sname, name);
            let dsig = vec!["i64"; argvals.len()].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }

        // `get`: 1-arg -> lumen_map_get(map,key); 2-arg -> lumen_map_get_or(map,key,dflt).
        if name == "get" {
            if !(1..=2).contains(&args.len()) {
                return Err(format!(
                    "method 'get' expects 1 or 2 argument(s), got {}",
                    args.len()
                ));
            }
            let recv = self.gen_expr(obj, ctx, out)?;
            let mut argvals = vec![recv];
            for a in args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sym = if args.len() == 2 {
                "lumen_map_get_or"
            } else {
                "lumen_map_get"
            };
            self.need_call(sym, argvals.len());
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }

        // built-in object methods (list/str/map): map to runtime helpers.
        // `len` is special: returns a raw int that must be boxed via from_int.
        if name == "len" && args.is_empty() {
            self.need("lumen_len", "i64 @lumen_len(i64)");
            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let n = self.vreg();
            let _ = writeln!(out, "  {n} = call i64 @lumen_len(i64 {recv})");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
            return Ok(r);
        }
        if name == "len" {
            return Err(format!(
                "method 'len' expects 0 argument(s), got {}",
                args.len()
            ));
        }

        // List mutators return void in the runtime ABI. Lower push one element
        // at a time because the language accepts its variadic form.
        if name == "push" {
            self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let recvslot = self.vreg();
            let _ = writeln!(out, "  {recvslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {recv}, ptr {recvslot}");
            for a in args {
                let v = self.gen_expr(a, ctx, out)?;
                let current = self.vreg();
                let _ = writeln!(out, "  {current} = load i64, ptr {recvslot}");
                let _ = writeln!(out, "  call void @lumen_list_push(i64 {current}, i64 {v})");
            }
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "reverse" || name == "sort" {
            self.check_arity(name, args.len(), 0)?;
            let sym = if name == "reverse" {
                "lumen_list_reverse"
            } else {
                "lumen_list_sort"
            };
            self.need(sym, &format!("void @{sym}(i64)"));
            let recv = self.gen_expr(obj, ctx, out)?;
            let _ = writeln!(out, "  call void @{sym}(i64 {recv})");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "insert" {
            self.check_arity(name, args.len(), 2)?;
            self.need(
                "lumen_list_insert",
                "void @lumen_list_insert(i64, i64, i64)",
            );
            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let recvslot = self.vreg();
            let _ = writeln!(out, "  {recvslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {recv}, ptr {recvslot}");
            let idx_boxed = self.gen_expr(&args[0], ctx, out)?;
            let idx = self.vreg();
            let _ = writeln!(out, "  {idx} = call i64 @lumen_to_int(i64 {idx_boxed})");
            let value = self.gen_expr(&args[1], ctx, out)?;
            let current = self.vreg();
            let _ = writeln!(out, "  {current} = load i64, ptr {recvslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_list_insert(i64 {current}, i64 {idx}, i64 {value})"
            );
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        let recv = self.gen_expr(obj, ctx, out)?;
        if let Some((sym, n)) = builtin_method(name, args.len()) {
            // special: len/count return int -> already boxed by helper variants
            self.need_call(sym, n);
            let mut argvals = vec![recv];
            for a in args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }
        Err(format!("unknown method '{name}'"))
    }
}
