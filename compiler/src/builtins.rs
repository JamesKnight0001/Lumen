//! Built-in standard-library modules (math, os, rand, time, json, cffi, ...).
//! The MODULE_FUNCS table is the single source of truth: every entry binds a
//! module.name to its arity, the runtime C symbol, and an `eval` closure the
//! interpreter uses. It is joined from the tables in `builtins/`, and
//! is_module/lookup both read it, so adding a builtin is a single edit there.
use crate::interp::Value;

mod base;
mod big_div;
mod big_mul;
mod collections;
mod compute;
mod concurrency;
mod containers;
mod files;
pub(crate) mod format_spec;
mod formats;
mod host_io;
mod net_memory;
mod numbers;
mod shell;
mod streams;
mod web;
pub(crate) use containers::heap_call;
use containers::*;
use host_io::*;
use numbers::*;

#[derive(Clone, Copy)]
pub struct ModuleFn {
    pub module: &'static str,

    pub name: &'static str,

    pub arity: u8,

    pub symbol: &'static str,

    pub eval: fn(&[Value]) -> Result<Value, String>,
}

pub(crate) fn as_f(v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(x) => Ok(*x),
        Value::Int(n) => Ok(*n as f64),
        _ => Err("math: expected a number".into()),
    }
}

/// The nearest float to the cube root of `x`. Math libraries differ in the last
/// digit; one Newton step with the exact error of `r * r * r` corrects it. The
/// same as `lumen_cbrt` in the C runtime.
pub(crate) fn cube_root(x: f64) -> f64 {
    // The cube of a tiny root has too few digits left to compare with.
    if x != 0.0 && x.abs() < 2f64.powi(-900) {
        return cube_root(x * 2f64.powi(600)) * 2f64.powi(-200);
    }
    let r = x.cbrt();
    let square = r * r;
    let cube = square * r;
    let error = (cube - x) + (square.mul_add(r, -cube) + r.mul_add(r, -square) * r);
    let better = r - error / (3.0 * square);
    if x != 0.0 && better.is_finite() {
        better
    } else {
        r
    }
}

/// What `io.eprint` writes for a value: a string as its bytes, anything else as
/// `print` shows it.
pub(crate) fn shown(v: &Value) -> Vec<u8> {
    match v {
        Value::Str(s) => s.as_bytes().to_vec(),
        other => other.to_string().into_bytes(),
    }
}

/// Argument `i` of a `math.*` function as a float.
pub(crate) fn math_arg(args: &[Value], i: usize, who: &str) -> Result<f64, String> {
    as_f(arg(args, i)?).map_err(|_| format!("{who}: expected a number"))
}

pub(crate) fn arg(args: &[Value], i: usize) -> Result<&Value, String> {
    args.get(i)
        .ok_or_else(|| "math: missing argument".to_string())
}

pub(crate) fn as_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.text().into_owned(),
        _ => String::new(),
    }
}

/// The error for a value where a string must be, as `as_str` of the native
/// runtime words it.
pub(crate) fn no_string(v: &Value) -> String {
    format!("expected a string, got {}", crate::interp::kind_name(v))
}

/// The text of a value that must be a string.
pub(crate) fn text_of(v: &Value) -> Result<String, String> {
    match v {
        Value::Str(s) => Ok(s.text().into_owned()),
        other => Err(no_string(other)),
    }
}

/// The keys and values of a map of strings.
pub(crate) fn text_pairs(m: &crate::interp::LumenMap) -> Result<Vec<(String, String)>, String> {
    m.iter().map(|(k, v)| Ok((text_of(k)?, text_of(v)?))).collect()
}

pub(crate) fn str_arg(args: &[Value], i: usize) -> Result<String, String> {
    text_of(arg(args, i)?)
}

/// Whether an argument that may be left out as `nil` is there.
pub(crate) fn is_given(args: &[Value], i: usize) -> bool {
    !matches!(args.get(i), None | Some(Value::Nil))
}

pub(crate) fn data_arg(args: &[Value], i: usize) -> Result<Vec<u8>, String> {
    match arg(args, i)? {
        Value::Str(s) => Ok(s.as_bytes().to_vec()),
        other => Err(no_string(other)),
    }
}

/// The bytes of an argument, each as the character with that number. For
/// functions that split text at ASCII characters and must keep every byte.
pub(crate) fn byte_chars_arg(args: &[Value], i: usize) -> Result<String, String> {
    Ok(data_arg(args, i)?.into_iter().map(char::from).collect())
}

/// The way back from `byte_chars_arg`.
pub(crate) fn chars_val(s: impl AsRef<str>) -> Value {
    str_val(s.as_ref().chars().map(|c| c as u8).collect::<Vec<u8>>())
}

pub(crate) fn str_val(s: impl Into<crate::lstr::LStr>) -> Value {
    Value::text(s)
}

pub(crate) fn list_val(items: Vec<Value>) -> Value {
    Value::new_list(items)
}

pub(crate) fn cbuf_of(v: &Value) -> Result<std::rc::Rc<std::cell::RefCell<Vec<u8>>>, String> {
    match v {
        Value::CBuf(b) => Ok(b.clone()),
        _ => Err("cffi: expected a cbuf".into()),
    }
}

/// An argument that must be an int. `what` names the function and the argument.
pub(crate) fn want_int(v: &Value, what: &str) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err(format!("{what} must be an int")),
    }
}

/// The number of a handle. `error` is what a value of another type raises.
pub(crate) fn handle_of(v: &Value, error: &str) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err(error.into()),
    }
}

