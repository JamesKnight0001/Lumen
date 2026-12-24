//! Method calls and the operators structs define.

use super::*;
use crate::interp::map_methods;

impl Vm {
    pub(super) fn dispatch_module_fn(
        &mut self,
        mod_name: &str,
        fn_name: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if mod_name == "heap" {
            if let Some(result) = crate::builtins::heap_call(fn_name, &args, self) {
                return result;
            }
        }
        if mod_name == "set" {
            if let Some(result) = self.set_call(fn_name, &args) {
                return result;
            }
        }
        if mod_name == "parallel" && fn_name == "for_range" {
            if args.len() != 4 {
                return Err(format!(
                    "parallel.for_range: arity mismatch: expected 4, got {}",
                    args.len()
                ));
            }
            let lo = match args[0] {
                Value::Int(n) => n,
                _ => return Err("parallel.for_range: lo must be int".into()),
            };
            let hi = match args[1] {
                Value::Int(n) => n,
                _ => return Err("parallel.for_range: hi must be int".into()),
            };
            if hi > lo {
                match &args[2] {
                    Value::Func(def, cap) => {
                        let expected = def.params.len().saturating_sub(cap.len());
                        let call_args = if expected == 3 {
                            vec![Value::Int(lo), Value::Int(hi), args[3].clone()]
                        } else {
                            vec![Value::Int(lo), Value::Int(hi)]
                        };
                        self.call_func_value(def, cap, call_args)?;
                    }
                    other => {
                        return Err(format!(
                            "parallel.for_range: callback must be a function, got {}",
                            other
                        ))
                    }
                }
            }
            return Ok(Value::Nil);
        }

        let spec = crate::builtins::lookup(mod_name, fn_name)
            .ok_or_else(|| crate::builtins::unknown_module_fn(mod_name, fn_name))?;
        if !crate::builtins::accepts_arity(mod_name, fn_name, spec.arity, args.len()) {
            return Err(format!(
                "{}.{}: expected {} args, got {}",
                mod_name,
                fn_name,
                spec.arity,
                args.len()
            ));
        }
        (spec.eval)(&args)
    }

    /// The function id of method `method` (a name id) on struct type `name`.
    #[inline(never)]
    pub(super) fn find_method(&mut self, name: &Rc<str>, method: u32) -> Option<u32> {
        let key = (Rc::as_ptr(name) as *const u8 as usize, method);
        let fid = match self.method_cache.get(&key) {
            Some((_, f)) => *f,
            None => {
                let f = self.prog.method_id(name, &self.prog.names[method as usize]);
                self.method_cache.insert(key, (name.clone(), f));
                f
            }
        };
        if self.method_hints.len() <= method as usize {
            self.method_hints.resize(method as usize + 1, None);
        }
        self.method_hints[method as usize] = Some((name.clone(), fid));
        fid
    }

