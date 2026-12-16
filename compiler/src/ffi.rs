//! Windows-only FFI for the interpreter. Loads DLLs at runtime and calls into
//! them through two hand-written asm trampolines. The tricky part is the Win64
//! calling convention: a float arg can arrive in either a GP register or an XMM
//! register depending on the callee's signature, which we can't know here, so we
//! load every argument into BOTH and let the callee read whichever it expects.
//! f32 values still need their single-precision bit pattern in the low 32 bits.
//! The COM trampoline additionally threads `this` and indexes a vtable.
#![cfg(windows)]

use crate::ast::{ExternFn, Type};
use crate::interp::Value;
use std::arch::global_asm;
use std::ffi::CString;
use std::os::raw::{c_char, c_void};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    #[allow(dead_code)]
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

fn last_dl_map() -> &'static std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, String>>
{
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, String>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn dll_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, usize>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, usize>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn set_dl_err(msg: String) {
    if let Ok(mut m) = last_dl_map().lock() {
        m.insert(std::thread::current().id(), msg);
    }
}

pub fn last_dl_error() -> String {
    last_dl_map()
        .lock()
        .ok()
        .and_then(|m| m.get(&std::thread::current().id()).cloned())
        .unwrap_or_default()
}

global_asm!(
    r#"
    .globl lumen_ffi_trampoline
lumen_ffi_trampoline:
    // rcx = target, rdx = *args[argc], r8 = argc (0..=16), r9 = *out_xmm
    push rbp
    mov rbp, rsp
    push rsi
    push rdi
    push rbx
    mov rax, rcx            // target fn
    mov rdi, rdx            // args ptr
    mov rbx, r8             // argc
    push r9                 // save out_xmm at [rbp-32]

    // reserve round16(32 + 8*max(0, argc - 4)) keeping 16-byte stack alignment
    mov r11, rbx
    sub r11, 4
    jg 1f
    xor r11, r11
1:  lea rcx, [r11*8+32]
    add rcx, 15
    and rcx, -16
    sub rsp, rcx
    and rsp, -16

    // copy stack args (4..argc-1) to [rsp + 32 + 8*(i-4)]
    mov r10, 4
2:  cmp r10, rbx
    jge 3f
    mov r11, [rdi+r10*8]
    lea rcx, [r10-4]
    mov [rsp+rcx*8+32], r11
    inc r10
    jmp 2b

3:  cmp rbx, 1
    jl 9f
    mov rcx, [rdi]
    movq xmm0, [rdi]
    cmp rbx, 2
    jl 9f
    mov rdx, [rdi+8]
    movq xmm1, [rdi+8]
    cmp rbx, 3
    jl 9f
    mov r8, [rdi+16]
    movq xmm2, [rdi+16]
    cmp rbx, 4
    jl 9f
    mov r9, [rdi+24]
    movq xmm3, [rdi+24]
9:  call rax
    lea rsp, [rbp-32]
    pop r10                 // out_xmm
    movq [r10], xmm0
    pop rbx
    pop rdi
    pop rsi
    pop rbp
    ret
"#
);

global_asm!(
    r#"
    .globl lumen_com_trampoline
lumen_com_trampoline:
    // rcx=fnptr rdx=obj r8=nargs r9=args; out_xmm = 5th arg (stack)
    push rbp
    mov rbp, rsp
    push rsi
    push rdi
    push rbx
    mov rax, rcx           // fnptr
    mov rsi, rdx           // obj (this)
    mov rbx, r8            // nargs
    mov rdi, r9            // args ptr
    mov r10, [rbp+48]      // out_xmm (ret8+rbp8+3 pushes24 = 40; +8 = first stack arg at 48)
    push r10               // save out_xmm at [rbp-32]
    // reserve round16(32 + 8*max(0,nargs-3))
    mov r11, rbx
    sub r11, 3
    jg 1f
    xor r11, r11
1:  lea rcx, [r11*8+32]
    add rcx, 15
    and rcx, -16
    sub rsp, rcx
    and rsp, -16           // 16-align the call frame (5 pushes left rsp at +8)
    // copy stack args (3..nargs-1) to [rsp+32+8*(i-3)]
    mov r10, 3
2:  cmp r10, rbx
    jge 3f
    mov r11, [rdi+r10*8]
    lea rcx, [r10-3]
    mov [rsp+rcx*8+32], r11
    inc r10
    jmp 2b
3:  mov rcx, rsi           // this -> rcx
    cmp rbx, 1
    jl 9f
    mov rdx, [rdi]
    movq xmm1, [rdi]
    cmp rbx, 2
    jl 9f
    mov r8, [rdi+8]
    movq xmm2, [rdi+8]
    cmp rbx, 3
    jl 9f
    mov r9, [rdi+16]
    movq xmm3, [rdi+16]
9:  call rax
    lea rsp, [rbp-32]      // drop stack-arg area, back to out_xmm slot
    pop r10                // out_xmm
    movq [r10], xmm0
    pop rbx
    pop rdi
    pop rsi
    pop rbp
    ret
"#
);

extern "system" {
    fn lumen_com_trampoline(
        fnptr: *const core::ffi::c_void,
        obj: *const core::ffi::c_void,
        nargs: i64,
        args: *const i64,
        out_xmm: *mut i64,
    ) -> i64;
}

// Safe-ish wrapper over the COM trampoline. Used for vtable calls where the
// first argument is the object pointer (`this`) and fnptr is resolved from the
// object's vtable by the caller (see builtins::com_vcall).
#[allow(clippy::missing_safety_doc)]
pub unsafe fn com_trampoline(
    fnptr: *const core::ffi::c_void,
    obj: *const core::ffi::c_void,
    nargs: i64,
    args: *const i64,
    out_xmm: *mut i64,
) -> i64 {
    lumen_com_trampoline(fnptr, obj, nargs, args, out_xmm)
}

extern "system" {
    fn lumen_ffi_trampoline(
        target: *mut c_void,
        args: *const i64,
        argc: i64,
        out_xmm: *mut i64,
    ) -> i64;
}

fn float_width(t: &Type) -> Option<u8> {
    match t {
        Type::Named(n) if n == "f16" => Some(16),
        Type::Named(n) if n == "bf16" => Some(17),
        Type::Named(n) if n == "f32" => Some(32),
        Type::Named(n) if n == "f64" => Some(64),
        _ => None,
    }
}

fn decode_float_return(bits: i64, width: u8) -> f64 {
    if width == 32 {
        f32::from_bits(bits as u32) as f64
    } else if width == 16 {
        crate::builtins::f16_bits_to_f32(bits as u16) as f64
    } else if width == 17 {
        crate::builtins::bf16_bits_to_f32(bits as u16) as f64
    } else {
        f64::from_bits(bits as u64)
    }
}

// Marshal one Lumen Value into a raw 64-bit word. Floats are passed as their
// IEEE bit pattern (the trampoline copies it into XMM too). Strings are pinned
// as CStrings in `pin` so their pointers stay valid until after the call.
fn val_word(v: &Value, width: Option<u8>, pin: &mut Vec<CString>) -> Result<i64, String> {
    if let Some(width) = width {
        let d = match v {
            Value::Float(x) => *x,
            Value::Int(n) => *n as f64,
            Value::Bool(b) => (*b as i64) as f64,
            _ => return Err("FFI: float parameter needs a number".into()),
        };
        return Ok(if width == 32 {
            (d as f32).to_bits() as i64
        } else if width == 16 {
            crate::builtins::f32_to_f16_bits(d as f32) as i64
        } else if width == 17 {
            crate::builtins::f32_to_bf16_bits(d as f32) as i64
        } else {
            d.to_bits() as i64
        });
    }
    Ok(match v {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Nil => 0,
        Value::Str(s) => {
            let c = CString::new(s.as_str()).map_err(|_| "string has interior NUL")?;
            let ptr = c.as_ptr() as i64;
            pin.push(c);
            ptr
        }
        Value::Float(x) => *x as i64,

        Value::CBuf(b) => b.borrow().as_ptr() as i64,
        _ => return Err("unsupported FFI argument type".into()),
    })
}

pub fn call_dll(spec: &(String, ExternFn), args: &[Value]) -> Result<Value, String> {
    call_dll_with_cabi(&crate::cabi::CLayout::default(), spec, args)
}

pub fn call_dll_with_cabi(
    cabi: &crate::cabi::CLayout,
    spec: &(String, ExternFn),
    args: &[Value],
) -> Result<Value, String> {
    let (lib, ef) = spec;
    let ret_struct_sz = match &ef.ret {
        Type::Named(n) => cabi.get(n).map(|cs| cs.size),
        _ => None,
    };
    let sret_sz = ret_struct_sz.filter(|&sz| crate::exports::struct_uses_sret(sz));
    let total_words = args.len() + usize::from(sret_sz.is_some());
    if total_words > 16 {
        return Err(format!(
            "FFI: the interpreter supports at most 16 arguments (got {}); \
             compile with `lumen build` for more",
            args.len()
        ));
    }
    let fn_c = CString::new(ef.name.as_str()).map_err(|_| "FFI: function name has interior NUL")?;
    unsafe {
        let cached = dll_cache()
            .lock()
            .ok()
            .and_then(|m| m.get(lib).copied())
            .unwrap_or(0);
        let module = if cached != 0 {
            cached as *mut c_void
        } else {
            let lib_c =
                CString::new(lib.as_str()).map_err(|_| "FFI: library name has interior NUL")?;
            let m = LoadLibraryA(lib_c.as_ptr());
            if !m.is_null() {
                if let Ok(mut map) = dll_cache().lock() {
                    map.insert(lib.to_string(), m as usize);
                }
            }
            m
        };
        if module.is_null() {
            return Err(format!("FFI: could not load library '{lib}'"));
        }
        let proc = GetProcAddress(module, fn_c.as_ptr());
        if proc.is_null() {
            return Err(format!("FFI: symbol '{}' not found in '{}'", ef.name, lib));
        }

        let mut pin: Vec<CString> = Vec::new();
        let mut struct_pins: Vec<Vec<u8>> = Vec::new();
        let mut sret_buf = vec![0u8; sret_sz.unwrap_or(0)];
        let mut words = [0i64; 16];
        let mut wi = 0usize;
        if sret_sz.is_some() {
            if sret_buf.is_empty() {
                sret_buf.push(0);
            }
            words[wi] = sret_buf.as_mut_ptr() as i64;
            wi += 1;
        }
        for (i, v) in args.iter().enumerate() {
            if let Some(p) = ef.params.get(i) {
                if let Type::Named(sn) = &p.ty {
                    if let Some(cst) = cabi.get(sn) {
                        let sz = cst.size;
                        let mut copy = vec![0u8; sz.max(8)];
                        match v {
                            Value::CBuf(b) => {
                                let br = b.borrow();
                                let n = br.len().min(sz);
                                copy[..n].copy_from_slice(&br[..n]);
                            }
                            Value::Int(addr) => {
                                if *addr != 0 && sz > 0 {
                                    std::ptr::copy_nonoverlapping(
                                        *addr as *const u8,
                                        copy.as_mut_ptr(),
                                        sz,
                                    );
                                }
                            }
                            _ => return Err(format!("FFI: struct parameter '{sn}' needs a CBuf or pointer")),
                        }
                        if !crate::exports::struct_uses_sret(sz) {
                            let mut w = 0i64;
                            std::ptr::copy_nonoverlapping(
                                copy.as_ptr(),
                                &mut w as *mut i64 as *mut u8,
                                sz,
                            );
                            words[wi] = w;
                        } else {
                            let ptr_w = copy.as_ptr() as i64;
                            struct_pins.push(copy);
                            words[wi] = ptr_w;
                        }
                        wi += 1;
                        continue;
                    }
                }
                let width = float_width(&p.ty);
                words[wi] = val_word(v, width, &mut pin)?;
            } else {
                // Variadic extra argument: float promotes to f64 bits for GP+XMM loading.
                let width = match v {
                    Value::Float(_) => Some(64),
                    _ => None,
                };
                words[wi] = val_word(v, width, &mut pin)?;
            }
            wi += 1;
        }

        let mut out_xmm: i64 = 0;
        // The trampoline returns the integer result in rax and copies xmm0
        // into out_xmm, so select the declared return representation.
        let rax = lumen_ffi_trampoline(proc, words.as_ptr(), wi as i64, &mut out_xmm);
        if let Some(sz) = ret_struct_sz {
            let mut out_vec = vec![0u8; sz];
            if sret_sz.is_some() {
                out_vec.copy_from_slice(&sret_buf[..sz]);
            } else if sz > 0 {
                std::ptr::copy_nonoverlapping(
                    &rax as *const i64 as *const u8,
                    out_vec.as_mut_ptr(),
                    sz.min(8),
                );
            }
            return Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(out_vec))));
        }
        Ok(match &ef.ret {
            Type::Nil => Value::Nil,
            Type::Named(n) if n == "f16" => Value::Float(decode_float_return(rax, 16)),
            Type::Named(n) if n == "bf16" => Value::Float(decode_float_return(rax, 17)),
            Type::Named(n) if n == "f32" => Value::Float(decode_float_return(out_xmm, 32)),
            Type::Named(n) if n == "f64" => Value::Float(decode_float_return(out_xmm, 64)),
            _ => Value::Int(crate::ast::wrap48(rax)),
        })
    }
}

