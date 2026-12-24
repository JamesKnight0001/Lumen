//! The math functions of C on Windows, for the interpreters.
//!
//! The static library of the MinGW toolchain has x87 versions of `sin` and
//! `cos` that are wrong for large numbers, and its `exp` and `pow` differ from
//! better ones in the last digits. `ucrtbase.dll` is a part of Windows. These
//! definitions come before the ones of the static library, so `f64::sin` and
//! the others use them. Compiled programs have the same in
//! `runtime/lumen_rt/math_windows.c`.
use crate::stdlib_l2b::win::{c_void, system_library, GetProcAddress};
use std::sync::atomic::{AtomicPtr, Ordering};

fn function(known: &AtomicPtr<c_void>, name: &str) -> *mut c_void {
    let f = known.load(Ordering::Relaxed);
    if !f.is_null() {
        return f;
    }
    // SAFETY: `name` ends with a zero byte, and the library is never unloaded.
    let f = unsafe {
        let library = system_library("ucrtbase.dll");
        if library.is_null() {
            library
        } else {
            GetProcAddress(library, name.as_ptr().cast())
        }
    };
    if f.is_null() {
        eprintln!("ucrtbase.dll of Windows has no function {}", name.trim_end_matches('\0'));
        std::process::exit(1);
    }
    known.store(f, Ordering::Relaxed);
    f
}

macro_rules! math {
    ($t:ty, $($name:ident($($x:ident),+)),+ $(,)?) => {$(
        #[no_mangle]
        extern "C" fn $name($($x: $t),+) -> $t {
            static KNOWN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
            let f = function(&KNOWN, concat!(stringify!($name), "\0"));
            // SAFETY: the C standard gives the function this type.
            let f: extern "C" fn($(math!(@type $x $t)),+) -> $t = unsafe { std::mem::transmute(f) };
            f($($x),+)
        }
    )+};
    (@type $x:ident $t:ty) => { $t };
}

math!(
    f64, sin(x), cos(x), tan(x), asin(x), acos(x), atan(x), sinh(x), cosh(x), tanh(x), exp(x), exp2(x), expm1(x),
    log(x), log2(x), log10(x), log1p(x), cbrt(x), erf(x), erfc(x), lgamma(x), tgamma(x), pow(x, y), atan2(x, y),
);
math!(
    f32, sinf(x), cosf(x), tanf(x), asinf(x), acosf(x), atanf(x), sinhf(x), coshf(x), tanhf(x), expf(x), exp2f(x),
    expm1f(x), logf(x), log2f(x), log10f(x), log1pf(x), cbrtf(x), powf(x, y), atan2f(x, y),
);
