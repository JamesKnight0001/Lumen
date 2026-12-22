//! Finding C libraries and their functions.

use super::*;

/// `extern "C":` names no library: a native build finds the function in the C
/// library it links. Windows has two C runtimes: the first is complete except
/// for functions its headers define inline, such as `printf`.
#[cfg(windows)]
pub(super) const C_LIBRARIES: [&str; 2] = ["ucrtbase.dll", "msvcrt.dll"];

#[cfg(windows)]
pub(super) unsafe fn open_typed_library(library: &str, _name: *const c_char) -> *mut c_void {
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
pub(super) unsafe fn open_typed_library(library: &str, name: *const c_char) -> *mut c_void {
    posix_dlerror();
    // A null name is the running program with the C library it uses.
    let name = if library.is_empty() { std::ptr::null() } else { name };
    posix_dlopen(name, 2) // RTLD_NOW | RTLD_LOCAL
}

pub(super) unsafe fn close_typed_library(module: *mut c_void) {
    #[cfg(windows)]
    {
        let _ = FreeLibrary(module);
    }
    #[cfg(unix)]
    {
        let _ = posix_dlclose(module);
    }
}

pub(super) unsafe fn typed_symbol(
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
pub(super) fn posix_symbol_outcome(
    symbol: *mut c_void,
    error: Option<String>,
) -> Result<Option<*mut c_void>, String> {
    match error {
        Some(error) => Err(error),
        None => Ok((!symbol.is_null()).then_some(symbol)),
    }
}

pub(super) fn require_typed_callable_symbol(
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

pub(super) unsafe fn resolve_typed_symbol(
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