pub(crate) fn int_of(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Float(x) => *x as i64,
        _ => 0,
    }
}

extern "C" {
    fn malloc(size: usize) -> *mut core::ffi::c_void;
    fn realloc(p: *mut core::ffi::c_void, size: usize) -> *mut core::ffi::c_void;
    fn free(p: *mut core::ffi::c_void);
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
    Ok((n as u64) as usize)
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

/// The number that `cffi.<who>` stores or uses as an address. A buffer and a
/// text stand for the place of their bytes, as in a compiled program.
fn c_word(v: &Value, who: &str, expected: &str) -> Result<i64, String> {
    crate::casts::refuse_object(v, &format!("cffi.{who} expected {expected}"))?;
    Ok(match v {
        Value::CBuf(b) => b.borrow().as_ptr() as i64,
        Value::Str(s) => crate::c_text::address(s),
        _ => int_of(v),
    })
}

fn c_float(v: &Value, who: &str) -> Result<f64, String> {
    crate::casts::refuse_no_float(v, &format!("cffi.{who} expected a number"))?;
    Ok(float_of(v))
}

fn cbuf_bounds(len: usize, off: i64, width: usize, who: &str) -> Result<usize, String> {
    let Some(end) = usize::try_from(off)
        .ok()
        .and_then(|offset| offset.checked_add(width))
    else {
        return Err(format!("{who}: offset {off} out of bounds (size {len})"));
    };
    if end > len {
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
    let mut data = b
        .try_borrow_mut()
        .map_err(|_| format!("{who}: cbuf is pinned by an active native call"))?;
    let o = cbuf_bounds(data.len(), off, width, who)?;
    write(&mut data[o..o + width]);
    Ok(Value::Nil)
}

fn cget_bytes(args: &[Value], width: usize, who: &str) -> Result<(Vec<u8>, ()), String> {
    let b = cbuf_of(arg(args, 0)?)?;
    let off = int_of(arg(args, 1)?);
    let data = b
        .try_borrow()
        .map_err(|_| format!("{who}: cbuf is pinned by an active native call"))?;
    let o = cbuf_bounds(data.len(), off, width, who)?;
    Ok((data[o..o + width].to_vec(), ()))
}

fn cffi_utf16_buf(args: &[Value]) -> Result<Value, String> {
    let Value::Str(value) = arg(args, 0)? else {
        return Err("cffi.utf16_buf: expected a string".into());
    };
    let value = value.text();
    if value.contains('\0') {
        return Err("cffi.utf16_buf: string contains an interior NUL".into());
    }
    let mut utf16 = Vec::new();
    for unit in value.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    utf16.extend_from_slice(&[0, 0]);
    Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(
        utf16,
    ))))
}

fn cffi_utf16_read(args: &[Value]) -> Result<Value, String> {
    let buffer = cbuf_of(arg(args, 0)?)?;
    let bytes = buffer
        .try_borrow()
        .map_err(|_| "cffi.utf16_read: cbuf is pinned by an active native call")?;
    if bytes.len() % 2 != 0 {
        return Err("cffi.utf16_read: buffer size must be even".into());
    }
    let mut units = Vec::new();
    let mut terminated = false;
    for pair in bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            terminated = true;
            break;
        }
        units.push(unit);
    }
    if !terminated {
        return Err("cffi.utf16_read: missing NUL terminator".into());
    }
    let decoded = String::from_utf16(&units)
        .map_err(|_| "cffi.utf16_read: invalid UTF-16 surrogate sequence")?;
    Ok(str_val(decoded))
}

#[cfg(any(windows, unix))]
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

#[cfg(not(any(windows, unix)))]
fn com_vcall(_obj: i64, _slot: i64, _args: &[u8], _rkind: i64) -> Result<Value, String> {
    Err("vcall: COM/vtable calls are only supported on Windows and Unix".into())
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

pub(crate) fn json_num(v: &Value) -> String {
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

pub(crate) fn json_escape(s: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &b in s {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\r' => out.extend_from_slice(b"\\r"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            b if b < 0x20 => out.extend_from_slice(format!("\\u{b:04x}").as_bytes()),
            b => out.push(b),
        }
    }
    out.push(b'"');
}

/// Lists and maps inside each other that JSON text can hold, read or written.
pub(crate) const JSON_MAX_DEPTH: usize = 512;

/// The error for a list or map inside `depth` others that JSON cannot hold.
/// One that contains itself ends here too.
pub(crate) fn json_check_depth(depth: usize) -> Result<(), String> {
    if depth < JSON_MAX_DEPTH {
        return Ok(());
    }
    Err(format!("json: the value is nested more than {JSON_MAX_DEPTH} deep, or contains itself"))
}

fn json_write(v: &Value, depth: usize, out: &mut Vec<u8>) -> Result<(), String> {
    if matches!(v, Value::List(_) | Value::Map(_)) {
        json_check_depth(depth)?;
    }
    match v {
        // JSON has no infinity and no NaN.
        Value::Float(x) if !x.is_finite() => out.extend_from_slice(b"null"),
        Value::Int(_) | Value::Float(_) => out.extend_from_slice(json_num(v).as_bytes()),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Nil => out.extend_from_slice(b"null"),
        Value::Str(s) => json_escape(s.as_bytes(), out),
        Value::List(items) => {
            out.push(b'[');
            for (i, el) in items.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                json_write(el, depth + 1, out)?;
            }
            out.push(b']');
        }
        Value::Map(entries) => {
            out.push(b'{');
            for (i, (k, val)) in entries.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }

                json_escape(json_key(k).as_bytes(), out);
                out.push(b':');
                json_write(val, depth + 1, out)?;
            }
            out.push(b'}');
        }

        _ => out.extend_from_slice(b"null"),
    }
    Ok(())
}

