//! Calling functions, closures and `extern` functions.

use super::*;

/// A `@nogc` function refuses a value that has no number for a number.
fn check_nogc_arguments(f: &FnDef, args: &[Value]) -> Result<(), String> {
    if f.has_attr("nogc") {
        for (i, (p, a)) in f.params.iter().zip(args).enumerate() {
            if let Some(what) = crate::casts::parameter_refusal(&f.name, i, p) {
                crate::casts::check_parameter(a, &p.ty, &what)?;
            }
        }
    }
    Ok(())
}

impl Interp {
    pub(super) fn invoke(&mut self, f: &FnDef, args: Vec<Value>) -> Result<Value, String> {
        if args.len() != f.params.len() {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                crate::imports::source_name(&f.name),
                f.params.len(),
                args.len()
            ));
        }
        check_nogc_arguments(f, &args)?;
        // Bound non-tail recursion so runaway recursion surfaces as a normal
        // catchable error instead of aborting the process with a stack
        // overflow (ROB-2). Self tail-calls trampoline below and do NOT grow
        // this counter, so legitimate deep tail recursion is unaffected.
        if self.call_depth >= INTERP_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion too deep (limit {})",
                INTERP_CALL_DEPTH_LIMIT
            ));
        }
        self.call_depth += 1;
        self.call_stack.push(f.name.clone());
        let line = self.current_line;
        let r = self.invoke_inner(f, args);
        if r.is_ok() {
            self.current_line = line;
        } else if self.error_trace.is_empty() {
            self.error_trace = self.call_stack.iter().rev().cloned().collect();
        }
        self.call_stack.pop();
        self.call_depth -= 1;
        r
    }

    pub(super) fn invoke_inner(&mut self, f: &FnDef, args: Vec<Value>) -> Result<Value, String> {
        let mut local: HashMap<String, Value> = HashMap::new();
        for (p, a) in f.params.iter().zip(args) {
            local.insert(p.name.clone(), a);
        }
        let mut frame_types = HashMap::new();
        for p in &f.params {
            if !matches!(p.ty, crate::ast::Type::Unknown) {
                frame_types.insert(p.name.clone(), p.ty.clone());
            }
        }
        let saved_types = std::mem::replace(&mut self.cur_types, frame_types);

        // Arm self tail-calls for plain functions only. Methods are excluded
        // (take() clears tail_fn) because dispatch there is not a simple self-jump.
        let saved = if f.is_method {
            self.tail_fn.take()
        } else {
            self.tail_fn.replace((f.name.clone(), f.params.len()))
        };
        // Trampoline: a TailCall rebinds params in place and loops instead of
        // recursing, so self-recursion uses O(1) Rust stack. This is the behavior
        // the native backend's tail-call lowering must match exactly.
        let result = loop {
            match self.exec_block(&f.body, &mut local) {
                Ok(Flow::TailCall(vals)) => {
                    local.clear();
                    for (p, a) in f.params.iter().zip(vals) {
                        local.insert(p.name.clone(), a);
                    }
                    self.cur_types.clear();
                    for p in &f.params {
                        if !matches!(p.ty, crate::ast::Type::Unknown) {
                            self.cur_types.insert(p.name.clone(), p.ty.clone());
                        }
                    }
                }
                Ok(Flow::Return(v)) => break Ok(v),
                Ok(_) => break Ok(Value::Nil),
                Err(e) => break Err(e),
            }
        };
        self.tail_fn = saved;
        self.cur_types = saved_types;
        result
    }

    pub(super) fn invoke_cap(
        &mut self,
        f: &FnDef,
        args: Vec<Value>,
        captured: &Rc<Vec<Value>>,
    ) -> Result<Value, String> {
        let full_arity = captured.len() + args.len();
        if full_arity != f.params.len() {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                crate::imports::source_name(&f.name),
                f.params.len(),
                full_arity
            ));
        }
        check_nogc_arguments(f, &args)?;
        // Same recursion bound as invoke (ROB-2); closures never trampoline.
        if self.call_depth >= INTERP_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion too deep (limit {})",
                INTERP_CALL_DEPTH_LIMIT
            ));
        }
        self.call_depth += 1;
        self.call_stack.push(f.name.clone());
        let line = self.current_line;
        let r = self.invoke_cap_inner(f, args, captured);
        if r.is_ok() {
            self.current_line = line;
        } else if self.error_trace.is_empty() {
            self.error_trace = self.call_stack.iter().rev().cloned().collect();
        }
        self.call_stack.pop();
        self.call_depth -= 1;
        r
    }

    pub(super) fn invoke_cap_inner(
        &mut self,
        f: &FnDef,
        args: Vec<Value>,
        captured: &Rc<Vec<Value>>,
    ) -> Result<Value, String> {
        let mut local: HashMap<String, Value> = HashMap::new();
        // Captured values come first, then the call args, matching the order they
        // were collected in the Closure case above and how native lays out the frame.
        let full = captured.iter().cloned().chain(args);
        for (p, a) in f.params.iter().zip(full) {
            local.insert(p.name.clone(), a);
        }
        let mut frame_types = HashMap::new();
        for p in &f.params {
            if !matches!(p.ty, crate::ast::Type::Unknown) {
                frame_types.insert(p.name.clone(), p.ty.clone());
            }
        }
        let saved_types = std::mem::replace(&mut self.cur_types, frame_types);

        // No trampoline here: closures do not self tail-call, so clear tail_fn
        // for the duration so an inner `return f(...)` is not misread as one.
        let saved = self.tail_fn.take();
        let r = self.exec_block(&f.body, &mut local);
        self.tail_fn = saved;
        self.cur_types = saved_types;
        match r? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::Nil),
        }
    }

    /// Call a first-class function value (named fn, lifted lambda, or closure,
    /// or a struct implementing `__call__`).
    pub(super) fn call_value(&mut self, f: Value, args: Vec<Value>) -> Result<Value, String> {
        match f {
            Value::Func(def, captured) => {
                if captured.is_empty() {
                    self.invoke(&def, args)
                } else {
                    self.invoke_cap(&def, args, &captured)
                }
            }
            s @ Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(s, "__call__", args) {
                    res
                } else {
                    Err("expected a function value".into())
                }
            }
            _ => Err("expected a function value".into()),
        }
    }

    pub(super) fn call_function(&mut self, name: &str, args: Vec<Value>) -> Result<Value, String> {
        let f = self
            .funcs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no function {}", name))?;
        self.invoke(&f, args)
    }

    #[cfg(any(windows, unix))]
    pub(super) fn call_extern(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let (library, abi, function) = self.externs.get(name).cloned().unwrap();
        // Native code can call back while this interpreter is suspended. The
        // callback runner uses a forked engine, never a mutable alias of self.
        let cabi = self.cabi.clone();
        let callback_context = self.callback_fork();
        let _cb_guard = crate::ffi::enter_interp_cb_scope(
            &callback_context as *const Self as *mut (),
            Self::interp_cb_dispatch,
        );
        crate::ffi::call_dll_with_abi_and_cabi(
            &cabi,
            &abi,
            &(library, function),
            args,
        )
    }

    #[cfg(not(any(windows, unix)))]
    pub(super) fn call_extern(&mut self, _name: &str, _args: &[Value]) -> Result<Value, String> {
        Err("FFI is not supported on this platform".into())
    }

    #[cfg(any(windows, unix))]
    pub(super) fn interp_cb_dispatch(
        ctx: *mut (),
        fn_val: &Value,
        args: &[Value],
    ) -> Result<Value, String> {
        // SAFETY: each native boundary stores a pointer to a separate immutable
        // fork that outlives its scope guard. A fresh mutable execution state
        // is created for every callback, including nested callbacks.
        let template = unsafe { &*(ctx as *const Interp) };
        let mut callback_interp = template.callback_fork();
        callback_interp.eval_cb_value(fn_val, args)
    }

    #[cfg(any(windows, unix))]
    pub(super) fn eval_cb_value(&mut self, fn_val: &Value, args: &[Value]) -> Result<Value, String> {
        self.call_value(fn_val.clone(), args.to_vec())
    }
}
