//! Lumen functions that C calls back.

use super::*;

pub type InterpRunnerFn = fn(*mut (), &Value, &[Value]) -> Result<Value, String>;

pub(super) const fn empty_cb_slots() -> [Option<Value>; 32] {
    [const { None }; 32]
}

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static INTERP_HOOK: std::cell::Cell<Option<(*mut (), InterpRunnerFn)>> =
        const { std::cell::Cell::new(None) };
    #[allow(clippy::missing_const_for_thread_local)]
    pub(super) static INTERP_CB_FNS: std::cell::RefCell<[Option<Value>; 32]> =
        std::cell::RefCell::new(empty_cb_slots());
    #[allow(clippy::missing_const_for_thread_local)]
    pub(super) static INTERP_CB_F64_FNS: std::cell::RefCell<[Option<Value>; 32]> =
        std::cell::RefCell::new(empty_cb_slots());
    /// The first error raised inside a callback since the last
    /// `cffi.callback_error()`, matching the native runtime's
    /// `lumen_cffi_callback_error`.
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    pub(super) static INTERP_CB_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn note_callback_error(e: String) {
    INTERP_CB_ERROR.with(|c| {
        // Callback failure reporting is itself inside an extern boundary. A
        // failed RefCell borrow must never start a second panic there.
        if let Ok(mut slot) = c.try_borrow_mut() {
            if slot.is_none() {
                *slot = Some(e);
            }
        }
    });
}

/// Return and clear the first pending callback error.
pub fn take_callback_error() -> Option<String> {
    crate::ffi_callbacks::take_error().or_else(|| INTERP_CB_ERROR.with(|c| c.borrow_mut().take()))
}

pub struct InterpCbGuard {
    pub(super) prev: Option<(*mut (), InterpRunnerFn)>,
    pub(super) _bridge: crate::ffi_callbacks::HookGuard,
}

impl Drop for InterpCbGuard {
    fn drop(&mut self) {
        INTERP_HOOK.with(|h| h.set(self.prev));
    }
}

pub fn enter_interp_cb_scope(ctx: *mut (), runner: InterpRunnerFn) -> InterpCbGuard {
    let prev = INTERP_HOOK.with(|h| {
        let p = h.get();
        h.set(Some((ctx, runner)));
        p
    });
    let bridge = crate::ffi_callbacks::enter_scope(ctx, runner);
    InterpCbGuard {
        prev,
        _bridge: bridge,
    }
}

#[cfg(test)]
pub(super) fn dispatch_interp_i64_cb(idx: usize, args_i: &[i64; 8]) -> i64 {
    let fn_val = INTERP_CB_FNS.with(|c| c.borrow()[idx].clone());
    let Some(fv) = fn_val else {
        return 0;
    };
    let hook = INTERP_HOOK.with(|h| h.get());
    let Some((ctx, runner)) = hook else {
        return 0;
    };
    let arity = match &fv {
        Value::Func(def, _) => def.params.len().min(8),
        _ => return 0,
    };
    let vals: Vec<Value> = args_i[..arity].iter().map(|&n| Value::Int(n)).collect();
    match runner(ctx, &fv, &vals) {
        Ok(Value::Int(n)) => n,
        Ok(Value::Bool(b)) => i64::from(b),
        Ok(Value::Float(x)) => x as i64,
        Ok(_) => 0,
        Err(e) => {
            note_callback_error(e);
            0
        }
    }
}

pub(super) fn dispatch_interp_f64_cb(idx: usize, args_f: &[f64; 8]) -> f64 {
    let fn_val = INTERP_CB_F64_FNS.with(|c| c.borrow()[idx].clone());
    let Some(fv) = fn_val else {
        return 0.0;
    };
    let hook = INTERP_HOOK.with(|h| h.get());
    let Some((ctx, runner)) = hook else {
        return 0.0;
    };
    let arity = match &fv {
        Value::Func(def, _) => def.params.len().min(8),
        _ => return 0.0,
    };
    let vals: Vec<Value> = args_f[..arity].iter().map(|&d| Value::Float(d)).collect();
    match runner(ctx, &fv, &vals) {
        Ok(Value::Float(x)) => x,
        Ok(Value::Int(n)) => n as f64,
        Ok(Value::Bool(true)) => 1.0,
        Ok(_) => 0.0,
        Err(e) => {
            note_callback_error(e);
            0.0
        }
    }
}

pub(super) fn callback_panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string Rust panic payload".to_string()
    }
}

pub(super) fn contain_callback_panic<T: Copy>(fallback: T, call: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(value) => value,
        Err(payload) => {
            note_callback_error(format!(
                "panic in interpreter callback: {}",
                callback_panic_message(payload.as_ref())
            ));
            fallback
        }
    }
}

#[cfg(test)]
pub(super) extern "C" fn interp_i64_thunk<const IDX: usize>(
    a0: i64,
    a1: i64,
    a2: i64,
    a3: i64,
    a4: i64,
    a5: i64,
    a6: i64,
    a7: i64,
) -> i64 {
    contain_callback_panic(0, || {
        dispatch_interp_i64_cb(IDX, &[a0, a1, a2, a3, a4, a5, a6, a7])
    })
}

