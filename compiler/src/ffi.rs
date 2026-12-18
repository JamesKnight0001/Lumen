//! Interpreter FFI for Windows (Win64) and Unix (SysV AMD64 & AAPCS64).
//! Loads shared libraries at runtime and invokes foreign functions through
//! zero-dependency hand-written `global_asm!` trampolines.
#![cfg(any(windows, unix))]

use crate::ast::{ExternFn, Type};
use crate::interp::Value;
use std::arch::global_asm;
use std::ffi::CString;
use std::os::raw::{c_char, c_void};

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    #[allow(dead_code)]
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn GetLastError() -> u32;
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

#[cfg(windows)]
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

#[cfg(windows)]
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
        let slice = if n > 0 { std::slice::from_raw_parts(args, n) } else { &[] };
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
        let slice = if n > 0 { std::slice::from_raw_parts(args, n) } else { &[] };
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
/// Write a Lumen struct value into `out` with C struct `cst`'s layout, for a
/// by-value struct parameter. The kinds and conversions match
/// `lumen_ffi_struct_arg` in the native runtime.
fn pack_struct_value(
    cst: &crate::cabi::CStruct,
    v: &Value,
    out: &mut [u8],
    pin: &mut Vec<CString>,
) -> Result<(), String> {
    let Value::Struct { name, fields } = v else { unreachable!() };
    let Some(desc) = cst.pack_fields() else {
        return Err(format!(
            "FFI: struct '{}' has nested, array or bitfield fields; pass it as a cffi.cbuf or pointer",
            cst.name
        ));
    };
    if **name != *cst.name {
        return Err(format!("FFI: expected struct '{}', got '{}'", cst.name, name));
    }
    let fields = fields.borrow();
    for (fname, off, kind) in desc {
        let fv = fields
            .iter()
            .find(|(k, _)| &**k == fname)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("FFI: struct '{}' has no field '{}'", cst.name, fname))?;
        let (word, width) = match kind {
            9 => (val_word(fv, Some(32), pin)?, 4),
            10 => (val_word(fv, Some(64), pin)?, 8),
            11 => ((val_word(fv, None, pin)? != 0) as i64, 1),
            1 | 2 => (val_word(fv, None, pin)?, 1),
            3 | 4 => (val_word(fv, None, pin)?, 2),
            5 | 6 => (val_word(fv, None, pin)?, 4),
            _ => (val_word(fv, None, pin)?, 8),
        };
        out[off..off + width].copy_from_slice(&word.to_le_bytes()[..width]);
    }
    Ok(())
}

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
            #[cfg(windows)]
            let m = LoadLibraryA(lib_c.as_ptr());
            #[cfg(unix)]
            let m = {
                posix_dlerror();
                posix_dlopen(lib_c.as_ptr(), 2) // RTLD_NOW | RTLD_LOCAL
            };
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
        #[cfg(windows)]
        let proc = GetProcAddress(module, fn_c.as_ptr());
        #[cfg(unix)]
        let proc = {
            posix_dlerror();
            posix_dlopen_sym(module, fn_c.as_ptr())
        };
        if proc.is_null() {
            return Err(format!("FFI: symbol '{}' not found in '{}'", ef.name, lib));
        }

        let mut pin: Vec<CString> = Vec::new();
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
                                Value::Struct { .. } => pack_struct_value(cst, v, &mut copy, &mut pin)?,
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
                    let width = float_width(&p.ty);
                    words[wi] = val_word(v, width, &mut pin)?;
                } else {
                    let width = match v {
                        Value::Float(_) => Some(64),
                        _ => None,
                    };
                    words[wi] = val_word(v, width, &mut pin)?;
                }
                wi += 1;
            }
            let mut out_xmm: i64 = 0;
            let rax = lumen_ffi_trampoline(proc, words.as_ptr(), wi as i64, &mut out_xmm);
            (rax, 0i64, out_xmm, 0i64)
        };

        #[cfg(unix)]
        let (rax, rdx_val, out_xmm, out_xmm1) = {
            let mut gp = [0i64; 8];
            let mut fp = [0i64; 8];
            let mut stk = [0i64; 32];
            let max_gp = if cfg!(target_arch = "aarch64") { 8usize } else { 6usize };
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
                if let Some(p) = ef.params.get(i) {
                    if let Type::Named(sn) = &p.ty {
                        if let Some(cst) = cabi.get(sn) {
                            let sz = cst.size;
                            let mut copy = vec![0u8; sz.max(16)];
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
                                Value::Struct { .. } => pack_struct_value(cst, v, &mut copy, &mut pin)?,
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
                    let width = float_width(&p.ty);
                    let w = val_word(v, width, &mut pin)?;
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
                    let w = val_word(v, width, &mut pin)?;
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
            return Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(out_vec))));
        }
        Ok(match &ef.ret {
            Type::Nil => Value::Nil,
            Type::Named(n) if n == "f16" => Value::Float(decode_float_return(
                if cfg!(windows) { rax } else { out_xmm },
                16,
            )),
            Type::Named(n) if n == "bf16" => Value::Float(decode_float_return(
                if cfg!(windows) { rax } else { out_xmm },
                17,
            )),
            Type::Named(n) if n == "f32" => Value::Float(decode_float_return(out_xmm, 32)),
            Type::Named(n) if n == "f64" => Value::Float(decode_float_return(out_xmm, 64)),
            Type::Ptr(_) | Type::FnPtr { .. } => Value::Int(rax),
            Type::Named(n) if matches!(n.as_str(), "ptr" | "i64" | "u64") => Value::Int(rax),
            // The bits above a narrow result are undefined in both C ABIs:
            // extend from the declared width, as the native backends do.
            Type::Named(n) if n == "bool" => Value::Bool(rax as u8 != 0),
            Type::Named(n) if n == "i8" => Value::Int(rax as i8 as i64),
            Type::Named(n) if n == "u8" => Value::Int(rax as u8 as i64),
            Type::Named(n) if n == "i16" => Value::Int(rax as i16 as i64),
            Type::Named(n) if n == "u16" => Value::Int(rax as u16 as i64),
            Type::Named(n) if n == "i32" => Value::Int(rax as i32 as i64),
            Type::Named(n) if n == "u32" => Value::Int(rax as u32 as i64),
            _ => Value::Int(crate::ast::wrap48(rax)),
        })
    }
}