pub(crate) fn json_key(k: &Value) -> crate::lstr::LStr {
    match k {
        Value::Str(s) => s.as_ref().clone(),
        Value::Int(_) | Value::Float(_) => json_num(k).into(),
        Value::Bool(b) => b.to_string().into(),
        Value::Nil => "nil".into(),
        other => crate::interp::join_values(std::slice::from_ref(other), b""),
    }
}

pub(crate) fn json_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\n' | 0x0d) {
        *pos += 1;
    }
}

/// The value at `pos`, or None with `pos` where the text goes wrong. `deep`
/// tells whether it only goes deeper than `JSON_MAX_DEPTH`.
pub(crate) fn json_val(b: &[u8], pos: &mut usize, depth: usize, deep: &mut bool) -> Option<Value> {
    json_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'"' => json_str(b, pos).map(str_val),
        b'{' | b'[' if depth >= JSON_MAX_DEPTH => {
            *deep = true;
            None
        }
        b'{' => parse_obj(b, pos, depth + 1, deep),
        b'[' => parse_arr(b, pos, depth + 1, deep),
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

/// Four hex digits at `at`.
fn json_hex4(b: &[u8], at: usize) -> Option<u32> {
    let digits = b.get(at..at + 4)?;
    digits.iter().try_fold(0, |v, &d| Some(v * 16 + (d as char).to_digit(16)?))
}

// The native runtime has the same rules in lumen_rt/json_parse.c.
fn json_str(b: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    *pos += 1;
    let mut buf: Vec<u8> = Vec::new();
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
                b'"' => buf.push(b'"'),
                b'\\' => buf.push(b'\\'),
                b'/' => buf.push(b'/'),
                b'n' => buf.push(b'\n'),
                b't' => buf.push(b'\t'),
                b'r' => buf.push(b'\r'),
                b'b' => buf.push(0x08),
                b'f' => buf.push(0x0c),
                b'u' => {
                    let mut cp = json_hex4(b, *pos)?;
                    *pos += 4;
                    if (0xD800..=0xDBFF).contains(&cp)
                        && b[*pos..].starts_with(b"\\u")
                    {
                        if let Some(lo) = json_hex4(b, *pos + 2) {
                            if (0xDC00..=0xDFFF).contains(&lo) {
                                *pos += 6;
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            }
                        }
                    }
                    let ch = char::from_u32(cp).unwrap_or('\u{fffd}');
                    let mut tmp = [0u8; 4];
                    buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                }
                other => buf.push(other),
            }
        } else {
            buf.push(c);
        }
    }
    if *pos >= b.len() || b[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    Some(buf)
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
    if !is_float {
        if let Ok(whole) = tok.parse::<i64>() {
            return Some(Value::Int(whole));
        }
    }
    // Also an integer that is too large.
    tok.parse::<f64>().ok().map(Value::Float)
}

fn parse_arr(b: &[u8], pos: &mut usize, depth: usize, deep: &mut bool) -> Option<Value> {
    *pos += 1;
    let items: std::rc::Rc<std::cell::RefCell<Vec<Value>>> = Default::default();
    json_ws(b, pos);
    if *pos < b.len() && b[*pos] == b']' {
        *pos += 1;
        return Some(Value::List(items));
    }
    loop {
        let el = json_val(b, pos, depth, deep)?;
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

fn parse_obj(b: &[u8], pos: &mut usize, depth: usize, deep: &mut bool) -> Option<Value> {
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
        let val = json_val(b, pos, depth, deep)?;
        // lumen_map dedups by key (last wins), matching object semantics.
        pairs.push((Value::text(key), val));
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

// ---- Wave C stdlib helpers (path, fs, bits, bytes, crypto, regex, proc, http) ---

fn path_to_fwd(p: &str) -> String {
    p.replace('\\', "/")
}

fn path_split_root(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b.get(2) == Some(&b'/') {
            (&s[..3], &s[3..])
        } else {
            (&s[..2], &s[2..])
        }
    } else if let Some(rest) = s.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", s)
    }
}

fn path_normalize_str(p: &str) -> String {
    let fwd = path_to_fwd(p);
    let (root, rest) = path_split_root(&fwd);
    let abs_root = root == "/" || (root.len() == 3 && root.ends_with(":/"));
    let mut segs: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = segs.last() {
                    if last != ".." {
                        segs.pop();
                        continue;
                    }
                }
                if !abs_root {
                    segs.push("..");
                }
            }
            other => segs.push(other),
        }
    }
    let mut out = String::from(root);
    out.push_str(&segs.join("/"));
    if out.is_empty() {
        ".".to_string()
    } else {
        out
    }
}