pub fn dlopen(path: &str) -> i64 {
    let Ok(c) = CString::new(path) else {
        set_dl_err("dlopen: library path contains interior NUL".into());
        return 0;
    };
    let h = unsafe { LoadLibraryA(c.as_ptr()) };
    if h.is_null() {
        let code = unsafe { GetLastError() };
        set_dl_err(format!("LoadLibraryA('{path}') failed (Win32 error {code})"));
        0
    } else {
        set_dl_err(String::new());
        h as i64
    }
}

pub fn dlsym(lib: i64, sym: &str) -> i64 {
    if lib == 0 {
        set_dl_err("dlsym: null library handle".into());
        return 0;
    }
    let Ok(c) = CString::new(sym) else {
        set_dl_err("dlsym: symbol name contains interior NUL".into());
        return 0;
    };
    let p = unsafe { GetProcAddress(lib as *mut c_void, c.as_ptr()) };
    if p.is_null() {
        let code = unsafe { GetLastError() };
        set_dl_err(format!("GetProcAddress('{sym}') failed (Win32 error {code})"));
        0
    } else {
        set_dl_err(String::new());
        p as i64
    }
}

pub fn dlclose(lib: i64) -> bool {
    if lib == 0 {
        return false;
    }
    unsafe { FreeLibrary(lib as *mut c_void) != 0 }
}

