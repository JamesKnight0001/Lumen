//! Built-in standard-library modules (math, os, rand, time, json, cffi, ...).
//! The MODULE_FUNCS table near the bottom is the single source of truth: every
//! entry binds a module.name to its arity, the runtime C symbol, and an `eval`
//! closure the interpreter uses. is_module/lookup both read this one table, so
//! adding a builtin is a single edit here.
use crate::interp::Value;

pub struct ModuleFn {
    pub module: &'static str,

    pub name: &'static str,

    pub arity: u8,

    pub symbol: &'static str,

    pub eval: fn(&[Value]) -> Result<Value, String>,
}

fn as_f(v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(x) => Ok(*x),
        Value::Int(n) => Ok(*n as f64),
        _ => Err("math: expected a number".into()),
    }
}

fn arg(args: &[Value], i: usize) -> Result<&Value, String> {
    args.get(i)
        .ok_or_else(|| "math: missing argument".to_string())
}

fn as_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    }
}

fn str_arg(args: &[Value], i: usize) -> String {
    args.get(i).map(as_str).unwrap_or_default()
}

fn str_val(s: String) -> Value {
    Value::Str(std::rc::Rc::new(s))
}

fn list_val(items: Vec<Value>) -> Value {
    Value::List(std::rc::Rc::new(std::cell::RefCell::new(items)))
}

fn cbuf_of(v: &Value) -> Result<std::rc::Rc<std::cell::RefCell<Vec<u8>>>, String> {
    match v {
        Value::CBuf(b) => Ok(b.clone()),
        _ => Err("cffi: expected a cbuf".into()),
    }
}

fn int_of(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Float(x) => *x as i64,
        _ => 0,
    }
}

extern "C" {
    fn malloc(size: usize) -> *mut u8;
    fn realloc(p: *mut u8, size: usize) -> *mut u8;
    fn free(p: *mut u8);
    fn memcmp(a: *const std::ffi::c_void, b: *const std::ffi::c_void, n: usize) -> std::ffi::c_int;
}

fn mem_int(v: &Value, who: &str) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err(format!("mem.{who}: expected int")),
    }
}

fn mem_float(v: &Value, who: &str) -> Result<f64, String> {
    match v {
        Value::Float(x) => Ok(*x),
        Value::Int(n) => Ok(*n as f64),
        _ => Err(format!("mem.{who}: expected number")),
    }
}

fn mem_addr(v: &Value, who: &str) -> Result<usize, String> {
    let n = mem_int(v, who)?;
    Ok(((n as u64) & 0x0000_FFFF_FFFF_FFFF) as usize)
}

fn mem_ptr(v: &Value, who: &str) -> Result<*mut u8, String> {
    let a = mem_addr(v, who)?;
    if a == 0 {
        return Err(format!("mem.{who}: null pointer dereference"));
    }
    Ok(a as *mut u8)
}

unsafe fn mem_read<T: Copy>(v: &Value, who: &str) -> Result<T, String> {
    let p = mem_ptr(v, who)? as *const T;
    Ok(std::ptr::read_unaligned(p))
}

unsafe fn mem_write<T: Copy>(a: &Value, val: T, who: &str) -> Result<Value, String> {
    let p = mem_ptr(a, who)? as *mut T;
    std::ptr::write_unaligned(p, val);
    Ok(Value::Nil)
}

fn float_of(v: &Value) -> f64 {
    match v {
        Value::Float(x) => *x,
        Value::Int(n) => *n as f64,
        Value::Bool(b) => (*b as i64) as f64,
        _ => 0.0,
    }
}

fn cbuf_bounds(len: usize, off: i64, width: usize, who: &str) -> Result<usize, String> {
    if off < 0 || off as usize + width > len {
        return Err(format!("{who}: offset {off} out of bounds (size {len})"));
    }
    Ok(off as usize)
}

fn cset(
    args: &[Value],
    width: usize,
    who: &str,
    write: impl Fn(&mut [u8]),
) -> Result<Value, String> {
    let b = cbuf_of(arg(args, 0)?)?;
    let off = int_of(arg(args, 1)?);
    let mut data = b.borrow_mut();
    let o = cbuf_bounds(data.len(), off, width, who)?;
    write(&mut data[o..o + width]);
    Ok(Value::Nil)
}

fn cget_bytes(args: &[Value], width: usize, who: &str) -> Result<(Vec<u8>, ()), String> {
    let b = cbuf_of(arg(args, 0)?)?;
    let off = int_of(arg(args, 1)?);
    let data = b.borrow();
    let o = cbuf_bounds(data.len(), off, width, who)?;
    Ok((data[o..o + width].to_vec(), ()))
}

#[cfg(windows)]
fn com_vcall(obj: i64, slot: i64, args: &[u8], ret_kind: i64) -> Result<Value, String> {
    if obj == 0 {
        return Err("vcall: null object".into());
    }
    if slot < 0 {
        return Err("vcall: negative slot".into());
    }
    let nargs = (args.len() / 8) as i64;

    let mut words = [0i64; 8];
    for i in 0..(nargs as usize).min(8) {
        let mut w = [0u8; 8];
        w.copy_from_slice(&args[i * 8..i * 8 + 8]);
        words[i] = i64::from_le_bytes(w);
    }
    unsafe {
        // COM ABI: a COM object's first word points at its vtable; the vtable is
        // an array of function pointers. Index `slot` to get the method, then call
        // it with the object as the implicit first arg (`this`).
        let obj_p = obj as usize as *const *const usize;
        let vtbl = *obj_p;
        let fnptr = *vtbl.add(slot as usize) as *const core::ffi::c_void;
        let mut out_xmm: i64 = 0;
        let rax = crate::ffi::com_trampoline(
            fnptr,
            obj as usize as *const core::ffi::c_void,
            nargs,
            words.as_ptr(),
            &mut out_xmm,
        );
        Ok(if ret_kind == 1 {
            Value::Float(f64::from_bits(out_xmm as u64))
        } else {
            Value::Int(rax)
        })
    }
}

#[cfg(not(windows))]
fn com_vcall(_obj: i64, _slot: i64, _args: &[u8], _rkind: i64) -> Result<Value, String> {
    Err("vcall: COM/vtable calls are only supported on Windows".into())
}

// Format a Unix epoch as UTC "YYYY-MM-DD HH:MM:SS" using Howard Hinnant's
// days-from-civil algorithm (the 719468 / 146097 era math), so we avoid pulling
// in a date library. div_euclid/rem_euclid keep it correct for negative epochs.
fn fmt_epoch(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let day_secs = epoch_secs.rem_euclid(86_400);
    let hour = day_secs / 3600;
    let min = (day_secs % 3600) / 60;
    let sec = day_secs % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}")
}

static RNG_STATE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0x9E37_79B9_7F4A_7C15);

fn rng_set(seed: u64) {
    RNG_STATE.store(seed, std::sync::atomic::Ordering::Relaxed);
}

// SplitMix64: advance the state by the golden-ratio constant, then run the
// finalizer mix. Cheap, seedable, and identical across runs so rand.seed gives
// reproducible sequences. Not cryptographically secure.
fn rng_next() -> u64 {
    use std::sync::atomic::Ordering;
    let next = RNG_STATE
        .load(Ordering::Relaxed)
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    RNG_STATE.store(next, Ordering::Relaxed);
    let mut z = next;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn json_num(v: &Value) -> String {
    match v {
        Value::Int(n) => n.to_string(),
        Value::Float(x) => {
            if x.fract() == 0.0 && x.is_finite() {
                format!("{x:.1}")
            } else {
                format!("{x}")
            }
        }
        _ => "null".to_string(),
    }
}

fn json_escape(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\u{0d}' => out.push_str("\\r"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_write(v: &Value, out: &mut String) {
    match v {
        Value::Int(_) | Value::Float(_) => out.push_str(&json_num(v)),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Nil => out.push_str("null"),
        Value::Str(s) => json_escape(s, out),
        Value::List(items) => {
            out.push('[');
            for (i, el) in items.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                json_write(el, out);
            }
            out.push(']');
        }
        Value::Map(entries) => {
            out.push('{');
            for (i, (k, val)) in entries.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }

                json_escape(&json_key(k), out);
                out.push(':');
                json_write(val, out);
            }
            out.push('}');
        }

        _ => out.push_str("null"),
    }
}

fn json_key(k: &Value) -> String {
    match k {
        Value::Str(s) => s.to_string(),
        Value::Int(_) | Value::Float(_) => json_num(k),
        Value::Bool(b) => b.to_string(),
        Value::Nil => "nil".to_string(),
        _ => String::new(),
    }
}

fn json_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\n' | 0x0d) {
        *pos += 1;
    }
}

fn json_val(b: &[u8], pos: &mut usize) -> Option<Value> {
    json_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'"' => json_str(b, pos).map(str_val),
        b'{' => parse_obj(b, pos),
        b'[' => parse_arr(b, pos),
        b'-' | b'0'..=b'9' => parse_num(b, pos),
        b't' if b[*pos..].starts_with(b"true") => {
            *pos += 4;
            Some(Value::Bool(true))
        }
        b'f' if b[*pos..].starts_with(b"false") => {
            *pos += 5;
            Some(Value::Bool(false))
        }
        b'n' if b[*pos..].starts_with(b"null") => {
            *pos += 4;
            Some(Value::Nil)
        }
        _ => None,
    }
}

