//! Function and method calls.

use super::*;
use crate::builtin_names::{IS_STRUCT, IS_VARIANT};

impl Codegen {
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

    /// Emit a constant LumenDynTable in `.rdata`. Layout must match the C struct
    /// in lumen_rt.c: int n; const char *method; names; arities; argcs; fns.
    pub(super) fn dyn_table(&mut self, name: &str, candidates: &[String], nargs: usize) -> String {
        let idx = self.dyn_count;
        self.dyn_count += 1;
        let mstr = self.add_string(name);
        let mut names = Vec::new();
        let mut arities = Vec::new();
        let mut argcs = Vec::new();
        let mut fns = Vec::new();
        for s in candidates {
            names.push(self.add_string(s));
            let method = self.methods.get(&(s.clone(), name.to_string()));
            let arity = method
                .map(|m| m.params.len().saturating_sub(1))
                .unwrap_or(0);
            arities.push(arity);
            let argc = match method.and_then(|m| crate::dispatch::plan_method_call(m, nargs)) {
                Some(DynPlan::Defaults(pad)) => (nargs + pad.len()) as i32,
                Some(DynPlan::Exact) => nargs as i32,
                _ => -1,
            };
            argcs.push(argc);
            fns.push(Self::methodsym(s, name));
        }
        let n = candidates.len();
        let _ = writeln!(self.dyn_tables, "\n    .section .rdata\n    .align 8");
        let _ = writeln!(self.dyn_tables, ".dyn.names{idx}:");
        for s in &names {
            let _ = writeln!(self.dyn_tables, "    .quad {s}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 4\n.dyn.arities{idx}:");
        for a in &arities {
            let _ = writeln!(self.dyn_tables, "    .long {a}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 4\n.dyn.argcs{idx}:");
        for a in &argcs {
            let _ = writeln!(self.dyn_tables, "    .long {a}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 8\n.dyn.fns{idx}:");
        for f in &fns {
            let _ = writeln!(self.dyn_tables, "    .quad {f}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 8\n.dyn.tbl{idx}:");
        let _ = writeln!(self.dyn_tables, "    .long {n}\n    .long 0");
        let _ = writeln!(self.dyn_tables, "    .quad {mstr}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.names{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.arities{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.argcs{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.fns{idx}");
        format!(".dyn.tbl{idx}")
    }

    pub(super) fn gen_dyn_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        candidates: &[String],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        // Receiver first, then arguments (interpreter evaluation order).
        self.gen_expr(obj, ctx, out)?;
        let recv = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{recv}], rax");
        let mut argslots = Vec::new();
        for a in args {
            self.gen_expr(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            argslots.push(t);
        }
        let n = args.len();
        let plans = self.dyn_plans(name, n, candidates);
        let table = self.dyn_table(name, candidates, n);
        let tslot = self.temp(ctx);
        let _ = writeln!(out, "    lea rax, [rip + {table}]");
        let _ = writeln!(out, "    mov [rbp{tslot}], rax");
        let fslot = self.temp(ctx);
        match crate::dispatch::dyn_builtin(name, n) {
            Some(sym) => {
                let _ = writeln!(out, "    lea rax, [rip + {sym}]");
            }
            None => out.push_str("    xor eax, eax\n"),
        }
        let _ = writeln!(out, "    mov [rbp{fslot}], rax");

        // Fixed-arity helpers are cheaper for the common 0-3 argument call.
        if n <= 3 && plans.iter().all(|p| matches!(p, DynPlan::Exact)) {
            let mut slots = vec![recv, tslot, fslot];
            slots.extend(argslots);
            let sym = format!("lumen_dyn{n}");
            self.win64_call(&sym, &slots, out);
            return Ok(());
        }

        // Vector ABI: also used when a candidate needs literal default padding.
        let bi_base = if n == 0 {
            None
        } else {
            let base = self.temp_array(ctx, n);
            for (i, sl) in argslots.iter().enumerate() {
                let off = base + 8 * i as i32;
                let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                let _ = writeln!(out, "    mov [rbp{off}], rax");
            }
            Some(base)
        };

        let mut user_bases = Vec::new();
        for plan in &plans {
            match plan {
                DynPlan::Exact => user_bases.push(bi_base),
                DynPlan::ArityError => user_bases.push(None),
                DynPlan::Defaults(pad) => {
                    let need = n + pad.len();
                    let base = self.temp_array(ctx, need);
                    for (i, sl) in argslots.iter().enumerate() {
                        let off = base + 8 * i as i32;
                        let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                    for (k, d) in pad.iter().enumerate() {
                        self.gen_expr(d, ctx, out)?;
                        let off = base + 8 * (n + k) as i32;
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                    user_bases.push(Some(base));
                }
            }
        }

        let ups = self.temp_array(ctx, candidates.len());
        for (i, base) in user_bases.iter().enumerate() {
            match base {
                Some(off) => {
                    let _ = writeln!(out, "    lea rax, [rbp{off}]");
                }
                None => out.push_str("    xor eax, eax\n"),
            }
            let _ = writeln!(out, "    mov [rbp{}], rax", ups + 8 * i as i32);
        }

        let bislot = self.temp(ctx);
        match bi_base {
            Some(off) => {
                let _ = writeln!(out, "    lea rax, [rbp{off}]");
            }
            None => out.push_str("    xor eax, eax\n"),
        }
        let _ = writeln!(out, "    mov [rbp{bislot}], rax");
        let upslot = self.temp(ctx);
        let _ = writeln!(out, "    lea rax, [rbp{ups}]");
        let _ = writeln!(out, "    mov [rbp{upslot}], rax");
        let nslot = self.temp(ctx);
        let _ = writeln!(out, "    mov rax, {n}");
        let _ = writeln!(out, "    mov [rbp{nslot}], rax");
        self.win64_call(
            "lumen_dynv",
            &[recv, tslot, fslot, nslot, bislot, upslot],
            out,
        );
        Ok(())
    }

    pub(super) fn gen_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if let Expr::Ident(m) = obj {
            if crate::builtins::is_module(m) && !ctx.locals.contains_key(m) {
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

                if m == "#types" && name == "receiver" {
                    return self.gen_receiver(args, ctx, out);
                }
                if m == "#types" && self.gen_type_check(args, ctx, out)? {
                    return Ok(());
                }
                let mut slots = Vec::with_capacity(args.len());
                for a in args {
                    self.gen_expr(a, ctx, out)?;
                    let t = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t}], rax");
                    slots.push(t);
                }
                for (at, letter) in crate::library_arguments::native(m, name, args) {
                    let (slot, function) = (slots[at], self.add_string(format!("{m}.{name}")));
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]\n    mov edx, {letter}");
                    let _ = writeln!(out, "    lea r8, [rip+{function}]\n    call lumen_types_argument");
                }
                let gp = ["rcx", "rdx", "r8", "r9"];
                let stack_args = slots.len().saturating_sub(4);
                if stack_args > 0 {
                    let bytes = (32 + stack_args * 8 + 15) & !15;
                    let _ = writeln!(out, "    sub rsp, {bytes}");
                    for (i, sl) in slots.iter().enumerate().skip(4) {
                        let off = 32 + (i - 4) * 8;
                        let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                        let _ = writeln!(out, "    mov [rsp+{off}], rax");
                    }
                    for (i, sl) in slots.iter().enumerate().take(4) {
                        let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                    }
                    let _ = writeln!(out, "    call {}", builtin_symbol);
                    let _ = writeln!(out, "    add rsp, {bytes}");
                } else {
                    for (i, sl) in slots.iter().enumerate() {
                        let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                    }
                    let _ = writeln!(out, "    call {}", builtin_symbol);
                }
                return Ok(());
            }
        }
        // Resolve user methods before builtins, using the same receiver-kind
        // rules as the interpreter and LLVM backend. A struct's `len`/`get`/
        // `push` must not be hijacked by a builtin (LB-03). If the receiver is
        // unproven but user candidates exist, dispatch on the runtime tag
        // (P3-02 Stage B) instead of choosing statically.
        let (recv_kind, candidates) = {
            let r = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns);
            let kind = r.infer(obj, &ctx.local_kinds);
            let kind = crate::dispatch::kind_with_method(&self.methods, kind, name);
            let candidates = if kind.is_none() { r.user_candidates(name) } else { Vec::new() };
            (kind, candidates)
        };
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
        let user_sname = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
            .resolve(obj, name, args.len(), &ctx.local_kinds)?;
        if let Some(sn) = user_sname {
            let method = self
                .methods
                .get(&(sn.clone(), name.to_string()))
                .ok_or_else(|| self.err(format!("unknown method '{name}'")))?;
            let call_args = crate::dispatch::pad_method_args(method, args)?;
            self.check_arity(name, call_args.len() + 1, method.params.len())?;
            let sym = Self::methodsym(&sn, name);
            self.gen_expr(obj, ctx, out)?;
            let recv = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{recv}], rax");
            let mut slots = vec![recv];
            for a in &call_args {
                self.gen_expr(a, ctx, out)?;
                let t = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t}], rax");
                slots.push(t);
            }
            self.win64_call(&sym, &slots, out);
            return Ok(());
        }
        if let Some(rt) = crate::dispatch::added_method(name, args.len()) {
            let mut slots = Vec::with_capacity(args.len() + 1);
            for e in std::iter::once(obj).chain(args) {
                self.gen_expr(e, ctx, out)?;
                let t = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t}], rax");
                slots.push(t);
            }
            self.win64_call(rt, &slots, out);
            return Ok(());
        }
        // Runtime list methods (P3-03): legal on any list value, not only a
        // syntactically list-like receiver.
        if (name == "map" || name == "filter") && args.len() == 1 {
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            self.gen_expr(&args[0], ctx, out)?;
            out.push_str("    mov rdx, rax\n");
            let rt = if name == "map" {
                "lumen_list_map"
            } else {
                "lumen_list_filter"
            };
            let _ = writeln!(out, "    mov rcx, [rbp{r}]");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }
        if name == "len" && args.is_empty() {
            self.gen_expr(obj, ctx, out)?;
            out.push_str(
                "    mov rcx, rax\n    call lumen_len\n    mov rcx, rax\n    call lumen_from_int\n",
            );
            return Ok(());
        }
        if name == "len" {
            return Err(self.err("method 'len' expects 0 argument(s)"));
        }
        if name == "push" {
            self.gen_expr(obj, ctx, out)?;
            let o = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{o}], rax");
            for a in args {
                self.gen_expr(a, ctx, out)?;
                let _ = writeln!(
                    out,
                    "    mov rdx, rax\n    mov rcx, [rbp{o}]\n    call lumen_list_push"
                );
            }
            out.push_str("    call lumen_nil\n");
            return Ok(());
        }

        if name == "reverse" || name == "sort" {
            self.check_arity(name, args.len(), 0)?;
            let rt = if name == "reverse" {
                "lumen_list_reverse"
            } else {
                "lumen_list_sort"
            };
            self.gen_expr(obj, ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {rt}");
            out.push_str("    call lumen_nil\n");
            return Ok(());
        }
        let arg1_method: Option<&str> = match name {
            "upper" => Some("lumen_str_upper"),
            "lower" => Some("lumen_str_lower"),
            "capitalize" => Some("lumen_str_capitalize"),
            "swapcase" => Some("lumen_str_swapcase"),
            "trim" => Some("lumen_str_trim"),
            "words" => Some("lumen_str_words"),
            "title" => Some("lumen_str_title"),
            "lstrip" => Some("lumen_str_lstrip"),
            "rstrip" => Some("lumen_str_rstrip"),
            "pop" => Some("lumen_list_pop"),
            "enumerate" => Some("lumen_list_enumerate"),
            "copy" => Some("lumen_list_copy"),
            "clear" => Some("lumen_list_clear"),
            "keys" => Some("lumen_map_keys"),
            "values" => Some("lumen_map_values"),
            "items" => Some("lumen_map_items"),
            _ => None,
        };
        let strips_set = matches!(name, "trim" | "lstrip" | "rstrip") && args.len() == 1;
        if let Some(rt) = arg1_method.filter(|_| !strips_set) {
            self.check_arity(name, args.len(), 0)?;
            self.gen_expr(obj, ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }

        if name == "get" {
            if !(1..=2).contains(&args.len()) {
                return Err(self.err(format!(
                    "method 'get' expects 1 or 2 argument(s), got {}",
                    args.len()
                )));
            }
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            self.gen_expr(&args[0], ctx, out)?;
            let k = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{k}], rax");
            if args.len() > 1 {
                self.gen_expr(&args[1], ctx, out)?;
                let _ = writeln!(out, "    mov r8, rax");
                let _ = writeln!(out, "    mov rdx, [rbp{k}]");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                out.push_str("    call lumen_map_get_or\n");
            } else {
                let _ = writeln!(out, "    mov rdx, [rbp{k}]");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                out.push_str("    call lumen_map_get\n");
            }
            return Ok(());
        }

        let arg2_method: Option<&str> = match name {
            "split" => Some("lumen_str_split"),
            "contains" => Some("lumen_contains"),
            "starts_with" => Some("lumen_str_starts_with"),
            "ends_with" => Some("lumen_str_ends_with"),
            "find" => Some("lumen_str_find"),
            "trim" => Some("lumen_str_trim_of"),
            "strip" => Some("lumen_str_strip_of"),
            "startswith" => Some("lumen_str_startswith"),
            "endswith" => Some("lumen_str_endswith"),
            "lstrip" => Some("lumen_str_lstrip_of"),
            "rstrip" => Some("lumen_str_rstrip_of"),
            "rfind" => Some("lumen_str_rfind"),
            "ljust" => Some("lumen_str_ljust"),
            "rjust" => Some("lumen_str_rjust"),
            "center" => Some("lumen_str_center"),
            "zfill" => Some("lumen_str_zfill"),
            "replace" => Some("lumen_str_replace"),
            "repeat" => Some("lumen_str_repeat"),
            "join" => Some("lumen_join"),
            "has" => Some("lumen_map_has"),
            "remove" => Some("lumen_map_remove"),
            "insert" => Some("lumen_list_insert"),
            "index" => Some("lumen_list_index"),
            "count" => Some("lumen_list_count"),
            "reduce" => Some("lumen_list_reduce"),
            "flat_map" => Some("lumen_list_flat_map"),
            "any" => Some("lumen_list_any"),
            "all" => Some("lumen_list_all"),
            "sort_by" => Some("lumen_list_sort_by"),
            "chunk" => Some("lumen_list_chunk"),
            "group_by" => Some("lumen_list_group_by"),
            "zip" => Some("lumen_list_zip_with"),
            "extend" => Some("lumen_list_extend"),
            _ => None,
        };
        let arg2_method = match arg2_method {
            Some(_) if name == "find" && args.len() == 2 => Some("lumen_str_find_from"),
            Some(rt) if matches!(name, "insert" | "replace" | "reduce") && args.len() == 2 => {
                Some(rt)
            }
            Some(rt) if !matches!(name, "insert" | "replace" | "reduce") && args.len() == 1 => {
                Some(rt)
            }
            _ => None,
        };
        if let Some(rt) = arg2_method {
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            if name == "insert" {
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_insert_index\n");
                let idx = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idx}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let v = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{v}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                let _ = writeln!(out, "    mov rdx, [rbp{idx}]");
                let _ = writeln!(out, "    mov r8, [rbp{v}]");
                out.push_str("    call lumen_list_insert\n    call lumen_nil\n");
                return Ok(());
            }
            if name == "replace" || name == "reduce" || name == "find" && args.len() == 2 {
                self.gen_expr(&args[0], ctx, out)?;
                let a0 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{a0}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let a1 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{a1}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                let _ = writeln!(out, "    mov rdx, [rbp{a0}]");
                let _ = writeln!(out, "    mov r8, [rbp{a1}]");
                let _ = writeln!(out, "    call {rt}");
                return Ok(());
            }
            self.gen_expr(&args[0], ctx, out)?;
            out.push_str("    mov rdx, rax\n");
            let _ = writeln!(out, "    mov rcx, [rbp{r}]");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }

        Err(self.err(format!(
            "cannot resolve method '{name}' - no method or builtin with that name applies here"
        )))
    }

    pub(super) fn gen_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),

            other => return self.gen_icall(other, args, ctx, out),
        };

        if ctx.locals.contains_key(&name) {
            return self.gen_icall(callee, args, ctx, out);
        }

        match name.as_str() {
            "print" => {
                if args.is_empty() {
                    // print() -> blank line.
                    out.push_str("    call lumen_print_nl\n    call lumen_nil\n");
                    return Ok(());
                }
                if args.len() == 1 {
                    self.gen_expr(&args[0], ctx, out)?;
                    out.push_str("    mov rcx, rax\n    call lumen_print\n    call lumen_nil\n");
                    return Ok(());
                }
                // N args: each value, space-separated, then one newline
                // matches the interpreter's parts.join(" ") + newline.
                // Evaluate every argument before writing any: an argument
                // that raises must not leave the earlier ones printed.
                let mut slots = Vec::with_capacity(args.len());
                for a in args {
                    self.gen_expr(a, ctx, out)?;
                    let r = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{r}], rax");
                    slots.push(r);
                }
                for (i, r) in slots.iter().enumerate() {
                    if i > 0 {
                        out.push_str("    call lumen_print_space\n");
                    }
                    let _ = writeln!(out, "    mov rcx, [rbp{r}]\n    call lumen_print_part");
                }
                out.push_str("    call lumen_print_nl\n    call lumen_nil\n");
                return Ok(());
            }
            "len" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_len\n    mov rcx, rax\n    call lumen_from_int\n");
                return Ok(());
            }
            "str" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_str\n");
                return Ok(());
            }
            "int" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_int_val\n");
                return Ok(());
            }
            "float" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_float_val\n");
                return Ok(());
            }

            "sum" | "min" | "max" | "abs" | "round" | "type" | "ord" | "chr" | "byte" | "is_digit"
            | "is_alpha" | "is_space" | "likely" | "unlikely" | IS_STRUCT => {
                self.check_arity(&name, args.len(), 1)?;
                let rt = match name.as_str() {
                    "sum" => "lumen_sum",
                    "min" => "lumen_min",
                    "max" => "lumen_max",
                    "abs" => "lumen_abs",
                    "round" => "lumen_round",
                    "type" => "lumen_type",
                    IS_STRUCT => "lumen_is_struct",
                    "ord" => "lumen_ord",
                    "chr" => "lumen_chr",
                    "byte" => "lumen_byte",
                    "is_digit" => "lumen_is_digit",
                    "is_alpha" => "lumen_is_alpha",
                    "is_space" => "lumen_is_space",
                    "likely" => "lumen_likely",
                    "unlikely" => "lumen_unlikely",
                    _ => unreachable!(),
                };
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    call {rt}");
                return Ok(());
            }

            "input" => {
                if args.len() > 1 {
                    return Err(self.err("function 'input' expects 0 or 1 argument(s)"));
                }
                if let Some(a) = args.first() {
                    self.gen_expr(a, ctx, out)?;
                    out.push_str("    mov rcx, rax\n");
                } else {
                    out.push_str("    call lumen_nil\n    mov rcx, rax\n");
                }
                out.push_str("    call lumen_input\n");
                return Ok(());
            }
            "assert" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_assert\n    call lumen_nil\n");
                return Ok(());
            }
            "handle_get" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_handle_get\n");
                return Ok(());
            }
            "handle_release" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_handle_release_val\n");
                return Ok(());
            }

            "drop" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_release\n    call lumen_nil\n");
                return Ok(());
            }

            "range" => {
                if args.len() == 1 {
                    return self.gen_rangelist(&Expr::Int(0), &args[0], ctx, out);
                } else if args.len() == 2 {
                    return self.gen_rangelist(&args[0], &args[1], ctx, out);
                } else if args.len() == 3 {
                    self.gen_expr(&args[0], ctx, out)?;
                    let t0 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t0}], rax");
                    self.gen_expr(&args[1], ctx, out)?;
                    let t1 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t1}], rax");
                    self.gen_expr(&args[2], ctx, out)?;
                    let t2 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t2}], rax");
                    self.win64_call("lumen_range_step", &[t0, t1, t2], out);
                    return Ok(());
                }
                return Err("range() takes 1, 2, or 3 args".into());
            }
            "enumerate" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_list_enumerate\n");
                return Ok(());
            }
            "zip" | IS_VARIANT => {
                let rt = if name == "zip" { "lumen_list_zip" } else { "lumen_is_variant" };
                self.check_arity(&name, args.len(), 2)?;
                self.gen_expr(&args[0], ctx, out)?;
                let t0 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t0}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let _ = writeln!(
                    out,
                    "    mov rdx, rax\n    mov rcx, [rbp{t0}]\n    call {rt}"
                );
                return Ok(());
            }
            _ => {}
        }

        if self.structs.contains_key(&name) {
            return self.gen_struct(&name, &pos_named(&name, args, &self.structs)?, ctx, out);
        }

        if let Some(ef) = self.externs.get(&name).cloned() {
            return self.gen_ffi(&name, &ef, args, ctx, out);
        }

        if self.fns.contains_key(&name) {
            let f = self.fns.get(&name).expect("function checked above");
            self.check_arity(&name, args.len(), f.params.len())?;
            if args.len() == 1 {
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    call {}", Self::fnsym(&name));
                return Ok(());
            }
            let mut slots = Vec::new();
            for a in args {
                self.gen_expr(a, ctx, out)?;
                let t = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t}], rax");
                slots.push(t);
            }
            self.win64_call(&Self::fnsym(&name), &slots, out);
            return Ok(());
        }
        Err(self.err(format!(
            "undefined function '{name}'{}",
            crate::other_languages::undefined_help(&name, "no such function, method, or builtin")
        )))
    }

    pub(super) fn gen_icall(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if args.len() > 12 {
            return Err("native: indirect call supports up to 12 explicit args".into());
        }

        self.gen_expr(callee, ctx, out)?;
        let fslot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{fslot}], rax");
        let mut slots = Vec::new();
        for a in args {
            self.gen_expr(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }

        if slots.len() <= 4 {
            let _ = writeln!(out, "    mov rcx, [rbp{fslot}]");
            if slots.len() < 4 {
                let regs = ["rdx", "r8", "r9"];
                for (i, s) in slots.iter().enumerate() {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], s);
                }
            } else {
                // lumen_call4 receives the closure in rcx, three values in rdx/r8/r9,
                // and its fourth value in the first stack argument slot.
                out.push_str("    sub rsp, 48\n");
                let _ = writeln!(out, "    mov rdx, [rbp{}]", slots[0]);
                let _ = writeln!(out, "    mov r8, [rbp{}]", slots[1]);
                let _ = writeln!(out, "    mov r9, [rbp{}]", slots[2]);
                let _ = writeln!(out, "    mov rax, [rbp{}]", slots[3]);
                out.push_str("    mov [rsp+32], rax\n");
            }
            let _ = writeln!(out, "    call lumen_call{}", slots.len());
            if slots.len() == 4 {
                out.push_str("    add rsp, 48\n");
            }
        } else {
            let n = slots.len();
            let total = (32 + n * 8).div_ceil(16) * 16;
            let _ = writeln!(out, "    sub rsp, {total}");
            for (i, s) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov rax, [rbp{s}]");
                let _ = writeln!(out, "    mov [rsp+{}], rax", 32 + i * 8);
            }
            let _ = writeln!(out, "    mov rcx, [rbp{fslot}]");
            out.push_str("    lea rdx, [rsp+32]\n");
            let _ = writeln!(out, "    mov r8, {n}");
            out.push_str("    call lumen_call_argv\n");
            let _ = writeln!(out, "    add rsp, {total}");
        }
        Ok(())
    }

    pub(super) fn win64_call(&self, sym: &str, slots: &[i32], out: &mut String) {
        let regs = ["rcx", "rdx", "r8", "r9"];
        let n = slots.len();
        if n <= 4 {
            for (i, sl) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
            }
            let _ = writeln!(out, "    call {sym}");
            return;
        }

        let stack_args = n - 4;
        // Beyond 4 args, Win64 passes them on the stack above the 32-byte shadow
        // space. Pad the reservation to keep rsp 16-aligned at the call.
        let mut bytes = 32 + stack_args * 8;
        if bytes % 16 != 0 {
            bytes += 8;
        }
        let _ = writeln!(out, "    sub rsp, {bytes}");

        #[allow(clippy::needless_range_loop)]
        for i in 4..n {
            let dst = 32 + (i - 4) * 8;
            let _ = writeln!(out, "    mov rax, [rbp{}]", slots[i]);
            let _ = writeln!(out, "    mov [rsp+{dst}], rax");
        }

        for i in 0..4 {
            let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], slots[i]);
        }
        let _ = writeln!(out, "    call {sym}");
        let _ = writeln!(out, "    add rsp, {bytes}");
    }

    pub(super) fn raw_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let regs = ["rcx", "rdx", "r8", "r9"];

        if args.len() == 1 {
            self.eval_raw(&args[0], ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {}", Self::fnsym_raw(name));
            return Ok(());
        }
        let mut slots = Vec::with_capacity(args.len());
        for a in args {
            self.eval_raw(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }
        let sym = Self::fnsym_raw(name);
        let n = slots.len();
        if n <= 4 {
            for (i, sl) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
            }
            let _ = writeln!(out, "    call {sym}");
            return Ok(());
        }
        let stack_args = n - 4;
        let mut bytes = 32 + stack_args * 8;
        if bytes % 16 != 0 {
            bytes += 8;
        }
        let _ = writeln!(out, "    sub rsp, {bytes}");
        #[allow(clippy::needless_range_loop)]
        for i in 4..n {
            let dst = 32 + (i - 4) * 8;
            let _ = writeln!(out, "    mov rax, [rbp{}]", slots[i]);
            let _ = writeln!(out, "    mov [rsp+{dst}], rax");
        }
        for i in 0..4 {
            let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], slots[i]);
        }
        let _ = writeln!(out, "    call {sym}");
        let _ = writeln!(out, "    add rsp, {bytes}");
        Ok(())
    }
}
