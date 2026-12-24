//! Interpreter FFI for Windows (Win64) and Unix (SysV AMD64 & AAPCS64).
//! Loads shared libraries at runtime and invokes foreign functions through
//! zero-dependency hand-written `global_asm!` trampolines.
#![cfg(any(windows, unix))]

use crate::ast::{ExternFn, Type};
use crate::ffi_descriptor::{ExternDescriptor, FfiType};
use crate::interp::Value;
use std::arch::global_asm;
use std::ffi::CString;
use std::os::raw::{c_char, c_void};

mod symbols;
mod handles;
mod callbacks;
use symbols::*;
// TLS and SQLite load their libraries through it on Linux and macOS.
#[cfg(unix)]
pub(crate) use symbols::resolve_pinned_symbol;
pub use handles::*;
pub use callbacks::*;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    #[allow(dead_code)]
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    #[cfg(test)]
    fn RtlCaptureStackBackTrace(
        frames_to_skip: u32,
        frames_to_capture: u32,
        back_trace: *mut *mut c_void,
        back_trace_hash: *mut u32,
    ) -> u16;
}

#[cfg(unix)]
#[cfg_attr(target_os = "linux", link(name = "dl"))]
extern "C" {
    #[link_name = "dlopen"]
    fn posix_dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    #[link_name = "dlsym"]
    fn posix_dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    #[link_name = "dlclose"]
    fn posix_dlclose(handle: *mut c_void) -> i32;
    #[link_name = "dlerror"]
    fn posix_dlerror() -> *const c_char;
    #[cfg(target_os = "linux")]
    fn __errno_location() -> *mut i32;
    #[cfg(target_os = "macos")]
    fn __error() -> *mut i32;
}

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static LAST_OS_ERROR: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