pub(super) extern "C" fn interp_f64_thunk<const IDX: usize>(
    a0: f64,
    a1: f64,
    a2: f64,
    a3: f64,
    a4: f64,
    a5: f64,
    a6: f64,
    a7: f64,
) -> f64 {
    contain_callback_panic(0.0, || {
        dispatch_interp_f64_cb(IDX, &[a0, a1, a2, a3, a4, a5, a6, a7])
    })
}

#[cfg(test)]
pub(super) const I64_THUNKS: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64) -> i64; 32] = [
    interp_i64_thunk::<0>,
    interp_i64_thunk::<1>,
    interp_i64_thunk::<2>,
    interp_i64_thunk::<3>,
    interp_i64_thunk::<4>,
    interp_i64_thunk::<5>,
    interp_i64_thunk::<6>,
    interp_i64_thunk::<7>,
    interp_i64_thunk::<8>,
    interp_i64_thunk::<9>,
    interp_i64_thunk::<10>,
    interp_i64_thunk::<11>,
    interp_i64_thunk::<12>,
    interp_i64_thunk::<13>,
    interp_i64_thunk::<14>,
    interp_i64_thunk::<15>,
    interp_i64_thunk::<16>,
    interp_i64_thunk::<17>,
    interp_i64_thunk::<18>,
    interp_i64_thunk::<19>,
    interp_i64_thunk::<20>,
    interp_i64_thunk::<21>,
    interp_i64_thunk::<22>,
    interp_i64_thunk::<23>,
    interp_i64_thunk::<24>,
    interp_i64_thunk::<25>,
    interp_i64_thunk::<26>,
    interp_i64_thunk::<27>,
    interp_i64_thunk::<28>,
    interp_i64_thunk::<29>,
    interp_i64_thunk::<30>,
    interp_i64_thunk::<31>,
];

pub(super) const F64_THUNKS: [extern "C" fn(f64, f64, f64, f64, f64, f64, f64, f64) -> f64; 32] = [
    interp_f64_thunk::<0>,
    interp_f64_thunk::<1>,
    interp_f64_thunk::<2>,
    interp_f64_thunk::<3>,
    interp_f64_thunk::<4>,
    interp_f64_thunk::<5>,
    interp_f64_thunk::<6>,
    interp_f64_thunk::<7>,
    interp_f64_thunk::<8>,
    interp_f64_thunk::<9>,
    interp_f64_thunk::<10>,
    interp_f64_thunk::<11>,
    interp_f64_thunk::<12>,
    interp_f64_thunk::<13>,
    interp_f64_thunk::<14>,
    interp_f64_thunk::<15>,
    interp_f64_thunk::<16>,
    interp_f64_thunk::<17>,
    interp_f64_thunk::<18>,
    interp_f64_thunk::<19>,
    interp_f64_thunk::<20>,
    interp_f64_thunk::<21>,
    interp_f64_thunk::<22>,
    interp_f64_thunk::<23>,
    interp_f64_thunk::<24>,
    interp_f64_thunk::<25>,
    interp_f64_thunk::<26>,
    interp_f64_thunk::<27>,
    interp_f64_thunk::<28>,
    interp_f64_thunk::<29>,
    interp_f64_thunk::<30>,
    interp_f64_thunk::<31>,
];

pub fn register_callback_i64(fn_val: Value) -> Result<Value, String> {
    crate::ffi_callbacks::register(fn_val, None)
}

pub fn register_callback_typed(fn_val: Value, signature: &str) -> Result<Value, String> {
    crate::ffi_callbacks::register(fn_val, Some(signature))
}

pub fn callback_stats(pointer: i64) -> Option<crate::ffi_callbacks::CallbackStats> {
    crate::ffi_callbacks::stats(pointer)
}

pub fn register_callback_f64(_fn_val: Value) -> Result<Value, String> {
    Err("callback_f64: floating-point callbacks are supported only by compiled programs".into())
}

pub fn free_callback(ptr: i64) -> bool {
    if crate::ffi_callbacks::free(ptr) {
        return true;
    }
    let target = ptr as usize;
    #[cfg(test)]
    let freed_i = INTERP_CB_FNS.with(|c| {
        let mut arr = c.borrow_mut();
        for (i, slot) in arr.iter_mut().enumerate() {
            if slot.is_some() && I64_THUNKS[i] as usize == target {
                *slot = None;
                return true;
            }
        }
        false
    });
    #[cfg(test)]
    if freed_i {
        return true;
    }
    INTERP_CB_F64_FNS.with(|c| {
        let mut arr = c.borrow_mut();
        for (i, slot) in arr.iter_mut().enumerate() {
            if slot.is_some() && F64_THUNKS[i] as usize == target {
                *slot = None;
                return true;
            }
        }
        false
    })
}