    pub(super) fn try_dunder(
        &mut self,
        recv: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Option<Result<Value, String>> {
        let sname = match &recv {
            Value::Struct { name, .. } => name.clone(),
            _ => return None,
        };
        let fid = self.prog.method_id(&sname, method)?;
        let mut full_args = Vec::with_capacity(1 + args.len());
        full_args.push(recv);
        full_args.extend(args);
        Some(self.call_fn_id(fid as usize, full_args))
    }

    pub(super) fn try_binary_dunder(
        &mut self,
        op: BinOp,
        l: &Value,
        r: &Value,
    ) -> Option<Result<Value, String>> {
        match op {
            BinOp::Add | BinOp::AddAssign => self.try_dunder(l.clone(), "__add__", vec![r.clone()]),
            BinOp::Sub => self.try_dunder(l.clone(), "__sub__", vec![r.clone()]),
            BinOp::Mul => self.try_dunder(l.clone(), "__mul__", vec![r.clone()]),
            BinOp::Div => self.try_dunder(l.clone(), "__div__", vec![r.clone()]),
            BinOp::FloorDiv => self.try_dunder(l.clone(), "__floordiv__", vec![r.clone()]),
            BinOp::Mod => self.try_dunder(l.clone(), "__mod__", vec![r.clone()]),
            BinOp::Pow => self.try_dunder(l.clone(), "__pow__", vec![r.clone()]),
            BinOp::MatMul => self.try_dunder(l.clone(), "__matmul__", vec![r.clone()]),
            BinOp::BitAnd => self.try_dunder(l.clone(), "__bitand__", vec![r.clone()]),
            BinOp::BitOr => self.try_dunder(l.clone(), "__bitor__", vec![r.clone()]),
            BinOp::BitXor => self.try_dunder(l.clone(), "__bitxor__", vec![r.clone()]),
            BinOp::Shl => self.try_dunder(l.clone(), "__shl__", vec![r.clone()]),
            BinOp::Shr => self.try_dunder(l.clone(), "__shr__", vec![r.clone()]),
            BinOp::Eq => self.try_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Ne => {
                if let Some(res) = self.try_dunder(l.clone(), "__ne__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Lt => self.try_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Gt => {
                if let Some(res) = self.try_dunder(l.clone(), "__gt__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Le => {
                if let Some(res) = self.try_dunder(l.clone(), "__le__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Ge => {
                if let Some(res) = self.try_dunder(l.clone(), "__ge__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::In => self
                .try_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(self.value_truthy(&rv)?))
                }),
            BinOp::NotIn => self
                .try_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(!self.value_truthy(&rv)?))
                }),
            _ => None,
        }
    }

