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

/// `extern "C":` names no library: a native build finds the function in the C
/// library it links. Windows has two C runtimes: the first is complete except
/// for functions its headers define inline, such as `printf`.
#[cfg(windows)]
const C_LIBRARIES: [&str; 2] = ["ucrtbase.dll", "msvcrt.dll"];

#[cfg(windows)]
unsafe fn open_typed_library(library: &str, _name: *const c_char) -> *mut c_void {
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    // Explicit relative paths are intentional loads. Resolve them before
    // using DLL_LOAD_DIR; bare DLL names keep the secure system search.
    let explicit_path = library.contains('/') || library.contains('\\');
    let resolved = if explicit_path {
        match std::path::Path::new(library).canonicalize() {
            Ok(path) => Some(path.to_string_lossy().into_owned()),
            Err(_) => {
                SetLastError(126);
                return std::ptr::null_mut();
            }
        }
    } else {
        None
    };
    let mut flags = LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    if resolved.is_some() || std::path::Path::new(library).is_absolute() {
        flags |= LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR;
    }
    let Some(name) = wide_path(resolved.as_deref().unwrap_or(library)) else {
        SetLastError(123); // ERROR_INVALID_NAME
        return std::ptr::null_mut();
    };
    LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), flags)
}

#[cfg(unix)]
unsafe fn open_typed_library(library: &str, name: *const c_char) -> *mut c_void {
    posix_dlerror();
    // A null name is the running program with the C library it uses.
    let name = if library.is_empty() { std::ptr::null() } else { name };
    posix_dlopen(name, 2) // RTLD_NOW | RTLD_LOCAL
}

unsafe fn close_typed_library(module: *mut c_void) {
    #[cfg(windows)]
    {
        let _ = FreeLibrary(module);
    }
    #[cfg(unix)]
    {
        let _ = posix_dlclose(module);
    }
}

