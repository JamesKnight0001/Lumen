//! Evaluating expressions.

use super::*;

impl Interp {
    pub(crate) fn eval(&mut self, e: &Expr, env: &mut HashMap<String, Value>) -> Result<Value, String> {
        match e {
            Expr::Lambda { .. } => Err("internal: unlifted lambda in interpreter".into()),
            Expr::Await(_) => Err("internal: unlowered await in interpreter".into()),
            Expr::Closure { fn_name, captures } => {
                let def = self
                    .funcs
                    .get(fn_name)
                    .cloned()
                    .ok_or_else(|| format!("internal: unknown closure fn {}", fn_name))?;
                let mut caps = Vec::with_capacity(captures.len());
                // Captures are evaluated and stored in source order, and `invoke_cap`
                // later prepends them to the args in this same order. Native lays out the
                // closure environment identically, so this ordering is load-bearing.
                for c in captures {
                    caps.push(self.eval(c, env)?);
                }
                Ok(self.function_value(def, caps, env))
            }
            Expr::Int(n) => Ok(Value::Int(*n)),
            Expr::Float(x) => Ok(Value::Float(*x)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::ByteStr(b) => Ok(Value::Str(Rc::new(String::from_utf8_lossy(b).into_owned()))),
            Expr::Utf16Str(_) | Expr::Zeroed | Expr::AddrOf(_) | Expr::InlineAsm { .. } => {
                Err("this low-level construct requires native compilation (`lumen build`)".into())
            }
            Expr::Cast { expr, ty } => {
                let v = self.eval(expr, env)?;
                match (&v, ty) {
                    (Value::Int(n), Type::Named(t)) if t == "f32" || t == "f64" || t == "float" => {
                        Ok(Value::Float(*n as f64))
                    }
                    (Value::Float(f), Type::Named(t))
                        if matches!(
                            t.as_str(),
                            "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
                        ) =>
                    {
                        Ok(Value::Int(*f as i64))
                    }
                    (Value::Int(n), Type::Named(t)) if t == "u8" => Ok(Value::Int((*n as u8) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i8" => Ok(Value::Int((*n as i8) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "u16" => Ok(Value::Int((*n as u16) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i16" => Ok(Value::Int((*n as i16) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "u32" => Ok(Value::Int((*n as u32) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i32" => Ok(Value::Int((*n as i32) as i64)),
                    (Value::CBuf(b), Type::Ptr(_) | Type::FnPtr { .. }) => {
                        Ok(Value::Int(b.borrow().as_ptr() as i64))
                    }
                    _ => Ok(v),
                }
            }
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Nil => Ok(Value::Nil),
            Expr::SelfExpr => env
                .get("self")
                .cloned()
                .ok_or_else(|| "self not in scope".into()),
            Expr::Ident(n) => env
                .get(n)
                .cloned()
                .or_else(|| self.globals.borrow().get(n).cloned())
                .or_else(|| {
                    let f = self.funcs.get(n)?.clone();
                    Some(self.function_value(f, Vec::new(), env))
                })
                .ok_or_else(|| format!("undefined variable: {}", crate::imports::source_name(n))),
            Expr::FStr(parts) => {
                let mut s = String::new();
                for p in parts {
                    match p {
                        FStrPart::Lit(l) => s.push_str(l),
                        FStrPart::Expr(e) => {
                            let v = self.eval(e, env)?;
                            s.push_str(&self.format_val(&v, true, 0)?);
                        }
                    }
                }
                Ok(Value::Str(Rc::new(s)))
            }
            Expr::List(elems) => {
                let mut vs = Vec::new();
                for el in elems {
                    vs.push(self.eval(el, env)?);
                }
                Ok(Value::new_list(vs))
            }
            Expr::Map(entries) => {
                let map = lumen_map(Vec::new());
                for (k, v) in entries {
                    let kv = self.eval(k, env)?;
                    let vv = self.eval(v, env)?;
                    self.map_set(&map, kv, vv)?;
                }
                Ok(Value::Map(map))
            }
            Expr::Range { .. } => {
                let items = self.eval_iter(e, env)?;
                Ok(Value::new_list(items))
            }

            Expr::IfElse { cond, then, els } => {
                let cv = self.eval(cond, env)?;
                if self.value_truthy(&cv)? {
                    self.eval(then, env)
                } else {
                    self.eval(els, env)
                }
            }

            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                let items = self.eval_iter(iter, env)?;
                let mut out = Vec::new();
                let saved = env.get(var).cloned();
                for item in items {
                    store_var(env, var, item);
                    let keep = match cond {
                        Some(c) => {
                            let cv = self.eval(c, env)?;
                            self.value_truthy(&cv)?
                        }
                        None => true,
                    };
                    if keep {
                        out.push(self.eval(elem, env)?);
                    }
                }

                match saved {
                    Some(v) => {
                        store_var(env, var, v);
                    }
                    None => {
                        env.remove(var);
                    }
                }
                Ok(Value::new_list(out))
            }
            Expr::Deref(_) => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &self.cur_types)? {
                    return self.interp_read_caccess(&acc, env);
                }
                Err(
                    "dereference '*' requires a typed pointer (*T); use mem.read_* for untyped ptr"
                        .into(),
                )
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let v = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "unresolved layout intrinsic".to_string())?;
                Ok(Value::Int(v))
            }
            Expr::Unary { op, expr } => {
                let v = self.eval(expr, env)?;
                if matches!(op, UnOp::Neg) {
                    if let Some(res) = self.call_dunder(v.clone(), "__neg__", Vec::new()) {
                        return res;
                    }
                }
                if matches!(op, UnOp::BitNot) {
                    if let Some(res) = self.call_dunder(v.clone(), "__bitnot__", Vec::new()) {
                        return res;
                    }
                }
                if matches!(op, UnOp::Not) && matches!(v, Value::Struct { .. }) {
                    return Ok(Value::Bool(!self.value_truthy(&v)?));
                }
                match (op, v) {
                    (UnOp::Neg, Value::Int(n)) => Ok(Value::Int(n.wrapping_neg())),
                    (UnOp::Neg, Value::Float(x)) => Ok(Value::Float(-x)),
                    (UnOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
                    (UnOp::BitNot, Value::Int(n)) => Ok(Value::Int(!n)),
                    (op, v) => {
                        let symbol = match op {
                            UnOp::Neg => "-",
                            UnOp::Not => "not",
                            UnOp::BitNot => "~",
                        };
                        Err(unary_error(symbol, &v))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                // `and`/`or` short-circuit: the rhs is not evaluated when the lhs
                // already decides the result. Both sides still go through strict
                // truthy(), so non-bool operands are an error rather than coerced.
                if *op == BinOp::Coalesce {
                    let l = self.eval(lhs, env)?;
                    if !matches!(l, Value::Nil) {
                        return Ok(l);
                    }
                    return self.eval(rhs, env);
                }
                if *op == BinOp::And {
                    let l = self.eval(lhs, env)?;
                    if !self.value_truthy(&l)? {
                        return Ok(Value::Bool(false));
                    }
                    let rv = self.eval(rhs, env)?;
                    return Ok(Value::Bool(self.value_truthy(&rv)?));
                }
                if *op == BinOp::Or {
                    let l = self.eval(lhs, env)?;
                    if self.value_truthy(&l)? {
                        return Ok(Value::Bool(true));
                    }
                    let rv = self.eval(rhs, env)?;
                    return Ok(Value::Bool(self.value_truthy(&rv)?));
                }
                let l = self.eval(lhs, env)?;
                let r = self.eval(rhs, env)?;
                if let Some(res) = self.try_binary_dunder(*op, &l, &r) {
                    return res;
                }
                self.binop(*op, l, r)
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = self.c_access(e, env)? {
                    return self.interp_read_caccess(&acc, env);
                }
                let o = self.eval(obj, env)?;
                let i = self.eval(index, env)?;
                match (o, i) {
                    (Value::List(items), Value::Int(idx)) => {
                        let b = items.borrow();
                        let idx = idx as usize;
                        b.get(idx)
                            .cloned()
                            .ok_or_else(|| "index out of range".into())
                    }
                    (Value::Str(s), Value::Int(idx)) => {
                        let b = s.as_bytes();
                        let i = idx as usize;
                        // Byte semantics (matches asm/llvm runtime). Slicing
                        // a multibyte UTF-8 string mid-sequence yields an
                        // invalid-UTF-8 fragment; we store it raw so print
                        // emits the exact byte the runtime emits. Safe in
                        // practice: the only ops that touch UTF-8 validity
                        // are equality + concatenation, both byte-faithful.
                        b.get(i)
                            .map(|&byte| {
                                Value::Str(Rc::new(unsafe {
                                    String::from_utf8_unchecked(vec![byte])
                                }))
                            })
                            .ok_or_else(|| "index out of range".into())
                    }
                    (Value::Map(entries), key) => self
                        .map_get(&entries, &key)?
                        .ok_or_else(|| key_not_found(&key)),
                    (s @ Value::Struct { .. }, key) => {
                        if let Some(res) = self.call_dunder(s, "__getitem__", vec![key]) {
                            res
                        } else {
                            Err("bad index operation".into())
                        }
                    }
                    (Value::List(_), _) => Err("list index must be int".into()),
                    (Value::Str(_), _) => Err("string index must be int".into()),
                    _ => Err("bad index operation".into()),
                }
            }
            Expr::Slice { obj, lo, hi } => {
                let o = self.eval(obj, env)?;

                let lo = match lo {
                    None => None,
                    Some(e) => match self.eval(e, env)? {
                        Value::Int(n) => Some(n),
                        _ => return Err("slice bounds must be integers".into()),
                    },
                };
                let hi = match hi {
                    None => None,
                    Some(e) => match self.eval(e, env)? {
                        Value::Int(n) => Some(n),
                        _ => return Err("slice bounds must be integers".into()),
                    },
                };
                match o {
                    Value::List(items) => {
                        let b = items.borrow();
                        let len = b.len();
                        let (a, z) = slice_bounds(lo.unwrap_or(0), hi.unwrap_or(len as i64), len);
                        Ok(Value::new_list(b[a..z].to_vec()))
                    }

                    Value::Str(s) => {
                        let bytes = s.as_bytes();
                        let len = bytes.len();
                        let (a, z) = slice_bounds(lo.unwrap_or(0), hi.unwrap_or(len as i64), len);
                        let sub = String::from_utf8_lossy(&bytes[a..z]).into_owned();
                        Ok(Value::Str(Rc::new(sub)))
                    }
                    _ => Err("can only slice a list or string".into()),
                }
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = self.c_access(e, env)? {
                    return self.interp_read_caccess(&acc, env);
                }
                let o = self.eval(obj, env)?;
                match o {
                    Value::Struct { name: sname, fields } => {
                        let fs = fields.borrow();
                        fs.iter()
                            .find(|(k, _)| &**k == name.as_str())
                            .map(|(_, v)| v.clone())
                            .ok_or_else(|| no_field_error(&sname, &fs, name))
                    }
                    other => Err(format!("cannot read field '{}' on {}", name, other)),
                }
            }
            Expr::Method { obj, name, args } => {
                if let Expr::Ident(modname) = &**obj {
                    if crate::builtins::is_module(modname)
                        && !env.contains_key(modname)
                        && !self.globals.borrow().contains_key(modname)
                    {
                        if modname == "parallel" && name == "for_range" && args.len() == 4 {
                            let lo = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("parallel.for_range: start must be int".into()),
                            };
                            let hi = match self.eval(&args[1], env)? {
                                Value::Int(n) => n,
                                _ => return Err("parallel.for_range: end must be int".into()),
                            };
                            let func = self.eval(&args[2], env)?;
                            let ctx_val = self.eval(&args[3], env)?;
                            if let Value::Func(def, caps) = func {
                                if lo < hi {
                                    let user_arity = def.params.len().saturating_sub(caps.len());
                                    let call_args = if user_arity >= 3 {
                                        vec![Value::Int(lo), Value::Int(hi), ctx_val]
                                    } else {
                                        vec![Value::Int(lo), Value::Int(hi)]
                                    };
                                    self.invoke_cap(&def, call_args, &caps)?;
                                }
                                return Ok(Value::Nil);
                            }
                            return Err("parallel.for_range: raw function pointers require native compilation".into());
                        }
                        let mut a = Vec::new();
                        for arg in args {
                            a.push(self.eval(arg, env)?);
                        }
                        return match crate::builtins::lookup(modname, name) {
                            Some(f) => {
                                if !crate::builtins::accepts_arity(modname, name, f.arity, a.len()) {
                                    return Err(format!(
                                        "{}.{}: arity mismatch: expected {}, got {}",
                                        modname,
                                        name,
                                        if modname == "cffi" && name == "callback" { "1 or 2".to_string() } else { f.arity.to_string() },
                                        a.len()
                                    ));
                                }
                                #[cfg(any(windows, unix))]
                                if modname == "cffi" && name == "call_raw" {
                                    let callback_context = self.callback_fork();
                                    let _cb_guard = crate::ffi::enter_interp_cb_scope(
                                        &callback_context as *const Self as *mut (),
                                        Self::interp_cb_dispatch,
                                    );
                                    return (f.eval)(&a);
                                }
                                (f.eval)(&a)
                            }
                            None => Err(crate::builtins::unknown_module_fn(modname, name)),
                        };
                    }
                }
                let recv = self.eval(obj, env)?;
                if let Value::List(ref items) = recv {
                    check_method_arity("list", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(items.borrow().len() as i64)),
                        "push" => {
                            for a in args {
                                let v = self.eval(a, env)?;
                                items.borrow_mut().push(v);
                            }
                            return Ok(Value::Nil);
                        }
                        "reverse" => {
                            items.borrow_mut().reverse();
                            return Ok(Value::Nil);
                        }
                        "sort" => {
                            // Compare like the compiled backends' num_cmp:
                            // numbers numerically, strings lexicographically,
                            // anything else an error (not a silent 0.0
                            // coercion that scrambles order) (LANG-2).
                            let mut sort_err: Option<String> = None;
                            items.borrow_mut().sort_by(|a, b| match cmp_values(a, b) {
                                Ok(o) => o,
                                Err(e) => {
                                    if sort_err.is_none() {
                                        sort_err = Some(e);
                                    }
                                    std::cmp::Ordering::Equal
                                }
                            });
                            if let Some(e) = sort_err {
                                return Err(e);
                            }
                            return Ok(Value::Nil);
                        }
                        "pop" => {
                            return items
                                .borrow_mut()
                                .pop()
                                .ok_or_else(|| "pop from empty list".into());
                        }
                        "insert" => {
                            let idx = match self.eval(&args[0], env)? {
                                Value::Int(n) => n as usize,
                                _ => return Err("insert index must be int".into()),
                            };
                            let v = self.eval(&args[1], env)?;
                            let mut b = items.borrow_mut();
                            if idx > b.len() {
                                return Err("insert index out of range".into());
                            }
                            b.insert(idx, v);
                            return Ok(Value::Nil);
                        }
                        "contains" => {
                            let target = self.eval(&args[0], env)?;
                            let found = items.borrow().iter().any(|v| values_eq(v, &target));
                            return Ok(Value::Bool(found));
                        }
                        "index" => {
                            let target = self.eval(&args[0], env)?;
                            let idx = items
                                .borrow()
                                .iter()
                                .position(|v| values_eq(v, &target))
                                .map(|p| p as i64)
                                .unwrap_or(-1);
                            return Ok(Value::Int(idx));
                        }
                        "count" => {
                            let target = self.eval(&args[0], env)?;
                            let n = items
                                .borrow()
                                .iter()
                                .filter(|v| values_eq(v, &target))
                                .count() as i64;
                            return Ok(Value::Int(n));
                        }
                        "join" => {
                            let sep = match self.eval(&args[0], env)? {
                                Value::Str(s) => s.to_string(),
                                _ => return Err("join separator must be a string".into()),
                            };
                            return Ok(Value::Str(Rc::new(join_values(&items.borrow(), &sep))));
                        }
                        // Real list methods, not syntax-only rewrites: `.map` and
                        // `.filter` must work on any list value (parameter, field,
                        // return) and not just a syntactically list-like receiver
                        // (P3-03). Iterate a snapshot so a callback that mutates
                        // the receiver sees the same sequence `for` does.
                        "map" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::with_capacity(snapshot.len());
                            for v in snapshot {
                                out.push(self.call_value(f.clone(), vec![v])?);
                            }
                            return Ok(Value::new_list(out));
                        }
                        "filter" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::new();
                            for v in snapshot {
                                let keep = self.call_value(f.clone(), vec![v.clone()])?;
                                if self.value_truthy(&keep)? {
                                    out.push(v);
                                }
                            }
                            return Ok(Value::new_list(out));
                        }
                        "reduce" => {
                            let mut acc = self.eval(&args[0], env)?;
                            let f = self.eval(&args[1], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                acc = self.call_value(f.clone(), vec![acc, v])?;
                            }
                            return Ok(acc);
                        }
                        "flat_map" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::new();
                            for v in snapshot {
                                let r = self.call_value(f.clone(), vec![v])?;
                                match r {
                                    Value::List(sub) => out.extend(sub.borrow().iter().cloned()),
                                    other => out.push(other),
                                }
                            }
                            return Ok(Value::new_list(out));
                        }
                        "any" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                let b = self.call_value(f.clone(), vec![v])?;
                                if self.value_truthy(&b)? {
                                    return Ok(Value::Bool(true));
                                }
                            }
                            return Ok(Value::Bool(false));
                        }
                        "all" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                let b = self.call_value(f.clone(), vec![v])?;
                                if !self.value_truthy(&b)? {
                                    return Ok(Value::Bool(false));
                                }
                            }
                            return Ok(Value::Bool(true));
                        }
                        "sort_by" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut keyed = Vec::with_capacity(snapshot.len());
                            for v in snapshot {
                                let k = self.call_value(f.clone(), vec![v.clone()])?;
                                keyed.push((k, v));
                            }
                            let mut sort_err: Option<String> = None;
                            keyed.sort_by(|(ka, _), (kb, _)| match cmp_values(ka, kb) {
                                Ok(o) => o,
                                Err(e) => {
                                    if sort_err.is_none() {
                                        sort_err = Some(e);
                                    }
                                    std::cmp::Ordering::Equal
                                }
                            });
                            if let Some(e) = sort_err {
                                return Err(e);
                            }
                            *items.borrow_mut() = keyed.into_iter().map(|(_, v)| v).collect();
                            return Ok(Value::Nil);
                        }
                        "chunk" => {
                            let sz = self.eval(&args[0], env)?;
                            return Self::list_chunk(&items.borrow(), &sz);
                        }
                        "group_by" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut map = LumenMap::default();
                            for v in snapshot {
                                let k = self.call_value(f.clone(), vec![v.clone()])?;
                                if let Some(Value::List(grp)) = map.get(&k) {
                                    grp.borrow_mut().push(v);
                                } else {
                                    map.set(k, Value::new_list(vec![v]));
                                }
                            }
                            return Ok(Value::new_map(map));
                        }
                        "zip" => {
                            let other = match self.eval(&args[0], env)? {
                                Value::List(o) => o,
                                _ => return Err("zip() arg must be list".into()),
                            };
                            return Ok(Self::list_zip(&items.borrow(), &other.borrow()));
                        }
                        "enumerate" => {
                            return Ok(Self::list_enumerate(&items.borrow()));
                        }
                        "copy" | "extend" | "clear" | "remove" => {
                            let mut vals = Vec::with_capacity(args.len());
                            for a in args {
                                vals.push(self.eval(a, env)?);
                            }
                            if let Some(v) = Self::vm_collection_method(&recv, name, &vals)? {
                                return Ok(v);
                            }
                        }
                        _ => {}
                    }
                }
                if let Value::Map(ref entries) = recv {
                    check_method_arity("map", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(entries.borrow().len() as i64)),
                        "keys" => {
                            let ks = entries.borrow().keys();
                            return Ok(Value::new_list(ks));
                        }
                        "values" => {
                            let vs = entries.borrow().values();
                            return Ok(Value::new_list(vs));
                        }
                        "items" => {
                            let pairs: Vec<Value> = entries
                                .borrow()
                                .iter()
                                .map(|(k, v)| {
                                    Value::new_list(vec![k.clone(), v.clone()])
                                })
                                .collect();
                            return Ok(Value::new_list(pairs));
                        }
                        "has" => {
                            let key = self.eval(&args[0], env)?;
                            return Ok(Value::Bool(self.map_has(entries, &key)?));
                        }
                        "contains" => {
                            let key = self.eval(&args[0], env)?;
                            return Ok(Value::Bool(self.map_has(entries, &key)?));
                        }
                        "get" => {
                            let key = self.eval(&args[0], env)?;
                            // The default is an argument like any other: evaluate it
                            // even when the key is present, as the other engines do.
                            let default = match args.get(1) {
                                Some(d) => self.eval(d, env)?,
                                None => Value::Nil,
                            };
                            return Ok(self.map_get(entries, &key)?.unwrap_or(default));
                        }
                        "remove" => {
                            let key = self.eval(&args[0], env)?;
                            let removed = self.map_remove(entries, &key)?;
                            return Ok(removed.unwrap_or(Value::Nil));
                        }
                        _ => {}
                    }
                }
                if let Value::Str(ref s) = recv {
                    check_method_arity("string", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(s.len() as i64)),
                        // Bytes-everywhere string model: casing is ASCII-only,
                        // matching lumen_str_upper/lower in the C runtime
                        // (LB-12). Non-ASCII bytes pass through unchanged.
                        "upper" => return Ok(Value::Str(Rc::new(s.to_ascii_uppercase()))),
                        "lower" => return Ok(Value::Str(Rc::new(s.to_ascii_lowercase()))),
                        "trim" => {
                            let t =
                                s.trim_matches(|c| c == ' ' || c == '\t' || c == '\n' || c == '\r');
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "starts_with" => {
                            let pre = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("starts_with arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.starts_with(&*pre)));
                        }
                        "ends_with" => {
                            let suf = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("ends_with arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.ends_with(&*suf)));
                        }
                        "contains" => {
                            let needle = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("contains arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.contains(&*needle)));
                        }
                        "split" => {
                            let sep = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("split arg must be a string".into()),
                            };
                            let parts: Vec<Value> = if sep.is_empty() {
                                vec![Value::Str(Rc::new(s.to_string()))]
                            } else {
                                s.split(&*sep)
                                    .map(|p| Value::Str(Rc::new(p.to_string())))
                                    .collect()
                            };
                            return Ok(Value::new_list(parts));
                        }
                        "find" if args.len() <= 2 => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("find arg must be a string".into()),
                            };
                            let start = match args.get(1) {
                                None => 0,
                                Some(e) => match self.eval(e, env)? {
                                    Value::Int(i) => i,
                                    _ => {
                                        return Err("find start must be an int".into())
                                    }
                                },
                            };
                            return Ok(Value::Int(str_find_from(s, &sub, start)));
                        }
                        "replace" => {
                            let old = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("replace arg must be a string".into()),
                            };
                            let new = match self.eval(&args[1], env)? {
                                Value::Str(n) => n,
                                _ => return Err("replace arg must be a string".into()),
                            };
                            let result = if old.is_empty() {
                                s.to_string()
                            } else {
                                s.replace(&*old, &new)
                            };
                            return Ok(Value::Str(Rc::new(result)));
                        }
                        "lstrip" => {
                            let t = s.trim_start_matches(|c| {
                                c == ' ' || c == '\t' || c == '\n' || c == '\r'
                            });
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "rstrip" => {
                            let t = s.trim_end_matches(|c| {
                                c == ' ' || c == '\t' || c == '\n' || c == '\r'
                            });
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "capitalize" => {
                            let mut out = String::with_capacity(s.len());
                            for (i, c) in s.chars().enumerate() {
                                if i == 0 {
                                    out.push(c.to_ascii_uppercase());
                                } else {
                                    out.push(c.to_ascii_lowercase());
                                }
                            }
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "swapcase" => {
                            let out: String = s
                                .chars()
                                .map(|c| {
                                    if c.is_ascii_uppercase() {
                                        c.to_ascii_lowercase()
                                    } else if c.is_ascii_lowercase() {
                                        c.to_ascii_uppercase()
                                    } else {
                                        c
                                    }
                                })
                                .collect();
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "count" => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("count arg must be a string".into()),
                            };
                            let n = if sub.is_empty() {
                                0
                            } else {
                                s.matches(&*sub).count() as i64
                            };
                            return Ok(Value::Int(n));
                        }
                        "rfind" => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("rfind arg must be a string".into()),
                            };
                            let idx = if sub.is_empty() {
                                s.len() as i64
                            } else {
                                s.rfind(&*sub).map(|i| i as i64).unwrap_or(-1)
                            };
                            return Ok(Value::Int(idx));
                        }
                        "ljust" | "rjust" | "center" | "zfill" => {
                            let w = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("pad width must be an int".into()),
                            };
                            let fill = if name == "zfill" { '0' } else { ' ' };
                            let len = s.len() as i64;
                            if w <= len {
                                return Ok(Value::Str(Rc::new(s.to_string())));
                            }
                            let pad = (w - len) as usize;
                            let (left, right) = match name.as_str() {
                                "ljust" => (0, pad),
                                "center" => (pad / 2, pad - pad / 2),
                                _ => (pad, 0), // rjust, zfill
                            };
                            let mut out = String::with_capacity(w as usize);
                            for _ in 0..left {
                                out.push(fill);
                            }
                            out.push_str(s);
                            for _ in 0..right {
                                out.push(fill);
                            }
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "join" => {
                            if let Value::List(items) = self.eval(&args[0], env)? {
                                return Ok(Value::Str(Rc::new(join_values(&items.borrow(), s))));
                            }
                            return Err("join arg must be a list".into());
                        }
                        "repeat" => {
                            let n = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("repeat arg must be an int".into()),
                            };
                            let count = n.max(0) as usize;
                            let mut out = String::with_capacity(s.len() * count);
                            for _ in 0..count {
                                out.push_str(s);
                            }
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "title" => {
                            let bytes = s.as_bytes();
                            // Bytes, not chars: only ASCII letters change, so
                            // the UTF-8 of other characters passes through.
                            let mut out: Vec<u8> = Vec::with_capacity(s.len());
                            let mut at_wstart = true;
                            for &b in bytes {
                                let is_ws = b == b' ' || b == b'\t' || b == b'\n' || b == b'\r';
                                let c = if at_wstart {
                                    if b.is_ascii_lowercase() {
                                        b - 32
                                    } else {
                                        b
                                    }
                                } else if b.is_ascii_uppercase() {
                                    b + 32
                                } else {
                                    b
                                };
                                out.push(c);
                                at_wstart = is_ws;
                            }
                            let out = String::from_utf8(out).expect("ASCII case change keeps UTF-8 valid");
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        _ => {}
                    }
                }

                if let Value::Struct { name: sname, .. } = &recv {
                    if let Some(m) = self.method(sname, name) {
                        let mut argvals = vec![recv.clone()];
                        for a in args {
                            argvals.push(self.eval(a, env)?);
                        }
                        // Method defaults are padded after dispatch because the
                        // defaults pass cannot know the receiver type. Defaults
                        // are evaluated at the call site, matching free calls.
                        for p in m.params.iter().skip(argvals.len()) {
                            match &p.default {
                                Some(d) => argvals.push(self.eval(d, env)?),
                                None => break,
                            }
                        }
                        return self.invoke(&m, argvals);
                    }
                }
                Err(self.no_method_error(&recv, name))
            }
            Expr::Call { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    other => {
                        let callee_val = self.eval(other, env)?;
                        let mut argvals = Vec::new();
                        for a in args {
                            argvals.push(self.eval(a, env)?);
                        }
                        if let Value::Func(def, captured) = callee_val {
                            return self.invoke_cap(&def, argvals, &captured);
                        }
                        if let Some(res) = self.call_dunder(callee_val, "__call__", argvals) {
                            return res;
                        }
                        return Err("attempted to call a non-function value".into());
                    }
                };
                let mut argvals = Vec::new();
                for a in args {
                    argvals.push(self.eval(a, env)?);
                }

                match name.as_str() {
                    "print" => {
                        let mut parts = Vec::with_capacity(argvals.len());
                        for v in &argvals {
                            parts.push(self.format_val(v, true, 0)?);
                        }
                        println!("{}", parts.join(" "));
                        return Ok(Value::Nil);
                    }
                    "len" => {
                        if let Some(Value::List(items)) = argvals.first() {
                            return Ok(Value::Int(items.borrow().len() as i64));
                        }
                        if let Some(Value::Map(entries)) = argvals.first() {
                            return Ok(Value::Int(entries.borrow().len() as i64));
                        }
                        if let Some(Value::Str(s)) = argvals.first() {
                            return Ok(Value::Int(s.len() as i64));
                        }
                        if let Some(s @ Value::Struct { .. }) = argvals.first() {
                            if let Some(res) = self.call_dunder(s.clone(), "__len__", Vec::new()) {
                                return match res? {
                                    Value::Int(n) => Ok(Value::Int(n)),
                                    _ => Err("__len__ must return int".into()),
                                };
                            }
                        }
                    }
                    "str" => {
                        let v = argvals.first().cloned().unwrap_or(Value::Nil);
                        let s = self.format_val(&v, true, 0)?;
                        return Ok(Value::Str(Rc::new(s)));
                    }
                    "int" => match argvals.first() {
                        // Saturate into full signed 64-bit i64 so all engines agree.
                        Some(Value::Float(x)) => {
                            let r = if x.is_nan() {
                                0
                            } else if *x >= 9223372036854775808.0 {
                                i64::MAX
                            } else if *x <= -9223372036854775808.0 {
                                i64::MIN
                            } else {
                                *x as i64
                            };
                            return Ok(Value::Int(r));
                        }
                        Some(Value::Int(n)) => return Ok(Value::Int(*n)),
                        Some(Value::Str(s)) => {
                            return Ok(Value::Int(
                                s.trim().parse().map_err(|_| "int() parse error")?,
                            ))
                        }
                        _ => {}
                    },
                    "float" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Float(*n as f64)),
                        Some(Value::Float(x)) => return Ok(Value::Float(*x)),
                        Some(Value::Str(s)) => {
                            return Ok(Value::Float(
                                s.trim().parse().map_err(|_| "float() parse error")?,
                            ))
                        }
                        _ => {}
                    },

                    "ord" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let b = s.bytes().next().unwrap_or(0);
                            return Ok(Value::Int(b as i64));
                        }
                    }

                    "chr" => {
                        if let Some(Value::Int(n)) = argvals.first() {
                            let c = (*n as u8) as char;
                            return Ok(Value::Str(Rc::new(c.to_string())));
                        }
                    }

                    "is_digit" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let d = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_digit())
                                .unwrap_or(false);
                            return Ok(Value::Bool(d));
                        }
                    }

                    "is_alpha" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let a = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_alphabetic())
                                .unwrap_or(false);
                            return Ok(Value::Bool(a));
                        }
                    }

                    "is_space" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let w = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_whitespace())
                                .unwrap_or(false);
                            return Ok(Value::Bool(w));
                        }
                    }

                    "input" => {
                        use std::io::Write;
                        if let Some(p) = argvals.first() {
                            print!("{}", p);
                            let _ = std::io::stdout().flush();
                        }
                        let mut line = String::new();
                        let n = std::io::stdin().read_line(&mut line).unwrap_or(0);
                        if n == 0 {
                            return Ok(Value::Nil);
                        }
                        let trimmed = line.trim_end_matches(['\n', '\r']).to_string();
                        return Ok(Value::Str(Rc::new(trimmed)));
                    }
                    "abs" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Int(n.wrapping_abs())),
                        Some(Value::Float(x)) => return Ok(Value::Float(x.abs())),
                        _ => {}
                    },
                    "likely" | "unlikely" => {
                        let v = argvals.first().ok_or_else(|| format!("{name}() expects 1 argument"))?;
                        return Ok(Value::Bool(self.value_truthy(v)?));
                    }
                    "round" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Int(*n)),
                        Some(Value::Float(x)) => {
                            let r = if x.is_nan() {
                                0
                            } else if *x >= 9223372036854775808.0 {
                                i64::MAX
                            } else if *x <= -9223372036854775808.0 {
                                i64::MIN
                            } else {
                                x.round() as i64
                            };
                            return Ok(Value::Int(r));
                        }
                        _ => {}
                    },
                    "type" => {
                        let t = match argvals.first() {
                            Some(Value::Int(_)) => "i64",
                            Some(Value::Float(_)) => "f64",
                            Some(Value::Bool(_)) => "bool",
                            Some(Value::Str(_)) => "str",
                            Some(Value::List(_)) => "list",
                            Some(Value::Map(_)) => "map",
                            Some(Value::Func(..)) => "fn",
                            Some(Value::Struct { .. }) => "struct",
                            Some(Value::CBuf(_)) => "cbuf",
                            Some(Value::Nil) | None => "nil",
                        };
                        return Ok(Value::Str(Rc::new(t.to_string())));
                    }
                    "assert" => {
                        let ok = match argvals.first() {
                            Some(v) => self.value_truthy(v)?,
                            None => false,
                        };
                        if !ok {
                            return Err("assertion failed".into());
                        }
                        return Ok(Value::Nil);
                    }

                    "drop" => {
                        return Ok(Value::Nil);
                    }
                    "sum" | "min" | "max" => {
                        if let Some(Value::List(items)) = argvals.first() {
                            let items = items.borrow();
                            if name == "sum" {
                                let all_int = items.iter().all(|v| matches!(v, Value::Int(_)));
                                if all_int {
                                    let s = items.iter().fold(0i64, |sum, v| {
                                        let n = if let Value::Int(n) = v { *n } else { 0 };
                                        sum.wrapping_add(n)
                                    });
                                    return Ok(Value::Int(s));
                                }
                                let s: f64 = items.iter().map(num_of).sum();
                                return Ok(Value::Float(s));
                            }
                            if items.is_empty() {
                                return Err(format!("{}() of empty list", name));
                            }
                            let mut best = items[0].clone();
                            for v in items.iter().skip(1) {
                                let take = if name == "min" {
                                    num_of(v) < num_of(&best)
                                } else {
                                    num_of(v) > num_of(&best)
                                };
                                if take {
                                    best = v.clone();
                                }
                            }
                            return Ok(best);
                        }
                    }
                    "range" => {
                        return Self::eval_range_list(&argvals);
                    }
                    "enumerate" => {
                        if argvals.len() != 1 {
                            return Err("enumerate() expects 1 argument".into());
                        }
                        let Value::List(items) = &argvals[0] else {
                            return Err("enumerate() requires a list".into());
                        };
                        return Ok(Self::list_enumerate(&items.borrow()));
                    }
                    "zip" => {
                        if argvals.len() != 2 {
                            return Err("zip() expects 2 arguments".into());
                        }
                        let (Value::List(a), Value::List(b)) = (&argvals[0], &argvals[1]) else {
                            return Err("zip() arguments must be lists".into());
                        };
                        return Ok(Self::list_zip(&a.borrow(), &b.borrow()));
                    }
                    _ => {}
                }

                if let Some(sd) = self.structs.get(&name).cloned() {
                    if argvals.len() > sd.fields.len() {
                        return Err(format!(
                            "too many arguments for struct '{}': it has {} field(s) but {} were given",
                            source_name(&name),
                            sd.fields.len(),
                            argvals.len()
                        ));
                    }
                    let names = self.field_names(&sd);
                    let mut fields_vec: Vec<(Rc<str>, Value)> = Vec::with_capacity(names.len());
                    for (i, f) in names.iter().enumerate() {
                        fields_vec.push((f.clone(), argvals.get(i).cloned().unwrap_or(Value::Nil)));
                    }
                    return Ok(Value::new_struct(
                        self.rc_name(&name),
                        fields_vec,
                        crate::cycles::struct_may_hold_containers(&sd),
                    ));
                }

                if self.externs.contains_key(&name) {
                    if let Some((_, _, ef)) = self.externs.get(&name) {
                        if ef.is_variadic {
                            if argvals.len() < ef.params.len() {
                                return Err(format!(
                                    "{}: arity mismatch: expected at least {}, got {}",
                                    name,
                                    ef.params.len(),
                                    argvals.len()
                                ));
                            }
                        } else if argvals.len() != ef.params.len() {
                            return Err(format!(
                                "{}: arity mismatch: expected {}, got {}",
                                name,
                                ef.params.len(),
                                argvals.len()
                            ));
                        }
                    }
                    return self.call_extern(&name, &argvals);
                }

                if let Some(val) = env.get(&name).cloned() {
                    if let Value::Func(def, captured) = val {
                        return self.invoke_cap(&def, argvals, &captured);
                    }
                    if let Some(res) = self.call_dunder(val, "__call__", argvals.clone()) {
                        return res;
                    }
                }

                if let Some(f) = self.funcs.get(&name).cloned() {
                    return self.invoke(&f, argvals);
                }

                let global_val = { self.globals.borrow().get(&name).cloned() };
                if let Some(val) = global_val {
                    if let Value::Func(def, captured) = val {
                        return self.invoke_cap(&def, argvals, &captured);
                    }
                    if let Some(res) = self.call_dunder(val, "__call__", argvals.clone()) {
                        return res;
                    }
                }
                Err(format!("undefined function: {}", crate::imports::source_name(&name)))
            }
            Expr::NamedCall { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    _ => return Err("named call requires a type name".into()),
                };
                let sd = self
                    .structs
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("no struct named '{}'", name))?;
                let mut provided: Vec<(String, Value)> = Vec::new();
                for (fname, fexpr) in args {
                    if !sd.fields.iter().any(|field| field.name == *fname) {
                        return Err(format!("no field '{}' on struct '{}'", fname, source_name(&name)));
                    }
                    if provided.iter().any(|(k, _)| k == fname) {
                        return Err(format!("duplicate field '{}' on struct '{}'", fname, source_name(&name)));
                    }
                    let v = self.eval(fexpr, env)?;
                    provided.push((fname.clone(), v));
                }

                let names = self.field_names(&sd);
                let mut fields_vec: Vec<(Rc<str>, Value)> = Vec::with_capacity(names.len());
                for f in names.iter() {
                    let v = provided
                        .iter()
                        .find(|(k, _)| k.as_str() == &**f)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(Value::Nil);
                    fields_vec.push((f.clone(), v));
                }
                Ok(Value::new_struct(
                    self.rc_name(&name),
                    fields_vec,
                    crate::cycles::struct_may_hold_containers(&sd),
                ))
            }
            Expr::TypeApp { .. } => {
                Err("internal: unmonomorphized type application reached interpreter".into())
            }
        }
    }
}
