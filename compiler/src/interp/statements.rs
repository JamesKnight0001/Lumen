//! Running statements.

use super::*;

impl Interp {
    pub(super) fn exec_block(
        &mut self,
        stmts: &[Stmt],
        env: &mut HashMap<String, Value>,
    ) -> Result<Flow, String> {
        // Loop iterations and function bodies pass through here with no
        // container borrowed, so the cycle collector may run.
        crate::cycles::safepoint();
        for s in stmts {
            match self.exec_stmt(s, env)? {
                Flow::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    }

    pub(super) fn exec_stmt(&mut self, s: &Stmt, env: &mut HashMap<String, Value>) -> Result<Flow, String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let v = self.eval(value, env)?;
                if !matches!(ty, crate::ast::Type::Unknown) {
                    self.cur_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    self.cur_types.insert(name.clone(), cast_ty.clone());
                } else {
                    self.cur_types.remove(name);
                }
                store_var(env, name, v);
                Ok(Flow::Normal)
            }
            Stmt::DerefAssign { ptr, value } => {
                let v = self.eval(value, env)?;
                let deref_expr = Expr::Deref(Box::new(ptr.clone()));
                if let Some(acc) = crate::cabi::resolve_access(&deref_expr, &self.cabi, &self.cur_types)? {
                    self.interp_write_caccess(&acc, v, env)?;
                    return Ok(Flow::Normal);
                }
                Err(
                    "dereference '*' requires a typed pointer (*T); use mem.write_* for untyped ptr"
                        .into(),
                )
            }
            Stmt::Assign { target, value } => {
                let v = self.eval(value, env)?;
                if matches!(target, Expr::Field { .. } | Expr::Index { .. }) {
                    if let Some(acc) = self.c_access(target, env)? {
                        self.interp_write_caccess(&acc, v, env)?;
                        return Ok(Flow::Normal);
                    }
                }
                match target {
                    Expr::Ident(n) => {
                        if let Some(slot) = env.get_mut(n) {
                            *slot = v;
                        } else {
                            let v = match self.static_narrow.get(n.as_str()) {
                                Some(ty) => narrow_static(ty, v),
                                None => v,
                            };
                            let mut globals = self.globals.borrow_mut();
                            if let Some(slot) = globals.get_mut(n) {
                                *slot = v;
                            } else {
                                globals.insert(n.clone(), v);
                            }
                        }
                    }
                    Expr::Field { obj, name } => {
                        let o = self.eval(obj, env)?;
                        if let Value::Struct { name: sname, fields } = o {
                            let mut fs = fields.borrow_mut();
                            if let Some(slot) = fs.iter_mut().find(|(k, _)| &**k == name.as_str()) {
                                slot.1 = v;
                            } else {
                                return Err(no_field_error(&sname, &fs, name));
                            }
                        } else {
                            return Err(format!("cannot set field '{}' on {}", name, o));
                        }
                    }
                    Expr::Index { obj, index } => {
                        let o = self.eval(obj, env)?;
                        let i = self.eval(index, env)?;
                        match (o, i) {
                            (Value::List(items), Value::Int(idx)) => {
                                let mut b = items.borrow_mut();
                                let idx = idx as usize;
                                if idx >= b.len() {
                                    return Err("index out of range".into());
                                }
                                b[idx] = v;
                            }
                            (Value::Map(entries), key) => {
                                self.map_set(&entries, key, v)?;
                            }
                            (s @ Value::Struct { .. }, key) => {
                                if let Some(res) = self.call_dunder(s, "__setitem__", vec![key, v]) {
                                    res?;
                                } else {
                                    return Err("bad index assignment".into());
                                }
                            }
                            _ => return Err("bad index assignment".into()),
                        }
                    }
                    _ => return Err("invalid assignment target".into()),
                }
                Ok(Flow::Normal)
            }
            Stmt::ExprStmt(e) => {
                self.eval(e, env)?;
                Ok(Flow::Normal)
            }
            Stmt::Return(opt) => {
                // Detect `return f(args)` where f is the enclosing self-recursive
                // function with matching arity, and turn it into a TailCall the
                // trampoline can loop on. Args are evaluated in the current frame
                // BEFORE rebinding params, matching native's eval-then-jump order.
                if let Some(Expr::Call { callee, args }) = opt {
                    if let (Some((tname, tarity)), Expr::Ident(n)) = (&self.tail_fn, &**callee) {
                        if n == tname && args.len() == *tarity {
                            let tname = tname.clone();

                            let saved = self.tail_fn.take();
                            let mut vals = Vec::with_capacity(args.len());
                            for a in args {
                                vals.push(self.eval(a, env)?);
                            }
                            self.tail_fn = saved;
                            let _ = tname;
                            return Ok(Flow::TailCall(vals));
                        }
                    }
                }
                let v = match opt {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                Ok(Flow::Return(v))
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    let cond_v = self.eval(cond, env)?;
                    if self.value_truthy(&cond_v)? {
                        return self.exec_block(then, env);
                    }
                    for (c, body) in elifs {
                        let cv = self.eval(c, env)?;
                        if self.value_truthy(&cv)? {
                            return self.exec_block(body, env);
                        }
                    }
                    if let Some(body) = els {
                        return self.exec_block(body, env);
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::While { cond, body } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    loop {
                        let cv = self.eval(cond, env)?;
                        if !self.value_truthy(&cv)? {
                            break;
                        }
                        match self.exec_block(body, env)? {
                            Flow::Break => break,
                            Flow::Continue | Flow::Normal => {}
                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => return Ok(ret),
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::For { var, iter, body } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    // Range iteration is lazy here: `for i in 0..n` and
                    // `for i in range(n)` must not build an n-element Vec before
                    // the first iteration (LB-07 step 5, LB-26). Value-position
                    // range() still materializes and is capped in eval_iter.
                    let items: Box<dyn Iterator<Item = Value>> = match iter {
                        Expr::Range { lo, hi } => {
                            let lo = self.eval(lo, env)?;
                            let hi = self.eval(hi, env)?;
                            match (lo, hi) {
                                (Value::Int(a), Value::Int(b)) => {
                                    Box::new((a..b).map(Value::Int))
                                }
                                _ => return Err("range bounds must be ints".into()),
                            }
                        }
                        Expr::Call { callee, args }
                            if matches!(&**callee, Expr::Ident(n) if n == "range")
                                && (1..=3).contains(&args.len()) =>
                        {
                            let a0 = self.eval(&args[0], env)?;
                            let (lo, hi, step) = if args.len() == 1 {
                                match a0 {
                                    Value::Int(n) => (0i64, n, 1i64),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            } else if args.len() == 2 {
                                let a1 = self.eval(&args[1], env)?;
                                match (a0, a1) {
                                    (Value::Int(a), Value::Int(b)) => (a, b, 1i64),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            } else {
                                let a1 = self.eval(&args[1], env)?;
                                let a2 = self.eval(&args[2], env)?;
                                match (a0, a1, a2) {
                                    (Value::Int(a), Value::Int(b), Value::Int(s)) => (a, b, s),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            };
                            if step == 0 {
                                return Err("range(): step must not be zero".into());
                            }
                            let mut cur = lo;
                            Box::new(std::iter::from_fn(move || {
                                if (step > 0 && cur < hi) || (step < 0 && cur > hi) {
                                    let v = cur;
                                    cur = cur.wrapping_add(step);
                                    Some(Value::Int(v))
                                } else {
                                    None
                                }
                            }))
                        }
                        _ => {
                            let val = self.eval(iter, env)?;
                            if matches!(val, Value::Struct { .. }) {
                                let it = if let Some(res) =
                                    self.call_dunder(val.clone(), "__iter__", Vec::new())
                                {
                                    res?
                                } else {
                                    val
                                };
                                let has_step = matches!(
                                    &it,
                                    Value::Struct { name, .. }
                                        if self.has_method(name, "__lm_step")
                                );
                                let has_next = matches!(
                                    &it,
                                    Value::Struct { name, .. }
                                        if self.has_method(name, "__next__")
                                );
                                if has_step || has_next {
                                    loop {
                                        let next_item = if has_step {
                                            let res =
                                                self.call_dunder(it.clone(), "__lm_step", Vec::new()).unwrap()?;
                                            if !self.value_truthy(&res)? {
                                                break;
                                            }
                                            match &it {
                                                Value::Struct { fields, .. } => fields
                                                    .borrow()
                                                    .iter()
                                                    .find(|(k, _)| &**k == "__val")
                                                    .map(|(_, v)| v.clone())
                                                    .unwrap_or(Value::Nil),
                                                _ => unreachable!(),
                                            }
                                        } else {
                                            let v =
                                                self.call_dunder(it.clone(), "__next__", Vec::new()).unwrap()?;
                                            if matches!(v, Value::Nil) {
                                                break;
                                            }
                                            v
                                        };
                                        self.cur_types.remove(var);
                                        store_var(env, var, next_item);
                                        match self.exec_block(body, env)? {
                                            Flow::Break => break,
                                            Flow::Continue | Flow::Normal => {}
                                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => {
                                                return Ok(ret)
                                            }
                                        }
                                    }
                                    return Ok(Flow::Normal);
                                }
                                return Err("for-loop target is not iterable".into());
                            }
                            let list_items = match val {
                                Value::List(items) => items.borrow().clone(),
                                Value::Map(entries) => entries.borrow().keys(),
                                Value::Str(s) => s
                                    .as_bytes()
                                    .iter()
                                    .map(|b| Value::Str(Rc::new((*b as char).to_string())))
                                    .collect(),
                                _ => return Err("for-loop target is not iterable".into()),
                            };
                            Box::new(list_items.into_iter())
                        }
                    };
                    for item in items {
                        self.cur_types.remove(var);
                        store_var(env, var, item);
                        match self.exec_block(body, env)? {
                            Flow::Break => break,
                            Flow::Continue | Flow::Normal => {}
                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => return Ok(ret),
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Raise(e) => {
                let v = self.eval(e, env)?;
                Err(self.format_val(&v, true, 0)?)
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let before_types = self.cur_types.clone();
                let res = match self.exec_block(body, env) {
                    Ok(flow) => Ok(flow),
                    Err(msg) => {
                        // The error ends here; a later one has its own frames.
                        let mut trace = std::mem::take(&mut self.error_trace);
                        if let Some((Stmt::Raise(_), cleanup)) = catch_body
                            .split_last()
                            .filter(|_| crate::desugar::is_cleanup_var(catch_var))
                        {
                            // Unless it only passes through a `defer`: then
                            // it goes on as it was raised.
                            let line = self.current_line;
                            if trace.is_empty() {
                                trace = self.call_stack.iter().rev().cloned().collect();
                            }
                            let flow = self.exec_block(cleanup, env)?;
                            self.cur_types.retain(|k, v| before_types.get(k) == Some(&*v));
                            if !matches!(flow, Flow::Normal) {
                                return Ok(flow);
                            }
                            self.current_line = line;
                            self.error_trace = trace;
                            return Err(msg);
                        }
                        self.cur_types = before_types.clone();
                        self.cur_types.remove(catch_var);
                        store_var(env, catch_var, Value::Str(Rc::new(msg)));
                        self.exec_block(catch_body, env)
                    }
                };
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.exec_block(b, env)
            }
            Stmt::Yield(_) => Err("internal: unlowered yield in interpreter".into()),
            Stmt::SrcLine(n) => {
                self.current_line = *n;
                if let Some(cov) = &mut self.covered_lines {
                    cov.insert(*n);
                }
                Ok(Flow::Normal)
            }
        }
    }

    pub(super) fn eval_iter(
        &mut self,
        e: &Expr,
        env: &mut HashMap<String, Value>,
    ) -> Result<Vec<Value>, String> {
        match e {
            Expr::Range { lo, hi } => {
                let lo = self.eval(lo, env)?;
                let hi = self.eval(hi, env)?;
                if let (Value::Int(a), Value::Int(b)) = (lo, hi) {
                    check_range_size(a, b)?;
                    Ok((a..b).map(Value::Int).collect())
                } else {
                    Err("range bounds must be ints".into())
                }
            }
            other => {
                let v = self.eval(other, env)?;
                match v {
                    Value::List(items) => Ok(items.borrow().clone()),

                    Value::Map(entries) => Ok(entries.borrow().keys()),

                    Value::Str(s) => Ok(s
                        .as_bytes()
                        .iter()
                        .map(|b| Value::Str(Rc::new((*b as char).to_string())))
                        .collect()),
                    _ => Err("for-loop target is not iterable".into()),
                }
            }
        }
    }

    pub(super) fn function_value(
        &mut self,
        mut def: Rc<FnDef>,
        mut values: Vec<Value>,
        env: &HashMap<String, Value>,
    ) -> Value {
        // Bare assignments can establish interpreter globals after a factory
        // was defined. Take their values when that factory creates a closure.
        if !self.globals.borrow().is_empty() && def.name.ends_with(crate::lift::LIFTED_SUFFIX) {
            let names = self
                .closure_free_names
                .entry(def.name.clone())
                .or_insert_with(|| {
                    let mut free = Vec::new();
                    let mut pending = vec![def.as_ref()];
                    let mut seen = std::collections::HashSet::new();
                    while let Some(f) = pending.pop() {
                        if seen.insert(&f.name) {
                            for n in crate::lift::lifted_free_names(f) {
                                if let Some(inner) = self
                                    .funcs
                                    .get(&n)
                                    .filter(|_| n.ends_with(crate::lift::LIFTED_SUFFIX))
                                {
                                    pending.push(inner.as_ref());
                                } else if !free.contains(&n) {
                                    free.push(n);
                                }
                            }
                        }
                    }
                    free
                });
            let mut params = Vec::new();
            let mut implicit = Vec::new();
            for name in names {
                let global = self.globals.borrow().get(name).cloned();
                if let Some(global) = global.as_ref() {
                    if !self.funcs.contains_key(name) {
                        params.push(Param {
                            name: name.clone(),
                            ty: Type::Dynamic,
                            default: None,
                            is_restrict: false,
                        });
                        implicit.push(env.get(name).unwrap_or(global).clone());
                    }
                }
            }
            if !params.is_empty() {
                Rc::make_mut(&mut def).params.splice(0..0, params);
                implicit.append(&mut values);
                values = implicit;
            }
        }
        Value::new_func(def, values)
    }
}