fn path_is_abs_str(p: &str) -> bool {
    let b = p.as_bytes();
    if b.starts_with(b"/") || b.starts_with(b"\\") {
        return true;
    }
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

fn path_dirname_str(p: &str) -> String {
    let fwd = path_to_fwd(p);
    let (root, _) = path_split_root(&fwd);
    let mut s = fwd.as_str();
    while s.len() > root.len() && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    if s == root {
        return root.to_string();
    }
    match s.rfind('/') {
        None => root.to_string(),
        Some(idx) if idx < root.len() => root.to_string(),
        Some(idx) => s[..idx].to_string(),
    }
}

fn path_basename_str(p: &str) -> String {
    let fwd = path_to_fwd(p);
    let (root, _) = path_split_root(&fwd);
    let mut s = fwd.as_str();
    while s.len() > root.len() && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    if s == root {
        return String::new();
    }
    match s.rfind('/') {
        Some(idx) => s[idx + 1..].to_string(),
        None => s[root.len()..].to_string(),
    }
}

fn path_split_ext_base(base: &str) -> (&str, &str) {
    match base.rfind('.') {
        Some(idx) if idx > 0 => (&base[..idx], &base[idx..]),
        _ => (base, ""),
    }
}

fn fs_walk_collect(
    base: &std::path::Path,
    rel: &str,
    out: &mut Vec<String>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(base)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let next_rel = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let p = entry.path();
        if p.is_dir() {
            let _ = fs_walk_collect(&p, &next_rel, out);
        } else {
            out.push(next_rel);
        }
    }
    Ok(())
}

/// The `max_bytes` argument of the `compress` functions whose name ends in `_max`.
fn max_bytes(v: &Value, who: &str) -> Result<usize, String> {
    match v {
        Value::Int(n) => usize::try_from(*n).ok(),
        _ => None,
    }
    .ok_or_else(|| format!("{who}: max_bytes must be an int, 0 or more"))
}

pub(crate) fn val_bytes(v: &Value, who: &str) -> Result<Vec<u8>, String> {
    match v {
        Value::Str(s) => Ok(s.as_bytes().to_vec()),
        Value::List(xs) => Ok(xs
            .borrow()
            .iter()
            .map(|e| (int_of(e) & 0xFF) as u8)
            .collect()),
        _ => Err(format!("{who}: expected string or list<int>")),
    }
}

pub(crate) fn bytes_to_hex_str(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xF) as usize] as char);
    }
    out
}

fn hex_decode_str(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

pub(crate) fn b64_encode_bytes(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < data.len() {
        let a = data[i] as u32;
        let b = if i + 1 < data.len() {
            data[i + 1] as u32
        } else {
            0
        };
        let c = if i + 2 < data.len() {
            data[i + 2] as u32
        } else {
            0
        };
        let n = (a << 16) | (b << 8) | c;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        out.push(if i + 1 < data.len() {
            TBL[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if i + 2 < data.len() {
            TBL[(n & 63) as usize] as char
        } else {
            '='
        });
        i += 3;
    }
    out
}

pub(crate) fn b64_decode_vec(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let idx = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for (ci, chunk) in clean.chunks_exact(4).enumerate() {
        let is_last = ci + 1 == clean.len() / 4;
        let pad = if chunk[2] == b'=' && chunk[3] == b'=' {
            2
        } else if chunk[3] == b'=' {
            1
        } else {
            0
        };
        if pad > 0 && !is_last {
            return None;
        }
        let a = idx(chunk[0])?;
        let b = idx(chunk[1])?;
        let c = if pad == 2 { 0 } else { idx(chunk[2])? };
        let d = if pad >= 1 { 0 } else { idx(chunk[3])? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if pad < 1 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

pub(crate) fn hmac_sha256_bytes(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let kh = crate::sha256::digest(key);
        k_block[..32].copy_from_slice(&kh);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Vec::with_capacity(64 + msg.len());
    let mut opad = Vec::with_capacity(64 + 32);
    for &b in &k_block {
        ipad.push(b ^ 0x36);
        opad.push(b ^ 0x5c);
    }
    ipad.extend_from_slice(msg);
    let inner = crate::sha256::digest(&ipad);
    opad.extend_from_slice(&inner);
    crate::sha256::digest(&opad)
}

pub(crate) fn crc32_bytes(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

fn fnv1a32_bytes(data: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193u32);
    }
    h
}

pub(crate) fn fill_csprng(buf: &mut [u8]) -> Result<(), String> {
    if buf.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        type BCryptGenRandomFn =
            unsafe extern "system" fn(*mut core::ffi::c_void, *mut u8, u32, u32) -> i32;
        unsafe {
            let h = crate::stdlib_l2b::win::system_library("bcrypt.dll");
            if !h.is_null() {
                let name = b"BCryptGenRandom\0";
                let fp = crate::stdlib_l2b::win::GetProcAddress(h, name.as_ptr().cast());
                if !fp.is_null() {
                    let f: BCryptGenRandomFn = std::mem::transmute(fp);
                    if f(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, 2) >= 0 {
                        return Ok(());
                    }
                }
            }
        }
        Err("crypto.random_bytes: BCryptGenRandom failed".into())
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        let mut f =
            std::fs::File::open("/dev/urandom").map_err(|e| format!("crypto.random_bytes: {e}"))?;
        f.read_exact(buf)
            .map_err(|e| format!("crypto.random_bytes: {e}"))
    }
}

fn proc_result_map(status: i64, stdout: Vec<u8>, stderr: Vec<u8>) -> Value {
    let ok = status == 0;
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("status"), Value::Int(status)),
        (str_val("stdout"), str_val(stdout)),
        (str_val("stderr"), str_val(stderr)),
        (str_val("ok"), Value::Bool(ok)),
    ]))
}

fn http_result_map(resp: crate::http::HttpResponse) -> Value {
    let hdrs = Value::Map(crate::interp::lumen_map(
        resp.headers
            .into_iter()
            .map(|(k, v)| (str_val(k), str_val(v)))
            .collect(),
    ));
    let ok = (200..300).contains(&resp.status);
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("status"), Value::Int(resp.status)),
        (str_val("body"), str_val(resp.body)),
        (str_val("headers"), hdrs),
        (str_val("ok"), Value::Bool(ok)),
    ]))
}