unsafe fn typed_symbol(
    module: *mut c_void,
    name: *const c_char,
) -> Result<Option<*mut c_void>, String> {
    #[cfg(windows)]
    {
        let symbol = GetProcAddress(module, name);
        if symbol.is_null() {
            Err(format!(
                "GetProcAddress failed (Win32 error {})",
                GetLastError()
            ))
        } else {
            Ok(Some(symbol))
        }
    }
    #[cfg(unix)]
    {
        posix_dlerror();
        let symbol = posix_dlsym(module, name);
        let error = posix_dlerror();
        let error = if error.is_null() {
            None
        } else {
            Some(
                std::ffi::CStr::from_ptr(error)
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        posix_symbol_outcome(symbol, error)
    }
}

#[cfg(unix)]
fn posix_symbol_outcome(
    symbol: *mut c_void,
    error: Option<String>,
) -> Result<Option<*mut c_void>, String> {
    match error {
        Some(error) => Err(error),
        None => Ok((!symbol.is_null()).then_some(symbol)),
    }
}

fn require_typed_callable_symbol(
    lookup: Result<Option<*mut c_void>, String>,
    library: &str,
    symbol: &str,
) -> Result<*mut c_void, String> {
    match lookup {
        Ok(Some(pointer)) => Ok(pointer),
        Ok(None) => Err(format!(
            "FFI: symbol '{symbol}' in '{library}' resolved to NULL; cannot invoke it as a function"
        )),
        Err(detail) => Err(format!(
            "FFI: symbol '{symbol}' lookup failed in '{library}': {detail}"
        )),
    }
}

unsafe fn resolve_typed_symbol(
    library: &str,
    library_name: &CString,
    symbol_name: &CString,
) -> Result<*mut c_void, String> {
    #[cfg(windows)]
    if library.is_empty() {
        let found = C_LIBRARIES
            .iter()
            .find_map(|dll| resolve_typed_symbol(dll, &CString::new(*dll).ok()?, symbol_name).ok());
        return found.ok_or_else(|| {
            let name = symbol_name.to_string_lossy();
            format!("FFI: the C library has no function '{name}'; name the library that has it, as in extern \"C\" from \"name.dll\"")
        });
    }
    let key = typed_library_cache_key(library);
    let mut cache = dll_cache()
        .lock()
        .map_err(|_| "FFI: typed library cache is unavailable".to_string())?;
    if let Some(&module) = cache.get(&key) {
        return require_typed_callable_symbol(
            typed_symbol(module as *mut c_void, symbol_name.as_ptr()),
            library,
            &symbol_name.to_string_lossy(),
        );
    }

    let opened = open_typed_library(library, library_name.as_ptr());
    if opened.is_null() {
        #[cfg(windows)]
        let detail = format!("Win32 error {}", GetLastError());
        #[cfg(unix)]
        let detail = {
            let error = posix_dlerror();
            if error.is_null() {
                "unknown loader error".to_string()
            } else {
                std::ffi::CStr::from_ptr(error)
                    .to_string_lossy()
                    .into_owned()
            }
        };
        // Only the bare name is at fault here; a path that fails says why itself.
        let hint = if cfg!(windows) && !library.contains(['/', '\\']) {
            "; PATH is not searched, so give the DLL's path, as in from \"C:/lib/name.dll\""
        } else {
            ""
        };
        return Err(format!("FFI: could not load library '{library}': {detail}{hint}"));
    }
    let symbol = match require_typed_callable_symbol(
        typed_symbol(opened, symbol_name.as_ptr()),
        library,
        &symbol_name.to_string_lossy(),
    ) {
        Ok(symbol) => symbol,
        Err(error) => {
            close_typed_library(opened);
            return Err(error);
        }
    };

    #[cfg(windows)]
    let module = if let Some(&existing) = cache.values().find(|&&module| module == opened as usize)
    {
        close_typed_library(opened);
        existing
    } else {
        opened as usize
    };
    #[cfg(unix)]
    let module = opened as usize;
    cache.insert(key, module);
    Ok(symbol)
}

/// Resolve a callable address for an internal, statically typed API table.
///
/// A successfully resolved library is pinned by the typed library cache for
/// the remainder of the process. Public `cffi.dlclose` cannot invalidate this
/// pointer, because that API owns separate loader references and tokens.
///
/// # Safety
/// The caller must use the library's actual function signature and calling
/// convention when converting and invoking the returned address. This helper
/// is not the public `cffi.dlsym` API, whose result is an owned symbol token.
/// Only the unix TLS loader uses it.
#[cfg(unix)]
pub(crate) unsafe fn resolve_pinned_symbol(
    library: &str,
    symbol: &str,
) -> Result<*mut c_void, String> {
    let library_name =
        CString::new(library).map_err(|_| "FFI: library name has interior NUL".to_string())?;
    let symbol_name =
        CString::new(symbol).map_err(|_| "FFI: function name has interior NUL".to_string())?;
    resolve_typed_symbol(library, &library_name, &symbol_name)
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

const LIBRARY_HANDLE_KIND: u64 = 1;
const SYMBOL_HANDLE_KIND: u64 = 2;
const HANDLE_GENERATION_MASK: u32 = 0x0fff_ffff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HandleParts {
    kind: u64,
    index: usize,
    generation: u32,
}

fn encode_handle(kind: u64, index: usize, generation: u32) -> i64 {
    (((kind & 0xf) << 60)
        | (((generation & HANDLE_GENERATION_MASK) as u64) << 32)
        | (index as u64 + 1)) as i64
}

fn decode_handle(handle: i64) -> Option<HandleParts> {
    if handle <= 0 {
        return None;
    }
    let raw = handle as u64;
    let slot = raw as u32;
    if slot == 0 {
        return None;
    }
    Some(HandleParts {
        kind: raw >> 60,
        index: (slot - 1) as usize,
        generation: ((raw >> 32) as u32) & HANDLE_GENERATION_MASK,
    })
}

struct GenSlot<T> {
    generation: u32,
    value: Option<T>,
}

struct DynamicLibrary {
    module: usize,
    active_calls: usize,
    callback_pins: usize,
    closing: bool,
}

struct DynamicHandles {
    libraries: Vec<GenSlot<DynamicLibrary>>,
    free_libraries: Vec<usize>,
    symbols: Vec<GenSlot<(i64, usize)>>,
    free_symbols: Vec<usize>,
}

impl DynamicHandles {
    fn new() -> Self {
        Self {
            libraries: Vec::new(),
            free_libraries: Vec::new(),
            symbols: Vec::new(),
            free_symbols: Vec::new(),
        }
    }

    fn insert_library(&mut self, module: usize) -> i64 {
        let index = self.free_libraries.pop().unwrap_or_else(|| {
            self.libraries.push(GenSlot {
                generation: 1,
                value: None,
            });
            self.libraries.len() - 1
        });
        let slot = &mut self.libraries[index];
        slot.value = Some(DynamicLibrary {
            module,
            active_calls: 0,
            callback_pins: 0,
            closing: false,
        });
        encode_handle(LIBRARY_HANDLE_KIND, index, slot.generation)
    }

    fn library(&self, handle: i64) -> Option<usize> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get(parts.index)?;
        if slot.generation == parts.generation {
            slot.value
                .as_ref()
                .filter(|library| !library.closing)
                .map(|library| library.module)
        } else {
            None
        }
    }

    fn insert_symbol(&mut self, library: i64, pointer: usize) -> i64 {
        let index = self.free_symbols.pop().unwrap_or_else(|| {
            self.symbols.push(GenSlot {
                generation: 1,
                value: None,
            });
            self.symbols.len() - 1
        });
        let slot = &mut self.symbols[index];
        slot.value = Some((library, pointer));
        encode_handle(SYMBOL_HANDLE_KIND, index, slot.generation)
    }

    fn begin_library_call(&mut self, handle: i64) -> Option<DynamicCallLease> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.active_calls += 1;
        Some(DynamicCallLease {
            library_index: parts.index,
            library_handle: handle,
            pointer: library.module,
        })
    }

    fn symbol(&self, handle: i64) -> Option<(i64, usize)> {
        let parts = decode_handle(handle)?;
        if parts.kind != SYMBOL_HANDLE_KIND {
            return None;
        }
        let slot = self.symbols.get(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let (library, pointer) = slot.value.as_ref()?;
        self.library(*library)?;
        Some((*library, *pointer))
    }

    fn begin_symbol_call(&mut self, handle: i64) -> Option<DynamicCallLease> {
        let (library_handle, pointer) = self.symbol(handle)?;
        let parts = decode_handle(library_handle)?;
        let library_slot = self.libraries.get_mut(parts.index)?;
        if library_slot.generation != parts.generation {
            return None;
        }
        let library = library_slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.active_calls += 1;
        Some(DynamicCallLease {
            library_index: parts.index,
            library_handle,
            pointer,
        })
    }

    fn end_symbol_call(&mut self, library_index: usize) -> Option<usize> {
        let slot = self.libraries.get_mut(library_index)?;
        let library = slot.value.as_mut()?;
        library.active_calls = library.active_calls.saturating_sub(1);
        if library.closing && library.active_calls == 0 && library.callback_pins == 0 {
            let module = slot.value.take()?.module;
            self.free_libraries.push(library_index);
            Some(module)
        } else {
            None
        }
    }

    fn pin_callbacks(&mut self, handle: i64, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.callback_pins = library.callback_pins.checked_add(count)?;
        Some(parts.index)
    }

    fn unpin_callbacks(&mut self, library_index: usize, count: usize) -> Option<usize> {
        let slot = self.libraries.get_mut(library_index)?;
        let library = slot.value.as_mut()?;
        library.callback_pins = library.callback_pins.saturating_sub(count);
        if library.closing && library.active_calls == 0 && library.callback_pins == 0 {
            let module = slot.value.take()?.module;
            self.free_libraries.push(library_index);
            Some(module)
        } else {
            None
        }
    }

    fn remove_library(&mut self, handle: i64) -> Option<Option<usize>> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.closing = true;
        let module = if library.active_calls == 0 && library.callback_pins == 0 {
            Some(slot.value.take()?.module)
        } else {
            None
        };
        slot.generation = next_generation(slot.generation);
        if module.is_some() {
            self.free_libraries.push(parts.index);
        }
        for (index, symbol) in self.symbols.iter_mut().enumerate() {
            if symbol
                .value
                .as_ref()
                .is_some_and(|(library, _)| *library == handle)
            {
                symbol.value = None;
                symbol.generation = next_generation(symbol.generation);
                self.free_symbols.push(index);
            }
        }
        Some(module)
    }
}

struct DynamicCallLease {
    library_index: usize,
    library_handle: i64,
    pointer: usize,
}

impl Drop for DynamicCallLease {
    fn drop(&mut self) {
        let module = dynamic_handles()
            .lock()
            .ok()
            .and_then(|mut handles| handles.end_symbol_call(self.library_index));
        if let Some(module) = module {
            unsafe { close_typed_library(module as *mut c_void) };
        }
    }
}

fn next_generation(current: u32) -> u32 {
    let next = (current.wrapping_add(1)) & HANDLE_GENERATION_MASK;
    if next == 0 {
        1
    } else {
        next
    }
}

fn dynamic_handles() -> &'static std::sync::Mutex<DynamicHandles> {
    static HANDLES: std::sync::OnceLock<std::sync::Mutex<DynamicHandles>> =
        std::sync::OnceLock::new();
    HANDLES.get_or_init(|| std::sync::Mutex::new(DynamicHandles::new()))
}

