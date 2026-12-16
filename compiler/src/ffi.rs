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
        Type::Named(n) if n == "f32" => Some(32),
        Type::Named(n) if n == "f64" => Some(64),
        _ => None,
    }
}

fn decode_float_return(bits: i64, width: u8) -> f64 {
    if width == 32 {
        f32::from_bits(bits as u32) as f64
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
    let (lib, ef) = spec;
    if args.len() > 16 {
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
        let mut words = [0i64; 16];
        for (i, v) in args.iter().enumerate() {
            let width = ef.params.get(i).and_then(|p| float_width(&p.ty));
            words[i] = val_word(v, width, &mut pin)?;
        }

        let mut out_xmm: i64 = 0;
        // The trampoline returns the integer result in rax and copies xmm0
        // into out_xmm, so select the declared return representation.
        let rax = lumen_ffi_trampoline(proc, words.as_ptr(), args.len() as i64, &mut out_xmm);
        Ok(match &ef.ret {
            Type::Nil => Value::Nil,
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
