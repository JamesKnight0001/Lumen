//! Math functions of Windows for the compiler built with the GNU toolchain.
//!
//! The C library of that toolchain is linked into the program. Its `sin` and
//! `cos` are wrong for large numbers, and its `pow` and `exp` differ from those
//! of native Lumen programs. These functions take the place of the linked
//! ones, also for `f64::sin` and its siblings, and call `ucrtbase.dll`, which
//! belongs to Windows. `system_math.c` has the same list for native programs.

use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};

fn system_function(name: &CStr) -> *mut c_void {
    use crate::stdlib_l2b::win::{system_library, GetProcAddress};
    // SAFETY: the name ends with a zero, and the library stays loaded.
    let function = unsafe {
        let library = system_library("ucrtbase.dll");
        if library.is_null() { library } else { GetProcAddress(library, name.as_ptr()) }
    };
    if function.is_null() {
        eprintln!("lumen: ucrtbase.dll of Windows has no function {}", name.to_string_lossy());
        std::process::exit(1);
    }
    function
}

macro_rules! system_math {
    ($($name:ident($($x:ident),+);)*) => {$(
        #[no_mangle]
        extern "C" fn $name($($x: f64),+) -> f64 {
            static FUNCTION: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
            let mut known = FUNCTION.load(Ordering::Acquire);
            if known.is_null() {
                let name = concat!(stringify!($name), "\0").as_bytes();
                known = system_function(CStr::from_bytes_with_nul(name).unwrap_or_default());
                FUNCTION.store(known, Ordering::Release);
            }
            // SAFETY: the C standard gives the function this type.
            let function: extern "C" fn($(system_math!(@type $x)),+) -> f64 = unsafe { std::mem::transmute(known) };
            function($($x),+)
        }
    )*};
    (@type $x:ident) => { f64 };
}

system_math! {
    sin(x);
    cos(x);
    tan(x);
    asin(x);
    acos(x);
    atan(x);
    sinh(x);
    cosh(x);
    tanh(x);
    exp(x);
    expm1(x);
    log(x);
    log1p(x);
    log2(x);
    log10(x);
    cbrt(x);
    erf(x);
    erfc(x);
    pow(x, y);
    atan2(x, y);
    hypot(x, y);
}