// ---- tensor.* helpers ---------------------------------------------------
struct LumenTensor {
    rows: usize,
    cols: usize,
    data: Vec<f32>,
}

fn live_tensors() -> &'static std::sync::Mutex<std::collections::HashSet<usize>> {
    static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// The number of elements of a tensor, or an error when it is too large.
/// Each call that makes a tensor asks before it allocates.
fn tensor_len(rows: usize, cols: usize, who: &str) -> Result<usize, String> {
    crate::tensor_memory::count(&[rows, cols], std::mem::size_of::<f32>(), who)
}

fn tensor_number(v: &Value, who: &str) -> Result<f32, String> {
    match v {
        Value::Int(n) => Ok(*n as f32),
        Value::Float(x) => Ok(*x as f32),
        _ => Err(format!("{who}: expected a number")),
    }
}

fn tensor_addr(v: &Value, who: &str) -> Result<usize, String> {
    Ok(handle_of(v, &format!("{who}: invalid or freed tensor handle"))? as usize)
}

fn alloc_tensor(rows: usize, cols: usize, data: Vec<f32>) -> Result<Value, String> {
    if rows.saturating_mul(cols) != data.len() {
        return Err("tensor: dimension mismatch".into());
    }
    let ptr = Box::into_raw(Box::new(LumenTensor { rows, cols, data })) as usize;
    live_tensors().lock().unwrap().insert(ptr);
    Ok(Value::Int(ptr as i64))
}

fn with_tensor<R>(
    v: &Value,
    who: &str,
    f: impl FnOnce(&mut LumenTensor) -> Result<R, String>,
) -> Result<R, String> {
    let addr = tensor_addr(v, who)?;
    if !live_tensors().lock().unwrap().contains(&addr) {
        return Err(format!("{who}: invalid or freed tensor handle"));
    }
    let t = unsafe { &mut *(addr as *mut LumenTensor) };
    f(t)
}

fn with_tensor_pair<R>(
    av: &Value,
    bv: &Value,
    who: &str,
    f: impl FnOnce(&LumenTensor, &LumenTensor) -> Result<R, String>,
) -> Result<R, String> {
    let a = tensor_addr(av, who)?;
    let b = tensor_addr(bv, who)?;
    let guard = live_tensors().lock().unwrap();
    if !guard.contains(&a) || !guard.contains(&b) {
        return Err(format!("{who}: invalid or freed tensor handle"));
    }
    drop(guard);
    let ta = unsafe { &*(a as *const LumenTensor) };
    let tb = unsafe { &*(b as *const LumenTensor) };
    f(ta, tb)
}

// The registry. Order doesn't matter; lookup is a linear scan. Each entry's
// `symbol` is the runtime function the native backend links against, while
// `eval` is what the interpreter runs, so the two backends stay in sync.
const TABLES: &[&[ModuleFn]] = &[
    base::TABLE,
    net_memory::TABLE,
    concurrency::TABLE,
    compute::TABLE,
    files::TABLE,
    collections::TABLE,
    streams::TABLE,
    formats::TABLE,
    web::TABLE,
];

const fn entries() -> usize {
    let (mut table, mut n) = (0, 0);
    while table < TABLES.len() {
        n += TABLES[table].len();
        table += 1;
    }
    n
}

const fn joined() -> [ModuleFn; entries()] {
    let mut out = [TABLES[0][0]; entries()];
    let (mut table, mut n) = (0, 0);
    while table < TABLES.len() {
        let mut i = 0;
        while i < TABLES[table].len() {
            out[n] = TABLES[table][i];
            n += 1;
            i += 1;
        }
        table += 1;
    }
    out
}

/// Every builtin module function. Add one to the table of its module.
pub static MODULE_FUNCS: &[ModuleFn] = &joined();

fn aligned_allocs(
) -> &'static std::sync::Mutex<std::collections::HashMap<usize, std::alloc::Layout>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, std::alloc::Layout>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn f32_to_f16_bits(f: f32) -> u16 {
    let x = f.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let mant = x & 0x007F_FFFF;
    let exp = ((x >> 23) & 0xFF) as i32;
    if exp == 0xFF {
        if mant == 0 {
            return sign | 0x7C00;
        }
        let nan_m = (mant >> 13) as u16;
        return sign | 0x7C00 | if nan_m != 0 { nan_m } else { 1 };
    }
    let mut h_exp = exp - 127 + 15;
    if h_exp >= 31 {
        return sign | 0x7C00;
    }
    if h_exp <= 0 {
        if h_exp < -10 {
            return sign;
        }
        let sig = mant | 0x0080_0000;
        let shift = (14 - h_exp) as u32;
        let mut half_m = sig >> shift;
        let rem = sig & ((1u32 << shift) - 1);
        let mid = 1u32 << (shift - 1);
        if rem > mid || (rem == mid && (half_m & 1) != 0) {
            half_m += 1;
        }
        return sign | (half_m as u16);
    }
    let mut half_m = mant >> 13;
    let rem = mant & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (half_m & 1) != 0) {
        half_m += 1;
        if half_m == 0x0400 {
            half_m = 0;
            h_exp += 1;
            if h_exp >= 31 {
                return sign | 0x7C00;
            }
        }
    }
    sign | ((h_exp as u16) << 10) | (half_m as u16)
}