pub fn call_raw_ptr(fn_ptr: i64, words: &[i64], ret_kind: i64) -> Result<Value, String> {
    if fn_ptr == 0 {
        return Err("cffi.call_raw: null function pointer".into());
    }
    if words.len() > 16 {
        return Err("cffi.call_raw: max 16 arguments".into());
    }
    let mut padded = [0i64; 16];
    for (i, w) in words.iter().enumerate() {
        padded[i] = *w;
    }
    let mut out_xmm: i64 = 0;
    let rax = unsafe {
        lumen_ffi_trampoline(
            fn_ptr as *mut c_void,
            padded.as_ptr(),
            words.len() as i64,
            &mut out_xmm,
        )
    };
    Ok(match ret_kind {
        1 => Value::Float(decode_float_return(out_xmm, 64)),
        2 => Value::Float(decode_float_return(out_xmm, 32)),
        3 => Value::Nil,
        _ => Value::Int(crate::ast::wrap48(rax)),
    })
}

pub type InterpRunnerFn = fn(*mut (), &Value, &[Value]) -> Result<Value, String>;

const fn empty_cb_slots() -> [Option<Value>; 32] {
    [const { None }; 32]
}

std::thread_local! {
    static INTERP_HOOK: std::cell::Cell<Option<(*mut (), InterpRunnerFn)>> =
        const { std::cell::Cell::new(None) };
    #[allow(clippy::missing_const_for_thread_local)]
    static INTERP_CB_FNS: std::cell::RefCell<[Option<Value>; 32]> =
        std::cell::RefCell::new(empty_cb_slots());
    #[allow(clippy::missing_const_for_thread_local)]
    static INTERP_CB_F64_FNS: std::cell::RefCell<[Option<Value>; 32]> =
        std::cell::RefCell::new(empty_cb_slots());
}