fn json_str(b: &[u8], pos: &mut usize) -> Option<String> {
    *pos += 1;
    let mut s = String::new();
    while *pos < b.len() && b[*pos] != b'"' {
        let c = b[*pos];
        *pos += 1;
        if c == b'\\' {
            if *pos >= b.len() {
                return None;
            }
            let e = b[*pos];
            *pos += 1;
            match e {
                b'"' => s.push('"'),
                b'\\' => s.push('\\'),
                b'/' => s.push('/'),
                b'n' => s.push('\n'),
                b't' => s.push('\t'),
                b'r' => s.push('\u{0d}'),
                b'b' => s.push('\u{08}'),
                b'f' => s.push('\u{0c}'),
                b'u' => {
                    if *pos + 4 > b.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&b[*pos..*pos + 4]).ok()?;
                    let cp = u32::from_str_radix(hex, 16).ok()?;
                    *pos += 4;
                    s.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                }
                other => s.push(other as char),
            }
        } else {
            s.push(c as char);
        }
    }
    if *pos >= b.len() || b[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    Some(s)
}

fn parse_num(b: &[u8], pos: &mut usize) -> Option<Value> {
    let start = *pos;
    let mut is_float = false;
    if *pos < b.len() && b[*pos] == b'-' {
        *pos += 1;
    }
    while *pos < b.len() && b[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos < b.len() && b[*pos] == b'.' {
        is_float = true;
        *pos += 1;
        while *pos < b.len() && b[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    if *pos < b.len() && (b[*pos] == b'e' || b[*pos] == b'E') {
        is_float = true;
        *pos += 1;
        if *pos < b.len() && (b[*pos] == b'+' || b[*pos] == b'-') {
            *pos += 1;
        }
        while *pos < b.len() && b[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    let tok = std::str::from_utf8(&b[start..*pos]).ok()?;
    if is_float {
        tok.parse::<f64>().ok().map(Value::Float)
    } else {
        tok.parse::<i64>().ok().map(Value::Int)
    }
}

fn parse_arr(b: &[u8], pos: &mut usize) -> Option<Value> {
    *pos += 1;
    let items: std::rc::Rc<std::cell::RefCell<Vec<Value>>> = Default::default();
    json_ws(b, pos);
    if *pos < b.len() && b[*pos] == b']' {
        *pos += 1;
        return Some(Value::List(items));
    }
    loop {
        let el = json_val(b, pos)?;
        items.borrow_mut().push(el);
        json_ws(b, pos);
        if *pos >= b.len() {
            return None;
        }
        match b[*pos] {
            b',' => {
                *pos += 1;
            }
            b']' => {
                *pos += 1;
                break;
            }
            _ => return None,
        }
    }
    Some(Value::List(items))
}

fn parse_obj(b: &[u8], pos: &mut usize) -> Option<Value> {
    *pos += 1;
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    json_ws(b, pos);
    if *pos < b.len() && b[*pos] == b'}' {
        *pos += 1;
        return Some(Value::Map(crate::interp::lumen_map(pairs)));
    }
    loop {
        json_ws(b, pos);
        if *pos >= b.len() || b[*pos] != b'"' {
            return None;
        }
        let key = json_str(b, pos)?;
        json_ws(b, pos);
        if *pos >= b.len() || b[*pos] != b':' {
            return None;
        }
        *pos += 1;
        let val = json_val(b, pos)?;
        // lumen_map dedups by key (last wins), matching object semantics.
        pairs.push((Value::Str(std::rc::Rc::new(key)), val));
        json_ws(b, pos);
        if *pos >= b.len() {
            return None;
        }
        match b[*pos] {
            b',' => {
                *pos += 1;
            }
            b'}' => {
                *pos += 1;
                break;
            }
            _ => return None,
        }
    }
    Some(Value::Map(crate::interp::lumen_map(pairs)))
}

// The registry. Order doesn't matter; lookup is a linear scan. Each entry's
// `symbol` is the runtime function the native backend links against, while
// `eval` is what the interpreter runs, so the two backends stay in sync.
pub static MODULE_FUNCS: &[ModuleFn] = &[
    ModuleFn {
        module: "math",
        name: "sqrt",
        arity: 1,
        symbol: "lumen_math_sqrt",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.sqrt())),
    },
    ModuleFn {
        module: "math",
        name: "sin",
        arity: 1,
        symbol: "lumen_math_sin",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.sin())),
    },
    ModuleFn {
        module: "math",
        name: "cos",
        arity: 1,
        symbol: "lumen_math_cos",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.cos())),
    },
    ModuleFn {
        module: "math",
        name: "tan",
        arity: 1,
        symbol: "lumen_math_tan",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.tan())),
    },
    ModuleFn {
        module: "math",
        name: "abs",
        arity: 1,
        symbol: "lumen_math_abs",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.abs())),
    },
    ModuleFn {
        module: "math",
        name: "floor",
        arity: 1,
        symbol: "lumen_math_floor",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.floor())),
    },
    ModuleFn {
        module: "math",
        name: "ceil",
        arity: 1,
        symbol: "lumen_math_ceil",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.ceil())),
    },
    ModuleFn {
        module: "math",
        name: "pow",
        arity: 2,
        symbol: "lumen_math_pow",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.powf(as_f(arg(a, 1)?)?))),
    },
    ModuleFn {
        module: "math",
        name: "log",
        arity: 1,
        symbol: "lumen_math_log",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.ln())),
    },
    ModuleFn {
        module: "math",
        name: "log10",
        arity: 1,
        symbol: "lumen_math_log10",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.log10())),
    },
    ModuleFn {
        module: "math",
        name: "exp",
        arity: 1,
        symbol: "lumen_math_exp",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.exp())),
    },
    ModuleFn {
        module: "math",
        name: "pi",
        arity: 0,
        symbol: "lumen_math_pi",
        eval: |_| Ok(Value::Float(std::f64::consts::PI)),
    },
    ModuleFn {
        module: "math",
        name: "e",
        arity: 0,
        symbol: "lumen_math_e",
        eval: |_| Ok(Value::Float(std::f64::consts::E)),
    },
    ModuleFn {
        module: "math",
        name: "tau",
        arity: 0,
        symbol: "lumen_math_tau",
        eval: |_| Ok(Value::Float(std::f64::consts::TAU)),
    },
    ModuleFn {
        module: "math",
        name: "inf",
        arity: 0,
        symbol: "lumen_math_inf",
        eval: |_| Ok(Value::Float(f64::INFINITY)),
    },
    ModuleFn {
        module: "math",
        name: "log2",
        arity: 1,
        symbol: "lumen_math_log2",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.log2())),
    },
    ModuleFn {
        module: "math",
        name: "cbrt",
        arity: 1,
        symbol: "lumen_math_cbrt",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.cbrt())),
    },
    ModuleFn {
        module: "math",
        name: "asin",
        arity: 1,
        symbol: "lumen_math_asin",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.asin())),
    },
    ModuleFn {
        module: "math",
        name: "acos",
        arity: 1,
        symbol: "lumen_math_acos",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.acos())),
    },
    ModuleFn {
        module: "math",
        name: "atan",
        arity: 1,
        symbol: "lumen_math_atan",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.atan())),
    },
    ModuleFn {
        module: "math",
        name: "atan2",
        arity: 2,
        symbol: "lumen_math_atan2",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.atan2(as_f(arg(a, 1)?)?))),
    },
    ModuleFn {
        module: "math",
        name: "sinh",
        arity: 1,
        symbol: "lumen_math_sinh",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.sinh())),
    },
    ModuleFn {
        module: "math",
        name: "cosh",
        arity: 1,
        symbol: "lumen_math_cosh",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.cosh())),
    },
    ModuleFn {
        module: "math",
        name: "tanh",
        arity: 1,
        symbol: "lumen_math_tanh",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.tanh())),
    },
    ModuleFn {
        module: "math",
        name: "hypot",
        arity: 2,
        symbol: "lumen_math_hypot",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.hypot(as_f(arg(a, 1)?)?))),
    },
    ModuleFn {
        module: "math",
        name: "round",
        arity: 1,
        symbol: "lumen_math_round",

        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.round())),
    },
    ModuleFn {
        module: "math",
        name: "trunc",
        arity: 1,
        symbol: "lumen_math_trunc",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.trunc())),
    },
    ModuleFn {
        module: "math",
        name: "min",
        arity: 2,
        symbol: "lumen_math_min",

        eval: |a| {
            let x = as_f(arg(a, 0)?)?;
            let y = as_f(arg(a, 1)?)?;
            Ok(Value::Float(if x < y { x } else { y }))
        },
    },
    ModuleFn {
        module: "math",
        name: "max",
        arity: 2,
        symbol: "lumen_math_max",
        eval: |a| {
            let x = as_f(arg(a, 0)?)?;
            let y = as_f(arg(a, 1)?)?;
            Ok(Value::Float(if x > y { x } else { y }))
        },
    },
    ModuleFn {
        module: "math",
        name: "sign",
        arity: 1,
        symbol: "lumen_math_sign",
        eval: |a| {
            let x = as_f(arg(a, 0)?)?;
            Ok(Value::Float(if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }))
        },
    },
    ModuleFn {
        module: "math",
        name: "deg",
        arity: 1,
        symbol: "lumen_math_deg",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.to_degrees())),
    },
    ModuleFn {
        module: "math",
        name: "rad",
        arity: 1,
        symbol: "lumen_math_rad",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.to_radians())),
    },
    ModuleFn {
        module: "math",
        name: "isnan",
        arity: 1,
        symbol: "lumen_math_isnan",
        eval: |a| Ok(Value::Bool(as_f(arg(a, 0)?)?.is_nan())),
    },
    ModuleFn {
        module: "math",
        name: "isinf",
        arity: 1,
        symbol: "lumen_math_isinf",
        eval: |a| Ok(Value::Bool(as_f(arg(a, 0)?)?.is_infinite())),
    },
    ModuleFn {
        module: "math",
        name: "gcd",
        arity: 2,
        symbol: "lumen_math_gcd",
        eval: |a| {
            let mut x = (as_f(arg(a, 0)?)? as i64).abs();
            let mut y = (as_f(arg(a, 1)?)? as i64).abs();
            while y != 0 {
                let t = x % y;
                x = y;
                y = t;
            }
            Ok(Value::Int(crate::ast::wrap48(x)))
        },
    },
    ModuleFn {
        module: "math",
        name: "lcm",
        arity: 2,
        symbol: "lumen_math_lcm",
        eval: |a| {
            let x = (as_f(arg(a, 0)?)? as i64).abs();
            let y = (as_f(arg(a, 1)?)? as i64).abs();
            if x == 0 || y == 0 {
                return Ok(Value::Int(0));
            }
            let (mut g, mut h) = (x, y);
            while h != 0 {
                let t = g % h;
                g = h;
                h = t;
            }
            Ok(Value::Int(crate::ast::wrap48((x / g).wrapping_mul(y))))
        },
    },
    ModuleFn {
        module: "math",
        name: "factorial",
        arity: 1,
        symbol: "lumen_math_factorial",
        eval: |a| {
            let k = as_f(arg(a, 0)?)? as i64;
            if k < 0 {
                return Ok(Value::Int(0));
            }
            let mut r: i64 = 1;
            for i in 2..=k {
                r = crate::ast::wrap48(r.wrapping_mul(i));
            }
            Ok(Value::Int(crate::ast::wrap48(r)))
        },
    },
    ModuleFn {
        module: "math",
        name: "fmod",
        arity: 2,
        symbol: "lumen_math_fmod",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)? % as_f(arg(a, 1)?)?)),
    },
    ModuleFn {
        module: "math",
        name: "copysign",
        arity: 2,
        symbol: "lumen_math_copysign",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.copysign(as_f(arg(a, 1)?)?))),
    },
    ModuleFn {
        module: "math",
        name: "log1p",
        arity: 1,
        symbol: "lumen_math_log1p",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.ln_1p())),
    },
    ModuleFn {
        module: "math",
        name: "expm1",
        arity: 1,
        symbol: "lumen_math_expm1",
        eval: |a| Ok(Value::Float(as_f(arg(a, 0)?)?.exp_m1())),
    },
    ModuleFn {
        module: "math",
        name: "isfinite",
        arity: 1,
        symbol: "lumen_math_isfinite",
        eval: |a| Ok(Value::Bool(as_f(arg(a, 0)?)?.is_finite())),
    },
    ModuleFn {
        module: "os",
        name: "read",
        arity: 1,
        symbol: "lumen_os_read",
        eval: |a| {
            Ok(match std::fs::read(str_arg(a, 0)) {
                Ok(bytes) => str_val(String::from_utf8_lossy(&bytes).into_owned()),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "write",
        arity: 2,
        symbol: "lumen_os_write",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::write(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "append",
        arity: 2,
        symbol: "lumen_os_append",
        eval: |a| {
            use std::io::Write;
            let ok = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(str_arg(a, 0))
                .and_then(|mut f| f.write_all(str_arg(a, 1).as_bytes()))
                .is_ok();
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "os",
        name: "exists",
        arity: 1,
        symbol: "lumen_os_exists",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).exists())),
    },
    ModuleFn {
        module: "os",
        name: "is_file",
        arity: 1,
        symbol: "lumen_os_is_file",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_file())),
    },
    ModuleFn {
        module: "os",
        name: "is_dir",
        arity: 1,
        symbol: "lumen_os_is_dir",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_dir())),
    },
    ModuleFn {
        module: "os",
        name: "remove",
        arity: 1,
        symbol: "lumen_os_remove",
        eval: |a| Ok(Value::Bool(std::fs::remove_file(str_arg(a, 0)).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "rmdir",
        arity: 1,
        symbol: "lumen_os_rmdir",
        eval: |a| Ok(Value::Bool(std::fs::remove_dir(str_arg(a, 0)).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "rename",
        arity: 2,
        symbol: "lumen_os_rename",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::rename(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "mkdir",
        arity: 1,
        symbol: "lumen_os_mkdir",
        eval: |a| Ok(Value::Bool(std::fs::create_dir(str_arg(a, 0)).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "listdir",
        arity: 1,
        symbol: "lumen_os_listdir",
        eval: |a| match std::fs::read_dir(str_arg(a, 0)) {
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                Ok(list_val(names.into_iter().map(str_val).collect()))
            }
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "os",
        name: "getenv",
        arity: 1,
        symbol: "lumen_os_getenv",
        eval: |a| {
            Ok(match std::env::var(str_arg(a, 0)) {
                Ok(v) => str_val(v),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "setenv",
        arity: 2,
        symbol: "lumen_os_setenv",
        eval: |a| {
            std::env::set_var(str_arg(a, 0), str_arg(a, 1));
            Ok(Value::Bool(true))
        },
    },
    ModuleFn {
        module: "os",
        name: "cwd",
        arity: 0,
        symbol: "lumen_os_cwd",
        eval: |_| {
            Ok(match std::env::current_dir() {
                Ok(p) => str_val(p.to_string_lossy().into_owned()),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "time",
        arity: 0,
        symbol: "lumen_os_time",

        eval: |_| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Ok(Value::Int(secs))
        },
    },
    ModuleFn {
        module: "os",
        name: "clock",
        arity: 0,
        symbol: "lumen_os_clock",

        eval: |_| {
            use std::sync::OnceLock;
            use std::time::Instant;
            static START: OnceLock<Instant> = OnceLock::new();
            let start = START.get_or_init(Instant::now);
            Ok(Value::Int(start.elapsed().as_millis() as i64))
        },
    },
    ModuleFn {
        module: "os",
        name: "getpid",
        arity: 0,
        symbol: "lumen_os_getpid",
        eval: |_| Ok(Value::Int(std::process::id() as i64)),
    },
    ModuleFn {
        module: "os",
        name: "sep",
        arity: 0,
        symbol: "lumen_os_sep",
        eval: |_| Ok(str_val(std::path::MAIN_SEPARATOR.to_string())),
    },
    ModuleFn {
        module: "os",
        name: "platform",
        arity: 0,
        symbol: "lumen_os_platform",
        eval: |_| {
            let p = if cfg!(target_os = "windows") {
                "windows"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else {
                "linux"
            };
            Ok(str_val(p.to_string()))
        },
    },
    ModuleFn {
        module: "os",
        name: "system",
        arity: 1,
        symbol: "lumen_os_system",

        eval: |a| {
            let cmd = str_arg(a, 0);
            let (sh, flag) = if cfg!(target_os = "windows") {
                ("cmd", "/C")
            } else {
                ("sh", "-c")
            };
            let code = std::process::Command::new(sh)
                .arg(flag)
                .arg(&cmd)
                .status()
                .ok()
                .and_then(|s| s.code())
                .unwrap_or(-1);
            Ok(Value::Int(code as i64))
        },
    },
    ModuleFn {
        module: "os",
        name: "exec",
        arity: 1,
        symbol: "lumen_os_exec",

        eval: |a| {
            let cmd = str_arg(a, 0);
            let (sh, flag) = if cfg!(target_os = "windows") {
                ("cmd", "/C")
            } else {
                ("sh", "-c")
            };
            Ok(
                match std::process::Command::new(sh).arg(flag).arg(&cmd).output() {
                    Ok(out) => str_val(String::from_utf8_lossy(&out.stdout).into_owned()),
                    Err(_) => Value::Nil,
                },
            )
        },
    },
    ModuleFn {
        module: "os",
        name: "exit",
        arity: 1,
        symbol: "lumen_os_exit",

        eval: |a| {
            let code = match a.first() {
                Some(Value::Int(n)) => *n as i32,
                _ => 0,
            };
            std::process::exit(code);
        },
    },
    ModuleFn {
        module: "os",
        name: "args",
        arity: 0,
        symbol: "lumen_os_args",

        eval: |_| Ok(list_val(std::env::args().map(str_val).collect())),
    },
    ModuleFn {
        module: "rand",
        name: "seed",
        arity: 1,
        symbol: "lumen_rand_seed",
        eval: |a| {
            let s = match a.first() {
                Some(Value::Int(n)) => *n as u64,
                _ => 0,
            };
            rng_set(s);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "rand",
        name: "int",
        arity: 2,
        symbol: "lumen_rand_int",
        eval: |a| {
            let lo = match a.first() {
                Some(Value::Int(n)) => *n,
                _ => 0,
            };
            let hi = match a.get(1) {
                Some(Value::Int(n)) => *n,
                _ => 0,
            };
            if hi < lo {
                return Ok(Value::Int(lo));
            }
            let span = (hi - lo) as u64 + 1;
            let r = (rng_next() % span) as i64;
            Ok(Value::Int(lo + r))
        },
    },
    ModuleFn {
        module: "rand",
        name: "float",
        arity: 0,
        symbol: "lumen_rand_float",
        eval: |_| {
            let r = rng_next() >> 11;
            Ok(Value::Float(r as f64 / 9007199254740992.0))
        },
    },
    ModuleFn {
        module: "time",
        name: "now",
        arity: 0,
        symbol: "lumen_time_now",

        eval: |_| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            Ok(Value::Int(ms))
        },
    },
    ModuleFn {
        module: "time",
        name: "format",
        arity: 1,
        symbol: "lumen_time_format",

        eval: |a| Ok(str_val(fmt_epoch(as_f(arg(a, 0)?)? as i64))),
    },
    ModuleFn {
        module: "time",
        name: "sleep",
        arity: 1,
        symbol: "lumen_time_sleep",

        eval: |a| {
            let ms = as_f(arg(a, 0)?)? as i64;
            if ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms as u64));
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "json",
        name: "stringify",
        arity: 1,
        symbol: "lumen_json_stringify",
        eval: |a| {
            let mut out = String::new();
            json_write(a.first().unwrap_or(&Value::Nil), &mut out);
            Ok(str_val(out))
        },
    },
    ModuleFn {
        module: "json",
        name: "parse",
        arity: 1,
        symbol: "lumen_json_parse",
        eval: |a| {
            let s = str_arg(a, 0);
            let bytes = s.as_bytes();
            let mut pos = 0usize;
            match json_val(bytes, &mut pos) {
                Some(v) => {
                    json_ws(bytes, &mut pos);
                    if pos == bytes.len() {
                        Ok(v)
                    } else {
                        Ok(Value::Nil)
                    }
                }
                None => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "cbuf",
        arity: 1,
        symbol: "lumen_cbuf",
        eval: |a| {
            let n = int_of(arg(a, 0)?);
            if n < 0 {
                return Err("cbuf: size must be >= 0".into());
            }
            Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(
                vec![0u8; n as usize],
            ))))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "len",
        arity: 1,
        symbol: "lumen_cbuf_len",
        eval: |a| Ok(Value::Int(cbuf_of(arg(a, 0)?)?.borrow().len() as i64)),
    },
    ModuleFn {
        module: "cffi",
        name: "addr",
        arity: 1,
        symbol: "lumen_cbuf_addr",
        eval: |a| {
            let b = cbuf_of(arg(a, 0)?)?;
            let ptr = b.borrow().as_ptr() as i64;
            Ok(Value::Int(ptr))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i8",
        arity: 3,
        symbol: "lumen_cset_i8",
        eval: |a| {
            cset(a, 1, "set_i8", |s| {
                s.copy_from_slice(&(int_of(&a[2]) as i8).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i16",
        arity: 3,
        symbol: "lumen_cset_i16",
        eval: |a| {
            cset(a, 2, "set_i16", |s| {
                s.copy_from_slice(&(int_of(&a[2]) as i16).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i32",
        arity: 3,
        symbol: "lumen_cset_i32",
        eval: |a| {
            cset(a, 4, "set_i32", |s| {
                s.copy_from_slice(&(int_of(&a[2]) as i32).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i64",
        arity: 3,
        symbol: "lumen_cset_i64",
        eval: |a| {
            cset(a, 8, "set_i64", |s| {
                s.copy_from_slice(&int_of(&a[2]).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_ptr",
        arity: 3,
        symbol: "lumen_cset_ptr",
        eval: |a| {
            cset(a, 8, "set_ptr", |s| {
                s.copy_from_slice(&int_of(&a[2]).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_f32",
        arity: 3,
        symbol: "lumen_cset_f32",
        eval: |a| {
            cset(a, 4, "set_f32", |s| {
                s.copy_from_slice(&(float_of(&a[2]) as f32).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_f64",
        arity: 3,
        symbol: "lumen_cset_f64",
        eval: |a| {
            cset(a, 8, "set_f64", |s| {
                s.copy_from_slice(&float_of(&a[2]).to_le_bytes())
            })
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i8",
        arity: 2,
        symbol: "lumen_cget_i8",
        eval: |a| {
            let (b, _) = cget_bytes(a, 1, "get_i8")?;
            Ok(Value::Int(i8::from_le_bytes([b[0]]) as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i16",
        arity: 2,
        symbol: "lumen_cget_i16",
        eval: |a| {
            let (b, _) = cget_bytes(a, 2, "get_i16")?;
            Ok(Value::Int(i16::from_le_bytes([b[0], b[1]]) as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i32",
        arity: 2,
        symbol: "lumen_cget_i32",
        eval: |a| {
            let (b, _) = cget_bytes(a, 4, "get_i32")?;
            Ok(Value::Int(
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64
            ))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i64",
        arity: 2,
        symbol: "lumen_cget_i64",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_i64")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Int(i64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_ptr",
        arity: 2,
        symbol: "lumen_cget_ptr",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_ptr")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Int(i64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_f32",
        arity: 2,
        symbol: "lumen_cget_f32",
        eval: |a| {
            let (b, _) = cget_bytes(a, 4, "get_f32")?;
            Ok(Value::Float(
                f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64
            ))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_f64",
        arity: 2,
        symbol: "lumen_cget_f64",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_f64")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Float(f64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "vcall",
        arity: 4,
        symbol: "lumen_com_vcall",
        eval: |a| {
            let obj = int_of(arg(a, 0)?);
            let slot = int_of(arg(a, 1)?);
            let args: Vec<u8> = match arg(a, 2)? {
                Value::CBuf(b) => b.borrow().clone(),
                Value::Nil => Vec::new(),
                _ => return Err("vcall: args must be a cbuf or nil".into()),
            };
            let ret_kind = int_of(arg(a, 3)?);
            com_vcall(obj, slot, &args, ret_kind)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "peek_i64",
        arity: 1,
        symbol: "lumen_peek_i64",
        eval: |a| {
            let addr = int_of(arg(a, 0)?);
            Ok(Value::Int(unsafe { *(addr as usize as *const i64) }))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "poke_i64",
        arity: 2,
        symbol: "lumen_poke_i64",
        eval: |a| {
            let addr = int_of(arg(a, 0)?);
            let v = int_of(arg(a, 1)?);
            unsafe { *(addr as usize as *mut i64) = v };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "peek_i32",
        arity: 1,
        symbol: "lumen_peek_i32",
        eval: |a| {
            let addr = int_of(arg(a, 0)?);
            Ok(Value::Int(unsafe { *(addr as usize as *const i32) } as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "poke_i32",
        arity: 2,
        symbol: "lumen_poke_i32",
        eval: |a| {
            let addr = int_of(arg(a, 0)?);
            let v = int_of(arg(a, 1)?) as i32;
            unsafe { *(addr as usize as *mut i32) = v };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "str_ptr",
        arity: 1,
        symbol: "lumen_str_ptr",
        eval: |a| match arg(a, 0)? {
            Value::Str(s) => Ok(Value::Int(s.as_ptr() as i64)),
            _ => Ok(Value::Int(0)),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "guid",
        arity: 1,
        symbol: "lumen_guid",
        eval: |a| {
            let s = match arg(a, 0)? {
                Value::Str(s) => s.to_string(),
                _ => return Err("guid: expected a string".into()),
            };

            let nibs: Vec<u8> = s
                .chars()
                .filter_map(|c| c.to_digit(16).map(|d| d as u8))
                .collect();
            if nibs.len() != 32 {
                return Err("guid: expected 32 hex digits".into());
            }
            let mut b = [0u8; 16];
            for i in 0..16 {
                b[i] = (nibs[i * 2] << 4) | nibs[i * 2 + 1];
            }

            let d = vec![
                b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12],
                b[13], b[14], b[15],
            ];
            Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(d))))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback",
        arity: 1,
        symbol: "lumen_cb_register",
        eval: |a| match arg(a, 0)? {
            Value::Func(..) => Err(
                "callback: C callbacks require a compiled program - use `lumen build` \
                 (the interpreter has no native code pointer for a Lumen function)"
                    .into(),
            ),
            _ => Err("callback: argument must be a function".into()),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_free",
        arity: 1,
        symbol: "lumen_cffi_callback_free",
        eval: |_| Ok(Value::Bool(false)),
    },
    // net: Winsock2 TCP/UDP sockets. A socket is an int handle (-1 = error).
    // Native side: lumen_net_* in lumen_rt.c. Windows-only.
    ModuleFn {
        module: "net",
        name: "listen",
        arity: 2,
        symbol: "lumen_net_listen",
        eval: |a| crate::net::listen(a),
    },
    ModuleFn {
        module: "net",
        name: "accept",
        arity: 1,
        symbol: "lumen_net_accept",
        eval: |a| crate::net::accept(a),
    },
    ModuleFn {
        module: "net",
        name: "connect",
        arity: 2,
        symbol: "lumen_net_connect",
        eval: |a| crate::net::connect(a),
    },
    ModuleFn {
        module: "net",
        name: "udp",
        arity: 2,
        symbol: "lumen_net_udp",
        eval: |a| crate::net::udp(a),
    },
    ModuleFn {
        module: "net",
        name: "send",
        arity: 2,
        symbol: "lumen_net_send",
        eval: |a| crate::net::send(a),
    },
    ModuleFn {
        module: "net",
        name: "recv",
        arity: 2,
        symbol: "lumen_net_recv",
        eval: |a| crate::net::recv(a),
    },
    ModuleFn {
        module: "net",
        name: "sendto",
        arity: 4,
        symbol: "lumen_net_sendto",
        eval: |a| crate::net::sendto(a),
    },
    ModuleFn {
        module: "net",
        name: "recvfrom",
        arity: 2,
        symbol: "lumen_net_recvfrom",
        eval: |a| crate::net::recvfrom(a),
    },
    ModuleFn {
        module: "net",
        name: "close",
        arity: 1,
        symbol: "lumen_net_close",
        eval: |a| crate::net::close(a),
    },
    ModuleFn {
        module: "net",
        name: "shutdown",
        arity: 2,
        symbol: "lumen_net_shutdown",
        eval: |a| crate::net::shutdown(a),
    },
    ModuleFn {
        module: "net",
        name: "set_timeout",
        arity: 2,
        symbol: "lumen_net_set_timeout",
        eval: |a| crate::net::set_timeout(a),
    },
    ModuleFn {
        module: "net",
        name: "set_blocking",
        arity: 2,
        symbol: "lumen_net_set_blocking",
        eval: |a| crate::net::set_blocking(a),
    },
    ModuleFn {
        module: "net",
        name: "set_opt",
        arity: 3,
        symbol: "lumen_net_set_opt",
        eval: |a| crate::net::set_opt(a),
    },
    ModuleFn {
        module: "net",
        name: "poll",
        arity: 2,
        symbol: "lumen_net_poll",
        eval: |a| crate::net::poll(a),
    },
    ModuleFn {
        module: "net",
        name: "resolve",
        arity: 1,
        symbol: "lumen_net_resolve",
        eval: |a| crate::net::resolve(a),
    },
    ModuleFn {
        module: "net",
        name: "local_port",
        arity: 1,
        symbol: "lumen_net_local_port",
        eval: |a| crate::net::local_port(a),
    },
    ModuleFn {
        module: "net",
        name: "errno",
        arity: 0,
        symbol: "lumen_net_errno",
        eval: |a| crate::net::errno(a),
    },
    // mem: low-level raw memory allocation, typed reads/writes, volatile MMIO, fence.
    ModuleFn {
        module: "mem",
        name: "alloc",
        arity: 1,
        symbol: "lumen_mem_alloc",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "alloc")?;
            if sz <= 0 {
                return Ok(Value::Int(0));
            }
            let p = unsafe { malloc(sz as usize) };
            if p.is_null() {
                return Err("mem.alloc: out of memory".into());
            }
            Ok(Value::Int(crate::ast::wrap48((p as usize) as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "realloc",
        arity: 2,
        symbol: "lumen_mem_realloc",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "realloc")? as *mut u8;
            let sz = mem_int(arg(a, 1)?, "realloc")?;
            if sz <= 0 {
                unsafe { free(p) };
                return Ok(Value::Int(0));
            }
            let q = unsafe { realloc(p, sz as usize) };
            if q.is_null() {
                return Err("mem.realloc: out of memory".into());
            }
            Ok(Value::Int(crate::ast::wrap48((q as usize) as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "free",
        arity: 1,
        symbol: "lumen_mem_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "free")? as *mut u8;
            unsafe { free(p) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "copy",
        arity: 3,
        symbol: "lumen_mem_copy",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "copy")? as *mut u8;
            let src = mem_addr(arg(a, 1)?, "copy")? as *const u8;
            let n = mem_int(arg(a, 2)?, "copy")?;
            if n > 0 {
                unsafe { std::ptr::copy(src, dst, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "set",
        arity: 3,
        symbol: "lumen_mem_set",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "set")? as *mut u8;
            let b = mem_int(arg(a, 1)?, "set")? as u8;
            let n = mem_int(arg(a, 2)?, "set")?;
            if n > 0 {
                unsafe { std::ptr::write_bytes(dst, b, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "cmp",
        arity: 3,
        symbol: "lumen_mem_cmp",
        eval: |a| {
            let p1 = mem_addr(arg(a, 0)?, "cmp")? as *const u8;
            let p2 = mem_addr(arg(a, 1)?, "cmp")? as *const u8;
            let n = mem_int(arg(a, 2)?, "cmp")?;
            if n <= 0 {
                return Ok(Value::Int(0));
            }
            let r = unsafe {
                memcmp(
                    p1 as *const std::ffi::c_void,
                    p2 as *const std::ffi::c_void,
                    n as usize,
                )
            };
            Ok(Value::Int(if r < 0 { -1 } else if r > 0 { 1 } else { 0 }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "null",
        arity: 0,
        symbol: "lumen_mem_null",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "mem",
        name: "fence",
        arity: 0,
        symbol: "lumen_mem_fence",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i8",
        arity: 1,
        symbol: "lumen_mem_read_i8",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<i8>(arg(a, 0)?, "read_i8")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_u8",
        arity: 1,
        symbol: "lumen_mem_read_u8",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<u8>(arg(a, 0)?, "read_u8")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_i16",
        arity: 1,
        symbol: "lumen_mem_read_i16",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<i16>(arg(a, 0)?, "read_i16")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_u16",
        arity: 1,
        symbol: "lumen_mem_read_u16",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<u16>(arg(a, 0)?, "read_u16")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_i32",
        arity: 1,
        symbol: "lumen_mem_read_i32",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<i32>(arg(a, 0)?, "read_i32")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_u32",
        arity: 1,
        symbol: "lumen_mem_read_u32",
        eval: |a| Ok(Value::Int(unsafe { mem_read::<u32>(arg(a, 0)?, "read_u32")? } as i64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_i64",
        arity: 1,
        symbol: "lumen_mem_read_i64",
        eval: |a| Ok(Value::Int(crate::ast::wrap48(unsafe {
            mem_read::<i64>(arg(a, 0)?, "read_i64")?
        }))),
    },
    ModuleFn {
        module: "mem",
        name: "read_u64",
        arity: 1,
        symbol: "lumen_mem_read_u64",
        eval: |a| Ok(Value::Int(crate::ast::wrap48(unsafe {
            mem_read::<u64>(arg(a, 0)?, "read_u64")? as i64
        }))),
    },
    ModuleFn {
        module: "mem",
        name: "read_f32",
        arity: 1,
        symbol: "lumen_mem_read_f32",
        eval: |a| Ok(Value::Float(unsafe { mem_read::<f32>(arg(a, 0)?, "read_f32")? } as f64)),
    },
    ModuleFn {
        module: "mem",
        name: "read_f64",
        arity: 1,
        symbol: "lumen_mem_read_f64",
        eval: |a| Ok(Value::Float(unsafe { mem_read::<f64>(arg(a, 0)?, "read_f64")? })),
    },
    ModuleFn {
        module: "mem",
        name: "read_ptr",
        arity: 1,
        symbol: "lumen_mem_read_ptr",
        eval: |a| {
            let p = unsafe { mem_read::<usize>(arg(a, 0)?, "read_ptr")? } as u64;
            Ok(Value::Int(crate::ast::wrap48((p & 0x0000_FFFF_FFFF_FFFF) as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i8",
        arity: 2,
        symbol: "lumen_mem_write_i8",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_i8")? as i8, "write_i8") },
    },
    ModuleFn {
        module: "mem",
        name: "write_u8",
        arity: 2,
        symbol: "lumen_mem_write_u8",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_u8")? as u8, "write_u8") },
    },
    ModuleFn {
        module: "mem",
        name: "write_i16",
        arity: 2,
        symbol: "lumen_mem_write_i16",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_i16")? as i16, "write_i16") },
    },
    ModuleFn {
        module: "mem",
        name: "write_u16",
        arity: 2,
        symbol: "lumen_mem_write_u16",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_u16")? as u16, "write_u16") },
    },
    ModuleFn {
        module: "mem",
        name: "write_i32",
        arity: 2,
        symbol: "lumen_mem_write_i32",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_i32")? as i32, "write_i32") },
    },
    ModuleFn {
        module: "mem",
        name: "write_u32",
        arity: 2,
        symbol: "lumen_mem_write_u32",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_u32")? as u32, "write_u32") },
    },
    ModuleFn {
        module: "mem",
        name: "write_i64",
        arity: 2,
        symbol: "lumen_mem_write_i64",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_i64")?, "write_i64") },
    },
    ModuleFn {
        module: "mem",
        name: "write_u64",
        arity: 2,
        symbol: "lumen_mem_write_u64",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_u64")? as u64, "write_u64") },
    },
    ModuleFn {
        module: "mem",
        name: "write_f32",
        arity: 2,
        symbol: "lumen_mem_write_f32",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_float(arg(a, 1)?, "write_f32")? as f32, "write_f32") },
    },
    ModuleFn {
        module: "mem",
        name: "write_f64",
        arity: 2,
        symbol: "lumen_mem_write_f64",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_float(arg(a, 1)?, "write_f64")?, "write_f64") },
    },
    ModuleFn {
        module: "mem",
        name: "write_ptr",
        arity: 2,
        symbol: "lumen_mem_write_ptr",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_addr(arg(a, 1)?, "write_ptr")?, "write_ptr") },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u8",
        arity: 1,
        symbol: "lumen_mem_vread_u8",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u8")? as *const u8;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u16",
        arity: 1,
        symbol: "lumen_mem_vread_u16",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u16")? as *const u16;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u32",
        arity: 1,
        symbol: "lumen_mem_vread_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u32")? as *const u32;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u64",
        arity: 1,
        symbol: "lumen_mem_vread_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u64")? as *const u64;
            Ok(Value::Int(crate::ast::wrap48(unsafe { std::ptr::read_volatile(p) } as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_i32",
        arity: 1,
        symbol: "lumen_mem_vread_i32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_i32")? as *const i32;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_i64",
        arity: 1,
        symbol: "lumen_mem_vread_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_i64")? as *const i64;
            Ok(Value::Int(crate::ast::wrap48(unsafe { std::ptr::read_volatile(p) })))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u8",
        arity: 2,
        symbol: "lumen_mem_vwrite_u8",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u8")?;
            let v = mem_int(arg(a, 1)?, "vwrite_u8")? as u8;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u16",
        arity: 2,
        symbol: "lumen_mem_vwrite_u16",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u16")? as *mut u16;
            let v = mem_int(arg(a, 1)?, "vwrite_u16")? as u16;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u32",
        arity: 2,
        symbol: "lumen_mem_vwrite_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u32")? as *mut u32;
            let v = mem_int(arg(a, 1)?, "vwrite_u32")? as u32;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u64",
        arity: 2,
        symbol: "lumen_mem_vwrite_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u64")? as *mut u64;
            let v = mem_int(arg(a, 1)?, "vwrite_u64")? as u64;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_i32",
        arity: 2,
        symbol: "lumen_mem_vwrite_i32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_i32")? as *mut i32;
            let v = mem_int(arg(a, 1)?, "vwrite_i32")? as i32;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_i64",
        arity: 2,
        symbol: "lumen_mem_vwrite_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_i64")? as *mut i64;
            let v = mem_int(arg(a, 1)?, "vwrite_i64")?;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "alloc_aligned",
        arity: 2,
        symbol: "lumen_mem_alloc_aligned",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "alloc_aligned")?;
            let align = mem_int(arg(a, 1)?, "alloc_aligned")?;
            if sz <= 0 {
                return Ok(Value::Int(0));
            }
            if align <= 0 || !(align as usize).is_power_of_two() {
                return Err("mem.alloc_aligned: align must be a positive power of two".into());
            }
            let layout = std::alloc::Layout::from_size_align(sz as usize, align as usize)
                .map_err(|_| "mem.alloc_aligned: invalid size/align".to_string())?;
            let p = unsafe { std::alloc::alloc(layout) };
            if p.is_null() {
                return Err("mem.alloc_aligned: out of memory".into());
            }
            aligned_allocs()
                .lock()
                .unwrap()
                .insert(p as usize, layout);
            Ok(Value::Int(crate::ast::wrap48(p as usize as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "free_aligned",
        arity: 1,
        symbol: "lumen_mem_free_aligned",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "free_aligned")?;
            if addr != 0 {
                if let Some(layout) = aligned_allocs().lock().unwrap().remove(&addr) {
                    unsafe { std::alloc::dealloc(addr as *mut u8, layout) };
                } else {
                    unsafe { free(addr as *mut u8) };
                }
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "virtual_alloc",
        arity: 2,
        symbol: "lumen_mem_virtual_alloc",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "virtual_alloc")?;
            let prot = mem_int(arg(a, 1)?, "virtual_alloc")?;
            let p = interp_virtual_alloc(sz, prot)?;
            Ok(Value::Int(crate::ast::wrap48(p as i64)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "virtual_free",
        arity: 2,
        symbol: "lumen_mem_virtual_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "virtual_free")?;
            let sz = mem_int(arg(a, 1)?, "virtual_free")?;
            interp_virtual_free(p, sz);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "protect",
        arity: 3,
        symbol: "lumen_mem_protect",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "protect")?;
            let sz = mem_int(arg(a, 1)?, "protect")?;
            let prot = mem_int(arg(a, 2)?, "protect")?;
            Ok(Value::Bool(interp_virtual_protect(p, sz, prot)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "zero",
        arity: 2,
        symbol: "lumen_mem_zero",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "zero")?;
            let n = mem_int(arg(a, 1)?, "zero")?;
            if n > 0 && dst != 0 {
                unsafe { std::ptr::write_bytes(dst as *mut u8, 0, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "ptr_add",
        arity: 2,
        symbol: "lumen_mem_ptr_add",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "ptr_add")?;
            let off = mem_int(arg(a, 1)?, "ptr_add")?;
            Ok(Value::Int(crate::ast::wrap48((p as i64).wrapping_add(off))))
        },
    },
    ModuleFn {
        module: "mem",
        name: "ptr_sub",
        arity: 2,
        symbol: "lumen_mem_ptr_sub",
        eval: |a| {
            let a_p = mem_addr(arg(a, 0)?, "ptr_sub")?;
            let b_p = mem_addr(arg(a, 1)?, "ptr_sub")?;
            Ok(Value::Int(crate::ast::wrap48((a_p as i64).wrapping_sub(b_p as i64))))
        },
    },
    ModuleFn {
        module: "gc",
        name: "pause",
        arity: 0,
        symbol: "lumen_gc_pause",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gc",
        name: "resume",
        arity: 0,
        symbol: "lumen_gc_resume",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gc",
        name: "collect",
        arity: 0,
        symbol: "lumen_gc_force",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gc",
        name: "live",
        arity: 0,
        symbol: "lumen_gc_live_val",
        eval: |_| Ok(Value::Int(0)),
    },
    // ---- atomic.* ----------------------------------------------------------
    ModuleFn {
        module: "atomic",
        name: "fence",
        arity: 0,
        symbol: "lumen_atomic_fence",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_seq_cst",
        arity: 0,
        symbol: "lumen_atomic_fence_seq_cst",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_acquire",
        arity: 0,
        symbol: "lumen_atomic_fence_acquire",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_release",
        arity: 0,
        symbol: "lumen_atomic_fence_release",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_u32",
        arity: 1,
        symbol: "lumen_atomic_load_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.load_u32")? as *const std::sync::atomic::AtomicU32;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(v as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_u32",
        arity: 2,
        symbol: "lumen_atomic_store_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.store_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.store_u32")? as u32;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "add_u32",
        arity: 2,
        symbol: "lumen_atomic_add_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.add_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.add_u32")? as u32;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_u32",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_u32")? as u32;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "sub_u32",
        arity: 2,
        symbol: "lumen_atomic_sub_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.sub_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.sub_u32")? as u32;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_u32",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_u32")? as u32;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "xchg_u32",
        arity: 2,
        symbol: "lumen_atomic_xchg_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.xchg_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.xchg_u32")? as u32;
            let old = unsafe { (*p).swap(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_u32",
        arity: 3,
        symbol: "lumen_atomic_cas_u32",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.cas_u32")? as *const std::sync::atomic::AtomicU32;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_u32")? as u32;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_u32")? as u32;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_u64",
        arity: 1,
        symbol: "lumen_atomic_load_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.load_u64")? as *const std::sync::atomic::AtomicU64;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(v as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_u64",
        arity: 2,
        symbol: "lumen_atomic_store_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.store_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.store_u64")? as u64;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "add_u64",
        arity: 2,
        symbol: "lumen_atomic_add_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.add_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.add_u64")? as u64;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_u64")? as u64;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "sub_u64",
        arity: 2,
        symbol: "lumen_atomic_sub_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.sub_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.sub_u64")? as u64;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_u64")? as u64;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "xchg_u64",
        arity: 2,
        symbol: "lumen_atomic_xchg_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.xchg_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.xchg_u64")? as u64;
            let old = unsafe { (*p).swap(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old as i64)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_u64",
        arity: 3,
        symbol: "lumen_atomic_cas_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.cas_u64")? as *const std::sync::atomic::AtomicU64;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_u64")? as u64;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_u64")? as u64;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_i64",
        arity: 1,
        symbol: "lumen_atomic_load_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.load_i64")? as *const std::sync::atomic::AtomicI64;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(v)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_i64",
        arity: 2,
        symbol: "lumen_atomic_store_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.store_i64")? as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.store_i64")?;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_i64",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_i64")? as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_i64")?;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_i64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_i64")? as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_i64")?;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(crate::ast::wrap48(old)))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_i64",
        arity: 3,
        symbol: "lumen_atomic_cas_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.cas_i64")? as *const std::sync::atomic::AtomicI64;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_i64")?;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_i64")?;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    // ---- thread.* ----------------------------------------------------------
    ModuleFn {
        module: "thread",
        name: "spawn",
        arity: 2,
        symbol: "lumen_thread_spawn",
        eval: |_| Err("thread.spawn requires native LLVM compilation (`lumen build --backend llvm`)".into()),
    },
    ModuleFn {
        module: "thread",
        name: "join",
        arity: 1,
        symbol: "lumen_thread_join",
        eval: |_| Err("thread.join requires native LLVM compilation".into()),
    },
    ModuleFn {
        module: "thread",
        name: "cpu_count",
        arity: 0,
        symbol: "lumen_thread_cpu_count",
        eval: |_| {
            let n = std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1);
            Ok(Value::Int(n as i64))
        },
    },
    ModuleFn {
        module: "thread",
        name: "current_id",
        arity: 0,
        symbol: "lumen_thread_current_id",
        eval: |_| Ok(Value::Int(1)),
    },
    ModuleFn {
        module: "thread",
        name: "yield",
        arity: 0,
        symbol: "lumen_thread_yield",
        eval: |_| {
            std::thread::yield_now();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "thread",
        name: "sleep_ms",
        arity: 1,
        symbol: "lumen_thread_sleep_ms",
        eval: |a| {
            let ms = mem_int(arg(a, 0)?, "thread.sleep_ms")?;
            if ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms as u64));
            }
            Ok(Value::Nil)
        },
    },
    // ---- parallel.* --------------------------------------------------------
    ModuleFn {
        module: "parallel",
        name: "num_threads",
        arity: 0,
        symbol: "lumen_parallel_num_threads",
        eval: |_| {
            let n = std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1);
            Ok(Value::Int(n as i64))
        },
    },
    ModuleFn {
        module: "parallel",
        name: "set_threads",
        arity: 1,
        symbol: "lumen_parallel_set_threads",
        eval: |a| Ok(arg(a, 0)?.clone()),
    },
    ModuleFn {
        module: "parallel",
        name: "for_range",
        arity: 4,
        symbol: "lumen_parallel_for_range",
        eval: |_| Err("parallel.for_range requires native LLVM compilation".into()),
    },
    // ---- sync.* ------------------------------------------------------------
    ModuleFn {
        module: "sync",
        name: "mutex_new",
        arity: 0,
        symbol: "lumen_sync_mutex_new",
        eval: |_| {
            let m = Box::into_raw(Box::new(std::sync::Mutex::new(()))) as usize;
            Ok(Value::Int(crate::ast::wrap48(m as i64)))
        },
    },
    ModuleFn {
        module: "sync",
        name: "mutex_lock",
        arity: 1,
        symbol: "lumen_sync_mutex_lock",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "sync",
        name: "mutex_unlock",
        arity: 1,
        symbol: "lumen_sync_mutex_unlock",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "sync",
        name: "mutex_free",
        arity: 1,
        symbol: "lumen_sync_mutex_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.mutex_free")? as *mut std::sync::Mutex<()>;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_new",
        arity: 0,
        symbol: "lumen_sync_spinlock_new",
        eval: |_| {
            let s = Box::into_raw(Box::new(std::sync::atomic::AtomicBool::new(false))) as usize;
            Ok(Value::Int(crate::ast::wrap48(s as i64)))
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_lock",
        arity: 1,
        symbol: "lumen_sync_spinlock_lock",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.spinlock_lock")? as *const std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe {
                    while (*p).swap(true, std::sync::atomic::Ordering::Acquire) {
                        std::hint::spin_loop();
                    }
                }
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_unlock",
        arity: 1,
        symbol: "lumen_sync_spinlock_unlock",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.spinlock_unlock")? as *const std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe { (*p).store(false, std::sync::atomic::Ordering::Release) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_free",
        arity: 1,
        symbol: "lumen_sync_spinlock_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.spinlock_free")? as *mut std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_new",
        arity: 1,
        symbol: "lumen_sync_barrier_new",
        eval: |a| {
            let c = mem_int(arg(a, 0)?, "sync.barrier_new")?.max(1) as usize;
            let b = Box::into_raw(Box::new(std::sync::Barrier::new(c))) as usize;
            Ok(Value::Int(crate::ast::wrap48(b as i64)))
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_wait",
        arity: 1,
        symbol: "lumen_sync_barrier_wait",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.barrier_wait")? as *const std::sync::Barrier;
            if !p.is_null() {
                unsafe { (*p).wait() };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_free",
        arity: 1,
        symbol: "lumen_sync_barrier_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.barrier_free")? as *mut std::sync::Barrier;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_new",
        arity: 1,
        symbol: "lumen_sync_channel_new",
        eval: |a| {
            let cap = mem_int(arg(a, 0)?, "sync.channel_new")?.max(1) as usize;
            let ch = Box::into_raw(Box::new(std::sync::Mutex::new((
                std::collections::VecDeque::<i64>::with_capacity(cap),
                cap,
                false,
            )))) as usize;
            Ok(Value::Int(crate::ast::wrap48(ch as i64)))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_send",
        arity: 2,
        symbol: "lumen_sync_channel_send",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.channel_send")?
                as *const std::sync::Mutex<(std::collections::VecDeque<i64>, usize, bool)>;
            let v = mem_int(arg(a, 1)?, "sync.channel_send")?;
            let mut g = unsafe { (*p).lock().unwrap() };
            if g.2 || g.0.len() >= g.1 {
                return Ok(Value::Bool(false));
            }
            g.0.push_back(v);
            Ok(Value::Bool(true))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_recv",
        arity: 1,
        symbol: "lumen_sync_channel_recv",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.channel_recv")?
                as *const std::sync::Mutex<(std::collections::VecDeque<i64>, usize, bool)>;
            let mut g = unsafe { (*p).lock().unwrap() };
            Ok(g.0.pop_front().map(Value::Int).unwrap_or(Value::Nil))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_try_recv",
        arity: 1,
        symbol: "lumen_sync_channel_try_recv",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.channel_try_recv")?
                as *const std::sync::Mutex<(std::collections::VecDeque<i64>, usize, bool)>;
            let mut g = unsafe { (*p).lock().unwrap() };
            Ok(g.0.pop_front().map(Value::Int).unwrap_or(Value::Nil))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_close",
        arity: 1,
        symbol: "lumen_sync_channel_close",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.channel_close")?
                as *const std::sync::Mutex<(std::collections::VecDeque<i64>, usize, bool)>;
            let mut g = unsafe { (*p).lock().unwrap() };
            g.2 = true;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_free",
        arity: 1,
        symbol: "lumen_sync_channel_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "sync.channel_free")?
                as *mut std::sync::Mutex<(std::collections::VecDeque<i64>, usize, bool)>;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    // ---- simd.* (AVX2/FMA accelerated in lumen_rt.c) ---------------------
    ModuleFn {
        module: "simd",
        name: "dot_f32",
        arity: 3,
        symbol: "lumen_simd_dot_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.dot_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.dot_f32")? as *const f32;
            let n = mem_int(arg(a, 2)?, "simd.dot_f32")?;
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { (*ap.add(i)) as f64 * (*bp.add(i)) as f64 };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "dot_f64",
        arity: 3,
        symbol: "lumen_simd_dot_f64",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.dot_f64")? as *const f64;
            let bp = mem_addr(arg(a, 1)?, "simd.dot_f64")? as *const f64;
            let n = mem_int(arg(a, 2)?, "simd.dot_f64")?;
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { *ap.add(i) * *bp.add(i) };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "sum_f32",
        arity: 2,
        symbol: "lumen_simd_sum_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.sum_f32")? as *const f32;
            let n = mem_int(arg(a, 1)?, "simd.sum_f32")?;
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { (*ap.add(i)) as f64 };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "axpy_f32",
        arity: 4,
        symbol: "lumen_simd_axpy_f32",
        eval: |a| {
            let alpha = match arg(a, 0)? {
                Value::Float(f) => *f as f32,
                Value::Int(n) => *n as f32,
                _ => return Err("simd.axpy_f32: alpha must be numeric".into()),
            };
            let xp = mem_addr(arg(a, 1)?, "simd.axpy_f32")? as *const f32;
            let yp = mem_addr(arg(a, 2)?, "simd.axpy_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.axpy_f32")?;
            for i in 0..n.max(0) as usize {
                unsafe { *yp.add(i) += alpha * *xp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "add_f32",
        arity: 4,
        symbol: "lumen_simd_add_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.add_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.add_f32")? as *const f32;
            let op = mem_addr(arg(a, 2)?, "simd.add_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.add_f32")?;
            for i in 0..n.max(0) as usize {
                unsafe { *op.add(i) = *ap.add(i) + *bp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "mul_f32",
        arity: 4,
        symbol: "lumen_simd_mul_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.mul_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.mul_f32")? as *const f32;
            let op = mem_addr(arg(a, 2)?, "simd.mul_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.mul_f32")?;
            for i in 0..n.max(0) as usize {
                unsafe { *op.add(i) = *ap.add(i) * *bp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "relu_f32",
        arity: 3,
        symbol: "lumen_simd_relu_f32",
        eval: |a| {
            let xp = mem_addr(arg(a, 0)?, "simd.relu_f32")? as *const f32;
            let op = mem_addr(arg(a, 1)?, "simd.relu_f32")? as *mut f32;
            let n = mem_int(arg(a, 2)?, "simd.relu_f32")?;
            for i in 0..n.max(0) as usize {
                let v = unsafe { *xp.add(i) };
                unsafe { *op.add(i) = if v > 0.0 { v } else { 0.0 } };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "gemm_f32",
        arity: 6,
        symbol: "lumen_simd_gemm_f32",
        eval: |a| {
            let m = mem_int(arg(a, 0)?, "simd.gemm_f32")?.max(0) as usize;
            let n = mem_int(arg(a, 1)?, "simd.gemm_f32")?.max(0) as usize;
            let k = mem_int(arg(a, 2)?, "simd.gemm_f32")?.max(0) as usize;
            let ap = mem_addr(arg(a, 3)?, "simd.gemm_f32")? as *const f32;
            let bp = mem_addr(arg(a, 4)?, "simd.gemm_f32")? as *const f32;
            let cp = mem_addr(arg(a, 5)?, "simd.gemm_f32")? as *mut f32;
            for i in 0..m {
                for j in 0..n {
                    let mut s = 0.0f32;
                    for p in 0..k {
                        s += unsafe { *ap.add(i * k + p) * *bp.add(p * n + j) };
                    }
                    unsafe { *cp.add(i * n + j) = s };
                }
            }
            Ok(Value::Nil)
        },
    },
    // ---- gpu.* (CUDA driver nvcuda.dll bridge in lumen_rt.c) ---------------
    ModuleFn { module: "gpu", name: "available", arity: 0, symbol: "lumen_gpu_available", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "device_count", arity: 0, symbol: "lumen_gpu_device_count", eval: |_| Ok(Value::Int(0)) },
    ModuleFn { module: "gpu", name: "device_name", arity: 1, symbol: "lumen_gpu_device_name", eval: |_| Ok(Value::Str(std::rc::Rc::new(String::new()))) },
    ModuleFn { module: "gpu", name: "init", arity: 1, symbol: "lumen_gpu_init", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "alloc", arity: 1, symbol: "lumen_gpu_alloc", eval: |_| Ok(Value::Int(0)) },
    ModuleFn { module: "gpu", name: "free", arity: 1, symbol: "lumen_gpu_free", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "copy_h2d", arity: 3, symbol: "lumen_gpu_copy_h2d", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "copy_d2h", arity: 3, symbol: "lumen_gpu_copy_d2h", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "memset", arity: 3, symbol: "lumen_gpu_memset", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "arg_clear", arity: 0, symbol: "lumen_gpu_arg_clear", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "arg_buf", arity: 1, symbol: "lumen_gpu_arg_buf", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "arg_i32", arity: 1, symbol: "lumen_gpu_arg_i32", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "arg_i64", arity: 1, symbol: "lumen_gpu_arg_i64", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "arg_f32", arity: 1, symbol: "lumen_gpu_arg_f32", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "arg_f64", arity: 1, symbol: "lumen_gpu_arg_f64", eval: |_| Ok(Value::Nil) },
    ModuleFn { module: "gpu", name: "launch", arity: 7, symbol: "lumen_gpu_launch", eval: |_| Ok(Value::Bool(false)) },
    ModuleFn { module: "gpu", name: "sync", arity: 0, symbol: "lumen_gpu_sync", eval: |_| Ok(Value::Bool(false)) },
];

fn aligned_allocs() -> &'static std::sync::Mutex<std::collections::HashMap<usize, std::alloc::Layout>>
{
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, std::alloc::Layout>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn interp_virtual_alloc(sz: i64, prot: i64) -> Result<usize, String> {
    if sz <= 0 {
        return Ok(0);
    }
    extern "system" {
        fn VirtualAlloc(addr: *mut u8, size: usize, fl_type: u32, fl_prot: u32) -> *mut u8;
    }
    let fl_prot = match prot {
        1 => 0x02, // PAGE_READONLY
        2 => 0x04, // PAGE_READWRITE
        4 => 0x20, // PAGE_EXECUTE_READ
        6 => 0x40, // PAGE_EXECUTE_READWRITE
        _ => 0x04,
    };
    let p = unsafe { VirtualAlloc(std::ptr::null_mut(), sz as usize, 0x3000, fl_prot) };
    if p.is_null() {
        return Err("mem.virtual_alloc: VirtualAlloc failed".into());
    }
    Ok(p as usize)
}

#[cfg(not(windows))]
fn interp_virtual_alloc(sz: i64, _prot: i64) -> Result<usize, String> {
    if sz <= 0 {
        return Ok(0);
    }
    let layout = std::alloc::Layout::from_size_align(sz as usize, 4096).unwrap();
    Ok(unsafe { std::alloc::alloc_zeroed(layout) } as usize)
}

#[cfg(windows)]
fn interp_virtual_free(p: usize, _sz: i64) {
    if p == 0 {
        return;
    }
    extern "system" {
        fn VirtualFree(addr: *mut u8, size: usize, dw_type: u32) -> i32;
    }
    unsafe {
        VirtualFree(p as *mut u8, 0, 0x8000);
    }
}

#[cfg(not(windows))]
fn interp_virtual_free(_p: usize, _sz: i64) {}

#[cfg(windows)]
fn interp_virtual_protect(p: usize, sz: i64, prot: i64) -> bool {
    if p == 0 || sz <= 0 {
        return false;
    }
    extern "system" {
        fn VirtualProtect(addr: *mut u8, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
    }
    let fl_prot = match prot {
        1 => 0x02,
        2 => 0x04,
        4 => 0x20,
        6 => 0x40,
        _ => 0x04,
    };
    let mut old = 0u32;
    unsafe { VirtualProtect(p as *mut u8, sz as usize, fl_prot, &mut old) != 0 }
}

#[cfg(not(windows))]
fn interp_virtual_protect(_p: usize, _sz: i64, _prot: i64) -> bool {
    false
}

pub fn is_module(name: &str) -> bool {
    MODULE_FUNCS.iter().any(|f| f.module == name)
}

pub fn lookup(module: &str, name: &str) -> Option<&'static ModuleFn> {
    MODULE_FUNCS
        .iter()
        .find(|f| f.module == module && f.name == name)
}

#[cfg(test)]
mod tests {
    use super::{lookup, Value};

    #[test]
    fn math_ok() {
        let f = lookup("math", "log2").expect("math.log2 missing");
        assert!(
            matches!((f.eval)(&[Value::Float(8.0)]).unwrap(), Value::Float(x) if (x - 3.0).abs() < 1e-12)
        );
        let h = lookup("math", "hypot").expect("math.hypot missing");
        assert!(
            matches!((h.eval)(&[Value::Float(3.0), Value::Float(4.0)]).unwrap(), Value::Float(x) if (x - 5.0).abs() < 1e-12)
        );
        assert!(lookup("math", "tau").is_some());
        assert!(lookup("math", "atan2").is_some());
        assert!(lookup("math", "round").is_some());

        let gcd = lookup("math", "gcd").expect("math.gcd missing");
        assert!(matches!(
            (gcd.eval)(&[Value::Int(48), Value::Int(36)]).unwrap(),
            Value::Int(12)
        ));
        assert!(matches!(
            (gcd.eval)(&[Value::Int(-12), Value::Int(8)]).unwrap(),
            Value::Int(4)
        ));
        let lcm = lookup("math", "lcm").expect("math.lcm missing");
        assert!(matches!(
            (lcm.eval)(&[Value::Int(4), Value::Int(6)]).unwrap(),
            Value::Int(12)
        ));
        assert!(matches!(
            (lcm.eval)(&[Value::Int(0), Value::Int(5)]).unwrap(),
            Value::Int(0)
        ));
        let fac = lookup("math", "factorial").expect("math.factorial missing");
        assert!(matches!(
            (fac.eval)(&[Value::Int(5)]).unwrap(),
            Value::Int(120)
        ));
        assert!(matches!(
            (fac.eval)(&[Value::Int(-3)]).unwrap(),
            Value::Int(0)
        ));
        for n in ["fmod", "copysign", "log1p", "expm1", "isfinite"] {
            assert!(lookup("math", n).is_some(), "math.{n} missing");
        }
    }

    #[test]
    fn os_ok() {
        for name in [
            "setenv", "cwd", "time", "clock", "getpid", "sep", "platform", "system", "exec",
            "exit", "args",
        ] {
            assert!(lookup("os", name).is_some(), "os.{name} not registered");
        }
    }

    #[test]
    fn net_ok() {
        for (name, arity) in [
            ("listen", 2u8),
            ("accept", 1),
            ("connect", 2),
            ("udp", 2),
            ("send", 2),
            ("recv", 2),
            ("sendto", 4),
            ("recvfrom", 2),
            ("close", 1),
            ("shutdown", 2),
            ("set_timeout", 2),
            ("set_blocking", 2),
            ("set_opt", 3),
            ("poll", 2),
            ("resolve", 1),
            ("local_port", 1),
            ("errno", 0),
        ] {
            let f = lookup("net", name).unwrap_or_else(|| panic!("net.{name} missing"));
            assert_eq!(f.arity, arity, "net.{name} arity");
        }
    }

    #[test]
    fn rand_seedable() {
        let seed = lookup("rand", "seed").expect("rand.seed missing");
        let rint = lookup("rand", "int").expect("rand.int missing");
        assert!(lookup("rand", "float").is_some());
        let roll = |args: &[Value]| match (rint.eval)(args).unwrap() {
            Value::Int(n) => n,
            _ => panic!("rand.int did not return an int"),
        };
        (seed.eval)(&[Value::Int(42)]).unwrap();
        let a1 = roll(&[Value::Int(1), Value::Int(1000)]);
        let a2 = roll(&[Value::Int(1), Value::Int(1000)]);
        (seed.eval)(&[Value::Int(42)]).unwrap();
        let b1 = roll(&[Value::Int(1), Value::Int(1000)]);
        let b2 = roll(&[Value::Int(1), Value::Int(1000)]);
        assert_eq!((a1, a2), (b1, b2), "same seed must reproduce the sequence");

        for _ in 0..1000 {
            let r = roll(&[Value::Int(5), Value::Int(7)]);
            assert!((5..=7).contains(&r), "out of range: {r}");
        }
    }

    #[test]
    fn json_roundtrip() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let strn = lookup("json", "stringify").expect("json.stringify missing");
        let parse = lookup("json", "parse").expect("json.parse missing");

        let list = Value::List(Rc::new(RefCell::new(vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
        ])));
        let out = (strn.eval)(&[list]).unwrap();
        assert!(matches!(&out, Value::Str(s) if s.as_str() == "[1,2,3]"));

        let parsed =
            (parse.eval)(&[Value::Str(Rc::new("{\"a\": 1, \"b\": [2, 3]}".to_string()))]).unwrap();
        let re = (strn.eval)(&[parsed]).unwrap();
        assert!(matches!(&re, Value::Str(s) if s.as_str() == "{\"a\":1,\"b\":[2,3]}"));

        assert!(matches!(
            (parse.eval)(&[Value::Str(Rc::new("{nope".to_string()))]).unwrap(),
            Value::Nil
        ));
    }

    #[test]
    fn time_utc() {
        let fmt = lookup("time", "format").expect("time.format missing");
        let f = |secs: i64| match (fmt.eval)(&[Value::Int(secs)]).unwrap() {
            Value::Str(s) => s.to_string(),
            _ => panic!("time.format did not return a string"),
        };
        assert_eq!(f(0), "1970-01-01 00:00:00");
        assert_eq!(f(1_700_000_000), "2023-11-14 22:13:20");

        assert_eq!(f(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(f(1_582_934_400), "2020-02-29 00:00:00");
        assert!(lookup("time", "now").is_some());
        assert!(lookup("time", "sleep").is_some());
    }

    #[test]
    fn symbols_unique() {
        let mut syms: Vec<&str> = super::MODULE_FUNCS.iter().map(|f| f.symbol).collect();
        let n = syms.len();
        syms.sort_unstable();
        syms.dedup();
        assert_eq!(syms.len(), n, "duplicate runtime symbol in MODULE_FUNCS");
    }

    #[test]
    fn mem_ok() {
        let alloc = lookup("mem", "alloc").unwrap();
        let free = lookup("mem", "free").unwrap();
        let set = lookup("mem", "set").unwrap();
        let copy = lookup("mem", "copy").unwrap();
        let cmp = lookup("mem", "cmp").unwrap();
        let wi32 = lookup("mem", "write_i32").unwrap();
        let ri32 = lookup("mem", "read_i32").unwrap();
        let wf32 = lookup("mem", "write_f32").unwrap();
        let rf32 = lookup("mem", "read_f32").unwrap();

        let p = (alloc.eval)(&[Value::Int(32)]).unwrap();
        let q = (alloc.eval)(&[Value::Int(32)]).unwrap();
        (set.eval)(&[p.clone(), Value::Int(0), Value::Int(32)]).unwrap();
        (wi32.eval)(&[p.clone(), Value::Int(-42)]).unwrap();
        assert!(matches!((ri32.eval)(std::slice::from_ref(&p)).unwrap(), Value::Int(-42)));
        (copy.eval)(&[q.clone(), p.clone(), Value::Int(32)]).unwrap();
        assert!(matches!(
            (cmp.eval)(&[p.clone(), q.clone(), Value::Int(32)]).unwrap(),
            Value::Int(0)
        ));
        (wf32.eval)(&[q.clone(), Value::Float(1.5)]).unwrap();
        assert!(matches!(
            (rf32.eval)(std::slice::from_ref(&q)).unwrap(),
            Value::Float(x) if (x - 1.5).abs() < 1e-6
        ));
        (free.eval)(&[p]).unwrap();
        (free.eval)(&[q]).unwrap();
    }
}