pub(crate) fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let mut mant = (h & 0x03FF) as u32;
    let f = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // A subnormal: move the leading bit up, one exponent step for each.
            let shift = mant.leading_zeros() - 21;
            mant = (mant << shift) & 0x03FF;
            sign | ((127 - 15 + 1 - shift) << 23) | (mant << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f)
}

pub(crate) fn f32_to_bf16_bits(f: f32) -> u16 {
    let mut x = f.to_bits();
    if (x & 0x7FFF_FFFF) > 0x7F80_0000 {
        return ((x >> 16) | 0x0040) as u16;
    }
    let lsb = (x >> 16) & 1;
    x = x.wrapping_add(0x7FFF + lsb);
    (x >> 16) as u16
}

pub(crate) fn bf16_bits_to_f32(b: u16) -> f32 {
    f32::from_bits((b as u32) << 16)
}

struct InterpMmapEntry {
    size: usize,
    #[cfg(windows)]
    h_file: *mut std::ffi::c_void,
    #[cfg(windows)]
    h_map: *mut std::ffi::c_void,
}

unsafe impl Send for InterpMmapEntry {}

fn mmap_table() -> &'static std::sync::Mutex<std::collections::HashMap<usize, InterpMmapEntry>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, InterpMmapEntry>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn interp_mmap_ro(path: &str) -> usize {
    use std::ffi::c_void;
    let Some(wide) = crate::ffi::wide_path(path) else {
        return 0;
    };
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *mut c_void,
            disp: u32,
            flags: u32,
            tmpl: *mut c_void,
        ) -> *mut c_void;
        fn GetFileSizeEx(file: *mut c_void, size: *mut i64) -> i32;
        fn CreateFileMappingA(
            file: *mut c_void,
            sa: *mut c_void,
            prot: u32,
            hi: u32,
            lo: u32,
            name: *const i8,
        ) -> *mut c_void;
        fn MapViewOfFile(
            map: *mut c_void,
            access: u32,
            off_hi: u32,
            off_lo: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    const INVALID_HANDLE: *mut c_void = (-1isize) as *mut c_void;
    unsafe {
        let hf = CreateFileW(
            wide.as_ptr(),
            0x8000_0000, // GENERIC_READ
            3,           // FILE_SHARE_READ | FILE_SHARE_WRITE
            std::ptr::null_mut(),
            3,    // OPEN_EXISTING
            0x80, // FILE_ATTRIBUTE_NORMAL
            std::ptr::null_mut(),
        );
        if hf == INVALID_HANDLE || hf.is_null() {
            return 0;
        }
        let mut sz: i64 = 0;
        if GetFileSizeEx(hf, &mut sz) == 0 || sz <= 0 {
            CloseHandle(hf);
            return 0;
        }
        let hm = CreateFileMappingA(hf, std::ptr::null_mut(), 0x02, 0, 0, std::ptr::null());
        if hm.is_null() {
            CloseHandle(hf);
            return 0;
        }
        let view = MapViewOfFile(hm, 0x0004, 0, 0, 0);
        if view.is_null() {
            CloseHandle(hm);
            CloseHandle(hf);
            return 0;
        }
        let addr = view as usize;
        if let Ok(mut tbl) = mmap_table().lock() {
            tbl.insert(
                addr,
                InterpMmapEntry {
                    size: sz as usize,
                    h_file: hf,
                    h_map: hm,
                },
            );
        }
        addr
    }
}

#[cfg(unix)]
mod unix_vm {
    use std::ffi::{c_int, c_void};

    pub const PROT_READ: c_int = 1;
    pub const PROT_WRITE: c_int = 2;
    pub const PROT_EXEC: c_int = 4;
    pub const MAP_SHARED: c_int = 0x01;
    pub const MAP_PRIVATE: c_int = 0x02;
    #[cfg(target_os = "linux")]
    pub const MAP_ANONYMOUS: c_int = 0x20;
    #[cfg(not(target_os = "linux"))]
    pub const MAP_ANONYMOUS: c_int = 0x1000;
    pub const MAP_FAILED: *mut c_void = (!0usize) as *mut c_void;

    extern "C" {
        pub fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, len: usize) -> c_int;
        pub fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    }

    pub fn prot_flags(prot: i64) -> c_int {
        match prot {
            1 => PROT_READ,
            2 => PROT_READ | PROT_WRITE,
            4 => PROT_READ | PROT_EXEC,
            6 => PROT_READ | PROT_WRITE | PROT_EXEC,
            _ => PROT_READ | PROT_WRITE,
        }
    }
}

