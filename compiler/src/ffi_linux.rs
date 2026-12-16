//! Linux shared-library loading and typed interpreter FFI through libffi.
//! Uses the System V AMD64 ABI for scalar and pointer calls.

use crate::ast::{ExternFn, Type};
use crate::interp::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::sync::{Mutex, OnceLock};

#[link(name = "dl")]
#[link(name = "ffi")]
extern "C" {
    #[link_name = "dlopen"]
    fn c_dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    #[link_name = "dlsym"]
    fn c_dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    #[link_name = "dlclose"]
    fn c_dlclose(handle: *mut c_void) -> c_int;
    #[link_name = "dlerror"]
    fn c_dlerror() -> *const c_char;
}

#[repr(C)]
struct FfiType {
    size: usize,
    alignment: u16,
    kind: u16,
    elements: *mut *mut FfiType,
}
#[repr(C)]
struct FfiCif {
    abi: c_uint,
    nargs: c_uint,
    arg_types: *mut *mut FfiType,
    ret_type: *mut FfiType,
    bytes: c_uint,
    flags: c_uint,
}
extern "C" {
    static mut ffi_type_void: FfiType;
    static mut ffi_type_uint8: FfiType;
    static mut ffi_type_sint8: FfiType;
    static mut ffi_type_uint16: FfiType;
    static mut ffi_type_sint16: FfiType;
    static mut ffi_type_uint32: FfiType;
    static mut ffi_type_sint32: FfiType;
    static mut ffi_type_uint64: FfiType;
    static mut ffi_type_sint64: FfiType;
    static mut ffi_type_float: FfiType;
    static mut ffi_type_double: FfiType;
    static mut ffi_type_pointer: FfiType;
    fn ffi_prep_cif(
        cif: *mut FfiCif,
        abi: c_uint,
        nargs: c_uint,
        ret: *mut FfiType,
        args: *mut *mut FfiType,
    ) -> c_int;
    fn ffi_call(
        cif: *mut FfiCif,
        function: *mut c_void,
        result: *mut c_void,
        args: *mut *mut c_void,
    );
}
const FFI_UNIX64: c_uint = 2;
const FFI_OK: c_int = 0;