fn callback_library_pins(
) -> &'static std::sync::Mutex<std::collections::HashMap<usize, std::collections::HashSet<usize>>> {
    static PINS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, std::collections::HashSet<usize>>>,
    > = std::sync::OnceLock::new();
    PINS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn pin_callback_libraries(
    library_handle: i64,
    callbacks: &[usize],
) -> Result<(), String> {
    if callbacks.is_empty() {
        return Ok(());
    }
    let parts = decode_handle(library_handle)
        .filter(|parts| parts.kind == LIBRARY_HANDLE_KIND)
        .ok_or_else(|| {
            "cffi.call_raw: invalid library handle while pinning callbacks".to_string()
        })?;
    let mut pins = callback_library_pins()
        .lock()
        .map_err(|_| "cffi.call_raw: callback library pin table is unavailable".to_string())?;
    let missing = callbacks
        .iter()
        .copied()
        .filter(|pointer| {
            !pins
                .get(pointer)
                .is_some_and(|libraries| libraries.contains(&parts.index))
        })
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    let mut handles = dynamic_handles()
        .lock()
        .map_err(|_| "cffi.call_raw: dynamic handle table is unavailable".to_string())?;
    let index = handles
        .pin_callbacks(library_handle, missing.len())
        .ok_or_else(|| "cffi.call_raw: library closed while pinning callbacks".to_string())?;
    for pointer in missing {
        pins.entry(pointer).or_default().insert(index);
    }
    Ok(())
}