#[cfg(unix)]
unsafe fn posix_dlopen_sym(module: *mut c_void, sym: *const c_char) -> *mut c_void {
    posix_dlsym(module, sym)
}

pub fn dlopen(path: &str) -> i64 {
    let Ok(c) = CString::new(path) else {
        set_dl_err("dlopen: library path contains interior NUL".into());
        return 0;
    };
    #[cfg(windows)]
    {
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
    #[cfg(unix)]
    unsafe {
        posix_dlerror();
        let h = posix_dlopen(c.as_ptr(), 2); // RTLD_NOW | RTLD_LOCAL
        if h.is_null() {
            let err = posix_dlerror();
            let detail = if err.is_null() {
                "unknown error".to_string()
            } else {
                std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()
            };
            set_dl_err(format!("dlopen('{path}') failed: {detail}"));
            0
        } else {
            set_dl_err(String::new());
            h as i64
        }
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
    #[cfg(windows)]
    {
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
    #[cfg(unix)]
    unsafe {
        posix_dlerror();
        let p = posix_dlsym(lib as *mut c_void, c.as_ptr());
        let err = posix_dlerror();
        if !err.is_null() {
            let detail = std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned();
            set_dl_err(format!("dlsym('{sym}') failed: {detail}"));
            0
        } else {
            set_dl_err(String::new());
            p as i64
        }
    }
}

pub fn dlclose(lib: i64) -> bool {
    if lib == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        unsafe { FreeLibrary(lib as *mut c_void) != 0 }
    }
    #[cfg(unix)]
    unsafe {
        posix_dlerror();
        if posix_dlclose(lib as *mut c_void) == 0 {
            set_dl_err(String::new());
            true
        } else {
            let err = posix_dlerror();
            let detail = if err.is_null() {
                "unknown error".to_string()
            } else {
                std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()
            };
            set_dl_err(format!("dlclose failed: {detail}"));
            false
        }
    }
}

pub fn call_raw_ptr(fn_ptr: i64, words: &[i64], ret_kind: i64) -> Result<Value, String> {
    if fn_ptr == 0 {
        return Err("cffi.call_raw: null function pointer".into());
    }
    if words.len() > 16 {
        return Err("cffi.call_raw: max 16 arguments".into());
    }
    #[cfg(windows)]
    let (rax, out_xmm) = {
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
                fn_ptr as *mut c_void,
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
                fn_ptr as *mut c_void,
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
    Ok(match ret_kind {
        1 => Value::Float(decode_float_return(out_xmm, 64)),
        2 => Value::Float(decode_float_return(out_xmm, 32)),
        3 => Value::Nil,
        _ => Value::Int(rax),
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
    /// The first error raised inside a callback since the last
    /// `cffi.callback_error()`, matching the native runtime's
    /// `lumen_cffi_callback_error`.
    static INTERP_CB_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn note_callback_error(e: String) {
    INTERP_CB_ERROR.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.is_none() {
            *slot = Some(e);
        }
    });
}

/// Return and clear the first pending callback error.
pub fn take_callback_error() -> Option<String> {
    INTERP_CB_ERROR.with(|c| c.borrow_mut().take())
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
        Ok(_) => 0,
        Err(e) => {
            note_callback_error(e);
            0
        }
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
        Ok(_) => 0.0,
        Err(e) => {
            note_callback_error(e);
            0.0
        }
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