pub struct InterpCbGuard {
    prev: Option<(*mut (), InterpRunnerFn)>,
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
    InterpCbGuard { prev }
}

fn dispatch_interp_i64_cb(idx: usize, args_i: &[i64; 8]) -> i64 {
    let fn_val = INTERP_CB_FNS.with(|c| c.borrow()[idx].clone());
    let Some(fv) = fn_val else { return 0; };
    let hook = INTERP_HOOK.with(|h| h.get());
    let Some((ctx, runner)) = hook else { return 0; };
    let arity = match &fv {
        Value::Func(def, _) => def.params.len().min(8),
        _ => return 0,
    };
    let vals: Vec<Value> = args_i[..arity].iter().map(|&n| Value::Int(n)).collect();
    match runner(ctx, &fv, &vals) {
        Ok(Value::Int(n)) => n,
        Ok(Value::Bool(b)) => i64::from(b),
        Ok(Value::Float(x)) => x as i64,
        _ => 0,
    }
}

fn dispatch_interp_f64_cb(idx: usize, args_f: &[f64; 8]) -> f64 {
    let fn_val = INTERP_CB_F64_FNS.with(|c| c.borrow()[idx].clone());
    let Some(fv) = fn_val else { return 0.0; };
    let hook = INTERP_HOOK.with(|h| h.get());
    let Some((ctx, runner)) = hook else { return 0.0; };
    let arity = match &fv {
        Value::Func(def, _) => def.params.len().min(8),
        _ => return 0.0,
    };
    let vals: Vec<Value> = args_f[..arity].iter().map(|&d| Value::Float(d)).collect();
    match runner(ctx, &fv, &vals) {
        Ok(Value::Float(x)) => x,
        Ok(Value::Int(n)) => n as f64,
        Ok(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

extern "C" fn interp_i64_thunk<const IDX: usize>(
    a0: i64, a1: i64, a2: i64, a3: i64, a4: i64, a5: i64, a6: i64, a7: i64,
) -> i64 {
    dispatch_interp_i64_cb(IDX, &[a0, a1, a2, a3, a4, a5, a6, a7])
}

extern "C" fn interp_f64_thunk<const IDX: usize>(
    a0: f64, a1: f64, a2: f64, a3: f64, a4: f64, a5: f64, a6: f64, a7: f64,
) -> f64 {
    dispatch_interp_f64_cb(IDX, &[a0, a1, a2, a3, a4, a5, a6, a7])
}

const I64_THUNKS: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64) -> i64; 32] = [
    interp_i64_thunk::<0>, interp_i64_thunk::<1>, interp_i64_thunk::<2>, interp_i64_thunk::<3>,
    interp_i64_thunk::<4>, interp_i64_thunk::<5>, interp_i64_thunk::<6>, interp_i64_thunk::<7>,
    interp_i64_thunk::<8>, interp_i64_thunk::<9>, interp_i64_thunk::<10>, interp_i64_thunk::<11>,
    interp_i64_thunk::<12>, interp_i64_thunk::<13>, interp_i64_thunk::<14>, interp_i64_thunk::<15>,
    interp_i64_thunk::<16>, interp_i64_thunk::<17>, interp_i64_thunk::<18>, interp_i64_thunk::<19>,
    interp_i64_thunk::<20>, interp_i64_thunk::<21>, interp_i64_thunk::<22>, interp_i64_thunk::<23>,
    interp_i64_thunk::<24>, interp_i64_thunk::<25>, interp_i64_thunk::<26>, interp_i64_thunk::<27>,
    interp_i64_thunk::<28>, interp_i64_thunk::<29>, interp_i64_thunk::<30>, interp_i64_thunk::<31>,
];

const F64_THUNKS: [extern "C" fn(f64, f64, f64, f64, f64, f64, f64, f64) -> f64; 32] = [
    interp_f64_thunk::<0>, interp_f64_thunk::<1>, interp_f64_thunk::<2>, interp_f64_thunk::<3>,
    interp_f64_thunk::<4>, interp_f64_thunk::<5>, interp_f64_thunk::<6>, interp_f64_thunk::<7>,
    interp_f64_thunk::<8>, interp_f64_thunk::<9>, interp_f64_thunk::<10>, interp_f64_thunk::<11>,
    interp_f64_thunk::<12>, interp_f64_thunk::<13>, interp_f64_thunk::<14>, interp_f64_thunk::<15>,
    interp_f64_thunk::<16>, interp_f64_thunk::<17>, interp_f64_thunk::<18>, interp_f64_thunk::<19>,
    interp_f64_thunk::<20>, interp_f64_thunk::<21>, interp_f64_thunk::<22>, interp_f64_thunk::<23>,
    interp_f64_thunk::<24>, interp_f64_thunk::<25>, interp_f64_thunk::<26>, interp_f64_thunk::<27>,
    interp_f64_thunk::<28>, interp_f64_thunk::<29>, interp_f64_thunk::<30>, interp_f64_thunk::<31>,
];

pub fn register_callback_i64(fn_val: Value) -> Result<Value, String> {
    if let Value::Func(ref def, _) = fn_val {
        if def.params.len() > 8 {
            return Err("callback: functions must accept at most 8 arguments".into());
        }
    } else {
        return Err("callback: argument must be a function".into());
    }
    INTERP_CB_FNS.with(|c| {
        let mut arr = c.borrow_mut();
        for (i, slot) in arr.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(fn_val);
                return Ok(Value::Int(I64_THUNKS[i] as usize as i64));
            }
        }
        Err("callback: too many live interpreter callbacks (max 32)".into())
    })
}