    pub(super) fn dispatch_receiver_method(
        &mut self,
        recv: Value,
        mname: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if let Value::List(ref items) = recv {
            let call_cb = |vm: &mut Self, cb: &Value, cb_args: Vec<Value>| -> Result<Value, String> {
                match cb {
                    Value::Func(d, c) => vm.call_func_value(d, c, cb_args),
                    Value::Struct { .. } => vm
                        .try_dunder(cb.clone(), "__call__", cb_args)
                        .ok_or_else(|| format!("list.{}: callback must be fn, got {}", mname, cb))?,
                    other => Err(format!("list.{}: callback must be fn, got {}", mname, other)),
                }
            };
            if matches!(
                mname,
                "map" | "filter" | "flat_map" | "any" | "all" | "sort_by" | "group_by"
            ) {
                if args.len() != 1 {
                    return Err(format!(
                        "list.{}: expected 1 arg, got {}",
                        mname,
                        args.len()
                    ));
                }
                let cb = args[0].clone();
                let snapshot = items.borrow().clone();
                match mname {
                    "map" | "filter" => {
                        let mut out = Vec::with_capacity(snapshot.len());
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item.clone()])?;
                            if mname == "map" {
                                out.push(res);
                            } else if self.value_truthy(&res)? {
                                out.push(item);
                            }
                        }
                        return Ok(Value::new_list(out));
                    }
                    "flat_map" => {
                        let mut out = Vec::new();
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            match res {
                                Value::List(sub) => out.extend(sub.borrow().iter().cloned()),
                                other => out.push(other),
                            }
                        }
                        return Ok(Value::new_list(out));
                    }
                    "any" => {
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            if self.value_truthy(&res)? {
                                return Ok(Value::Bool(true));
                            }
                        }
                        return Ok(Value::Bool(false));
                    }
                    "all" => {
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            if !self.value_truthy(&res)? {
                                return Ok(Value::Bool(false));
                            }
                        }
                        return Ok(Value::Bool(true));
                    }
                    "sort_by" => {
                        let mut keyed = Vec::with_capacity(snapshot.len());
                        for item in snapshot {
                            let k = call_cb(self, &cb, vec![item.clone()])?;
                            keyed.push((k, item));
                        }
                        let sorted = order::sort_by_key(keyed, self)?;
                        *items.borrow_mut() = sorted;
                        return Ok(Value::Nil);
                    }
                    "group_by" => {
                        let groups = crate::interp::lumen_map(Vec::new());
                        for item in snapshot {
                            let k = call_cb(self, &cb, vec![item.clone()])?;
                            self.group_add(&groups, k, item)?;
                        }
                        return Ok(Value::Map(groups));
                    }
                    _ => unreachable!(),
                }
            }
            if mname == "reduce" {
                if args.len() != 2 {
                    return Err(format!("list.reduce: expected 2 args, got {}", args.len()));
                }
                let mut acc = args[0].clone();
                let cb = args[1].clone();
                let snapshot = items.borrow().clone();
                for item in snapshot {
                    acc = call_cb(self, &cb, vec![acc, item])?;
                }
                return Ok(acc);
            }
        }

        if let Value::Map(ref entries) = recv {
            if let Some(v) = map_methods::call(self, entries, mname, &args)? {
                return Ok(v);
            }
            if matches!(mname, "has" | "contains" | "get" | "remove") {
                if let Some(key) = args.first() {
                    match mname {
                        "has" | "contains" => {
                            return Ok(Value::Bool(self.map_has(entries, key)?));
                        }
                        "get" => {
                            let hit = self.map_get(entries, key)?;
                            return Ok(hit.unwrap_or_else(|| {
                                args.get(1).cloned().unwrap_or(Value::Nil)
                            }));
                        }
                        "remove" => {
                            let removed = self.map_remove(entries, key)?;
                            return Ok(removed.unwrap_or(Value::Nil));
                        }
                        _ => {}
                    }
                }
            }
        }

        if let (Value::List(items), [target]) = (&recv, args.as_slice()) {
            if let Some(v) = content_eq::list_method(self, items, mname, target)? {
                return Ok(v);
            }
        }
        if let (Value::List(items), "sort", []) = (&recv, mname, args.as_slice()) {
            order::sort(items, self)?;
            return Ok(Value::Nil);
        }
        if let Some(v) = Interp::vm_collection_method(&recv, mname, &args)? {
            return Ok(v);
        }

        if let Value::Struct { ref name, .. } = recv {
            if let Some(fid) = self.prog.method_id(name, mname) {
                let mdef = self.prog.fn_defs[fid as usize].clone();
                let mut full_args = Vec::with_capacity(1 + args.len());
                full_args.push(recv);
                full_args.extend(args);
                if full_args.len() < mdef.params.len() {
                    for p in &mdef.params[full_args.len()..] {
                        if let Some(d) = &p.default {
                            let mut tmp_env = HashMap::new();
                            full_args.push(self.helper_interp.eval(d, &mut tmp_env)?);
                        } else {
                            break;
                        }
                    }
                }
                return self.call_fn_id(fid as usize, full_args);
            }
            let mut msg = format!("no method '{}' on struct '{}'", mname, crate::imports::source_name(name));
            let known = self.prog.methods.get(&**name);
            if let Some(hint) = known.and_then(|m| {
                crate::interp::closest_name(mname, m.keys().map(|k| k.as_str()))
            }) {
                msg.push_str(&format!("; did you mean '{}'?", hint));
            }
            return Err(msg);
        }

        let _ = (values_eq, num_of, LumenMap::default);
        let kind = match &recv {
            Value::List(_) => "list",
            Value::Map(_) => "map",
            Value::Str(_) => "str",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Nil => "nil",
            Value::Func(..) => "function",
            Value::CBuf(_) => "byte buffer",
            Value::Struct { .. } => "struct",
        };
        match crate::interp::builtin_method_hint(&recv, mname) {
            Some(h) => Err(format!("no method '{}' on {}; did you mean '{}'?", mname, kind, h)),
            None => Err(format!("no method '{}' on {}", mname, kind)),
        }
    }
}

impl order::LessThan for Vm {
    fn same(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        content_eq::equal(self, a, b)
    }

    fn less(&mut self, a: &Value, b: &Value) -> Option<Result<bool, String>> {
        let result = self.try_dunder(a.clone(), "__lt__", vec![b.clone()])?;
        Some(result.and_then(|v| self.value_truthy(&v)))
    }
}