thread_local! {
    static LAST_DL_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_error(message: String) {
    LAST_DL_ERROR.with(|last| *last.borrow_mut() = message);
}

fn take_dl_error(operation: &str) {
    let error = unsafe { c_dlerror() };
    if error.is_null() {
        set_error(format!("{operation} failed without a loader diagnostic"));
    } else {
        let detail = unsafe { CStr::from_ptr(error) }.to_string_lossy();
        set_error(format!("{operation}: {detail}"));
    }
}

/// Return the most recent dynamic-loader diagnostic for the calling thread.
pub fn last_dl_error() -> String {
    LAST_DL_ERROR.with(|last| last.borrow().clone())
}

/// Load a shared object with immediate symbol resolution and local visibility.
pub fn dlopen(path: &str) -> i64 {
    let path = match CString::new(path) {
        Ok(path) => path,
        Err(_) => {
            set_error("dlopen: library path contains an interior NUL byte".into());
            return 0;
        }
    };
    unsafe {
        c_dlerror();
    } // Clear any prior diagnostic before this operation.
    let handle = unsafe { c_dlopen(path.as_ptr(), 2) }; // RTLD_NOW | RTLD_LOCAL
    if handle.is_null() {
        take_dl_error("dlopen");
        0
    } else {
        set_error(String::new());
        handle as i64
    }
}

/// Resolve an exported symbol from a handle returned by [`dlopen`].
pub fn dlsym(handle: i64, symbol: &str) -> i64 {
    if handle == 0 {
        set_error("dlsym: null library handle".into());
        return 0;
    }
    let symbol = match CString::new(symbol) {
        Ok(symbol) => symbol,
        Err(_) => {
            set_error("dlsym: symbol name contains an interior NUL byte".into());
            return 0;
        }
    };
    unsafe {
        c_dlerror();
    }
    let address = unsafe { c_dlsym(handle as *mut c_void, symbol.as_ptr()) };
    let error = unsafe { c_dlerror() };
    if !error.is_null() {
        let detail = unsafe { CStr::from_ptr(error) }.to_string_lossy();
        set_error(format!("dlsym: {detail}"));
        0
    } else {
        set_error(String::new());
        address as i64
    }
}

/// Release a handle returned by [`dlopen`].
pub fn dlclose(handle: i64) -> bool {
    if handle == 0 {
        set_error("dlclose: null library handle".into());
        return false;
    }
    unsafe {
        c_dlerror();
    }
    if unsafe { c_dlclose(handle as *mut c_void) } == 0 {
        set_error(String::new());
        true
    } else {
        take_dl_error("dlclose");
        false
    }
}

// Typed extern declarations have program lifetime. Keep their shared objects
// loaded so pointers returned by a call remain valid after the call returns.
fn extern_symbol(library: &str, symbol: &str) -> Result<i64, String> {
    static LIBRARIES: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    let libraries = LIBRARIES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut libraries = libraries.lock().unwrap();
    if let Some(handle) = libraries.get(library).copied() {
        let address = dlsym(handle, symbol);
        return if address == 0 {
            Err(last_dl_error())
        } else {
            Ok(address)
        };
    }

    let handle = dlopen(library);
    if handle == 0 {
        return Err(last_dl_error());
    }
    let address = dlsym(handle, symbol);
    if address == 0 {
        let error = last_dl_error();
        dlclose(handle);
        set_error(error.clone());
        return Err(error);
    }
    libraries.insert(library.to_owned(), handle);
    Ok(address)
}

unsafe fn ffi_type(ty: &Type) -> Result<*mut FfiType, String> {
    Ok(match ty {
        Type::Ptr(_) => std::ptr::addr_of_mut!(ffi_type_pointer),
        Type::Nil => std::ptr::addr_of_mut!(ffi_type_void),
        Type::Named(n) => match n.as_str() {
            "bool" | "u8" => std::ptr::addr_of_mut!(ffi_type_uint8),
            "i8" => std::ptr::addr_of_mut!(ffi_type_sint8),
            "u16" => std::ptr::addr_of_mut!(ffi_type_uint16),
            "i16" => std::ptr::addr_of_mut!(ffi_type_sint16),
            "u32" => std::ptr::addr_of_mut!(ffi_type_uint32),
            "i32" => std::ptr::addr_of_mut!(ffi_type_sint32),
            "u64" => std::ptr::addr_of_mut!(ffi_type_uint64),
            "i64" | "int" => std::ptr::addr_of_mut!(ffi_type_sint64),
            "f32" => std::ptr::addr_of_mut!(ffi_type_float),
            "f64" => std::ptr::addr_of_mut!(ffi_type_double),
            "str" | "ptr" => std::ptr::addr_of_mut!(ffi_type_pointer),
            other => return Err(format!("FFI: Linux interpreter does not support C type '{other}' by value")),
        },
        _ => return Err("FFI: Linux interpreter supports scalar and pointer C types; aggregate-by-value types are unsupported".into()),
    })
}

fn numeric(value: &Value) -> Result<f64, String> {
    match value {
        Value::Int(n) => Ok(*n as f64),
        Value::Bool(b) => Ok(*b as u8 as f64),
        Value::Float(f) => Ok(*f),
        _ => Err("FFI: expected a numeric argument".into()),
    }
}

fn as_word<'a>(
    value: &'a Value,
    ty: &Type,
    strings: &mut Vec<CString>,
    buffers: &mut Vec<(usize, std::cell::RefMut<'a, Vec<u8>>)>,
) -> Result<u64, String> {
    let name = match ty {
        Type::Named(n) => n.as_str(),
        Type::Ptr(_) => "ptr",
        _ => return Err("FFI: unsupported argument type".into()),
    };
    Ok(match name {
        "f32" => (numeric(value)? as f32).to_bits() as u64,
        "f64" => numeric(value)?.to_bits(),
        "i8" => numeric(value)? as i8 as u64,
        "u8" | "bool" => numeric(value)? as u8 as u64,
        "i16" => numeric(value)? as i16 as u64,
        "u16" => numeric(value)? as u16 as u64,
        "i32" => numeric(value)? as i32 as u64,
        "u32" => numeric(value)? as u32 as u64,
        "u64" => numeric(value)? as u64,
        "i64" | "int" => numeric(value)? as i64 as u64,
        "str" => match value {
            Value::Str(s) => {
                let c =
                    CString::new(s.as_str()).map_err(|_| "FFI: string contains an interior NUL")?;
                let p = c.as_ptr() as u64;
                strings.push(c);
                p
            }
            _ => return Err("FFI: str argument requires a Lumen string".into()),
        },
        "ptr" => match value {
            Value::Nil => 0,
            Value::Int(n) => *n as u64,
            Value::Bool(b) => *b as u64,
            Value::Str(s) => {
                let c = CString::new(s.as_str())
                    .map_err(|_| "FFI: string pointer contains an interior NUL")?;
                let p = c.as_ptr() as u64;
                strings.push(c);
                p
            }
            Value::CBuf(b) => {
                // C may write through this pointer. Keep an exclusive borrow
                // for the call, and reuse it when a buffer appears twice.
                let key = std::rc::Rc::as_ptr(b) as usize;
                if let Some((_, guard)) = buffers.iter_mut().find(|(owner, _)| *owner == key) {
                    guard.as_mut_ptr() as u64
                } else {
                    let mut guard = b
                        .try_borrow_mut()
                        .map_err(|_| "FFI: buffer is already borrowed")?;
                    let p = guard.as_mut_ptr() as u64;
                    buffers.push((key, guard));
                    p
                }
            }
            _ => {
                return Err(
                    "FFI: pointer argument requires nil, an integer address, string, or cbuf"
                        .into(),
                )
            }
        },
        other => return Err(format!("FFI: unsupported C argument type '{other}'")),
    })
}

unsafe fn ffi_invoke(
    function: *mut c_void,
    arg_types: &mut [*mut FfiType],
    values: &mut [u64],
    ret_type: *mut FfiType,
) -> Result<u64, String> {
    let mut cif = std::mem::MaybeUninit::<FfiCif>::uninit();
    let status = ffi_prep_cif(
        cif.as_mut_ptr(),
        FFI_UNIX64,
        arg_types.len() as c_uint,
        ret_type,
        arg_types.as_mut_ptr(),
    );
    if status != FFI_OK {
        return Err("FFI: libffi rejected the call signature".into());
    }
    let mut cif = cif.assume_init();
    let mut result = 0u64;
    let mut argv: Vec<*mut c_void> = values.iter_mut().map(|v| (v as *mut u64).cast()).collect();
    ffi_call(
        &mut cif,
        function,
        (&mut result as *mut u64).cast(),
        argv.as_mut_ptr(),
    );
    Ok(result)
}

fn decode_return(bits: u64, ty: &Type) -> Value {
    match ty {
        Type::Nil => Value::Nil,
        Type::Named(n) if n == "f32" => Value::Float(f32::from_bits(bits as u32) as f64),
        Type::Named(n) if n == "f64" => Value::Float(f64::from_bits(bits)),
        Type::Named(n) if n == "bool" => Value::Bool(bits as u8 != 0),
        Type::Named(n) if n == "u8" => Value::Int(bits as u8 as i64),
        Type::Named(n) if n == "i8" => Value::Int(bits as i8 as i64),
        Type::Named(n) if n == "u16" => Value::Int(bits as u16 as i64),
        Type::Named(n) if n == "i16" => Value::Int(bits as i16 as i64),
        Type::Named(n) if n == "u32" => Value::Int(bits as u32 as i64),
        Type::Named(n) if n == "i32" => Value::Int(bits as i32 as i64),
        Type::Ptr(_) => Value::Int(crate::ast::wrap48(bits as i64)),
        Type::Named(n) if n == "ptr" => Value::Int(crate::ast::wrap48(bits as i64)),
        _ => Value::Int(crate::ast::wrap48(bits as i64)),
    }
}

pub fn call_dll(spec: &(String, ExternFn), args: &[Value]) -> Result<Value, String> {
    let (library, function) = spec;
    if args.len() != function.params.len() {
        return Err(format!(
            "FFI: {} expects {} arguments, got {}",
            function.name,
            function.params.len(),
            args.len()
        ));
    }
    let symbol = extern_symbol(library, &function.name)?;
    (|| {
        let mut types = Vec::with_capacity(args.len());
        let mut values = Vec::with_capacity(args.len());
        let mut strings = Vec::new();
        let mut buffers = Vec::new();
        for (value, param) in args.iter().zip(&function.params) {
            types.push(unsafe { ffi_type(&param.ty)? });
            values.push(as_word(value, &param.ty, &mut strings, &mut buffers)?);
        }
        let ret_type = unsafe { ffi_type(&function.ret)? };
        let bits = unsafe { ffi_invoke(symbol as *mut c_void, &mut types, &mut values, ret_type)? };
        Ok(decode_return(bits, &function.ret))
    })()
}

pub fn call_raw_ptr(function: i64, words: &[i64], ret_kind: i64) -> Result<Value, String> {
    if function == 0 {
        return Err("cffi.call_raw: null function pointer".into());
    }
    if words.len() > 16 {
        return Err("cffi.call_raw: max 16 arguments".into());
    }
    let mut types = vec![std::ptr::addr_of_mut!(ffi_type_sint64); words.len()];
    let mut values: Vec<u64> = words.iter().map(|word| *word as u64).collect();
    let ret = match ret_kind {
        1 => std::ptr::addr_of_mut!(ffi_type_double),
        2 => std::ptr::addr_of_mut!(ffi_type_float),
        3 => std::ptr::addr_of_mut!(ffi_type_void),
        _ => std::ptr::addr_of_mut!(ffi_type_sint64),
    };
    let bits = unsafe { ffi_invoke(function as *mut c_void, &mut types, &mut values, ret)? };
    Ok(match ret_kind {
        1 => Value::Float(f64::from_bits(bits)),
        2 => Value::Float(f32::from_bits(bits as u32) as f64),
        3 => Value::Nil,
        _ => Value::Int(crate::ast::wrap48(bits as i64)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loads_symbols_and_calls_system_v_functions() {
        let lib = dlopen("libc.so.6");
        assert_ne!(lib, 0, "{}", last_dl_error());
        let getpid = dlsym(lib, "getpid");
        assert_ne!(getpid, 0, "{}", last_dl_error());
        let pid = call_raw_ptr(getpid, &[], 0).unwrap();
        assert!(matches!(pid, Value::Int(n) if n > 0));
        assert!(dlclose(lib));
    }

    #[test]
    fn calls_mixed_system_v_float_and_integer_arguments() {
        let function = ExternFn {
            name: "ldexp".into(),
            params: vec![
                crate::ast::Param {
                    name: "x".into(),
                    ty: Type::Named("f64".into()),
                    default: None,
                    is_restrict: false,
                },
                crate::ast::Param {
                    name: "exp".into(),
                    ty: Type::Named("i64".into()),
                    default: None,
                    is_restrict: false,
                },
            ],
            ret: Type::Named("f64".into()),
        };
        let result = call_dll(
            &("libm.so.6".into(), function),
            &[Value::Float(1.5), Value::Int(3)],
        )
        .expect("ldexp FFI call");
        assert!(matches!(result, Value::Float(value) if value == 12.0));
    }

    #[test]
    fn failed_symbol_lookup_returns_loader_diagnostic_and_closes_new_handle() {
        let error = extern_symbol("libm.so.6", "lumen_symbol_that_does_not_exist")
            .expect_err("missing symbols must be rejected");
        assert!(error.contains("undefined symbol"), "{error}");
        assert!(last_dl_error().contains("undefined symbol"));
    }
}