pub fn register_callback_f64(fn_val: Value) -> Result<Value, String> {
    if let Value::Func(ref def, _) = fn_val {
        if def.params.len() > 8 {
            return Err("callback_f64: functions must accept at most 8 arguments".into());
        }
    } else {
        return Err("callback_f64: argument must be a function".into());
    }
    INTERP_CB_F64_FNS.with(|c| {
        let mut arr = c.borrow_mut();
        for (i, slot) in arr.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(fn_val);
                return Ok(Value::Int(F64_THUNKS[i] as usize as i64));
            }
        }
        Err("callback_f64: too many live interpreter callbacks (max 32)".into())
    })
}

pub fn free_callback(ptr: i64) -> bool {
    let target = ptr as usize;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_argument_uses_single_precision_bits() {
        let ty = Type::Named("f32".into());
        let mut pin = Vec::new();
        let word = val_word(&Value::Float(1.5), float_width(&ty), &mut pin).unwrap();
        assert_eq!(word as u32, 1.5f32.to_bits());
        assert_eq!((word as u64) >> 32, 0);
    }

    #[test]
    fn f64_argument_keeps_double_precision_bits() {
        let ty = Type::Named("f64".into());
        let mut pin = Vec::new();
        let word = val_word(&Value::Float(1.5), float_width(&ty), &mut pin).unwrap();
        assert_eq!(word as u64, 1.5f64.to_bits());
    }

    #[test]
    fn f32_return_reads_low_word_from_xmm() {
        assert_eq!(decode_float_return(1.5f32.to_bits() as i64, 32), 1.5);
    }
}