pub(crate) fn release_callback_library_pins(callback: usize) {
    let libraries = callback_library_pins()
        .lock()
        .ok()
        .and_then(|mut pins| pins.remove(&callback))
        .unwrap_or_default();
    if libraries.is_empty() {
        return;
    }
    let modules = dynamic_handles().lock().ok().map(|mut handles| {
        libraries
            .into_iter()
            .filter_map(|index| handles.unpin_callbacks(index, 1))
            .collect::<Vec<_>>()
    });
    if let Some(modules) = modules {
        for module in modules {
            unsafe { close_typed_library(module as *mut c_void) };
        }
    }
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
// as CStrings in `pin` so their pointers stay valid until after the call.
/// Write a Lumen struct value into `out` with C struct `cst`'s layout, for a
/// by-value struct parameter. The kinds and conversions match
/// `lumen_ffi_struct_arg` in the native runtime.
fn pack_struct_value(
    cst: &crate::cabi::CStruct,
    v: &Value,
    out: &mut [u8],
    pin: &mut Vec<CString>,
    cbuf_ptrs: &std::collections::HashMap<usize, (usize, usize)>,
) -> Result<(), String> {
    let Value::Struct { name, fields } = v else {
        unreachable!()
    };
    let Some(desc) = cst.pack_fields() else {
        return Err(format!(
            "FFI: struct '{}' has nested, array or bitfield fields; pass it as a cffi.cbuf or pointer",
            cst.name
        ));
    };
    if **name != *cst.name {
        return Err(format!(
            "FFI: expected struct '{}', got '{}'",
            cst.name, name
        ));
    }
    let fields = fields.borrow();
    for (fname, off, kind) in desc {
        let fv = fields
            .iter()
            .find(|(k, _)| &**k == fname)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("FFI: struct '{}' has no field '{}'", cst.name, fname))?;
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
    pin: &mut Vec<CString>,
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
            let c = CString::new(s.as_str()).map_err(|_| "string has interior NUL")?;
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

        let mut pin: Vec<CString> = Vec::new();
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
                                        return Err(format!("FFI: cbuf for struct '{sn}' is too small ({} bytes, need {sz})", len));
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
                    words[wi] = val_word(v, width, &mut pin, &cbuf_ptrs)?;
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
                                        return Err(format!("FFI: cbuf for struct '{sn}' is too small ({} bytes, need {sz})", len));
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
                    return Err(format!("FFI: {}!{} returned NULL for str", lib, ef.name));
                }
                let text = std::ffi::CStr::from_ptr(rax as *const c_char)
                    .to_str()
                    .map_err(|_| {
                        format!("FFI: {}!{} returned invalid UTF-8 for str", lib, ef.name)
                    })?;
                Value::Str(std::rc::Rc::new(text.to_string()))
            }
            kind @ FfiType::Integer { .. } => Value::Int(
                kind.normalize_integer_return(rax)
                    .map_err(|error| format!("FFI: {}!{}: {error}", lib, ef.name))?,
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

pub type InterpRunnerFn = fn(*mut (), &Value, &[Value]) -> Result<Value, String>;

const fn empty_cb_slots() -> [Option<Value>; 32] {
    [const { None }; 32]
}

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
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
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static INTERP_CB_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn note_callback_error(e: String) {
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
    prev: Option<(*mut (), InterpRunnerFn)>,
    _bridge: crate::ffi_callbacks::HookGuard,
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
fn dispatch_interp_i64_cb(idx: usize, args_i: &[i64; 8]) -> i64 {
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

fn dispatch_interp_f64_cb(idx: usize, args_f: &[f64; 8]) -> f64 {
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

fn callback_panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string Rust panic payload".to_string()
    }
}

fn contain_callback_panic<T: Copy>(fallback: T, call: impl FnOnce() -> T) -> T {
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
extern "C" fn interp_i64_thunk<const IDX: usize>(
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

extern "C" fn interp_f64_thunk<const IDX: usize>(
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
const I64_THUNKS: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64) -> i64; 32] = [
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

const F64_THUNKS: [extern "C" fn(f64, f64, f64, f64, f64, f64, f64, f64) -> f64; 32] = [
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