#[cfg(windows)]
fn reset_os_error() {
    unsafe { SetLastError(0) };
}
#[cfg(all(unix, target_os = "linux"))]
fn reset_os_error() {
    unsafe { *__errno_location() = 0 }
}
#[cfg(all(unix, target_os = "macos"))]
fn reset_os_error() {
    unsafe { *__error() = 0 }
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn reset_os_error() {}

#[cfg(windows)]
fn capture_os_error() {
    // Read the error before touching the thread-local: on windows-gnu the
    // access can go through TlsGetValue, which resets the last error to 0.
    let value = unsafe { GetLastError() as i32 };
    LAST_OS_ERROR.with(|slot| slot.set(value));
}
#[cfg(all(unix, target_os = "linux"))]
fn capture_os_error() {
    let value = unsafe { *__errno_location() };
    LAST_OS_ERROR.with(|slot| slot.set(value));
}
#[cfg(all(unix, target_os = "macos"))]
fn capture_os_error() {
    let value = unsafe { *__error() };
    LAST_OS_ERROR.with(|slot| slot.set(value));
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn capture_os_error() {
    let value = 0;
    LAST_OS_ERROR.with(|slot| slot.set(value));
}

pub fn last_os_error() -> i64 {
    LAST_OS_ERROR.with(|slot| slot.get() as i64)
}

fn last_dl_map(
) -> &'static std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, String>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, String>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn dll_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, usize>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn typed_library_cache_key(library: &str) -> String {
    #[cfg(windows)]
    {
        std::path::Path::new(library)
            .canonicalize()
            .map(|path| path.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_else(|_| library.to_ascii_lowercase())
    }
    #[cfg(unix)]
    {
        library.to_string()
    }
}

/// `path` as NUL-terminated UTF-16 for the wide Win32 functions; the narrow
/// ones read the ANSI code page. `None` when it contains a NUL.
#[cfg(windows)]
pub(crate) fn wide_path(path: &str) -> Option<Vec<u16>> {
    (!path.contains('\0')).then(|| path.encode_utf16().chain([0]).collect())
}

#[cfg(windows)]
global_asm!(
    r#"
    .globl lumen_ffi_trampoline
    .seh_proc lumen_ffi_trampoline
lumen_ffi_trampoline:
    // rcx = target, rdx = *args[argc], r8 = argc (0..=16), r9 = *out_xmm
    push rbp
    .seh_pushreg rbp
    push rsi
    .seh_pushreg rsi
    push rdi
    .seh_pushreg rdi
    push rbx
    .seh_pushreg rbx
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    mov rax, rcx            // target fn
    mov rdi, rdx            // args ptr
    mov rbx, r8             // argc
    push r9                 // save out_xmm at [rbp-8]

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
    mov r10, [rbp-8]        // out_xmm
    movq [r10], xmm0
    lea rsp, [rbp]
    pop rbx
    pop rdi
    pop rsi
    pop rbp
    ret
    .seh_endproc
"#
);

#[cfg(windows)]
global_asm!(
    r#"
    .globl lumen_com_trampoline
    .seh_proc lumen_com_trampoline
lumen_com_trampoline:
    // rcx=fnptr rdx=obj r8=nargs r9=args; out_xmm = 5th arg (stack)
    push rbp
    .seh_pushreg rbp
    push rsi
    .seh_pushreg rsi
    push rdi
    .seh_pushreg rdi
    push rbx
    .seh_pushreg rbx
    mov rbp, rsp
    .seh_setframe rbp, 0
    .seh_endprologue
    mov rax, rcx           // fnptr
    mov rsi, rdx           // obj (this)
    mov rbx, r8            // nargs
    mov rdi, r9            // args ptr
    mov r10, [rbp+72]      // out_xmm (fifth argument after four saved registers)
    push r10               // save out_xmm at [rbp-8]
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
    mov r10, [rbp-8]       // out_xmm
    movq [r10], xmm0
    lea rsp, [rbp]
    pop rbx
    pop rdi
    pop rsi
    pop rbp
    ret
    .seh_endproc
"#
);

#[cfg(windows)]
extern "system" {
    fn lumen_com_trampoline(
        fnptr: *const core::ffi::c_void,
        obj: *const core::ffi::c_void,
        nargs: i64,
        args: *const i64,
        out_xmm: *mut i64,
    ) -> i64;
    fn lumen_ffi_trampoline(
        target: *mut c_void,
        args: *const i64,
        argc: i64,
        out_xmm: *mut i64,
    ) -> i64;
}

#[cfg(all(unix, target_arch = "x86_64"))]
global_asm!(
    r#"
    .globl lumen_ffi_sysv_regs
lumen_ffi_sysv_regs:
    // rdi=fnptr, rsi=gp[6], rdx=fp[8], rcx=nfp, r8=stk, r9=nstk, [rbp+16]=out_extra[3]
    push rbp
    mov rbp, rsp
    push rbx
    push r12
    push r13
    push r14
    mov r12, rdi
    mov rbx, rsi
    mov r13, rdx
    mov r14, [rbp+16]
    mov r10, rcx
    mov r11, r9
    test r11, r11
    jle 2f
    mov rcx, r11
    shl rcx, 3
    add rcx, 15
    and rcx, -16
    sub rsp, rcx
    xor rcx, rcx
1:  mov rax, [r8+rcx*8]
    mov [rsp+rcx*8], rax
    inc rcx
    cmp rcx, r11
    jl 1b
2:  movq xmm0, [r13]
    movq xmm1, [r13+8]
    movq xmm2, [r13+16]
    movq xmm3, [r13+24]
    movq xmm4, [r13+32]
    movq xmm5, [r13+40]
    movq xmm6, [r13+48]
    movq xmm7, [r13+56]
    mov rdi, [rbx]
    mov rsi, [rbx+8]
    mov rdx, [rbx+16]
    mov rcx, [rbx+24]
    mov r8, [rbx+32]
    mov r9, [rbx+40]
    mov eax, r10d
    call r12
    mov [r14], rdx
    movq [r14+8], xmm0
    movq [r14+16], xmm1
    lea rsp, [rbp-32]
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret
"#
);

#[cfg(all(unix, target_arch = "x86_64"))]
extern "C" {
    fn lumen_ffi_sysv_regs(
        fnptr: *mut c_void,
        gp: *const i64,
        fp: *const i64,
        nfp: i64,
        stk: *const i64,
        nstk: i64,
        out_extra: *mut i64,
    ) -> i64;
}

#[cfg(all(unix, target_arch = "aarch64"))]
global_asm!(
    r#"
    .globl lumen_ffi_aapcs64_regs
lumen_ffi_aapcs64_regs:
    // x0=fnptr, x1=gp[8], x2=fp[8], x3=sret_ptr, x4=stk, x5=nstk, x6=out_extra[3]
    stp x29, x30, [sp, #-48]!
    mov x29, sp
    stp x19, x20, [sp, #16]
    stp x21, x22, [sp, #32]
    mov x19, x0
    mov x20, x1
    mov x21, x2
    mov x22, x6
    mov x8, x3
    cbz x5, 2f
    add x9, x5, #1
    lsr x9, x9, #1
    lsl x9, x9, #4
    sub sp, sp, x9
    mov x10, #0
1:  ldr x11, [x4, x10, lsl #3]
    str x11, [sp, x10, lsl #3]
    add x10, x10, #1
    cmp x10, x5
    blt 1b
2:  ldp d0, d1, [x21, #0]
    ldp d2, d3, [x21, #16]
    ldp d4, d5, [x21, #32]
    ldp d6, d7, [x21, #48]
    ldp x0, x1, [x20, #0]
    ldp x2, x3, [x20, #16]
    ldp x4, x5, [x20, #32]
    ldp x6, x7, [x20, #48]
    blr x19
    str x1, [x22, #0]
    str d0, [x22, #8]
    str d1, [x22, #16]
    mov sp, x29
    ldp x19, x20, [sp, #16]
    ldp x21, x22, [sp, #32]
    ldp x29, x30, [sp], #48
    ret
"#
);

#[cfg(all(unix, target_arch = "aarch64"))]
extern "C" {
    fn lumen_ffi_aapcs64_regs(
        fnptr: *mut c_void,
        gp: *const i64,
        fp: *const i64,
        sret_ptr: *mut c_void,
        stk: *const i64,
        nstk: i64,
        out_extra: *mut i64,
    ) -> i64;
}

// Safe-ish wrapper over the COM/vtable trampoline. Used for vtable calls where the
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
    #[cfg(windows)]
    {
        lumen_com_trampoline(fnptr, obj, nargs, args, out_xmm)
    }
    #[cfg(all(unix, target_arch = "x86_64"))]
    {
        let n = nargs.clamp(0, 16) as usize;
        let slice = if n > 0 {
            std::slice::from_raw_parts(args, n)
        } else {
            &[]
        };
        let mut gp = [0i64; 6];
        let mut fp = [0i64; 8];
        let mut stk = [0i64; 16];
        gp[0] = obj as i64;
        for (i, &w) in slice.iter().take(5).enumerate() {
            gp[i + 1] = w;
        }
        for (i, &w) in slice.iter().take(8).enumerate() {
            fp[i] = w;
        }
        let mut nstk = 0usize;
        for &w in slice.iter().skip(5) {
            stk[nstk] = w;
            nstk += 1;
        }
        let mut extra = [0i64; 3];
        let rax = lumen_ffi_sysv_regs(
            fnptr as *mut c_void,
            gp.as_ptr(),
            fp.as_ptr(),
            slice.len().min(8) as i64,
            stk.as_ptr(),
            nstk as i64,
            extra.as_mut_ptr(),
        );
        if !out_xmm.is_null() {
            *out_xmm = extra[1];
        }
        rax
    }
    #[cfg(all(unix, target_arch = "aarch64"))]
    {
        let n = nargs.clamp(0, 16) as usize;
        let slice = if n > 0 {
            std::slice::from_raw_parts(args, n)
        } else {
            &[]
        };
        let mut gp = [0i64; 8];
        let mut fp = [0i64; 8];
        let mut stk = [0i64; 16];
        gp[0] = obj as i64;
        for (i, &w) in slice.iter().take(7).enumerate() {
            gp[i + 1] = w;
        }
        for (i, &w) in slice.iter().take(8).enumerate() {
            fp[i] = w;
        }
        let mut nstk = 0usize;
        for &w in slice.iter().skip(7) {
            stk[nstk] = w;
            nstk += 1;
        }
        let mut extra = [0i64; 3];
        let rax = lumen_ffi_aapcs64_regs(
            fnptr as *mut c_void,
            gp.as_ptr(),
            fp.as_ptr(),
            std::ptr::null_mut(),
            stk.as_ptr(),
            nstk as i64,
            extra.as_mut_ptr(),
        );
        if !out_xmm.is_null() {
            *out_xmm = extra[1];
        }
        rax
    }
    #[cfg(all(unix, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
    {
        let _ = (fnptr, obj, nargs, args, out_xmm);
        0
    }
}

#[cfg(test)]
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
// with a NUL in `pin` so their pointers stay valid until after the call.
/// Write a Lumen struct value into `out` with C struct `cst`'s layout, for a
/// by-value struct parameter. The kinds and conversions match
/// `lumen_ffi_struct_arg` in the native runtime.
fn pack_struct_value(
    cst: &crate::cabi::CStruct,
    v: &Value,
    out: &mut [u8],
    pin: &mut Vec<Box<[u8]>>,
    cbuf_ptrs: &std::collections::HashMap<usize, (usize, usize)>,
) -> Result<(), String> {
    let Value::Struct { name, fields } = v else {
        unreachable!()
    };
    let Some(desc) = cst.pack_fields() else {
        return Err(format!(
            "FFI: struct '{}' has nested, array or bitfield fields; pass it as a cffi.cbuf or pointer",
            crate::imports::source_name(&cst.name)
        ));
    };
    if **name != *cst.name {
        return Err(format!(
            "FFI: expected struct '{}', got '{}'",
            crate::imports::source_name(&cst.name),
                crate::imports::source_name(name)
        ));
    }
    let fields = fields.borrow();
    for (fname, off, kind) in desc {
        let fv = fields
            .iter()
            .find(|(k, _)| &**k == fname)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("FFI: struct '{}' has no field '{}'", crate::imports::source_name(&cst.name), fname))?;
        let (word, width) = match kind {
            9 => (val_word(fv, Some(32), pin, cbuf_ptrs)?, 4),
            10 => (val_word(fv, Some(64), pin, cbuf_ptrs)?, 8),
            11 => ((val_word(fv, None, pin, cbuf_ptrs)? != 0) as i64, 1),
            1 | 2 => (val_word(fv, None, pin, cbuf_ptrs)?, 1),
            3 | 4 => (val_word(fv, None, pin, cbuf_ptrs)?, 2),
            5 | 6 => (val_word(fv, None, pin, cbuf_ptrs)?, 4),
            _ => (val_word(fv, None, pin, cbuf_ptrs)?, 8),
        };
        out[off..off + width].copy_from_slice(&word.to_le_bytes()[..width]);
    }
    Ok(())
}

fn collect_cbuf_owners(value: &Value, owners: &mut Vec<std::rc::Rc<std::cell::RefCell<Vec<u8>>>>) {
    match value {
        Value::CBuf(buffer) => {
            if !owners
                .iter()
                .any(|owner| std::rc::Rc::ptr_eq(owner, buffer))
            {
                owners.push(buffer.clone());
            }
        }
        Value::Struct { fields, .. } => {
            for (_, field) in fields.borrow().iter() {
                collect_cbuf_owners(field, owners);
            }
        }
        _ => {}
    }
}

fn val_word(
    v: &Value,
    width: Option<u8>,
    pin: &mut Vec<Box<[u8]>>,
    cbuf_ptrs: &std::collections::HashMap<usize, (usize, usize)>,
) -> Result<i64, String> {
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
            // C sees the text up to its first NUL, or all of it if it is told
            // the length.
            let c = [s.as_bytes(), b"\0"].concat().into_boxed_slice();
            let ptr = c.as_ptr() as i64;
            pin.push(c);
            ptr
        }
        Value::Float(x) => *x as i64,

        Value::CBuf(b) => cbuf_ptrs
            .get(&(std::rc::Rc::as_ptr(b) as usize))
            .map(|(ptr, _)| *ptr as i64)
            .ok_or_else(|| "FFI: cbuf argument was not pinned".to_string())?,
        _ => return Err("unsupported FFI argument type".into()),
    })
}

pub fn call_dll(spec: &(String, ExternFn), args: &[Value]) -> Result<Value, String> {
    call_dll_with_abi_and_cabi(&crate::cabi::CLayout::default(), "C", spec, args)
}

pub fn call_dll_with_cabi(
    cabi: &crate::cabi::CLayout,
    spec: &(String, ExternFn),
    args: &[Value],
) -> Result<Value, String> {
    call_dll_with_abi_and_cabi(cabi, "C", spec, args)
}

pub fn call_dll_with_abi_and_cabi(
    cabi: &crate::cabi::CLayout,
    abi: &str,
    spec: &(String, ExternFn),
    args: &[Value],
) -> Result<Value, String> {
    let _extern_call = crate::ffi_callbacks::enter_extern_call();
    let (lib, ef) = spec;
    let descriptor = ExternDescriptor::new(lib, abi, ef)?;
    descriptor.validate_call(cabi, args)?;
    let ret_struct_sz = match &descriptor.ret {
        FfiType::Struct(n) => cabi.get(n).map(|cs| cs.size),
        _ => None,
    };
    #[cfg(windows)]
    let sret_sz = ret_struct_sz.filter(|&sz| crate::exports::struct_uses_sret(sz));
    #[cfg(unix)]
    let sret_sz = ret_struct_sz.filter(|&sz| sz > 16);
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
        let lib_c = CString::new(lib.as_str()).map_err(|_| "FFI: library name has interior NUL")?;
        let proc = resolve_typed_symbol(lib, &lib_c, &fn_c)?;

        let mut pin: Vec<Box<[u8]>> = Vec::new();
        let mut buffer_owners = Vec::new();
        for arg in args {
            collect_cbuf_owners(arg, &mut buffer_owners);
        }
        let mut cbuf_ptrs = std::collections::HashMap::new();
        let mut _buffer_pins = Vec::with_capacity(buffer_owners.len());
        for buffer in &buffer_owners {
            let mut guard = buffer
                .try_borrow_mut()
                .map_err(|_| "FFI: cbuf is already borrowed or pinned by an active native call")?;
            cbuf_ptrs.insert(
                std::rc::Rc::as_ptr(buffer) as usize,
                (guard.as_mut_ptr() as usize, guard.len()),
            );
            _buffer_pins.push(guard);
        }
        let mut sret_buf = vec![0u8; sret_sz.unwrap_or(0)];
        if sret_sz.is_some() && sret_buf.is_empty() {
            sret_buf.push(0);
        }
        #[cfg(windows)]
        let (rax, rdx_val, out_xmm, out_xmm1) = {
            let mut struct_pins: Vec<Vec<u8>> = Vec::new();
            let mut words = [0i64; 16];
            let mut wi = 0usize;
            if sret_sz.is_some() {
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
                                    let (addr, len) = cbuf_ptrs
                                        .get(&(std::rc::Rc::as_ptr(b) as usize))
                                        .copied()
                                        .ok_or("FFI: cbuf argument was not pinned")?;
                                    if len < sz {
                                        return Err(format!("FFI: cbuf for struct '{}' is too small ({} bytes, need {sz})", crate::imports::source_name(sn), len));
                                    }
                                    std::ptr::copy_nonoverlapping(addr as *const u8, copy.as_mut_ptr(), sz);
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
                                Value::Struct { .. } => pack_struct_value(cst, v, &mut copy, &mut pin, &cbuf_ptrs)?,
                                _ => return Err(format!("FFI: struct parameter '{sn}' needs a struct value, a CBuf or a pointer")),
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
                    let width = descriptor.params[i].float_width();
                    words[wi] = descriptor.params[i].argument_word(val_word(v, width, &mut pin, &cbuf_ptrs)?);
                } else {
                    let width = match v {
                        Value::Float(_) => Some(64),
                        _ => None,
                    };
                    words[wi] = val_word(v, width, &mut pin, &cbuf_ptrs)?;
                }
                wi += 1;
            }
            let mut out_xmm: i64 = 0;
            reset_os_error();
            let rax = lumen_ffi_trampoline(proc, words.as_ptr(), wi as i64, &mut out_xmm);
            capture_os_error();
            (rax, 0i64, out_xmm, 0i64)
        };

        #[cfg(unix)]
        let (rax, rdx_val, out_xmm, out_xmm1) = {
            let mut gp = [0i64; 8];
            let mut fp = [0i64; 8];
            let mut stk = [0i64; 32];
            let max_gp = if cfg!(target_arch = "aarch64") {
                8usize
            } else {
                6usize
            };
            let mut ngp = 0usize;
            let mut nfp = 0usize;
            let mut nstk = 0usize;
            if sret_sz.is_some() && cfg!(target_arch = "x86_64") {
                gp[ngp] = sret_buf.as_mut_ptr() as i64;
                ngp += 1;
            }
            let push_stk = |stk: &mut [i64; 32], nstk: &mut usize, w: i64| -> Result<(), String> {
                if *nstk >= stk.len() {
                    return Err("FFI: stack argument overflow".into());
                }
                stk[*nstk] = w;
                *nstk += 1;
                Ok(())
            };
            for (i, v) in args.iter().enumerate() {
                // Apple arm64 passes every variadic argument on the stack.
                if i == ef.params.len() && cfg!(all(target_vendor = "apple", target_arch = "aarch64")) {
                    ngp = max_gp;
                    nfp = fp.len();
                }
                if let Some(p) = ef.params.get(i) {
                    if let Type::Named(sn) = &p.ty {
                        if let Some(cst) = cabi.get(sn) {
                            let sz = cst.size;
                            let mut copy = vec![0u8; sz.max(16)];
                            match v {
                                Value::CBuf(b) => {
                                    let (addr, len) = cbuf_ptrs
                                        .get(&(std::rc::Rc::as_ptr(b) as usize))
                                        .copied()
                                        .ok_or("FFI: cbuf argument was not pinned")?;
                                    if len < sz {
                                        return Err(format!("FFI: cbuf for struct '{}' is too small ({} bytes, need {sz})", crate::imports::source_name(sn), len));
                                    }
                                    std::ptr::copy_nonoverlapping(addr as *const u8, copy.as_mut_ptr(), sz);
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
                                Value::Struct { .. } => pack_struct_value(cst, v, &mut copy, &mut pin, &cbuf_ptrs)?,
                                _ => return Err(format!("FFI: struct parameter '{sn}' needs a struct value, a CBuf or a pointer")),
                            }
                            let nq = sz.div_ceil(8);
                            if sz <= 16 && ngp + nq <= max_gp {
                                for q in 0..nq {
                                    let mut w = 0i64;
                                    let take = (sz - q * 8).min(8);
                                    std::ptr::copy_nonoverlapping(
                                        copy.as_ptr().add(q * 8),
                                        &mut w as *mut i64 as *mut u8,
                                        take,
                                    );
                                    gp[ngp] = w;
                                    ngp += 1;
                                }
                            } else {
                                for q in 0..nq {
                                    let mut w = 0i64;
                                    let take = (sz - q * 8).min(8);
                                    std::ptr::copy_nonoverlapping(
                                        copy.as_ptr().add(q * 8),
                                        &mut w as *mut i64 as *mut u8,
                                        take,
                                    );
                                    push_stk(&mut stk, &mut nstk, w)?;
                                }
                            }
                            continue;
                        }
                    }
                    let width = descriptor.params[i].float_width();
                    let w = descriptor.params[i].argument_word(val_word(v, width, &mut pin, &cbuf_ptrs)?);
                    if width.is_some() {
                        if nfp < 8 {
                            fp[nfp] = w;
                            nfp += 1;
                        } else {
                            push_stk(&mut stk, &mut nstk, w)?;
                        }
                    } else if ngp < max_gp {
                        gp[ngp] = w;
                        ngp += 1;
                    } else {
                        push_stk(&mut stk, &mut nstk, w)?;
                    }
                } else {
                    let width = match v {
                        Value::Float(_) => Some(64),
                        _ => None,
                    };
                    let w = val_word(v, width, &mut pin, &cbuf_ptrs)?;
                    if width.is_some() {
                        if nfp < 8 {
                            fp[nfp] = w;
                            nfp += 1;
                        } else {
                            push_stk(&mut stk, &mut nstk, w)?;
                        }
                    } else if ngp < max_gp {
                        gp[ngp] = w;
                        ngp += 1;
                    } else {
                        push_stk(&mut stk, &mut nstk, w)?;
                    }
                }
            }
            let mut extra = [0i64; 3];
            reset_os_error();
            #[cfg(target_arch = "x86_64")]
            let rax = lumen_ffi_sysv_regs(
                proc,
                gp.as_ptr(),
                fp.as_ptr(),
                nfp as i64,
                stk.as_ptr(),
                nstk as i64,
                extra.as_mut_ptr(),
            );
            #[cfg(target_arch = "aarch64")]
            let rax = lumen_ffi_aapcs64_regs(
                proc,
                gp.as_ptr(),
                fp.as_ptr(),
                if sret_sz.is_some() {
                    sret_buf.as_mut_ptr() as *mut c_void
                } else {
                    std::ptr::null_mut()
                },
                stk.as_ptr(),
                nstk as i64,
                extra.as_mut_ptr(),
            );
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            let rax = 0i64;
            capture_os_error();
            (rax, extra[0], extra[1], extra[2])
        };

        if let Some(sz) = ret_struct_sz {
            let mut out_vec = vec![0u8; sz];
            if sret_sz.is_some() {
                out_vec.copy_from_slice(&sret_buf[..sz]);
            } else if sz > 0 {
                let first = sz.min(8);
                std::ptr::copy_nonoverlapping(
                    &rax as *const i64 as *const u8,
                    out_vec.as_mut_ptr(),
                    first,
                );
                if sz > 8 {
                    let second = (sz - 8).min(8);
                    std::ptr::copy_nonoverlapping(
                        &rdx_val as *const i64 as *const u8,
                        out_vec.as_mut_ptr().add(8),
                        second,
                    );
                }
                let _ = out_xmm;
                let _ = out_xmm1;
            }
            return Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(
                out_vec,
            ))));
        }
        Ok(match &descriptor.ret {
            FfiType::Void => Value::Nil,
            FfiType::Bool => Value::Bool(rax as u8 != 0),
            FfiType::Float { bits } => Value::Float(decode_float_return(out_xmm, *bits)),
            FfiType::Pointer => Value::Int(rax),
            FfiType::CString { nullable } => {
                if rax == 0 && *nullable {
                    return Ok(Value::Nil);
                }
                if rax == 0 {
                    return Err(format!("FFI: {} returned NULL for str", descriptor.name));
                }
                let text = std::ffi::CStr::from_ptr(rax as *const c_char)
                    .to_str()
                    .map_err(|_| {
                        format!("FFI: {} returned invalid UTF-8 for str", descriptor.name)
                    })?;
                Value::text(text.to_string())
            }
            kind @ FfiType::Integer { .. } => Value::Int(
                kind.normalize_integer_return(rax)
                    .map_err(|error| format!("FFI: {}: {error}", descriptor.name))?,
            ),
            FfiType::Struct(_) => unreachable!("struct return handled above"),
        })
    }
}

pub fn dlopen(path: &str) -> i64 {
    let c = match CString::new(path) {
        Ok(c) => c,
        Err(_) => {
            set_dl_err("dlopen: library path contains interior NUL".into());
            return 0;
        }
    };
    #[cfg(windows)]
    let module = unsafe { open_typed_library(path, c.as_ptr()) };
    #[cfg(unix)]
    let module = unsafe {
        posix_dlerror();
        posix_dlopen(c.as_ptr(), 2) // RTLD_NOW | RTLD_LOCAL
    };
    if module.is_null() {
        #[cfg(windows)]
        let detail = format!("Win32 error {}", unsafe { GetLastError() });
        #[cfg(unix)]
        let detail = unsafe {
            let err = posix_dlerror();
            if err.is_null() {
                "unknown error".to_string()
            } else {
                std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()
            }
        };
        set_dl_err(format!("dlopen('{path}') failed: {detail}"));
        return 0;
    }
    let handle = match dynamic_handles().lock() {
        Ok(mut handles) => handles.insert_library(module as usize),
        Err(_) => {
            #[cfg(windows)]
            unsafe {
                FreeLibrary(module);
            }
            #[cfg(unix)]
            unsafe {
                posix_dlclose(module);
            }
            set_dl_err("dlopen: dynamic handle table is unavailable".into());
            return 0;
        }
    };
    set_dl_err(String::new());
    handle
}

pub fn dlsym(lib: i64, sym: &str) -> i64 {
    let lease = match dynamic_handles()
        .lock()
        .ok()
        .and_then(|mut handles| handles.begin_library_call(lib))
    {
        Some(lease) => lease,
        None => {
            set_dl_err("dlsym: invalid, closed, or stale library handle".into());
            return 0;
        }
    };
    let module = lease.pointer as *mut c_void;
    let c = match CString::new(sym) {
        Ok(c) => c,
        Err(_) => {
            set_dl_err("dlsym: symbol name contains interior NUL".into());
            return 0;
        }
    };
    #[cfg(windows)]
    let pointer = unsafe { GetProcAddress(module, c.as_ptr()) };
    #[cfg(unix)]
    let pointer = unsafe {
        posix_dlerror();
        let ptr = posix_dlsym(module, c.as_ptr());
        let err = posix_dlerror();
        if !err.is_null() {
            let detail = std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned();
            set_dl_err(format!("dlsym('{sym}') failed: {detail}"));
            return 0;
        }
        ptr
    };
    #[cfg(windows)]
    if pointer.is_null() {
        set_dl_err(format!("dlsym('{sym}') failed (Win32 error {})", unsafe {
            GetLastError()
        }));
        return 0;
    }
    let token = match dynamic_handles().lock() {
        Ok(mut handles) => {
            if handles.library(lib).is_some() {
                handles.insert_symbol(lib, pointer as usize)
            } else {
                set_dl_err("dlsym: library was closed while resolving the symbol".into());
                return 0;
            }
        }
        Err(_) => {
            set_dl_err("dlsym: dynamic handle table is unavailable".into());
            return 0;
        }
    };
    set_dl_err(String::new());
    token
}

pub fn dlclose(lib: i64) -> bool {
    let close_result = match dynamic_handles()
        .lock()
        .ok()
        .and_then(|mut handles| handles.remove_library(lib))
    {
        Some(module) => module,
        None => {
            set_dl_err("dlclose: invalid, closed, or stale library handle".into());
            return false;
        }
    };
    let Some(module) = close_result else {
        // A call is still executing from this library. Its generation is
        // invalidated now; the last call lease unloads it after returning.
        set_dl_err(String::new());
        return true;
    };
    #[cfg(windows)]
    let closed = unsafe { FreeLibrary(module as *mut c_void) != 0 };
    #[cfg(unix)]
    let closed = unsafe { posix_dlclose(module as *mut c_void) == 0 };
    if closed {
        set_dl_err(String::new());
        true
    } else {
        #[cfg(windows)]
        let detail = format!("Win32 error {}", unsafe { GetLastError() });
        #[cfg(unix)]
        let detail = unsafe {
            let err = posix_dlerror();
            if err.is_null() {
                "unknown error".to_string()
            } else {
                std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()
            }
        };
        set_dl_err(format!("dlclose failed: {detail}"));
        false
    }
}

pub fn call_raw_ptr(fn_ptr: i64, words: &[i64], ret_kind: i64) -> Result<Value, String> {
    let _extern_call = crate::ffi_callbacks::enter_extern_call();
    if !(0..=3).contains(&ret_kind) {
        return Err(
            "cffi.call_raw: ret_kind must be 0 (word), 1 (f64), 2 (f32), or 3 (void)".into(),
        );
    }
    if let Some((arity, is_void)) = crate::ffi_callbacks::raw_signature(fn_ptr) {
        if words.len() != arity {
            return Err(format!(
                "cffi.call_raw: callback expects {arity} arguments, got {}",
                words.len()
            ));
        }
        let result_matches = if is_void {
            ret_kind == 3
        } else {
            ret_kind == 0
        };
        if !result_matches {
            return Err(if is_void {
                "cffi.call_raw: void callback requires ret_kind 3".into()
            } else {
                "cffi.call_raw: integer or pointer callback requires ret_kind 0".into()
            });
        }
        return match crate::ffi_callbacks::invoke_raw(fn_ptr, words) {
            Some(crate::ffi_callbacks::RawCallbackResult::Word(result)) => Ok(Value::Int(result)),
            Some(crate::ffi_callbacks::RawCallbackResult::Void) => Ok(Value::Nil),
            None => Err("cffi.call_raw: callback thunk is unavailable".into()),
        };
    }
    let lease = dynamic_handles()
        .lock()
        .ok()
        .and_then(|mut handles| handles.begin_symbol_call(fn_ptr))
        .ok_or_else(|| {
            format!("cffi.call_raw: invalid, closed, or stale symbol handle ({fn_ptr})")
        })?;
    let raw_fn = lease.pointer;
    if raw_fn == 0 {
        return Err("cffi.call_raw: null function pointer".into());
    }
    if words.len() > 16 {
        return Err("cffi.call_raw: max 16 arguments".into());
    }
    crate::ffi_callbacks::pin_active_callbacks_for_library(lease.library_handle)?;
    reset_os_error();
    #[cfg(windows)]
    let (rax, out_xmm) = {
        let mut padded = [0i64; 16];
        for (i, w) in words.iter().enumerate() {
            padded[i] = *w;
        }
        let mut out_xmm: i64 = 0;
        let rax = unsafe {
            lumen_ffi_trampoline(
                raw_fn as *mut c_void,
                padded.as_ptr(),
                words.len() as i64,
                &mut out_xmm,
            )
        };
        (rax, out_xmm)
    };
    #[cfg(unix)]
    let (rax, out_xmm) = {
        let mut gp = [0i64; 8];
        let mut fp = [0i64; 8];
        let mut stk = [0i64; 16];
        let max_gp = if cfg!(target_arch = "aarch64") { 8 } else { 6 };
        for (i, &w) in words.iter().take(max_gp).enumerate() {
            gp[i] = w;
        }
        for (i, &w) in words.iter().take(8).enumerate() {
            fp[i] = w;
        }
        let mut nstk = 0usize;
        for &w in words.iter().skip(max_gp) {
            stk[nstk] = w;
            nstk += 1;
        }
        let mut extra = [0i64; 3];
        #[cfg(target_arch = "x86_64")]
        let rax = unsafe {
            lumen_ffi_sysv_regs(
                raw_fn as *mut c_void,
                gp.as_ptr(),
                fp.as_ptr(),
                words.len().min(8) as i64,
                stk.as_ptr(),
                nstk as i64,
                extra.as_mut_ptr(),
            )
        };
        #[cfg(target_arch = "aarch64")]
        let rax = unsafe {
            lumen_ffi_aapcs64_regs(
                raw_fn as *mut c_void,
                gp.as_ptr(),
                fp.as_ptr(),
                std::ptr::null_mut(),
                stk.as_ptr(),
                nstk as i64,
                extra.as_mut_ptr(),
            )
        };
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let rax = 0i64;
        (rax, extra[1])
    };
    capture_os_error();
    Ok(match ret_kind {
        1 => Value::Float(decode_float_return(out_xmm, 64)),
        2 => Value::Float(decode_float_return(out_xmm, 32)),
        3 => Value::Nil,
        _ => Value::Int(rax),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn pinned_internal_symbol_survives_public_library_close() {
        let pointer = unsafe { resolve_pinned_symbol("libc.so.6", "getpid") }.unwrap();
        let getpid =
            unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(pointer) };
        let library = dlopen("libc.so.6");
        assert_ne!(library, 0, "{}", last_dl_error());
        let token = dlsym(library, "getpid");
        assert_ne!(token, 0, "{}", last_dl_error());
        assert_ne!(token as usize, pointer as usize);
        assert!(dlclose(library), "{}", last_dl_error());
        assert!(call_raw_ptr(token, &[], 0).is_err());
        assert_eq!(unsafe { getpid() } as u32, std::process::id());
    }

    #[cfg(unix)]
    #[test]
    fn posix_null_symbol_is_distinct_from_loader_error() {
        assert_eq!(posix_symbol_outcome(std::ptr::null_mut(), None), Ok(None));
        assert_eq!(
            posix_symbol_outcome(std::ptr::null_mut(), Some("undefined symbol".into())),
            Err("undefined symbol".into())
        );
        let pointer = 1usize as *mut c_void;
        assert_eq!(posix_symbol_outcome(pointer, None), Ok(Some(pointer)));
    }

    #[test]
    fn typed_callable_lookup_reports_valid_null_separately() {
        let error =
            require_typed_callable_symbol(Ok(None), "fixture.so", "null_symbol").unwrap_err();
        assert!(error.contains("resolved to NULL"));
        assert!(!error.contains("lookup failed"));
    }

    #[test]
    fn raw_calls_reject_invalid_return_kinds_before_symbol_lookup() {
        let error = match call_raw_ptr(0, &[], 4) {
            Err(error) => error,
            Ok(_) => panic!("invalid return kind unexpectedly succeeded"),
        };
        assert!(error.contains("ret_kind must be 0"), "{error}");
    }

    #[test]
    fn raw_callback_calls_validate_arity_and_return_kind_before_entry() {
        let _engine = crate::ffi_callbacks::enter_engine();
        let _scope =
            crate::ffi_callbacks::enter_scope(std::ptr::null_mut(), panicking_callback_runner);
        let callback =
            crate::ffi_callbacks::register(panicking_callback_value(), Some("i64()")).unwrap();
        let Value::Int(pointer) = callback else {
            unreachable!()
        };
        let wrong_arity = match call_raw_ptr(pointer, &[1], 0) {
            Err(error) => error,
            Ok(_) => panic!("wrong callback arity unexpectedly succeeded"),
        };
        assert!(wrong_arity.contains("callback expects 0 arguments"));
        let wrong_return = match call_raw_ptr(pointer, &[], 1) {
            Err(error) => error,
            Ok(_) => panic!("wrong callback return kind unexpectedly succeeded"),
        };
        assert!(wrong_return.contains("requires ret_kind 0"));
        assert_eq!(crate::ffi_callbacks::take_error(), None);
        assert!(crate::ffi_callbacks::free(pointer));
    }

    #[test]
    fn dynamic_handles_defer_close_until_calls_and_callbacks_release() {
        let mut handles = DynamicHandles::new();
        let library = handles.insert_library(0x1234);
        let symbol = handles.insert_symbol(library, 0x5678);
        let lease = handles.begin_symbol_call(symbol).unwrap();
        let index = handles.pin_callbacks(library, 2).unwrap();
        assert_eq!(index, lease.library_index);

        assert_eq!(handles.remove_library(library), Some(None));
        assert_eq!(handles.end_symbol_call(index), None);
        assert_eq!(handles.unpin_callbacks(index, 1), None);
        assert_eq!(handles.unpin_callbacks(index, 1), Some(0x1234));
        assert_eq!(handles.remove_library(library), None);
    }

    #[test]
    fn dynamic_handles_reject_stale_values_and_defer_close_until_calls_finish() {
        let mut handles = DynamicHandles::new();
        let library = handles.insert_library(0x1234);
        let symbol = handles.insert_symbol(library, 0x5678);
        assert!(library > 0 && symbol > 0);
        let lease = handles.begin_symbol_call(symbol).unwrap();
        assert_eq!(lease.pointer, 0x5678);

        assert_eq!(handles.remove_library(library), Some(None));
        assert_eq!(handles.library(library), None);
        assert!(handles.begin_symbol_call(symbol).is_none());
        assert_eq!(handles.end_symbol_call(lease.library_index), Some(0x1234));
        assert_eq!(handles.remove_library(library), None);

        let replacement = handles.insert_library(0x9abc);
        assert_ne!(replacement, library);
        assert_eq!(handles.library(replacement), Some(0x9abc));
    }

    fn panicking_callback_runner(
        _ctx: *mut (),
        _callable: &Value,
        _args: &[Value],
    ) -> Result<Value, String> {
        panic!("callback panic probe");
    }

    fn panicking_callback_value() -> Value {
        Value::Func(
            std::rc::Rc::new(crate::ast::FnDef {
                name: "panic_callback".into(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret: Type::Nil,
                body: Vec::new(),
                exported: false,
                is_pub: false,
                is_method: false,
                is_unsafe: false,
                fallible: false,
                attrs: Vec::new(),
                abi: None,
                is_async: false,
                line: 0,
            }),
            std::rc::Rc::new(Vec::new()),
        )
    }

    #[test]
    fn interpreter_callback_contains_rust_panics() {
        let _ = take_callback_error();
        let callback = panicking_callback_value();
        INTERP_CB_FNS.with(|slots| slots.borrow_mut()[0] = Some(callback.clone()));
        INTERP_CB_F64_FNS.with(|slots| slots.borrow_mut()[0] = Some(callback));
        let _scope = enter_interp_cb_scope(std::ptr::null_mut(), panicking_callback_runner);

        assert_eq!(interp_i64_thunk::<0>(0, 0, 0, 0, 0, 0, 0, 0), 0);
        assert_eq!(
            take_callback_error().as_deref(),
            Some("panic in interpreter callback: callback panic probe")
        );
        assert_eq!(take_callback_error(), None);

        assert_eq!(
            interp_f64_thunk::<0>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            0.0
        );
        assert_eq!(
            take_callback_error().as_deref(),
            Some("panic in interpreter callback: callback panic probe")
        );
        INTERP_CB_FNS.with(|slots| slots.borrow_mut()[0] = None);
        INTERP_CB_F64_FNS.with(|slots| slots.borrow_mut()[0] = None);
    }

    #[cfg(windows)]
    #[inline(never)]
    unsafe extern "system" fn win64_stack_walk_probe() -> i64 {
        let mut frames = [std::ptr::null_mut::<c_void>(); 16];
        RtlCaptureStackBackTrace(
            0,
            frames.len() as u32,
            frames.as_mut_ptr(),
            std::ptr::null_mut(),
        ) as i64
    }

    #[cfg(windows)]
    #[test]
    fn win64_trampoline_supports_stack_walks() {
        let args = [0i64; 16];
        let mut out_xmm = 0i64;
        let depth = unsafe {
            lumen_ffi_trampoline(
                win64_stack_walk_probe as *const () as *mut c_void,
                args.as_ptr(),
                0,
                &mut out_xmm,
            )
        };
        assert!(
            depth >= 3,
            "stack walk stopped inside the Win64 trampoline (captured {depth} frames)"
        );
    }

    #[test]
    fn f32_argument_uses_single_precision_bits() {
        let ty = Type::Named("f32".into());
        let mut pin = Vec::new();
        let buffers = std::collections::HashMap::new();
        let word = val_word(&Value::Float(1.5), float_width(&ty), &mut pin, &buffers).unwrap();
        assert_eq!(word as u32, 1.5f32.to_bits());
        assert_eq!((word as u64) >> 32, 0);
    }

    #[test]
    fn f64_argument_keeps_double_precision_bits() {
        let ty = Type::Named("f64".into());
        let mut pin = Vec::new();
        let buffers = std::collections::HashMap::new();
        let word = val_word(&Value::Float(1.5), float_width(&ty), &mut pin, &buffers).unwrap();
        assert_eq!(word as u64, 1.5f64.to_bits());
    }

    #[test]
    fn f32_return_reads_low_word_from_xmm() {
        assert_eq!(decode_float_return(1.5f32.to_bits() as i64, 32), 1.5);
    }
}