#[cfg(unix)]
fn interp_mmap_ro(path: &str) -> usize {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::File::open(path) else {
        return 0;
    };
    let Ok(md) = file.metadata() else {
        return 0;
    };
    let sz = md.len() as usize;
    if sz == 0 {
        return 0;
    }
    let view = unsafe {
        unix_vm::mmap(
            std::ptr::null_mut(),
            sz,
            unix_vm::PROT_READ,
            unix_vm::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    if view == unix_vm::MAP_FAILED || view.is_null() {
        return 0;
    }
    let addr = view as usize;
    if let Ok(mut tbl) = mmap_table().lock() {
        tbl.insert(addr, InterpMmapEntry { size: sz });
    }
    addr
}

#[cfg(not(any(windows, unix)))]
fn interp_mmap_ro(_path: &str) -> usize {
    0
}

#[cfg(windows)]
fn interp_mmap_rw(path: &str, size: i64) -> usize {
    use std::ffi::c_void;
    if size <= 0 {
        return 0;
    }
    let Some(wide) = crate::ffi::wide_path(path) else {
        return 0;
    };
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *mut c_void,
            disp: u32,
            flags: u32,
            tmpl: *mut c_void,
        ) -> *mut c_void;
        fn SetFilePointerEx(file: *mut c_void, dist: i64, new_pos: *mut i64, method: u32) -> i32;
        fn SetEndOfFile(file: *mut c_void) -> i32;
        fn CreateFileMappingA(
            file: *mut c_void,
            sa: *mut c_void,
            prot: u32,
            hi: u32,
            lo: u32,
            name: *const i8,
        ) -> *mut c_void;
        fn MapViewOfFile(
            map: *mut c_void,
            access: u32,
            off_hi: u32,
            off_lo: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    const INVALID_HANDLE: *mut c_void = (-1isize) as *mut c_void;
    unsafe {
        let hf = CreateFileW(
            wide.as_ptr(),
            0xC000_0000, // GENERIC_READ | GENERIC_WRITE
            3,
            std::ptr::null_mut(),
            4,    // OPEN_ALWAYS
            0x80, // FILE_ATTRIBUTE_NORMAL
            std::ptr::null_mut(),
        );
        if hf == INVALID_HANDLE || hf.is_null() {
            return 0;
        }
        if SetFilePointerEx(hf, size, std::ptr::null_mut(), 0) == 0 || SetEndOfFile(hf) == 0 {
            CloseHandle(hf);
            return 0;
        }
        let hm = CreateFileMappingA(
            hf,
            std::ptr::null_mut(),
            0x04, // PAGE_READWRITE
            (size >> 32) as u32,
            (size & 0xFFFF_FFFF) as u32,
            std::ptr::null(),
        );
        if hm.is_null() {
            CloseHandle(hf);
            return 0;
        }
        let view = MapViewOfFile(hm, 0x000F_001F, 0, 0, size as usize);
        if view.is_null() {
            CloseHandle(hm);
            CloseHandle(hf);
            return 0;
        }
        let addr = view as usize;
        if let Ok(mut tbl) = mmap_table().lock() {
            tbl.insert(
                addr,
                InterpMmapEntry {
                    size: size as usize,
                    h_file: hf,
                    h_map: hm,
                },
            );
        }
        addr
    }
}

#[cfg(unix)]
fn interp_mmap_rw(path: &str, size: i64) -> usize {
    use std::os::unix::io::AsRawFd;
    if size <= 0 {
        return 0;
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    else {
        return 0;
    };
    if file.set_len(size as u64).is_err() {
        return 0;
    }
    let sz = size as usize;
    let view = unsafe {
        unix_vm::mmap(
            std::ptr::null_mut(),
            sz,
            unix_vm::PROT_READ | unix_vm::PROT_WRITE,
            unix_vm::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if view == unix_vm::MAP_FAILED || view.is_null() {
        return 0;
    }
    let addr = view as usize;
    if let Ok(mut tbl) = mmap_table().lock() {
        tbl.insert(addr, InterpMmapEntry { size: sz });
    }
    addr
}

#[cfg(not(any(windows, unix)))]
fn interp_mmap_rw(_path: &str, _size: i64) -> usize {
    0
}

fn interp_mmap_size(addr: usize) -> usize {
    mmap_table()
        .lock()
        .ok()
        .and_then(|tbl| tbl.get(&addr).map(|e| e.size))
        .unwrap_or(0)
}

#[cfg(windows)]
fn interp_munmap(addr: usize) {
    use std::ffi::c_void;
    extern "system" {
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    if let Ok(mut tbl) = mmap_table().lock() {
        if let Some(entry) = tbl.remove(&addr) {
            unsafe {
                UnmapViewOfFile(addr as *const c_void);
                CloseHandle(entry.h_map);
                CloseHandle(entry.h_file);
            }
        }
    }
}

#[cfg(unix)]
fn interp_munmap(addr: usize) {
    if let Ok(mut tbl) = mmap_table().lock() {
        if let Some(entry) = tbl.remove(&addr) {
            unsafe {
                unix_vm::munmap(addr as *mut std::ffi::c_void, entry.size);
            }
        }
    }
}

#[cfg(not(any(windows, unix)))]
fn interp_munmap(_addr: usize) {}

struct InterpBumpArena {
    base: *mut u8,
    cap: usize,
    used: usize,
}

/// The records that `arena.*` and `sync.*` give the program the address of.
/// A call checks that it got such an address, so that a number made up or
/// freed earlier raises an error instead of a crash. `raw_memory.c` does the
/// same for the native runtime.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Record {
    Arena,
    Mutex,
    Spinlock,
    Barrier,
    Channel,
}

fn live_records() -> std::sync::MutexGuard<'static, std::collections::HashSet<(usize, Record)>> {
    static SET: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<(usize, Record)>>,
    > = std::sync::OnceLock::new();
    SET.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn new_record<T>(value: T, kind: Record) -> usize {
    let address = Box::into_raw(Box::new(value)) as usize;
    live_records().insert((address, kind));
    address
}

/// The record behind the handle `v`. The handle 0 gives 0.
fn record_of(v: &Value, kind: Record, who: &str) -> Result<usize, String> {
    let address = handle_of(v, &format!("{who}: handle must be int"))? as usize;
    if address != 0 && !live_records().contains(&(address, kind)) {
        return Err(format!("{who}: invalid or freed handle"));
    }
    Ok(address)
}

/// The record behind `v`, no longer a handle from now on. The caller drops it.
fn take_record(v: &Value, kind: Record, who: &str) -> Result<usize, String> {
    let address = record_of(v, kind, who)?;
    live_records().remove(&(address, kind));
    Ok(address)
}

fn interp_arena_new(cap: i64) -> usize {
    let cap = if cap > 0 { cap as usize } else { 64 };
    let base = unsafe { malloc(cap) as *mut u8 };
    if base.is_null() {
        return 0;
    }
    new_record(InterpBumpArena { base, cap, used: 0 }, Record::Arena)
}

fn interp_arena_alloc(ap: usize, sz: i64) -> usize {
    if ap == 0 || sz <= 0 {
        return 0;
    }
    let a = unsafe { &mut *(ap as *mut InterpBumpArena) };
    let aligned = (a.used + 15) & !15;
    let need = sz as usize;
    if aligned > a.cap || need > a.cap - aligned {
        return 0;
    }
    let p = unsafe { a.base.add(aligned) } as usize;
    a.used = aligned + need;
    p
}

fn interp_arena_reset(ap: usize) {
    if ap != 0 {
        let a = unsafe { &mut *(ap as *mut InterpBumpArena) };
        a.used = 0;
    }
}

fn interp_arena_used(ap: usize) -> usize {
    if ap == 0 {
        return 0;
    }
    let a = unsafe { &*(ap as *const InterpBumpArena) };
    a.used
}

fn interp_arena_free(ap: usize) {
    if ap != 0 {
        let b = unsafe { Box::from_raw(ap as *mut InterpBumpArena) };
        unsafe { free(b.base as *mut core::ffi::c_void) };
    }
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

#[cfg(unix)]
fn interp_virtual_alloc(sz: i64, prot: i64) -> Result<usize, String> {
    if sz <= 0 {
        return Ok(0);
    }
    let p = unsafe {
        unix_vm::mmap(
            std::ptr::null_mut(),
            sz as usize,
            unix_vm::prot_flags(prot),
            unix_vm::MAP_PRIVATE | unix_vm::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if p == unix_vm::MAP_FAILED || p.is_null() {
        return Err("mem.virtual_alloc: mmap failed".into());
    }
    Ok(p as usize)
}

#[cfg(not(any(windows, unix)))]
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

#[cfg(unix)]
fn interp_virtual_free(p: usize, sz: i64) {
    if p != 0 && sz > 0 {
        unsafe {
            unix_vm::munmap(p as *mut std::ffi::c_void, sz as usize);
        }
    }
}

#[cfg(not(any(windows, unix)))]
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

#[cfg(unix)]
fn interp_virtual_protect(p: usize, sz: i64, prot: i64) -> bool {
    if p == 0 || sz <= 0 {
        return false;
    }
    let page = 4096usize;
    let base = p & !(page - 1);
    let len = (sz as usize).saturating_add(p - base);
    unsafe {
        unix_vm::mprotect(
            base as *mut std::ffi::c_void,
            len,
            unix_vm::prot_flags(prot),
        ) == 0
    }
}

#[cfg(not(any(windows, unix)))]
fn interp_virtual_protect(_p: usize, _sz: i64, _prot: i64) -> bool {
    false
}

/// The error for a function that the module does not have.
pub fn unknown_module_fn(module: &str, name: &str) -> String {
    let hint = function_hint(module, name, function_names(module));
    format!("module '{module}' has no function '{name}'{hint}")
}

/// What to write for `module.name`, or "": what has the job of a function of
/// another language, or the most similar of the names in `known`.
pub(crate) fn function_hint<'a>(module: &str, name: &str, known: impl Iterator<Item = &'a str>) -> String {
    if let Some(fix) = crate::other_languages::function(module, name) {
        return format!("; {fix}");
    }
    crate::interp::closest_name(name, known).map_or(String::new(), |c| format!("; did you mean '{c}'?"))
}

/// What `os.user_args()` returns under `lumen run`: the words after the
/// script. The command line sets it before the program starts.
pub static USER_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

pub fn is_module(name: &str) -> bool {
    name == "async" || module_index().contains_key(name)
}

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static ASYNC_SPAWNS: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}

// Index of MODULE_FUNCS by module, then name, built on first use. Method
// calls on any variable ask `is_module` first, and module calls go through
// `lookup`; both were linear scans of ~700 entries (PERF-03). The first entry
// for a name wins, matching the old `find`.
fn module_index() -> &'static std::collections::HashMap<
    &'static str,
    std::collections::HashMap<&'static str, &'static ModuleFn>,
> {
    static INDEX: std::sync::OnceLock<
        std::collections::HashMap<
            &'static str,
            std::collections::HashMap<&'static str, &'static ModuleFn>,
        >,
    > = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let mut m: std::collections::HashMap<
            &'static str,
            std::collections::HashMap<&'static str, &'static ModuleFn>,
        > = std::collections::HashMap::new();
        for f in MODULE_FUNCS.iter() {
            m.entry(f.module).or_default().entry(f.name).or_insert(f);
        }
        m
    })
}

pub fn lookup(module: &str, name: &str) -> Option<&'static ModuleFn> {
    module_index().get(module)?.get(name).copied()
}

/// The names of a module's functions, in no order.
pub(crate) fn function_names(module: &str) -> impl Iterator<Item = &'static str> {
    module_index().get(module).into_iter().flat_map(|fns| fns.keys().copied())
}

pub fn accepts_arity(module: &str, name: &str, declared: u8, actual: usize) -> bool {
    if (module == "cffi" && name == "callback") || (module == "datetime" && name == "parse") {
        matches!(actual, 1 | 2)
    } else {
        declared as usize == actual
    }
}

#[cfg(test)]
mod tests;
