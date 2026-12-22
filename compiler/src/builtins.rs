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

pub(crate) fn as_f(v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(x) => Ok(*x),
        Value::Int(n) => Ok(*n as f64),
        _ => Err("math: expected a number".into()),
    }
}

pub(crate) fn arg(args: &[Value], i: usize) -> Result<&Value, String> {
    args.get(i)
        .ok_or_else(|| "math: missing argument".to_string())
}

pub(crate) fn as_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn str_arg(args: &[Value], i: usize) -> String {
    args.get(i).map(as_str).unwrap_or_default()
}

pub(crate) fn str_val(s: String) -> Value {
    Value::Str(std::rc::Rc::new(s))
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

pub(crate) fn json_escape(s: &str, out: &mut String) {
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

pub(crate) fn json_key(k: &Value) -> String {
    match k {
        Value::Str(s) => s.to_string(),
        Value::Int(_) | Value::Float(_) => json_num(k),
        Value::Bool(b) => b.to_string(),
        Value::Nil => "nil".to_string(),
        _ => String::new(),
    }
}

pub(crate) fn json_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\n' | 0x0d) {
        *pos += 1;
    }
}

pub(crate) fn json_val(b: &[u8], pos: &mut usize, depth: usize) -> Option<Value> {
    if depth > 128 {
        return None;
    }
    json_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'"' => json_str(b, pos).map(str_val),
        b'{' => parse_obj(b, pos, depth + 1),
        b'[' => parse_arr(b, pos, depth + 1),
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
                    if *pos + 4 > b.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&b[*pos..*pos + 4]).ok()?;
                    let mut cp = u32::from_str_radix(hex, 16).ok()?;
                    *pos += 4;
                    if (0xD800..=0xDBFF).contains(&cp)
                        && *pos + 6 <= b.len()
                        && b[*pos] == b'\\'
                        && b[*pos + 1] == b'u'
                    {
                        let lo_hex = std::str::from_utf8(&b[*pos + 2..*pos + 6]).ok()?;
                        if let Ok(lo) = u32::from_str_radix(lo_hex, 16) {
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
    Some(String::from_utf8_lossy(&buf).into_owned())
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

fn parse_arr(b: &[u8], pos: &mut usize, depth: usize) -> Option<Value> {
    *pos += 1;
    let items: std::rc::Rc<std::cell::RefCell<Vec<Value>>> = Default::default();
    json_ws(b, pos);
    if *pos < b.len() && b[*pos] == b']' {
        *pos += 1;
        return Some(Value::List(items));
    }
    loop {
        let el = json_val(b, pos, depth)?;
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

fn parse_obj(b: &[u8], pos: &mut usize, depth: usize) -> Option<Value> {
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
        let val = json_val(b, pos, depth)?;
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
        extern "system" {
            fn LoadLibraryA(name: *const std::os::raw::c_char) -> *mut core::ffi::c_void;
            fn GetProcAddress(
                hmod: *mut core::ffi::c_void,
                name: *const std::os::raw::c_char,
            ) -> *mut core::ffi::c_void;
        }
        unsafe {
            let h = LoadLibraryA(c"bcrypt.dll".as_ptr());
            if !h.is_null() {
                let fp = GetProcAddress(h, c"BCryptGenRandom".as_ptr());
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

fn proc_result_map(status: i64, stdout: String, stderr: String) -> Value {
    let ok = status == 0;
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("status".into()), Value::Int(status)),
        (str_val("stdout".into()), str_val(stdout)),
        (str_val("stderr".into()), str_val(stderr)),
        (str_val("ok".into()), Value::Bool(ok)),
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
        (str_val("status".into()), Value::Int(resp.status)),
        (str_val("body".into()), str_val(resp.body)),
        (str_val("headers".into()), hdrs),
        (str_val("ok".into()), Value::Bool(ok)),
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
    let addr = mem_addr(v, who)?;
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
    let a = mem_addr(av, who)?;
    let b = mem_addr(bv, who)?;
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
fn fmt_value_spec(val: &Value, spec: &str) -> Result<Value, String> {
    let chars: Vec<char> = spec.chars().collect();
    let mut fill = ' ';
    let mut align: Option<char> = None;
    let mut i = 0;
    if chars.len() >= 2 && matches!(chars[1], '<' | '>' | '^') {
        fill = chars[0];
        align = Some(chars[1]);
        i = 2;
    } else if !chars.is_empty() && matches!(chars[0], '<' | '>' | '^') {
        align = Some(chars[0]);
        i = 1;
    }
    if i < chars.len() && chars[i] == '0' && align.is_none() {
        fill = '0';
        align = Some('=');
        i += 1;
    }
    let mut width: usize = 0;
    while i < chars.len() && chars[i].is_ascii_digit() {
        width = width * 10 + (chars[i] as u8 - b'0') as usize;
        i += 1;
    }
    let mut has_prec = false;
    let mut prec: usize = 6;
    if i < chars.len() && chars[i] == '.' {
        has_prec = true;
        i += 1;
        prec = 0;
        while i < chars.len() && chars[i].is_ascii_digit() {
            prec = prec * 10 + (chars[i] as u8 - b'0') as usize;
            i += 1;
        }
        prec = prec.min(32);
    }
    let kind = chars.get(i).copied();
    let is_num = matches!(val, Value::Int(_) | Value::Float(_));
    let core = match kind {
        Some('d') => {
            let iv = int_of(val);
            format!("{iv}")
        }
        Some('x') => format!("{:x}", int_of(val) as u64),
        Some('X') => format!("{:X}", int_of(val) as u64),
        Some('o') => format!("{:o}", int_of(val) as u64),
        Some('b') => format!("{:b}", int_of(val) as u64),
        Some('f') => format!("{:.*}", prec, as_f(val)?),
        Some('e') => format!("{:.*e}", prec, as_f(val)?),
        Some('E') => format!("{:.*E}", prec, as_f(val)?),
        None if has_prec && is_num => format!("{:.*}", prec, as_f(val)?),
        _ => {
            let mut s = format!("{val}");
            if has_prec {
                s = s.chars().take(prec).collect();
            }
            s
        }
    };
    let core_chars = core.chars().count();
    if width <= core_chars {
        return Ok(str_val(core));
    }
    let pad = width - core_chars;
    let eff_align = align.unwrap_or(if kind.is_some() || is_num { '>' } else { '<' });
    let mut out = String::with_capacity(core.len() + pad);
    if eff_align == '<' {
        out.push_str(&core);
        for _ in 0..pad {
            out.push(fill);
        }
    } else if eff_align == '^' {
        let lp = pad / 2;
        let rp = pad - lp;
        for _ in 0..lp {
            out.push(fill);
        }
        out.push_str(&core);
        for _ in 0..rp {
            out.push(fill);
        }
    } else if eff_align == '=' && (core.starts_with('-') || core.starts_with('+')) {
        let mut it = core.chars();
        out.push(it.next().unwrap());
        for _ in 0..pad {
            out.push(fill);
        }
        out.extend(it);
    } else {
        for _ in 0..pad {
            out.push(fill);
        }
        out.push_str(&core);
    }
    Ok(str_val(out))
}

pub static MODULE_FUNCS: &[ModuleFn] = &[
    ModuleFn {
        module: "#fmt",
        name: "spec",
        arity: 2,
        symbol: "lumen_fmt_spec",
        eval: |a| fmt_value_spec(arg(a, 0)?, &str_arg(a, 1)),
    },
    ModuleFn {
        module: "#async",
        name: "push_spawn",
        arity: 1,
        symbol: "lumen_async_push_spawn",
        eval: |a| {
            let fut = arg(a, 0)?.clone();
            ASYNC_SPAWNS.with(|q| q.borrow_mut().push(fut));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "#async",
        name: "take_spawns",
        arity: 0,
        symbol: "lumen_async_take_spawns",
        eval: |_| {
            let items = ASYNC_SPAWNS.with(|q| std::mem::take(&mut *q.borrow_mut()));
            Ok(Value::new_list(items))
        },
    },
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
            let num = |v: &Value| -> Result<i64, String> {
                match v {
                    Value::Int(n) => Ok(*n),
                    _ => Ok(as_f(v)? as i64),
                }
            };
            let mut ux = num(arg(a, 0)?)?.unsigned_abs();
            let mut uy = num(arg(a, 1)?)?.unsigned_abs();
            while uy != 0 {
                let t = ux % uy;
                ux = uy;
                uy = t;
            }
            Ok(Value::Int(ux as i64))
        },
    },
    ModuleFn {
        module: "math",
        name: "lcm",
        arity: 2,
        symbol: "lumen_math_lcm",
        eval: |a| {
            let num = |v: &Value| -> Result<i64, String> {
                match v {
                    Value::Int(n) => Ok(*n),
                    _ => Ok(as_f(v)? as i64),
                }
            };
            let ux = num(arg(a, 0)?)?.unsigned_abs();
            let uy = num(arg(a, 1)?)?.unsigned_abs();
            if ux == 0 || uy == 0 {
                return Ok(Value::Int(0));
            }
            let (mut g, mut h) = (ux, uy);
            while h != 0 {
                let t = g % h;
                g = h;
                h = t;
            }
            Ok(Value::Int(((ux / g).wrapping_mul(uy)) as i64))
        },
    },
    ModuleFn {
        module: "math",
        name: "factorial",
        arity: 1,
        symbol: "lumen_math_factorial",
        eval: |a| {
            let k = match arg(a, 0)? {
                Value::Int(n) => *n,
                v => as_f(v)? as i64,
            };
            if k < 0 {
                return Ok(Value::Int(0));
            }
            let mut r: i64 = 1;
            for i in 2..=k {
                r = r.wrapping_mul(i);
            }
            Ok(Value::Int(r))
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
            let (name, value) = (str_arg(a, 0), str_arg(a, 1));
            // set_var panics on these, and no system can store them.
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Ok(Value::Bool(false));
            }
            std::env::set_var(name, value);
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
            match json_val(bytes, &mut pos, 0) {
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
        name: "utf16_buf",
        arity: 1,
        symbol: "lumen_cffi_utf16_buf",
        eval: cffi_utf16_buf,
    },
    ModuleFn {
        module: "cffi",
        name: "utf16_read",
        arity: 1,
        symbol: "lumen_cffi_utf16_read",
        eval: cffi_utf16_read,
    },
    ModuleFn {
        module: "cffi",
        name: "len",
        arity: 1,
        symbol: "lumen_cbuf_len",
        eval: |a| {
            let buffer = cbuf_of(arg(a, 0)?)?;
            let bytes = buffer
                .try_borrow()
                .map_err(|_| "cffi.len: cbuf is pinned by an active native call")?;
            Ok(Value::Int(bytes.len() as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "addr",
        arity: 1,
        symbol: "lumen_cbuf_addr",
        eval: |a| {
            let b = cbuf_of(arg(a, 0)?)?;
            let data = b
                .try_borrow()
                .map_err(|_| "cffi.addr: cbuf is pinned by an active native call")?;
            let ptr = data.as_ptr() as i64;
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
        name: "peek_i16",
        arity: 1,
        symbol: "lumen_peek_i16",
        eval: |a| {
            let addr = int_of(arg(a, 0)?);
            Ok(Value::Int(unsafe { *(addr as usize as *const i16) } as i64))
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
        eval: |a| match (arg(a, 0)?, a.get(1)) {
            (v @ Value::Func(..), None) => {
                #[cfg(any(windows, unix))]
                {
                    crate::ffi_callbacks::register(v.clone(), None)
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = v;
                    Err("callback: C callbacks require Windows, Unix, or a compiled program".into())
                }
            }
            (v @ Value::Func(..), Some(Value::Str(signature))) => {
                #[cfg(any(windows, unix))]
                {
                    crate::ffi_callbacks::register(v.clone(), Some(signature))
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = (v, signature);
                    Err("callback: interpreted callbacks require Windows or Unix".into())
                }
            }
            (Value::Func(..), Some(_)) => Err("callback: signature must be a string".into()),
            _ => Err("callback: first argument must be a function".into()),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_f64",
        arity: 1,
        symbol: "lumen_cb_register_f64",
        eval: |_| {
            Err(
                "callback_f64: floating-point callbacks are supported only by compiled programs"
                    .into(),
            )
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_free",
        arity: 1,
        symbol: "lumen_cffi_callback_free",
        eval: |a| match arg(a, 0)? {
            Value::Int(p) => {
                #[cfg(any(windows, unix))]
                {
                    Ok(Value::Bool(crate::ffi::free_callback(*p)))
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = p;
                    Ok(Value::Bool(false))
                }
            }
            _ => Err("callback_free: pointer must be int".into()),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_stats",
        arity: 1,
        symbol: "lumen_cffi_callback_stats",
        eval: |a| {
            let Value::Int(pointer) = arg(a, 0)? else {
                return Err("callback_stats: pointer must be int".into());
            };
            #[cfg(any(windows, unix))]
            {
                let Some(stats) = crate::ffi_callbacks::stats(*pointer) else {
                    return Err("callback_stats: unknown callback pointer".into());
                };
                Ok(Value::Map(crate::interp::lumen_map(vec![
                    (
                        Value::Str(std::rc::Rc::new("active".into())),
                        Value::Bool(stats.active),
                    ),
                    (
                        Value::Str(std::rc::Rc::new("in_flight".into())),
                        Value::Int(stats.in_flight as i64),
                    ),
                    (
                        Value::Str(std::rc::Rc::new("rejected_calls".into())),
                        Value::Int(stats.rejected_calls as i64),
                    ),
                    (
                        Value::Str(std::rc::Rc::new("rejection_reason".into())),
                        stats
                            .rejection_reason
                            .map_or(Value::Nil, |reason| Value::Str(std::rc::Rc::new(reason))),
                    ),
                ])))
            }
            #[cfg(not(any(windows, unix)))]
            {
                let _ = pointer;
                Err("callback_stats: callbacks require Windows or Unix".into())
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_error",
        arity: 0,
        symbol: "lumen_cffi_callback_error",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(crate::ffi::take_callback_error()
                    .map_or(Value::Nil, |e| Value::Str(std::rc::Rc::new(e))))
            }
            #[cfg(not(any(windows, unix)))]
            {
                Ok(Value::Nil)
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_error_clear",
        arity: 0,
        symbol: "lumen_cffi_callback_error_clear",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                let _ = crate::ffi::take_callback_error();
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlopen",
        arity: 1,
        symbol: "lumen_cffi_dlopen",
        eval: |a| {
            let _path = str_arg(a, 0);
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::dlopen(&_path)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlsym",
        arity: 2,
        symbol: "lumen_cffi_dlsym",
        eval: |a| {
            let _lib = int_of(arg(a, 0)?);
            let _sym = str_arg(a, 1);
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::dlsym(_lib, &_sym)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlclose",
        arity: 1,
        symbol: "lumen_cffi_dlclose",
        eval: |a| {
            let _lib = int_of(arg(a, 0)?);
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Bool(crate::ffi::dlclose(_lib)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlerror",
        arity: 0,
        symbol: "lumen_cffi_dlerror",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(str_val(crate::ffi::last_dl_error()))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(str_val(String::new()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "last_error",
        arity: 0,
        symbol: "lumen_cffi_last_error",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::last_os_error()))
            }
            #[cfg(not(any(windows, unix)))]
            {
                Ok(Value::Int(0))
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "cstr_read",
        arity: 1,
        symbol: "lumen_cffi_cstr_read",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "cffi.cstr_read: ptr must be int")?;
            if addr == 0 {
                return Ok(str_val(String::new()));
            }
            let cstr = unsafe { std::ffi::CStr::from_ptr(addr as *const std::os::raw::c_char) };
            Ok(str_val(cstr.to_string_lossy().into_owned()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "bytes_read",
        arity: 2,
        symbol: "lumen_cffi_bytes_read",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "cffi.bytes_read: ptr must be int")?;
            let n = int_of(arg(a, 1)?);
            if addr == 0 || n <= 0 {
                return Ok(str_val(String::new()));
            }
            let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, n as usize) };
            Ok(str_val(String::from_utf8_lossy(slice).into_owned()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "call_raw",
        arity: 3,
        symbol: "lumen_cffi_call_raw",
        eval: |a| {
            let _fn_ptr = mem_addr(arg(a, 0)?, "cffi.call_raw: fn_ptr must be int")?;
            let _ret_kind =
                match arg(a, 2)? {
                    Value::Int(n) if (0..=3).contains(n) => *n,
                    Value::Int(_) => return Err(
                        "cffi.call_raw: ret_kind must be 0 (word), 1 (f64), 2 (f32), or 3 (void)"
                            .into(),
                    ),
                    _ => return Err("cffi.call_raw: ret_kind must be int".into()),
                };
            let Value::List(args) = arg(a, 1)? else {
                return Err(
                    "cffi.call_raw: args must be a list of integer or pointer words".into(),
                );
            };
            let args = args
                .try_borrow()
                .map_err(|_| "cffi.call_raw: args list is already borrowed")?;
            if args.len() > 16 {
                return Err("cffi.call_raw: max 16 arguments".into());
            }
            let argc = args.len();
            let mut words = [0i64; 16];
            for (index, value) in args.iter().enumerate() {
                let Value::Int(word) = value else {
                    return Err(if matches!(value, Value::Float(_)) {
                        "cffi.call_raw: floating-point arguments are unsupported; use typed extern declarations".into()
                    } else {
                        "cffi.call_raw: arguments must be integer or pointer words".into()
                    });
                };
                words[index] = *word;
            }
            drop(args);
            #[cfg(any(windows, unix))]
            {
                crate::ffi::call_raw_ptr(_fn_ptr as i64, &words[..argc], _ret_kind)
            }
            #[cfg(not(any(windows, unix)))]
            Err("cffi.call_raw unsupported on this interpreter platform".into())
        },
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
            let p = unsafe { malloc(sz as usize) as *mut u8 };
            if p.is_null() {
                return Err("mem.alloc: out of memory".into());
            }
            Ok(Value::Int((p as usize) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "realloc",
        arity: 2,
        symbol: "lumen_mem_realloc",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "realloc")? as *mut core::ffi::c_void;
            let sz = mem_int(arg(a, 1)?, "realloc")?;
            if sz <= 0 {
                unsafe { free(p) };
                return Ok(Value::Int(0));
            }
            let q = unsafe { realloc(p, sz as usize) as *mut u8 };
            if q.is_null() {
                return Err("mem.realloc: out of memory".into());
            }
            Ok(Value::Int((q as usize) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "free",
        arity: 1,
        symbol: "lumen_mem_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "free")? as *mut core::ffi::c_void;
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
            Ok(Value::Int(if r < 0 {
                -1
            } else if r > 0 {
                1
            } else {
                0
            }))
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
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i8>(arg(a, 0)?, "read_i8")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u8",
        arity: 1,
        symbol: "lumen_mem_read_u8",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u8>(arg(a, 0)?, "read_u8")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i16",
        arity: 1,
        symbol: "lumen_mem_read_i16",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i16>(arg(a, 0)?, "read_i16")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u16",
        arity: 1,
        symbol: "lumen_mem_read_u16",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u16>(arg(a, 0)?, "read_u16")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i32",
        arity: 1,
        symbol: "lumen_mem_read_i32",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i32>(arg(a, 0)?, "read_i32")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u32",
        arity: 1,
        symbol: "lumen_mem_read_u32",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u32>(arg(a, 0)?, "read_u32")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i64",
        arity: 1,
        symbol: "lumen_mem_read_i64",
        eval: |a| {
            Ok(Value::Int(unsafe {
                mem_read::<i64>(arg(a, 0)?, "read_i64")?
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u64",
        arity: 1,
        symbol: "lumen_mem_read_u64",
        eval: |a| {
            Ok(Value::Int(unsafe {
                mem_read::<u64>(arg(a, 0)?, "read_u64")? as i64
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_f32",
        arity: 1,
        symbol: "lumen_mem_read_f32",
        eval: |a| {
            Ok(Value::Float(
                unsafe { mem_read::<f32>(arg(a, 0)?, "read_f32")? } as f64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_f64",
        arity: 1,
        symbol: "lumen_mem_read_f64",
        eval: |a| {
            Ok(Value::Float(unsafe {
                mem_read::<f64>(arg(a, 0)?, "read_f64")?
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_ptr",
        arity: 1,
        symbol: "lumen_mem_read_ptr",
        eval: |a| {
            let p = unsafe { mem_read::<usize>(arg(a, 0)?, "read_ptr")? } as u64;
            Ok(Value::Int(p as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i8",
        arity: 2,
        symbol: "lumen_mem_write_i8",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i8")? as i8,
                "write_i8",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u8",
        arity: 2,
        symbol: "lumen_mem_write_u8",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u8")? as u8,
                "write_u8",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i16",
        arity: 2,
        symbol: "lumen_mem_write_i16",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i16")? as i16,
                "write_i16",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u16",
        arity: 2,
        symbol: "lumen_mem_write_u16",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u16")? as u16,
                "write_u16",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i32",
        arity: 2,
        symbol: "lumen_mem_write_i32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i32")? as i32,
                "write_i32",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u32",
        arity: 2,
        symbol: "lumen_mem_write_u32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u32")? as u32,
                "write_u32",
            )
        },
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
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u64")? as u64,
                "write_u64",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_f32",
        arity: 2,
        symbol: "lumen_mem_write_f32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_float(arg(a, 1)?, "write_f32")? as f32,
                "write_f32",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_f64",
        arity: 2,
        symbol: "lumen_mem_write_f64",
        eval: |a| unsafe {
            mem_write(arg(a, 0)?, mem_float(arg(a, 1)?, "write_f64")?, "write_f64")
        },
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
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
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
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) }))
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
            aligned_allocs().lock().unwrap().insert(p as usize, layout);
            Ok(Value::Int(p as usize as i64))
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
                    unsafe { free(addr as *mut core::ffi::c_void) };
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
            Ok(Value::Int(p as i64))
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
        name: "mmap_ro",
        arity: 1,
        symbol: "lumen_mem_mmap_ro",
        eval: |a| {
            let path = str_arg(a, 0);
            Ok(Value::Int(interp_mmap_ro(&path) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "mmap_rw",
        arity: 2,
        symbol: "lumen_mem_mmap_rw",
        eval: |a| {
            let path = str_arg(a, 0);
            let sz = mem_int(arg(a, 1)?, "mmap_rw")?;
            Ok(Value::Int(interp_mmap_rw(&path, sz) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "mmap_size",
        arity: 1,
        symbol: "lumen_mem_mmap_size",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "mmap_size")?;
            Ok(Value::Int(interp_mmap_size(p) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "munmap",
        arity: 1,
        symbol: "lumen_mem_munmap",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "munmap")?;
            interp_munmap(p);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "arena",
        name: "new",
        arity: 1,
        symbol: "lumen_bump_arena_new",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "arena.new")?;
            let p = interp_arena_new(sz);
            Ok(Value::Int(p as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "alloc",
        arity: 2,
        symbol: "lumen_bump_arena_alloc",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "arena.alloc")?;
            let sz = mem_int(arg(a, 1)?, "arena.alloc")?;
            Ok(Value::Int(interp_arena_alloc(ap, sz) as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "reset",
        arity: 1,
        symbol: "lumen_bump_arena_reset",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "arena.reset")?;
            interp_arena_reset(ap);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "arena",
        name: "used",
        arity: 1,
        symbol: "lumen_bump_arena_used",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "arena.used")?;
            Ok(Value::Int(interp_arena_used(ap) as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "free",
        arity: 1,
        symbol: "lumen_bump_arena_free",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "arena.free")?;
            interp_arena_free(ap);
            Ok(Value::Nil)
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
            Ok(Value::Int((p as i64).wrapping_add(off)))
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
            Ok(Value::Int((a_p as i64).wrapping_sub(b_p as i64)))
        },
    },
    ModuleFn {
        module: "gc",
        name: "pause",
        arity: 0,
        symbol: "lumen_gc_pause",
        eval: |_| {
            crate::cycles::pause();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "resume",
        arity: 0,
        symbol: "lumen_gc_resume",
        eval: |_| {
            crate::cycles::resume();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "collect",
        arity: 0,
        symbol: "lumen_gc_force",
        eval: |_| {
            crate::cycles::collect();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "live",
        arity: 0,
        symbol: "lumen_gc_live_val",
        eval: |_| Ok(Value::Int(crate::cycles::live() as i64)),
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
            let p =
                mem_addr(arg(a, 0)?, "atomic.store_u32")? as *const std::sync::atomic::AtomicU32;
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
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_u32")?
                as *const std::sync::atomic::AtomicU32;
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
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_u32")?
                as *const std::sync::atomic::AtomicU32;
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
            Ok(Value::Int(v as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_u64",
        arity: 2,
        symbol: "lumen_atomic_store_u64",
        eval: |a| {
            let p =
                mem_addr(arg(a, 0)?, "atomic.store_u64")? as *const std::sync::atomic::AtomicU64;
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
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_u64")?
                as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_u64")? as u64;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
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
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_u64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_u64")?
                as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_u64")? as u64;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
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
            Ok(Value::Int(old as i64))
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
            Ok(Value::Int(v))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_i64",
        arity: 2,
        symbol: "lumen_atomic_store_i64",
        eval: |a| {
            let p =
                mem_addr(arg(a, 0)?, "atomic.store_i64")? as *const std::sync::atomic::AtomicI64;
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
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_add_i64")?
                as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_i64")?;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_i64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_i64",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "atomic.fetch_sub_i64")?
                as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_i64")?;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old))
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
        eval: |_| {
            Err(
                "thread.spawn requires native LLVM compilation (`lumen build --backend llvm`)"
                    .into(),
            )
        },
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
        name: "detach",
        arity: 1,
        symbol: "lumen_thread_detach_handle",
        eval: |_| Err("thread.detach requires native LLVM compilation".into()),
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
            Ok(Value::Int(m as i64))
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
            Ok(Value::Int(s as i64))
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_lock",
        arity: 1,
        symbol: "lumen_sync_spinlock_lock",
        eval: |a| {
            let p =
                mem_addr(arg(a, 0)?, "sync.spinlock_lock")? as *const std::sync::atomic::AtomicBool;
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
            let p = mem_addr(arg(a, 0)?, "sync.spinlock_unlock")?
                as *const std::sync::atomic::AtomicBool;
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
            let p =
                mem_addr(arg(a, 0)?, "sync.spinlock_free")? as *mut std::sync::atomic::AtomicBool;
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
            Ok(Value::Int(b as i64))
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
            Ok(Value::Int(ch as i64))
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
    ModuleFn {
        module: "gpu",
        name: "available",
        arity: 0,
        symbol: "lumen_gpu_available",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "device_count",
        arity: 0,
        symbol: "lumen_gpu_device_count",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "device_name",
        arity: 1,
        symbol: "lumen_gpu_device_name",
        eval: |_| Ok(Value::Str(std::rc::Rc::new(String::new()))),
    },
    ModuleFn {
        module: "gpu",
        name: "init",
        arity: 1,
        symbol: "lumen_gpu_init",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "alloc",
        arity: 1,
        symbol: "lumen_gpu_alloc",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "free",
        arity: 1,
        symbol: "lumen_gpu_free",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_h2d",
        arity: 3,
        symbol: "lumen_gpu_copy_h2d",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2h",
        arity: 3,
        symbol: "lumen_gpu_copy_d2h",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "memset",
        arity: 3,
        symbol: "lumen_gpu_memset",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_clear",
        arity: 0,
        symbol: "lumen_gpu_arg_clear",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_buf",
        arity: 1,
        symbol: "lumen_gpu_arg_buf",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_i32",
        arity: 1,
        symbol: "lumen_gpu_arg_i32",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_i64",
        arity: 1,
        symbol: "lumen_gpu_arg_i64",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_f32",
        arity: 1,
        symbol: "lumen_gpu_arg_f32",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_f64",
        arity: 1,
        symbol: "lumen_gpu_arg_f64",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "launch",
        arity: 7,
        symbol: "lumen_gpu_launch",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "sync",
        arity: 0,
        symbol: "lumen_gpu_sync",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "stream_create",
        arity: 0,
        symbol: "lumen_gpu_stream_create",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "stream_destroy",
        arity: 1,
        symbol: "lumen_gpu_stream_destroy",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "stream_sync",
        arity: 1,
        symbol: "lumen_gpu_stream_sync",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "set_stream",
        arity: 1,
        symbol: "lumen_gpu_set_stream",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "set_shared_mem",
        arity: 1,
        symbol: "lumen_gpu_set_shared_mem",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "load_ptx",
        arity: 1,
        symbol: "lumen_gpu_load_ptx",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "unload_module",
        arity: 1,
        symbol: "lumen_gpu_unload_module",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "set_module",
        arity: 1,
        symbol: "lumen_gpu_set_module",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "alloc_pinned",
        arity: 1,
        symbol: "lumen_gpu_alloc_pinned",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "free_pinned",
        arity: 1,
        symbol: "lumen_gpu_free_pinned",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_h2d_async",
        arity: 3,
        symbol: "lumen_gpu_copy_h2d_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2h_async",
        arity: 3,
        symbol: "lumen_gpu_copy_d2h_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "set_device",
        arity: 1,
        symbol: "lumen_gpu_set_device",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "alloc_managed",
        arity: 1,
        symbol: "lumen_gpu_alloc_managed",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "buf_ptr",
        arity: 1,
        symbol: "lumen_gpu_buf_ptr",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2d_async",
        arity: 3,
        symbol: "lumen_gpu_copy_d2d_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_create",
        arity: 0,
        symbol: "lumen_gpu_event_create",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_record",
        arity: 1,
        symbol: "lumen_gpu_event_record",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_sync",
        arity: 1,
        symbol: "lumen_gpu_event_sync",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_elapsed_ms",
        arity: 2,
        symbol: "lumen_gpu_event_elapsed_ms",
        eval: |_| Ok(Value::Float(0.0)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_destroy",
        arity: 1,
        symbol: "lumen_gpu_event_destroy",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_begin",
        arity: 0,
        symbol: "lumen_gpu_graph_begin",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_end",
        arity: 0,
        symbol: "lumen_gpu_graph_end",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_launch",
        arity: 1,
        symbol: "lumen_gpu_graph_launch",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_destroy",
        arity: 1,
        symbol: "lumen_gpu_graph_destroy",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "last_error",
        arity: 0,
        symbol: "lumen_gpu_last_error",
        eval: |_| Ok(Value::Str(std::rc::Rc::new(String::new()))),
    },
    // ---- tensor.* -----------------------------------------------------------
    ModuleFn {
        module: "tensor",
        name: "zeros",
        arity: 2,
        symbol: "lumen_tensor_zeros",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            alloc_tensor(r, c, vec![0.0f32; r * c])
        },
    },
    ModuleFn {
        module: "tensor",
        name: "ones",
        arity: 2,
        symbol: "lumen_tensor_ones",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            alloc_tensor(r, c, vec![1.0f32; r * c])
        },
    },
    ModuleFn {
        module: "tensor",
        name: "full",
        arity: 3,
        symbol: "lumen_tensor_full",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let v = float_of(arg(a, 2)?) as f32;
            alloc_tensor(r, c, vec![v; r * c])
        },
    },
    ModuleFn {
        module: "tensor",
        name: "from_list",
        arity: 3,
        symbol: "lumen_tensor_from_list",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let Value::List(xs) = arg(a, 2)? else {
                return Err("tensor.from_list: expected list".into());
            };
            let b = xs.borrow();
            let n = r * c;
            if b.len() != n {
                return Err(format!(
                    "tensor.from_list: expected {} elements, got {}",
                    n,
                    b.len()
                ));
            }
            let data: Vec<f32> = b.iter().map(|v| float_of(v) as f32).collect();
            alloc_tensor(r, c, data)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "to_list",
        arity: 1,
        symbol: "lumen_tensor_to_list",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.to_list", |t| {
                Ok(list_val(
                    t.data.iter().map(|&v| Value::Float(v as f64)).collect(),
                ))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "free",
        arity: 1,
        symbol: "lumen_tensor_free",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "tensor.free")?;
            if addr != 0 && live_tensors().lock().unwrap().remove(&addr) {
                unsafe { drop(Box::from_raw(addr as *mut LumenTensor)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "rows",
        arity: 1,
        symbol: "lumen_tensor_rows",
        eval: |a| with_tensor(arg(a, 0)?, "tensor.rows", |t| Ok(Value::Int(t.rows as i64))),
    },
    ModuleFn {
        module: "tensor",
        name: "cols",
        arity: 1,
        symbol: "lumen_tensor_cols",
        eval: |a| with_tensor(arg(a, 0)?, "tensor.cols", |t| Ok(Value::Int(t.cols as i64))),
    },
    ModuleFn {
        module: "tensor",
        name: "numel",
        arity: 1,
        symbol: "lumen_tensor_numel",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.numel", |t| {
                Ok(Value::Int(t.data.len() as i64))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "data_ptr",
        arity: 1,
        symbol: "lumen_tensor_data_ptr",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.data_ptr", |t| {
                Ok(Value::Int(t.data.as_ptr() as usize as i64))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "get",
        arity: 3,
        symbol: "lumen_tensor_get",
        eval: |a| {
            let r = int_of(arg(a, 1)?);
            let c = int_of(arg(a, 2)?);
            with_tensor(arg(a, 0)?, "tensor.get", |t| {
                if r < 0 || c < 0 || (r as usize) >= t.rows || (c as usize) >= t.cols {
                    return Err("tensor.get: index out of bounds".into());
                }
                Ok(Value::Float(
                    t.data[(r as usize) * t.cols + (c as usize)] as f64,
                ))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "set",
        arity: 4,
        symbol: "lumen_tensor_set",
        eval: |a| {
            let r = int_of(arg(a, 1)?);
            let c = int_of(arg(a, 2)?);
            let v = float_of(arg(a, 3)?) as f32;
            with_tensor(arg(a, 0)?, "tensor.set", |t| {
                if r < 0 || c < 0 || (r as usize) >= t.rows || (c as usize) >= t.cols {
                    return Err("tensor.set: index out of bounds".into());
                }
                t.data[(r as usize) * t.cols + (c as usize)] = v;
                Ok(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "add",
        arity: 2,
        symbol: "lumen_tensor_add",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.add", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.add: shape mismatch".into());
                }
                let data: Vec<f32> = x.data.iter().zip(&y.data).map(|(&u, &v)| u + v).collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sub",
        arity: 2,
        symbol: "lumen_tensor_sub",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.sub", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.sub: shape mismatch".into());
                }
                let data: Vec<f32> = x.data.iter().zip(&y.data).map(|(&u, &v)| u - v).collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "mul",
        arity: 2,
        symbol: "lumen_tensor_mul",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.mul", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.mul: shape mismatch".into());
                }
                let data: Vec<f32> = x.data.iter().zip(&y.data).map(|(&u, &v)| u * v).collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "scale",
        arity: 2,
        symbol: "lumen_tensor_scale",
        eval: |a| {
            let s = float_of(arg(a, 1)?) as f32;
            with_tensor(arg(a, 0)?, "tensor.scale", |x| {
                let data: Vec<f32> = x.data.iter().map(|&u| u * s).collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "matmul",
        arity: 2,
        symbol: "lumen_tensor_matmul",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.matmul", |x, y| {
                if x.cols != y.rows {
                    return Err(format!(
                        "tensor.matmul: shape mismatch ({}x{} @ {}x{})",
                        x.rows, x.cols, y.rows, y.cols
                    ));
                }
                let (m, k, n) = (x.rows, x.cols, y.cols);
                let mut out = vec![0.0f32; m * n];
                for i in 0..m {
                    for p in 0..k {
                        let aip = x.data[i * k + p];
                        for j in 0..n {
                            out[i * n + j] += aip * y.data[p * n + j];
                        }
                    }
                }
                alloc_tensor(m, n, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "transpose",
        arity: 1,
        symbol: "lumen_tensor_transpose",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.transpose", |x| {
                let mut out = vec![0.0f32; x.rows * x.cols];
                for i in 0..x.rows {
                    for j in 0..x.cols {
                        out[j * x.rows + i] = x.data[i * x.cols + j];
                    }
                }
                alloc_tensor(x.cols, x.rows, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "relu",
        arity: 1,
        symbol: "lumen_tensor_relu",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.relu", |x| {
                let data: Vec<f32> = x
                    .data
                    .iter()
                    .map(|&u| if u > 0.0 { u } else { 0.0 })
                    .collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sigmoid",
        arity: 1,
        symbol: "lumen_tensor_sigmoid",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.sigmoid", |x| {
                let data: Vec<f32> = x
                    .data
                    .iter()
                    .map(|&u| 1.0f32 / (1.0f32 + (-u).exp()))
                    .collect();
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "softmax",
        arity: 1,
        symbol: "lumen_tensor_softmax",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.softmax", |x| {
                let mut out = vec![0.0f32; x.data.len()];
                for r in 0..x.rows {
                    let row = &x.data[r * x.cols..(r + 1) * x.cols];
                    let mx = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    let mut sum = 0.0f32;
                    for (j, &v) in row.iter().enumerate() {
                        let e = (v - mx).exp();
                        out[r * x.cols + j] = e;
                        sum += e;
                    }
                    if sum != 0.0 {
                        for j in 0..x.cols {
                            out[r * x.cols + j] /= sum;
                        }
                    }
                }
                alloc_tensor(x.rows, x.cols, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sum",
        arity: 1,
        symbol: "lumen_tensor_sum",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.sum", |x| {
                let mut s = 0.0f64;
                for &v in &x.data {
                    s += v as f64;
                }
                Ok(Value::Float(s))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "mean",
        arity: 1,
        symbol: "lumen_tensor_mean",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.mean", |x| {
                if x.data.is_empty() {
                    return Ok(Value::Float(0.0));
                }
                let mut s = 0.0f64;
                for &v in &x.data {
                    s += v as f64;
                }
                Ok(Value::Float(s / (x.data.len() as f64)))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "dot",
        arity: 2,
        symbol: "lumen_tensor_dot",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.dot", |x, y| {
                if x.data.len() != y.data.len() {
                    return Err("tensor.dot: length mismatch".into());
                }
                let mut s = 0.0f64;
                for (&u, &v) in x.data.iter().zip(&y.data) {
                    s += (u as f64) * (v as f64);
                }
                Ok(Value::Float(s))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "argmax",
        arity: 1,
        symbol: "lumen_tensor_argmax",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.argmax", |x| {
                if x.data.is_empty() {
                    return Ok(Value::Int(0));
                }
                let mut best_i = 0usize;
                let mut best_v = x.data[0];
                for (i, &v) in x.data.iter().enumerate().skip(1) {
                    if v > best_v {
                        best_v = v;
                        best_i = i;
                    }
                }
                Ok(Value::Int(best_i as i64))
            })
        },
    },
    // ---- path.* -------------------------------------------------------------
    ModuleFn {
        module: "path",
        name: "join",
        arity: 2,
        symbol: "lumen_path_join",
        eval: |a| {
            let p1 = str_arg(a, 0);
            let p2 = str_arg(a, 1);
            if p2.is_empty() {
                return Ok(str_val(path_normalize_str(&p1)));
            }
            if path_is_abs_str(&p2) || p1.is_empty() {
                return Ok(str_val(path_normalize_str(&p2)));
            }
            Ok(str_val(path_normalize_str(&format!("{p1}/{p2}"))))
        },
    },
    ModuleFn {
        module: "path",
        name: "dirname",
        arity: 1,
        symbol: "lumen_path_dirname",
        eval: |a| Ok(str_val(path_dirname_str(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "basename",
        arity: 1,
        symbol: "lumen_path_basename",
        eval: |a| Ok(str_val(path_basename_str(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "stem",
        arity: 1,
        symbol: "lumen_path_stem",
        eval: |a| {
            let base = path_basename_str(&str_arg(a, 0));
            let (stem, _) = path_split_ext_base(&base);
            Ok(str_val(stem.to_string()))
        },
    },
    ModuleFn {
        module: "path",
        name: "ext",
        arity: 1,
        symbol: "lumen_path_ext",
        eval: |a| {
            let base = path_basename_str(&str_arg(a, 0));
            let (_, ext) = path_split_ext_base(&base);
            Ok(str_val(ext.to_string()))
        },
    },
    ModuleFn {
        module: "path",
        name: "normalize",
        arity: 1,
        symbol: "lumen_path_normalize",
        eval: |a| Ok(str_val(path_normalize_str(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "is_abs",
        arity: 1,
        symbol: "lumen_path_is_abs",
        eval: |a| Ok(Value::Bool(path_is_abs_str(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "with_ext",
        arity: 2,
        symbol: "lumen_path_with_ext",
        eval: |a| {
            let p = str_arg(a, 0);
            let ext_in = str_arg(a, 1);
            let fwd = path_to_fwd(&p);
            let dir = path_dirname_str(&fwd);
            let base = path_basename_str(&fwd);
            let (stem, _) = path_split_ext_base(&base);
            let new_base = if ext_in.is_empty() {
                stem.to_string()
            } else if ext_in.starts_with('.') {
                format!("{stem}{ext_in}")
            } else {
                format!("{stem}.{ext_in}")
            };
            let combined = if dir.is_empty() {
                new_base
            } else if dir.ends_with('/') {
                format!("{dir}{new_base}")
            } else {
                format!("{dir}/{new_base}")
            };
            Ok(str_val(combined))
        },
    },
    ModuleFn {
        module: "path",
        name: "abs",
        arity: 1,
        symbol: "lumen_path_abs",
        eval: |a| {
            let p = str_arg(a, 0);
            if path_is_abs_str(&p) {
                Ok(str_val(path_normalize_str(&p)))
            } else {
                let cwd = std::env::current_dir()
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_string());
                Ok(str_val(path_normalize_str(&format!("{cwd}/{p}"))))
            }
        },
    },
    // ---- fs.* ---------------------------------------------------------------
    ModuleFn {
        module: "fs",
        name: "read_text",
        arity: 1,
        symbol: "lumen_fs_read_text",
        eval: |a| match std::fs::read(str_arg(a, 0)) {
            Ok(b) => Ok(str_val(String::from_utf8_lossy(&b).into_owned())),
            Err(_) => Ok(Value::Nil),
        },
    },
    // `embed` replaces this call with the text of the file.
    ModuleFn {
        module: "fs",
        name: "embed_text",
        arity: 1,
        symbol: "lumen_fs_embed_text",
        eval: |_| Err("fs.embed_text was not replaced by its file".into()),
    },
    // `embed` replaces the path with the content of the file in base64.
    ModuleFn {
        module: "fs",
        name: "embed_bytes",
        arity: 1,
        symbol: "lumen_fs_embed_bytes",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "write_text",
        arity: 2,
        symbol: "lumen_fs_write_text",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::write(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "append_text",
        arity: 2,
        symbol: "lumen_fs_append_text",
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
        module: "fs",
        name: "read_bytes",
        arity: 1,
        symbol: "lumen_fs_read_bytes",
        eval: |a| match std::fs::read(str_arg(a, 0)) {
            Ok(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "write_bytes",
        arity: 2,
        symbol: "lumen_fs_write_bytes",
        eval: |a| {
            let p = str_arg(a, 0);
            let data = val_bytes(arg(a, 1)?, "fs.write_bytes")?;
            Ok(Value::Bool(std::fs::write(p, data).is_ok()))
        },
    },
    ModuleFn {
        module: "fs",
        name: "exists",
        arity: 1,
        symbol: "lumen_fs_exists",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).exists())),
    },
    ModuleFn {
        module: "fs",
        name: "is_file",
        arity: 1,
        symbol: "lumen_fs_is_file",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_file())),
    },
    ModuleFn {
        module: "fs",
        name: "is_dir",
        arity: 1,
        symbol: "lumen_fs_is_dir",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_dir())),
    },
    ModuleFn {
        module: "fs",
        name: "size",
        arity: 1,
        symbol: "lumen_fs_size",
        eval: |a| match std::fs::metadata(str_arg(a, 0)) {
            Ok(m) if m.is_file() => Ok(Value::Int(m.len() as i64)),
            _ => Ok(Value::Int(-1)),
        },
    },
    ModuleFn {
        module: "fs",
        name: "mkdir_all",
        arity: 1,
        symbol: "lumen_fs_mkdir_all",
        eval: |a| Ok(Value::Bool(std::fs::create_dir_all(str_arg(a, 0)).is_ok())),
    },
    ModuleFn {
        module: "fs",
        name: "remove",
        arity: 1,
        symbol: "lumen_fs_remove",
        eval: |a| {
            let p = str_arg(a, 0);
            let ok = std::fs::remove_file(&p).is_ok() || std::fs::remove_dir(&p).is_ok();
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "fs",
        name: "remove_all",
        arity: 1,
        symbol: "lumen_fs_remove_all",
        eval: |a| {
            let p = str_arg(a, 0);
            let path = std::path::Path::new(&p);
            let ok = if path.is_dir() {
                std::fs::remove_dir_all(path).is_ok()
            } else {
                std::fs::remove_file(path).is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "fs",
        name: "copy",
        arity: 2,
        symbol: "lumen_fs_copy",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::copy(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "rename",
        arity: 2,
        symbol: "lumen_fs_rename",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::rename(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "list",
        arity: 1,
        symbol: "lumen_fs_list",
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
        module: "fs",
        name: "walk",
        arity: 1,
        symbol: "lumen_fs_walk",
        eval: |a| {
            let root = str_arg(a, 0);
            let mut out = Vec::new();
            match fs_walk_collect(std::path::Path::new(&root), "", &mut out) {
                Ok(()) => {
                    out.sort();
                    Ok(list_val(out.into_iter().map(str_val).collect()))
                }
                Err(_) => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "fs",
        name: "temp_dir",
        arity: 0,
        symbol: "lumen_fs_temp_dir",
        eval: |_| {
            let p = std::env::temp_dir().to_string_lossy().into_owned();
            Ok(str_val(path_normalize_str(&p)))
        },
    },
    // ---- bits.* -------------------------------------------------------------
    ModuleFn {
        module: "bits",
        name: "popcount",
        arity: 1,
        symbol: "lumen_bits_popcount",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            Ok(Value::Int(v.count_ones() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "clz32",
        arity: 1,
        symbol: "lumen_bits_clz32",
        eval: |a| {
            Ok(Value::Int(
                (int_of(arg(a, 0)?) as u32).leading_zeros() as i64
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "ctz32",
        arity: 1,
        symbol: "lumen_bits_ctz32",
        eval: |a| {
            Ok(Value::Int(
                (int_of(arg(a, 0)?) as u32).trailing_zeros() as i64
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "rotl32",
        arity: 2,
        symbol: "lumen_bits_rotl32",
        eval: |a| {
            let x = int_of(arg(a, 0)?) as u32;
            let n = (int_of(arg(a, 1)?) & 31) as u32;
            Ok(Value::Int(x.rotate_left(n) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "rotr32",
        arity: 2,
        symbol: "lumen_bits_rotr32",
        eval: |a| {
            let x = int_of(arg(a, 0)?) as u32;
            let n = (int_of(arg(a, 1)?) & 31) as u32;
            Ok(Value::Int(x.rotate_right(n) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "bswap32",
        arity: 1,
        symbol: "lumen_bits_bswap32",
        eval: |a| Ok(Value::Int((int_of(arg(a, 0)?) as u32).swap_bytes() as i64)),
    },
    ModuleFn {
        module: "bits",
        name: "bit_len",
        arity: 1,
        symbol: "lumen_bits_bit_len",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            Ok(Value::Int((64 - v.leading_zeros()) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "get",
        arity: 2,
        symbol: "lumen_bits_get",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            let i = int_of(arg(a, 1)?);
            Ok(Value::Bool(
                (0..64).contains(&i) && ((v >> (i as u32)) & 1) != 0,
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "set",
        arity: 2,
        symbol: "lumen_bits_set",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) | (1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "clear",
        arity: 2,
        symbol: "lumen_bits_clear",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) & !(1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "toggle",
        arity: 2,
        symbol: "lumen_bits_toggle",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) ^ (1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_to_u64",
        arity: 1,
        symbol: "lumen_bits_f64_to_u64",
        eval: |a| {
            let d = float_of(arg(a, 0)?);
            Ok(Value::Int(d.to_bits() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "u64_to_f64",
        arity: 1,
        symbol: "lumen_bits_u64_to_f64",
        eval: |a| {
            let u = int_of(arg(a, 0)?) as u64;
            Ok(Value::Float(f64::from_bits(u)))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_hi32",
        arity: 1,
        symbol: "lumen_bits_f64_hi32",
        eval: |a| {
            let d = float_of(arg(a, 0)?);
            Ok(Value::Int(((d.to_bits() >> 32) & 0xFFFF_FFFF) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_lo32",
        arity: 1,
        symbol: "lumen_bits_f64_lo32",
        eval: |a| {
            let d = float_of(arg(a, 0)?);
            Ok(Value::Int((d.to_bits() & 0xFFFF_FFFF) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_from_parts",
        arity: 2,
        symbol: "lumen_bits_f64_from_parts",
        eval: |a| {
            let hi = (int_of(arg(a, 0)?) as u32) as u64;
            let lo = (int_of(arg(a, 1)?) as u32) as u64;
            Ok(Value::Float(f64::from_bits((hi << 32) | lo)))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_u32",
        arity: 1,
        symbol: "lumen_bits_f32_to_u32",
        eval: |a| {
            let f = float_of(arg(a, 0)?) as f32;
            Ok(Value::Int(f.to_bits() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "u32_to_f32",
        arity: 1,
        symbol: "lumen_bits_u32_to_f32",
        eval: |a| {
            let u = int_of(arg(a, 0)?) as u32;
            Ok(Value::Float(f32::from_bits(u) as f64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_f16",
        arity: 1,
        symbol: "lumen_bits_f32_to_f16",
        eval: |a| {
            let f = float_of(arg(a, 0)?) as f32;
            Ok(Value::Int(f32_to_f16_bits(f) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f16_to_f32",
        arity: 1,
        symbol: "lumen_bits_f16_to_f32",
        eval: |a| {
            let h = int_of(arg(a, 0)?) as u16;
            Ok(Value::Float(f16_bits_to_f32(h) as f64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_bf16",
        arity: 1,
        symbol: "lumen_bits_f32_to_bf16",
        eval: |a| {
            let f = float_of(arg(a, 0)?) as f32;
            Ok(Value::Int(f32_to_bf16_bits(f) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "bf16_to_f32",
        arity: 1,
        symbol: "lumen_bits_bf16_to_f32",
        eval: |a| {
            let b = int_of(arg(a, 0)?) as u16;
            Ok(Value::Float(bf16_bits_to_f32(b) as f64))
        },
    },
    // ---- bytes.* ------------------------------------------------------------
    ModuleFn {
        module: "bytes",
        name: "from_str",
        arity: 1,
        symbol: "lumen_bytes_from_str",
        eval: |a| {
            let s = str_arg(a, 0);
            Ok(list_val(s.bytes().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "to_str",
        arity: 1,
        symbol: "lumen_bytes_to_str",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.to_str")?;
            Ok(str_val(String::from_utf8_lossy(&b).into_owned()))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "to_hex",
        arity: 1,
        symbol: "lumen_bytes_to_hex",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.to_hex")?;
            Ok(str_val(bytes_to_hex_str(&b)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "from_hex",
        arity: 1,
        symbol: "lumen_bytes_from_hex",
        eval: |a| match hex_decode_str(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_encode",
        arity: 1,
        symbol: "lumen_bytes_b64_encode",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.b64_encode")?;
            Ok(str_val(b64_encode_bytes(&b)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_decode",
        arity: 1,
        symbol: "lumen_bytes_b64_decode",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(str_val(String::from_utf8_lossy(&b).into_owned())),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_decode_bytes",
        arity: 1,
        symbol: "lumen_bytes_b64_decode_bytes",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "pack_u32_le",
        arity: 1,
        symbol: "lumen_bytes_pack_u32_le",
        eval: |a| {
            let n = int_of(arg(a, 0)?) as u32;
            Ok(list_val(
                n.to_le_bytes()
                    .iter()
                    .map(|&b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "pack_u32_be",
        arity: 1,
        symbol: "lumen_bytes_pack_u32_be",
        eval: |a| {
            let n = int_of(arg(a, 0)?) as u32;
            Ok(list_val(
                n.to_be_bytes()
                    .iter()
                    .map(|&b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "unpack_u32_le",
        arity: 2,
        symbol: "lumen_bytes_unpack_u32_le",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.unpack_u32_le")?;
            let off = int_of(arg(a, 1)?);
            if off < 0 || (off as usize).saturating_add(4) > b.len() {
                return Ok(Value::Nil);
            }
            let o = off as usize;
            Ok(Value::Int(
                u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as i64,
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "unpack_u32_be",
        arity: 2,
        symbol: "lumen_bytes_unpack_u32_be",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.unpack_u32_be")?;
            let off = int_of(arg(a, 1)?);
            if off < 0 || (off as usize).saturating_add(4) > b.len() {
                return Ok(Value::Nil);
            }
            let o = off as usize;
            Ok(Value::Int(
                u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as i64,
            ))
        },
    },
    // ---- crypto.* -----------------------------------------------------------
    ModuleFn {
        module: "crypto",
        name: "sha256",
        arity: 1,
        symbol: "lumen_crypto_sha256",
        eval: |a| {
            let data = val_bytes(arg(a, 0)?, "crypto.sha256")?;
            Ok(str_val(bytes_to_hex_str(&crate::sha256::digest(&data))))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "hmac_sha256",
        arity: 2,
        symbol: "lumen_crypto_hmac_sha256",
        eval: |a| {
            let k = val_bytes(arg(a, 0)?, "crypto.hmac_sha256")?;
            let m = val_bytes(arg(a, 1)?, "crypto.hmac_sha256")?;
            Ok(str_val(bytes_to_hex_str(&hmac_sha256_bytes(&k, &m))))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "fnv1a",
        arity: 1,
        symbol: "lumen_crypto_fnv1a",
        eval: |a| {
            let d = val_bytes(arg(a, 0)?, "crypto.fnv1a")?;
            Ok(Value::Int(fnv1a32_bytes(&d) as i64))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "crc32",
        arity: 1,
        symbol: "lumen_crypto_crc32",
        eval: |a| {
            let d = val_bytes(arg(a, 0)?, "crypto.crc32")?;
            Ok(Value::Int(crc32_bytes(&d) as i64))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "random_bytes",
        arity: 1,
        symbol: "lumen_crypto_random_bytes",
        eval: |a| {
            let n = int_of(arg(a, 0)?).max(0) as usize;
            let mut buf = vec![0u8; n];
            fill_csprng(&mut buf)?;
            Ok(list_val(
                buf.into_iter().map(|b| Value::Int(b as i64)).collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "random_hex",
        arity: 1,
        symbol: "lumen_crypto_random_hex",
        eval: |a| {
            let n = int_of(arg(a, 0)?).max(0) as usize;
            let mut buf = vec![0u8; n];
            fill_csprng(&mut buf)?;
            Ok(str_val(bytes_to_hex_str(&buf)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ct_eq",
        arity: 2,
        symbol: "lumen_crypto_ct_eq",
        eval: |a| {
            let x = val_bytes(arg(a, 0)?, "crypto.ct_eq")?;
            let y = val_bytes(arg(a, 1)?, "crypto.ct_eq")?;
            if x.len() != y.len() {
                return Ok(Value::Bool(false));
            }
            let mut diff = 0u8;
            for (u, v) in x.iter().zip(y.iter()) {
                diff |= u ^ v;
            }
            Ok(Value::Bool(diff == 0))
        },
    },
    // ---- regex.* ------------------------------------------------------------
    ModuleFn {
        module: "regex",
        name: "is_valid",
        arity: 1,
        symbol: "lumen_regex_is_valid",
        eval: |a| {
            Ok(Value::Bool(
                crate::regex_engine::Regex::compile(&str_arg(a, 0)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "regex",
        name: "is_match",
        arity: 2,
        symbol: "lumen_regex_is_match",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(Value::Bool(false));
            };
            Ok(Value::Bool(re.is_match(&str_arg(a, 1))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "find",
        arity: 2,
        symbol: "lumen_regex_find",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(Value::Nil);
            };
            let txt = str_arg(a, 1);
            Ok(match re.find_span(&txt) {
                Some((s, e)) => str_val(txt[s..e].to_string()),
                None => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "find_all",
        arity: 2,
        symbol: "lumen_regex_find_all",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(list_val(Vec::new()));
            };
            let txt = str_arg(a, 1);
            Ok(list_val(
                re.find_all(&txt)
                    .into_iter()
                    .map(|s| str_val(s.to_string()))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "regex",
        name: "replace",
        arity: 3,
        symbol: "lumen_regex_replace",
        eval: |a| {
            let txt = str_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(str_val(txt));
            };
            Ok(str_val(re.replace(&txt, &str_arg(a, 2))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "replace_all",
        arity: 3,
        symbol: "lumen_regex_replace_all",
        eval: |a| {
            let txt = str_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(str_val(txt));
            };
            Ok(str_val(re.replace_all(&txt, &str_arg(a, 2))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "split",
        arity: 2,
        symbol: "lumen_regex_split",
        eval: |a| {
            let txt = str_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(&str_arg(a, 0)) else {
                return Ok(list_val(vec![str_val(txt)]));
            };
            Ok(list_val(
                re.split(&txt)
                    .into_iter()
                    .map(|s| str_val(s.to_string()))
                    .collect(),
            ))
        },
    },
    // ---- proc.* -------------------------------------------------------------
    ModuleFn {
        module: "proc",
        name: "run",
        arity: 2,
        symbol: "lumen_proc_run",
        eval: |a| {
            let cmd = str_arg(a, 0);
            let arg_list = match arg(a, 1)? {
                Value::List(xs) => xs.borrow().iter().map(as_str).collect::<Vec<_>>(),
                _ => return Err("proc.run: second argument must be list<str>".into()),
            };
            match std::process::Command::new(&cmd).args(&arg_list).output() {
                Ok(out) => Ok(proc_result_map(
                    out.status.code().unwrap_or(-1) as i64,
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                )),
                Err(e) => Ok(proc_result_map(-1, String::new(), e.to_string())),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "shell",
        arity: 1,
        symbol: "lumen_proc_shell",
        eval: |a| {
            let cmd = str_arg(a, 0);
            #[cfg(windows)]
            let res = std::process::Command::new("cmd.exe")
                .args(["/C", &cmd])
                .output();
            #[cfg(not(windows))]
            let res = std::process::Command::new("/bin/sh")
                .args(["-c", &cmd])
                .output();
            match res {
                Ok(out) => Ok(proc_result_map(
                    out.status.code().unwrap_or(-1) as i64,
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                )),
                Err(e) => Ok(proc_result_map(-1, String::new(), e.to_string())),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "output",
        arity: 2,
        symbol: "lumen_proc_output",
        eval: |a| {
            let cmd = str_arg(a, 0);
            let arg_list = match arg(a, 1)? {
                Value::List(xs) => xs.borrow().iter().map(as_str).collect::<Vec<_>>(),
                _ => return Err("proc.output: second argument must be list<str>".into()),
            };
            match std::process::Command::new(&cmd).args(&arg_list).output() {
                Ok(out) if out.status.success() => {
                    Ok(str_val(String::from_utf8_lossy(&out.stdout).into_owned()))
                }
                _ => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "which",
        arity: 1,
        symbol: "lumen_proc_which",
        eval: |a| {
            let name = str_arg(a, 0);
            if name.is_empty() {
                return Ok(Value::Nil);
            }
            let is_exec = |p: &std::path::Path| -> bool {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    p.is_file()
                        && p.metadata()
                            .map(|m| (m.permissions().mode() & 0o111) != 0)
                            .unwrap_or(false)
                }
                #[cfg(not(unix))]
                {
                    p.is_file()
                }
            };
            if name.contains(['/', '\\']) {
                let p = std::path::Path::new(&name);
                return Ok(if is_exec(p) {
                    str_val(path_normalize_str(&name))
                } else {
                    Value::Nil
                });
            }
            let path_env = std::env::var("PATH").unwrap_or_default();
            for dir in std::env::split_paths(&path_env) {
                let cand = dir.join(&name);
                if is_exec(&cand) {
                    return Ok(str_val(path_normalize_str(&cand.to_string_lossy())));
                }
                #[cfg(windows)]
                for ext in ["exe", "cmd", "bat"] {
                    let cand_e = dir.join(format!("{name}.{ext}"));
                    if cand_e.is_file() {
                        return Ok(str_val(path_normalize_str(&cand_e.to_string_lossy())));
                    }
                }
            }
            Ok(Value::Nil)
        },
    },
    // ---- http.* -------------------------------------------------------------
    ModuleFn {
        module: "http",
        name: "url_encode",
        arity: 1,
        symbol: "lumen_http_url_encode",
        eval: |a| Ok(str_val(crate::http::url_encode(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "http",
        name: "url_decode",
        arity: 1,
        symbol: "lumen_http_url_decode",
        eval: |a| Ok(str_val(crate::http::url_decode(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "http",
        name: "get",
        arity: 1,
        symbol: "lumen_http_get",
        eval: |a| match crate::http::request("GET", &str_arg(a, 0), &[], &[]) {
            Ok(resp) => Ok(http_result_map(resp)),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "http",
        name: "post",
        arity: 3,
        symbol: "lumen_http_post",
        eval: |a| {
            let url = str_arg(a, 0);
            let body = str_arg(a, 1);
            let ctype = str_arg(a, 2);
            let hdrs = if ctype.is_empty() {
                Vec::new()
            } else {
                vec![("Content-Type".to_string(), ctype)]
            };
            match crate::http::request("POST", &url, &hdrs, body.as_bytes()) {
                Ok(resp) => Ok(http_result_map(resp)),
                Err(_) => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "http",
        name: "request",
        arity: 4,
        symbol: "lumen_http_request",
        eval: |a| {
            let method = str_arg(a, 0);
            let url = str_arg(a, 1);
            let hdrs = match arg(a, 2)? {
                Value::Map(m) => m
                    .borrow()
                    .iter()
                    .map(|(k, v)| (as_str(k), as_str(v)))
                    .collect::<Vec<_>>(),
                Value::Nil => Vec::new(),
                _ => return Err("http.request: headers must be a map or nil".into()),
            };
            let body = str_arg(a, 3);
            match crate::http::request(&method, &url, &hdrs, body.as_bytes()) {
                Ok(resp) => Ok(http_result_map(resp)),
                Err(_) => Ok(Value::Nil),
            }
        },
    },
    // ---- set.* --------------------------------------------------------------
    ModuleFn {
        module: "set",
        name: "new",
        arity: 0,
        symbol: "lumen_set_new",
        eval: |_| Ok(Value::Map(crate::interp::lumen_map(Vec::new()))),
    },
    ModuleFn {
        module: "set",
        name: "from_list",
        arity: 1,
        symbol: "lumen_set_from_list",
        eval: |a| {
            let Value::List(l) = arg(a, 0)? else {
                return Err("set.from_list: expected list".into());
            };
            let pairs = l
                .borrow()
                .iter()
                .cloned()
                .map(|k| (k, Value::Bool(true)))
                .collect();
            Ok(Value::Map(crate::interp::lumen_map(pairs)))
        },
    },
    ModuleFn {
        module: "set",
        name: "add",
        arity: 2,
        symbol: "lumen_set_add",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.add: expected set".into());
            };
            m.borrow_mut().set(arg(a, 1)?.clone(), Value::Bool(true));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "set",
        name: "has",
        arity: 2,
        symbol: "lumen_set_has",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.has: expected set".into());
            };
            Ok(Value::Bool(m.borrow().get(arg(a, 1)?).is_some()))
        },
    },
    ModuleFn {
        module: "set",
        name: "remove",
        arity: 2,
        symbol: "lumen_set_remove",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.remove: expected set".into());
            };
            Ok(Value::Bool(m.borrow_mut().remove(arg(a, 1)?).is_some()))
        },
    },
    ModuleFn {
        module: "set",
        name: "len",
        arity: 1,
        symbol: "lumen_set_len",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.len: expected set".into());
            };
            Ok(Value::Int(m.borrow().len() as i64))
        },
    },
    ModuleFn {
        module: "set",
        name: "to_list",
        arity: 1,
        symbol: "lumen_set_to_list",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.to_list: expected set".into());
            };
            Ok(list_val(
                m.borrow().iter().map(|(k, _)| k.clone()).collect(),
            ))
        },
    },
    ModuleFn {
        module: "set",
        name: "union",
        arity: 2,
        symbol: "lumen_set_union",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.union: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    om.set(k.clone(), Value::Bool(true));
                }
                for (k, _) in mb.borrow().iter() {
                    om.set(k.clone(), Value::Bool(true));
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "intersect",
        arity: 2,
        symbol: "lumen_set_intersect",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.intersect: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            let b = mb.borrow();
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    if b.get(k).is_some() {
                        om.set(k.clone(), Value::Bool(true));
                    }
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "diff",
        arity: 2,
        symbol: "lumen_set_diff",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.diff: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            let b = mb.borrow();
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    if b.get(k).is_none() {
                        om.set(k.clone(), Value::Bool(true));
                    }
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "clear",
        arity: 1,
        symbol: "lumen_set_clear",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.clear: expected set".into());
            };
            let keys: Vec<Value> = m.borrow().iter().map(|(k, _)| k.clone()).collect();
            let mut bm = m.borrow_mut();
            for k in keys {
                bm.remove(&k);
            }
            Ok(Value::Nil)
        },
    },
    // ---- deque.* ------------------------------------------------------------
    ModuleFn {
        module: "deque",
        name: "new",
        arity: 0,
        symbol: "lumen_deque_new",
        eval: |_| Ok(Value::Int(l1_deque_new())),
    },
    ModuleFn {
        module: "deque",
        name: "push_front",
        arity: 2,
        symbol: "lumen_deque_push_front",
        eval: |a| {
            let id = int_of(arg(a, 0)?);
            let v = arg(a, 1)?.clone();
            l1_deque_op(id, |dq| dq.push_front(v))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "push_back",
        arity: 2,
        symbol: "lumen_deque_push_back",
        eval: |a| {
            let id = int_of(arg(a, 0)?);
            let v = arg(a, 1)?.clone();
            l1_deque_op(id, |dq| dq.push_back(v))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "pop_front",
        arity: 1,
        symbol: "lumen_deque_pop_front",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.pop_front().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "pop_back",
        arity: 1,
        symbol: "lumen_deque_pop_back",
        eval: |a| l1_deque_op(int_of(arg(a, 0)?), |dq| dq.pop_back().unwrap_or(Value::Nil)),
    },
    ModuleFn {
        module: "deque",
        name: "peek_front",
        arity: 1,
        symbol: "lumen_deque_peek_front",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.front().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "peek_back",
        arity: 1,
        symbol: "lumen_deque_peek_back",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.back().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "len",
        arity: 1,
        symbol: "lumen_deque_len",
        eval: |a| l1_deque_op(int_of(arg(a, 0)?), |dq| Value::Int(dq.len() as i64)),
    },
    ModuleFn {
        module: "deque",
        name: "to_list",
        arity: 1,
        symbol: "lumen_deque_to_list",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                list_val(dq.iter().cloned().collect())
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "clear",
        arity: 1,
        symbol: "lumen_deque_clear",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| dq.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "free",
        arity: 1,
        symbol: "lumen_deque_free",
        eval: |a| {
            l1_deque_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- heap.* -------------------------------------------------------------
    ModuleFn {
        module: "heap",
        name: "new",
        arity: 0,
        symbol: "lumen_heap_new",
        eval: |_| Ok(Value::Int(l1_heap_new())),
    },
    ModuleFn {
        module: "heap",
        name: "push",
        arity: 2,
        symbol: "lumen_heap_push",
        eval: |a| l1_heap_push(int_of(arg(a, 0)?), arg(a, 1)?.clone()),
    },
    ModuleFn {
        module: "heap",
        name: "pop",
        arity: 1,
        symbol: "lumen_heap_pop",
        eval: |a| l1_heap_pop(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "heap",
        name: "peek",
        arity: 1,
        symbol: "lumen_heap_peek",
        eval: |a| {
            l1_heap_op(int_of(arg(a, 0)?), |h| {
                h.first().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "heap",
        name: "len",
        arity: 1,
        symbol: "lumen_heap_len",
        eval: |a| l1_heap_op(int_of(arg(a, 0)?), |h| Value::Int(h.len() as i64)),
    },
    ModuleFn {
        module: "heap",
        name: "to_list",
        arity: 1,
        symbol: "lumen_heap_to_list",
        eval: |a| l1_heap_to_list(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "heap",
        name: "free",
        arity: 1,
        symbol: "lumen_heap_free",
        eval: |a| {
            l1_heap_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- bytes.buf_* --------------------------------------------------------
    ModuleFn {
        module: "bytes",
        name: "buf_new",
        arity: 0,
        symbol: "lumen_bytes_buf_new",
        eval: |_| Ok(Value::Int(l1_bb_new(Vec::new()))),
    },
    ModuleFn {
        module: "bytes",
        name: "buf_from",
        arity: 1,
        symbol: "lumen_bytes_buf_from",
        eval: |a| {
            Ok(Value::Int(l1_bb_new(val_bytes(
                arg(a, 0)?,
                "bytes.buf_from",
            )?)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_push",
        arity: 2,
        symbol: "lumen_bytes_buf_push",
        eval: |a| {
            let b = (int_of(arg(a, 1)?) & 0xFF) as u8;
            l1_bb_op(int_of(arg(a, 0)?), |v| v.push(b))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_push_bytes",
        arity: 2,
        symbol: "lumen_bytes_buf_push_bytes",
        eval: |a| {
            let bs = val_bytes(arg(a, 1)?, "bytes.buf_push_bytes")?;
            l1_bb_op(int_of(arg(a, 0)?), |v| v.extend_from_slice(&bs))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_get",
        arity: 2,
        symbol: "lumen_bytes_buf_get",
        eval: |a| {
            let idx = int_of(arg(a, 1)?);
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                if idx < 0 || (idx as usize) >= v.len() {
                    Err("bytes.buf_get: index out of range".to_string())
                } else {
                    Ok(Value::Int(v[idx as usize] as i64))
                }
            })?
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_set",
        arity: 3,
        symbol: "lumen_bytes_buf_set",
        eval: |a| {
            let idx = int_of(arg(a, 1)?);
            let b = (int_of(arg(a, 2)?) & 0xFF) as u8;
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                if idx < 0 || (idx as usize) >= v.len() {
                    Err("bytes.buf_set: index out of range".to_string())
                } else {
                    v[idx as usize] = b;
                    Ok(())
                }
            })??;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_len",
        arity: 1,
        symbol: "lumen_bytes_buf_len",
        eval: |a| l1_bb_op(int_of(arg(a, 0)?), |v| Value::Int(v.len() as i64)),
    },
    ModuleFn {
        module: "bytes",
        name: "buf_to_bytes",
        arity: 1,
        symbol: "lumen_bytes_buf_to_bytes",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                list_val(v.iter().map(|&b| Value::Int(b as i64)).collect())
            })
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_to_str",
        arity: 1,
        symbol: "lumen_bytes_buf_to_str",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                str_val(String::from_utf8_lossy(v).into_owned())
            })
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_clear",
        arity: 1,
        symbol: "lumen_bytes_buf_clear",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| v.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_free",
        arity: 1,
        symbol: "lumen_bytes_buf_free",
        eval: |a| {
            l1_bb_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- bigint.* -----------------------------------------------------------
    ModuleFn {
        module: "bigint",
        name: "from_int",
        arity: 1,
        symbol: "lumen_bigint_from_int",
        eval: |a| Ok(str_val(int_of(arg(a, 0)?).to_string())),
    },
    ModuleFn {
        module: "bigint",
        name: "to_int",
        arity: 1,
        symbol: "lumen_bigint_to_int",
        eval: |a| Ok(Value::Int(str_arg(a, 0).trim().parse::<i64>().unwrap_or(0))),
    },
    ModuleFn {
        module: "bigint",
        name: "from_hex",
        arity: 1,
        symbol: "lumen_bigint_from_hex",
        eval: |a| Ok(str_val(l1_big_from_hex(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "to_hex",
        arity: 1,
        symbol: "lumen_bigint_to_hex",
        eval: |a| Ok(str_val(l1_big_to_hex(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "add",
        arity: 2,
        symbol: "lumen_bigint_add",
        eval: |a| Ok(str_val(l1_big_add(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "sub",
        arity: 2,
        symbol: "lumen_bigint_sub",
        eval: |a| Ok(str_val(l1_big_sub(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "mul",
        arity: 2,
        symbol: "lumen_bigint_mul",
        eval: |a| Ok(str_val(l1_big_mul(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "div",
        arity: 2,
        symbol: "lumen_bigint_div",
        eval: |a| l1_big_div(&str_arg(a, 0), &str_arg(a, 1)).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "mod",
        arity: 2,
        symbol: "lumen_bigint_mod",
        eval: |a| l1_big_mod(&str_arg(a, 0), &str_arg(a, 1)).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "pow",
        arity: 2,
        symbol: "lumen_bigint_pow",
        eval: |a| Ok(str_val(l1_big_pow(&str_arg(a, 0), int_of(arg(a, 1)?)))),
    },
    ModuleFn {
        module: "bigint",
        name: "cmp",
        arity: 2,
        symbol: "lumen_bigint_cmp",
        eval: |a| Ok(Value::Int(l1_big_cmp(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "abs",
        arity: 1,
        symbol: "lumen_bigint_abs",
        eval: |a| Ok(str_val(l1_big_abs(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "neg",
        arity: 1,
        symbol: "lumen_bigint_neg",
        eval: |a| Ok(str_val(l1_big_neg(&str_arg(a, 0)))),
    },
    // ---- decimal.* ----------------------------------------------------------
    ModuleFn {
        module: "decimal",
        name: "add",
        arity: 2,
        symbol: "lumen_decimal_add",
        eval: |a| Ok(str_val(l1_dec_add(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "sub",
        arity: 2,
        symbol: "lumen_decimal_sub",
        eval: |a| Ok(str_val(l1_dec_sub(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "mul",
        arity: 2,
        symbol: "lumen_decimal_mul",
        eval: |a| Ok(str_val(l1_dec_mul(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "div",
        arity: 2,
        symbol: "lumen_decimal_div",
        eval: |a| l1_dec_div(&str_arg(a, 0), &str_arg(a, 1), 28).map(str_val),
    },
    ModuleFn {
        module: "decimal",
        name: "div_scale",
        arity: 3,
        symbol: "lumen_decimal_div_scale",
        eval: |a| {
            l1_dec_div(
                &str_arg(a, 0),
                &str_arg(a, 1),
                int_of(arg(a, 2)?).max(0) as usize,
            )
            .map(str_val)
        },
    },
    ModuleFn {
        module: "decimal",
        name: "round",
        arity: 2,
        symbol: "lumen_decimal_round",
        eval: |a| {
            Ok(str_val(l1_dec_round(
                &str_arg(a, 0),
                int_of(arg(a, 1)?).max(0) as usize,
            )))
        },
    },
    ModuleFn {
        module: "decimal",
        name: "cmp",
        arity: 2,
        symbol: "lumen_decimal_cmp",
        eval: |a| Ok(Value::Int(l1_dec_cmp(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "abs",
        arity: 1,
        symbol: "lumen_decimal_abs",
        eval: |a| Ok(str_val(l1_dec_abs(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "decimal",
        name: "neg",
        arity: 1,
        symbol: "lumen_decimal_neg",
        eval: |a| Ok(str_val(l1_dec_neg(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "decimal",
        name: "to_float",
        arity: 1,
        symbol: "lumen_decimal_to_float",
        eval: |a| {
            Ok(Value::Float(
                str_arg(a, 0).trim().parse::<f64>().unwrap_or(0.0),
            ))
        },
    },
    // ---- io.* ---------------------------------------------------------------
    ModuleFn {
        module: "io",
        name: "open",
        arity: 2,
        symbol: "lumen_io_open",
        eval: |a| Ok(Value::Int(l1_io_open(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "io",
        name: "read",
        arity: 2,
        symbol: "lumen_io_read",
        eval: |a| l1_io_read(int_of(arg(a, 0)?), int_of(arg(a, 1)?)),
    },
    ModuleFn {
        module: "io",
        name: "read_bytes",
        arity: 2,
        symbol: "lumen_io_read_bytes",
        eval: |a| l1_io_read_bytes(int_of(arg(a, 0)?), int_of(arg(a, 1)?)),
    },
    ModuleFn {
        module: "io",
        name: "read_line",
        arity: 1,
        symbol: "lumen_io_read_line",
        eval: |a| l1_io_read_line(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "io",
        name: "read_all",
        arity: 1,
        symbol: "lumen_io_read_all",
        eval: |a| l1_io_read_all(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "io",
        name: "write",
        arity: 2,
        symbol: "lumen_io_write",
        eval: |a| l1_io_write(int_of(arg(a, 0)?), &val_bytes(arg(a, 1)?, "io.write")?),
    },
    ModuleFn {
        module: "io",
        name: "seek",
        arity: 3,
        symbol: "lumen_io_seek",
        eval: |a| l1_io_seek(int_of(arg(a, 0)?), int_of(arg(a, 1)?), int_of(arg(a, 2)?)),
    },
    ModuleFn {
        module: "io",
        name: "tell",
        arity: 1,
        symbol: "lumen_io_tell",
        eval: |a| l1_io_tell(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "io",
        name: "flush",
        arity: 1,
        symbol: "lumen_io_flush",
        eval: |a| l1_io_flush(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "io",
        name: "close",
        arity: 1,
        symbol: "lumen_io_close",
        eval: |a| {
            l1_io_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "eprint",
        arity: 1,
        symbol: "lumen_io_eprint",
        eval: |a| {
            eprint!("{}", as_str(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "eprintln",
        arity: 1,
        symbol: "lumen_io_eprintln",
        eval: |a| {
            eprintln!("{}", as_str(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // Native stdout is fully buffered when it is a pipe or file; a server that
    // prints its port, or a log line, calls this so a reader sees it now.
    ModuleFn {
        module: "io",
        name: "flush_stdout",
        arity: 0,
        symbol: "lumen_io_flush_stdout",
        eval: |_| {
            use std::io::Write;
            let _ = std::io::stdout().flush();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "stdin_read",
        arity: 1,
        symbol: "lumen_io_stdin_read",
        eval: |a| {
            use std::io::Read;
            let n = int_of(arg(a, 0)?).max(0) as usize;
            let mut buf = vec![0u8; n];
            let got = std::io::stdin().read(&mut buf).unwrap_or(0);
            Ok(str_val(String::from_utf8_lossy(&buf[..got]).into_owned()))
        },
    },
    ModuleFn {
        module: "io",
        name: "isatty",
        arity: 1,
        symbol: "lumen_io_isatty",
        eval: |a| {
            use std::io::IsTerminal;
            let res = match int_of(arg(a, 0)?) {
                0 => std::io::stdin().is_terminal(),
                1 => std::io::stdout().is_terminal(),
                2 => std::io::stderr().is_terminal(),
                _ => false,
            };
            Ok(Value::Bool(res))
        },
    },
    ModuleFn {
        module: "io",
        name: "signal_trap",
        arity: 1,
        symbol: "lumen_io_signal_trap",
        eval: |a| Ok(Value::Bool(l1_sig_trap(int_of(arg(a, 0)?)))),
    },
    ModuleFn {
        module: "io",
        name: "signal_poll",
        arity: 1,
        symbol: "lumen_io_signal_poll",
        eval: |a| Ok(Value::Bool(l1_sig_poll(int_of(arg(a, 0)?)))),
    },
    // ---- fs.* extras --------------------------------------------------------
    ModuleFn {
        module: "fs",
        name: "glob",
        arity: 1,
        symbol: "lumen_fs_glob",
        eval: |a| Ok(l1_fs_glob(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "fs",
        name: "symlink",
        arity: 2,
        symbol: "lumen_fs_symlink",
        eval: |a| Ok(Value::Bool(l1_fs_symlink(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "fs",
        name: "readlink",
        arity: 1,
        symbol: "lumen_fs_readlink",
        eval: |a| match std::fs::read_link(str_arg(a, 0)) {
            Ok(p) => Ok(str_val(p.to_string_lossy().into_owned())),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "stat",
        arity: 1,
        symbol: "lumen_fs_stat",
        eval: |a| Ok(l1_fs_stat(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "fs",
        name: "chmod",
        arity: 2,
        symbol: "lumen_fs_chmod",
        eval: |a| Ok(Value::Bool(l1_fs_chmod(&str_arg(a, 0), int_of(arg(a, 1)?)))),
    },
    ModuleFn {
        module: "fs",
        name: "mkstemp",
        arity: 1,
        symbol: "lumen_fs_mkstemp",
        eval: |a| Ok(l1_fs_mkstemp(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "fs",
        name: "flock",
        arity: 2,
        symbol: "lumen_fs_flock",
        eval: |a| Ok(Value::Bool(l1_io_flock(int_of(arg(a, 0)?), true))),
    },
    ModuleFn {
        module: "fs",
        name: "funlock",
        arity: 1,
        symbol: "lumen_fs_funlock",
        eval: |a| Ok(Value::Bool(l1_io_flock(int_of(arg(a, 0)?), false))),
    },
    // ---- os.* extras --------------------------------------------------------
    ModuleFn {
        module: "os",
        name: "chdir",
        arity: 1,
        symbol: "lumen_os_chdir",
        eval: |a| {
            Ok(Value::Bool(
                std::env::set_current_dir(str_arg(a, 0)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "environ",
        arity: 0,
        symbol: "lumen_os_environ",
        eval: |_| {
            let pairs: Vec<(Value, Value)> = std::env::vars()
                .map(|(k, v)| (str_val(k), str_val(v)))
                .collect();
            Ok(Value::Map(crate::interp::lumen_map(pairs)))
        },
    },
    ModuleFn {
        module: "os",
        name: "homedir",
        arity: 0,
        symbol: "lumen_os_homedir",
        eval: |_| {
            let h = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_default();
            Ok(str_val(h))
        },
    },
    // ---- proc.* spawn/pipe --------------------------------------------------
    ModuleFn {
        module: "proc",
        name: "spawn",
        arity: 2,
        symbol: "lumen_proc_spawn",
        eval: |a| l1_proc_spawn(&str_arg(a, 0), arg(a, 1)?),
    },
    ModuleFn {
        module: "proc",
        name: "write_stdin",
        arity: 2,
        symbol: "lumen_proc_write_stdin",
        eval: |a| {
            l1_proc_write_stdin(
                int_of(arg(a, 0)?),
                &val_bytes(arg(a, 1)?, "proc.write_stdin")?,
            )
        },
    },
    ModuleFn {
        module: "proc",
        name: "close_stdin",
        arity: 1,
        symbol: "lumen_proc_close_stdin",
        eval: |a| {
            l1_proc_close_stdin(int_of(arg(a, 0)?))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "proc",
        name: "read_stdout",
        arity: 2,
        symbol: "lumen_proc_read_stdout",
        eval: |a| l1_proc_read(int_of(arg(a, 0)?), int_of(arg(a, 1)?), false),
    },
    ModuleFn {
        module: "proc",
        name: "read_stderr",
        arity: 2,
        symbol: "lumen_proc_read_stderr",
        eval: |a| l1_proc_read(int_of(arg(a, 0)?), int_of(arg(a, 1)?), true),
    },
    ModuleFn {
        module: "proc",
        name: "try_wait",
        arity: 1,
        symbol: "lumen_proc_try_wait",
        eval: |a| l1_proc_try_wait(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "proc",
        name: "wait",
        arity: 1,
        symbol: "lumen_proc_wait",
        eval: |a| l1_proc_wait(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "proc",
        name: "kill",
        arity: 1,
        symbol: "lumen_proc_kill",
        eval: |a| l1_proc_kill(int_of(arg(a, 0)?)),
    },
    // ---- Wave L.2a: json/regex upgrades, encoding, compress, crypto, datetime, math extras, log, cli, uuid ----
    ModuleFn {
        module: "json",
        name: "pretty",
        arity: 2,
        symbol: "lumen_json_pretty",
        eval: crate::stdlib_l2::json_pretty,
    },
    ModuleFn {
        module: "json",
        name: "parse_result",
        arity: 1,
        symbol: "lumen_json_parse_result",
        eval: crate::stdlib_l2::json_parse_result,
    },
    ModuleFn {
        module: "regex",
        name: "compile",
        arity: 1,
        symbol: "lumen_regex_compile",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2::regex_compile_h(
                &str_arg(a, 0),
                "",
            )))
        },
    },
    ModuleFn {
        module: "regex",
        name: "compile_flags",
        arity: 2,
        symbol: "lumen_regex_compile_flags",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2::regex_compile_h(
                &str_arg(a, 0),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "regex",
        name: "free",
        arity: 1,
        symbol: "lumen_regex_free",
        eval: |a| {
            crate::stdlib_l2::regex_free_h(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "regex",
        name: "captures",
        arity: 2,
        symbol: "lumen_regex_captures",
        eval: |a| {
            Ok(crate::stdlib_l2::regex_captures(
                &str_arg(a, 0),
                &str_arg(a, 1),
            ))
        },
    },
    ModuleFn {
        module: "regex",
        name: "match_compiled",
        arity: 2,
        symbol: "lumen_regex_match_compiled",
        eval: |a| {
            crate::stdlib_l2::regex_with_h(int_of(arg(a, 0)?), |r| {
                Value::Bool(r.is_match(&str_arg(a, 1)))
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "find_compiled",
        arity: 2,
        symbol: "lumen_regex_find_compiled",
        eval: |a| {
            crate::stdlib_l2::regex_with_h(int_of(arg(a, 0)?), |r| {
                match r.find_span(&str_arg(a, 1)) {
                    Some((s, e)) => str_val(str_arg(a, 1)[s..e].to_string()),
                    None => Value::Nil,
                }
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "captures_compiled",
        arity: 2,
        symbol: "lumen_regex_captures_compiled",
        eval: |a| crate::stdlib_l2::regex_captures_h(int_of(arg(a, 0)?), &str_arg(a, 1)),
    },
    ModuleFn {
        module: "regex",
        name: "replace_compiled",
        arity: 3,
        symbol: "lumen_regex_replace_compiled",
        eval: |a| {
            crate::stdlib_l2::regex_with_h(int_of(arg(a, 0)?), |r| {
                str_val(r.replace_all(&str_arg(a, 1), &str_arg(a, 2)))
            })
        },
    },
    ModuleFn {
        module: "encoding",
        name: "csv_parse",
        arity: 1,
        symbol: "lumen_encoding_csv_parse",
        eval: |a| Ok(crate::stdlib_l2::csv_parse(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "encoding",
        name: "csv_stringify",
        arity: 1,
        symbol: "lumen_encoding_csv_stringify",
        eval: |a| crate::stdlib_l2::csv_stringify(arg(a, 0)?).map(str_val),
    },
    ModuleFn {
        module: "encoding",
        name: "b64url_encode",
        arity: 1,
        symbol: "lumen_encoding_b64url_encode",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::b64url_encode(&val_bytes(
                arg(a, 0)?,
                "encoding.b64url_encode",
            )?)))
        },
    },
    ModuleFn {
        module: "encoding",
        name: "b64url_decode",
        arity: 1,
        symbol: "lumen_encoding_b64url_decode",
        eval: |a| {
            crate::stdlib_l2::b64url_decode(&str_arg(a, 0))
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "encoding",
        name: "toml_parse",
        arity: 1,
        symbol: "lumen_encoding_toml_parse",
        eval: |a| crate::stdlib_l2::toml_parse(&str_arg(a, 0)),
    },
    ModuleFn {
        module: "encoding",
        name: "yaml_parse",
        arity: 1,
        symbol: "lumen_encoding_yaml_parse",
        eval: |a| Ok(crate::stdlib_l2::yaml_parse(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "encoding",
        name: "xml_parse",
        arity: 1,
        symbol: "lumen_encoding_xml_parse",
        eval: |a| crate::stdlib_l2::xml_parse(&str_arg(a, 0)),
    },
    ModuleFn {
        module: "encoding",
        name: "msgpack_encode",
        arity: 1,
        symbol: "lumen_encoding_msgpack_encode",
        eval: |a| Ok(crate::stdlib_l2::msgpack_encode(arg(a, 0)?)),
    },
    ModuleFn {
        module: "encoding",
        name: "msgpack_decode",
        arity: 1,
        symbol: "lumen_encoding_msgpack_decode",
        eval: |a| {
            crate::stdlib_l2::msgpack_decode(&val_bytes(arg(a, 0)?, "encoding.msgpack_decode")?)
        },
    },
    ModuleFn {
        module: "compress",
        name: "deflate",
        arity: 1,
        symbol: "lumen_compress_deflate",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::deflate_compress(&val_bytes(arg(a, 0)?, "compress.deflate")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "inflate",
        arity: 1,
        symbol: "lumen_compress_inflate",
        eval: |a| {
            crate::stdlib_l2::deflate_decompress(&val_bytes(arg(a, 0)?, "compress.inflate")?)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "gzip",
        arity: 1,
        symbol: "lumen_compress_gzip",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::gzip_compress(&val_bytes(arg(a, 0)?, "compress.gzip")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "gunzip",
        arity: 1,
        symbol: "lumen_compress_gunzip",
        eval: |a| {
            crate::stdlib_l2::gzip_decompress(&val_bytes(arg(a, 0)?, "compress.gunzip")?)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zlib_compress",
        arity: 1,
        symbol: "lumen_compress_zlib_compress",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::zlib_compress(&val_bytes(arg(a, 0)?, "compress.zlib_compress")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zlib_decompress",
        arity: 1,
        symbol: "lumen_compress_zlib_decompress",
        eval: |a| {
            crate::stdlib_l2::zlib_decompress(&val_bytes(arg(a, 0)?, "compress.zlib_decompress")?)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "tar_pack",
        arity: 1,
        symbol: "lumen_compress_tar_pack",
        eval: |a| crate::stdlib_l2::tar_pack(arg(a, 0)?),
    },
    ModuleFn {
        module: "compress",
        name: "tar_unpack",
        arity: 1,
        symbol: "lumen_compress_tar_unpack",
        eval: |a| crate::stdlib_l2::tar_unpack(&val_bytes(arg(a, 0)?, "compress.tar_unpack")?),
    },
    ModuleFn {
        module: "compress",
        name: "zip_pack",
        arity: 1,
        symbol: "lumen_compress_zip_pack",
        eval: |a| crate::stdlib_l2::zip_pack(arg(a, 0)?),
    },
    ModuleFn {
        module: "compress",
        name: "zip_unpack",
        arity: 1,
        symbol: "lumen_compress_zip_unpack",
        eval: |a| crate::stdlib_l2::zip_unpack(&val_bytes(arg(a, 0)?, "compress.zip_unpack")?),
    },
    ModuleFn {
        module: "compress",
        name: "zstd_available",
        arity: 0,
        symbol: "lumen_compress_zstd_available",
        eval: |_| Ok(Value::Bool(true)),
    },
    ModuleFn {
        module: "compress",
        name: "zstd_compress",
        arity: 2,
        symbol: "lumen_compress_zstd_compress",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::zstd_compress(&val_bytes(arg(a, 0)?, "compress.zstd_compress")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zstd_decompress",
        arity: 1,
        symbol: "lumen_compress_zstd_decompress",
        eval: |a| {
            crate::stdlib_l2::zstd_decompress(&val_bytes(arg(a, 0)?, "compress.zstd_decompress")?)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "sha512",
        arity: 1,
        symbol: "lumen_crypto_sha512",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::crypto_sha512_hex(&val_bytes(
                arg(a, 0)?,
                "crypto.sha512",
            )?)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "blake3",
        arity: 1,
        symbol: "lumen_crypto_blake3",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::crypto_blake3_hex(&val_bytes(
                arg(a, 0)?,
                "crypto.blake3",
            )?)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "hkdf_sha256",
        arity: 4,
        symbol: "lumen_crypto_hkdf_sha256",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::hkdf_sha256(
                    &val_bytes(arg(a, 0)?, "crypto.hkdf_sha256")?,
                    &val_bytes(arg(a, 1)?, "crypto.hkdf_sha256")?,
                    &val_bytes(arg(a, 2)?, "crypto.hkdf_sha256")?,
                    int_of(arg(a, 3)?).max(0) as usize,
                )
                .into_iter()
                .map(|b| Value::Int(b as i64))
                .collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "pbkdf2_sha256",
        arity: 4,
        symbol: "lumen_crypto_pbkdf2_sha256",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::pbkdf2_sha256(
                    &val_bytes(arg(a, 0)?, "crypto.pbkdf2_sha256")?,
                    &val_bytes(arg(a, 1)?, "crypto.pbkdf2_sha256")?,
                    int_of(arg(a, 2)?).max(1) as u32,
                    int_of(arg(a, 3)?).max(0) as usize,
                )
                .into_iter()
                .map(|b| Value::Int(b as i64))
                .collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "argon2id",
        arity: 5,
        symbol: "lumen_crypto_argon2id",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::argon2id(
                    &val_bytes(arg(a, 0)?, "crypto.argon2id")?,
                    &val_bytes(arg(a, 1)?, "crypto.argon2id")?,
                    int_of(arg(a, 2)?).max(8) as u32,
                    int_of(arg(a, 3)?).max(1) as u32,
                    int_of(arg(a, 4)?).max(4) as usize,
                )
                .into_iter()
                .map(|b| Value::Int(b as i64))
                .collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "aes_gcm_encrypt",
        arity: 4,
        symbol: "lumen_crypto_aes_gcm_encrypt",
        eval: |a| {
            crate::stdlib_l2::aes_gcm_encrypt(
                &val_bytes(arg(a, 0)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 1)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 2)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 3)?, "crypto.aes_gcm")?,
            )
            .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "aes_gcm_decrypt",
        arity: 4,
        symbol: "lumen_crypto_aes_gcm_decrypt",
        eval: |a| {
            Ok(
                match crate::stdlib_l2::aes_gcm_decrypt(
                    &val_bytes(arg(a, 0)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 1)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 2)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 3)?, "crypto.aes_gcm")?,
                )? {
                    Some(v) => list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()),
                    None => Value::Nil,
                },
            )
        },
    },
    ModuleFn {
        module: "crypto",
        name: "chacha20_poly1305_encrypt",
        arity: 4,
        symbol: "lumen_crypto_chacha20_poly1305_encrypt",
        eval: |a| {
            crate::stdlib_l2::chacha20_poly1305_encrypt(
                &val_bytes(arg(a, 0)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 1)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 2)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 3)?, "crypto.chacha20")?,
            )
            .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "chacha20_poly1305_decrypt",
        arity: 4,
        symbol: "lumen_crypto_chacha20_poly1305_decrypt",
        eval: |a| {
            Ok(
                match crate::stdlib_l2::chacha20_poly1305_decrypt(
                    &val_bytes(arg(a, 0)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 1)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 2)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 3)?, "crypto.chacha20")?,
                )? {
                    Some(v) => list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()),
                    None => Value::Nil,
                },
            )
        },
    },
    ModuleFn {
        module: "crypto",
        name: "x25519_keypair",
        arity: 0,
        symbol: "lumen_crypto_x25519_keypair",
        eval: |_| {
            let mut sk = [0u8; 32];
            fill_csprng(&mut sk)?;
            sk[0] &= 248;
            sk[31] = (sk[31] & 127) | 64;
            let mut bp = [0u8; 32];
            bp[0] = 9;
            let pk = crate::stdlib_l2::x25519_scalarmult(&sk, &bp);
            let mut m = crate::interp::LumenMap::default();
            m.set(
                str_val("public".into()),
                list_val(pk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            m.set(
                str_val("secret".into()),
                list_val(sk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            Ok(Value::new_map(m))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "x25519_shared",
        arity: 2,
        symbol: "lumen_crypto_x25519_shared",
        eval: |a| {
            let sk = val_bytes(arg(a, 0)?, "crypto.x25519_shared")?;
            let pk = val_bytes(arg(a, 1)?, "crypto.x25519_shared")?;
            if sk.len() != 32 || pk.len() != 32 {
                return Err("crypto.x25519_shared: keys must be 32 bytes".into());
            }
            let sh = crate::stdlib_l2::x25519_scalarmult(
                &sk.try_into().unwrap(),
                &pk.try_into().unwrap(),
            );
            Ok(list_val(sh.iter().map(|&b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_keypair",
        arity: 0,
        symbol: "lumen_crypto_ed25519_keypair",
        eval: |_| {
            let mut seed = [0u8; 32];
            fill_csprng(&mut seed)?;
            let (pk, sk) = crate::stdlib_l2::ed25519_keypair_from_seed(&seed);
            let mut m = crate::interp::LumenMap::default();
            m.set(
                str_val("public".into()),
                list_val(pk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            m.set(
                str_val("secret".into()),
                list_val(sk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            Ok(Value::new_map(m))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_sign",
        arity: 2,
        symbol: "lumen_crypto_ed25519_sign",
        eval: |a| {
            let sk = val_bytes(arg(a, 0)?, "crypto.ed25519_sign")?;
            let msg = val_bytes(arg(a, 1)?, "crypto.ed25519_sign")?;
            let sig = crate::stdlib_l2::ed25519_sign(&sk, &msg)?;
            Ok(list_val(
                sig.iter().map(|&b| Value::Int(b as i64)).collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_verify",
        arity: 3,
        symbol: "lumen_crypto_ed25519_verify",
        eval: |a| {
            let pk = val_bytes(arg(a, 0)?, "crypto.ed25519_verify")?;
            let msg = val_bytes(arg(a, 1)?, "crypto.ed25519_verify")?;
            let sig = val_bytes(arg(a, 2)?, "crypto.ed25519_verify")?;
            Ok(Value::Bool(crate::stdlib_l2::ed25519_verify(
                &pk, &msg, &sig,
            )))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "zeroize",
        arity: 1,
        symbol: "lumen_crypto_zeroize",
        eval: |a| {
            match arg(a, 0)? {
                Value::List(xs) => {
                    for e in xs.borrow_mut().iter_mut() {
                        *e = Value::Int(0);
                    }
                }
                Value::CBuf(b) => {
                    for x in b.borrow_mut().iter_mut() {
                        *x = 0;
                    }
                }
                _ => {}
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "datetime",
        name: "now_utc",
        arity: 0,
        symbol: "lumen_datetime_now_utc",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_now_utc())),
    },
    ModuleFn {
        module: "datetime",
        name: "now_ms",
        arity: 0,
        symbol: "lumen_datetime_now_ms",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_now_ms())),
    },
    ModuleFn {
        module: "datetime",
        name: "monotonic_ns",
        arity: 0,
        symbol: "lumen_datetime_monotonic_ns",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_monotonic_ns())),
    },
    ModuleFn {
        module: "datetime",
        name: "format",
        arity: 2,
        symbol: "lumen_datetime_format",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::dt_format(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "datetime",
        name: "parse",
        arity: 1,
        symbol: "lumen_datetime_parse",
        eval: |a| Ok(crate::stdlib_l2::dt_parse(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "datetime",
        name: "parts",
        arity: 1,
        symbol: "lumen_datetime_parts",
        eval: |a| Ok(crate::stdlib_l2::dt_parts(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "datetime",
        name: "from_parts",
        arity: 6,
        symbol: "lumen_datetime_from_parts",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2::dt_from_parts(
                int_of(arg(a, 0)?),
                int_of(arg(a, 1)?),
                int_of(arg(a, 2)?),
                int_of(arg(a, 3)?),
                int_of(arg(a, 4)?),
                int_of(arg(a, 5)?),
            )))
        },
    },
    ModuleFn {
        module: "datetime",
        name: "tz_offset",
        arity: 0,
        symbol: "lumen_datetime_tz_offset",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_tz_offset())),
    },
    ModuleFn {
        module: "math",
        name: "erf",
        arity: 1,
        symbol: "lumen_math_erf",
        eval: |a| Ok(Value::Float(crate::stdlib_l2::math_erf(as_f(arg(a, 0)?)?))),
    },
    ModuleFn {
        module: "math",
        name: "erfc",
        arity: 1,
        symbol: "lumen_math_erfc",
        eval: |a| {
            Ok(Value::Float(
                1.0 - crate::stdlib_l2::math_erf(as_f(arg(a, 0)?)?),
            ))
        },
    },
    ModuleFn {
        module: "math",
        name: "tgamma",
        arity: 1,
        symbol: "lumen_math_tgamma",
        eval: |a| {
            Ok(Value::Float(crate::stdlib_l2::math_tgamma(as_f(arg(
                a, 0,
            )?)?)))
        },
    },
    ModuleFn {
        module: "math",
        name: "lgamma",
        arity: 1,
        symbol: "lumen_math_lgamma",
        eval: |a| {
            Ok(Value::Float(crate::stdlib_l2::math_lgamma(as_f(arg(
                a, 0,
            )?)?)))
        },
    },
    ModuleFn {
        module: "math",
        name: "complex",
        arity: 2,
        symbol: "lumen_math_complex",
        eval: |a| {
            Ok(list_val(vec![
                Value::Float(as_f(arg(a, 0)?)?),
                Value::Float(as_f(arg(a, 1)?)?),
            ]))
        },
    },
    ModuleFn {
        module: "math",
        name: "c_add",
        arity: 2,
        symbol: "lumen_math_c_add",
        eval: |a| crate::stdlib_l2::math_complex_op(0, a),
    },
    ModuleFn {
        module: "math",
        name: "c_sub",
        arity: 2,
        symbol: "lumen_math_c_sub",
        eval: |a| crate::stdlib_l2::math_complex_op(1, a),
    },
    ModuleFn {
        module: "math",
        name: "c_mul",
        arity: 2,
        symbol: "lumen_math_c_mul",
        eval: |a| crate::stdlib_l2::math_complex_op(2, a),
    },
    ModuleFn {
        module: "math",
        name: "c_div",
        arity: 2,
        symbol: "lumen_math_c_div",
        eval: |a| crate::stdlib_l2::math_complex_op(3, a),
    },
    ModuleFn {
        module: "math",
        name: "c_abs",
        arity: 1,
        symbol: "lumen_math_c_abs",
        eval: |a| crate::stdlib_l2::math_complex_op(4, a),
    },
    ModuleFn {
        module: "math",
        name: "mean",
        arity: 1,
        symbol: "lumen_math_mean",
        eval: |a| crate::stdlib_l2::math_stats_op(0, a),
    },
    ModuleFn {
        module: "math",
        name: "median",
        arity: 1,
        symbol: "lumen_math_median",
        eval: |a| crate::stdlib_l2::math_stats_op(1, a),
    },
    ModuleFn {
        module: "math",
        name: "variance",
        arity: 1,
        symbol: "lumen_math_variance",
        eval: |a| crate::stdlib_l2::math_stats_op(2, a),
    },
    ModuleFn {
        module: "math",
        name: "stdev",
        arity: 1,
        symbol: "lumen_math_stdev",
        eval: |a| crate::stdlib_l2::math_stats_op(3, a),
    },
    ModuleFn {
        module: "log",
        name: "set_level",
        arity: 1,
        symbol: "lumen_log_set_level",
        eval: |a| {
            crate::stdlib_l2::log_set_level(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "debug",
        arity: 1,
        symbol: "lumen_log_debug",
        eval: |a| {
            crate::stdlib_l2::log_emit(0, "DEBUG", &str_arg(a, 0));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "info",
        arity: 1,
        symbol: "lumen_log_info",
        eval: |a| {
            crate::stdlib_l2::log_emit(1, "INFO", &str_arg(a, 0));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "warn",
        arity: 1,
        symbol: "lumen_log_warn",
        eval: |a| {
            crate::stdlib_l2::log_emit(2, "WARN", &str_arg(a, 0));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "error",
        arity: 1,
        symbol: "lumen_log_error",
        eval: |a| {
            crate::stdlib_l2::log_emit(3, "ERROR", &str_arg(a, 0));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cli",
        name: "parse",
        arity: 2,
        symbol: "lumen_cli_parse",
        eval: |a| crate::stdlib_l2::cli_parse(arg(a, 0)?, arg(a, 1)?),
    },
    ModuleFn {
        module: "cli",
        name: "args",
        arity: 0,
        symbol: "lumen_cli_args",
        eval: |_| Ok(list_val(std::env::args().map(str_val).collect())),
    },
    ModuleFn {
        module: "uuid",
        name: "v4",
        arity: 0,
        symbol: "lumen_uuid_v4",
        eval: |_| crate::stdlib_l2::uuid_v4().map(str_val),
    },
    ModuleFn {
        module: "uuid",
        name: "v7",
        arity: 0,
        symbol: "lumen_uuid_v7",
        eval: |_| crate::stdlib_l2::uuid_v7().map(str_val),
    },
    ModuleFn {
        module: "uuid",
        name: "is_valid",
        arity: 1,
        symbol: "lumen_uuid_is_valid",
        eval: |a| Ok(Value::Bool(crate::stdlib_l2::uuid_is_valid(&str_arg(a, 0)))),
    },
    // ---- Wave L.2b: net extensions, url.*, http extensions, ws.*, sqlite.* ----
    ModuleFn {
        module: "net",
        name: "tcp_listen6",
        arity: 2,
        symbol: "lumen_net_tcp_listen6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tcp_listen6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tcp_connect6",
        arity: 2,
        symbol: "lumen_net_tcp_connect6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tcp_connect6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "udp_bind6",
        arity: 2,
        symbol: "lumen_net_udp_bind6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_udp_bind6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "dns_lookup",
        arity: 1,
        symbol: "lumen_net_dns_lookup",
        eval: |a| Ok(crate::stdlib_l2b::net_dns_lookup(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "net",
        name: "unix_listen",
        arity: 1,
        symbol: "lumen_net_unix_listen",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_unix_listen(&str_arg(
                a, 0,
            ))))
        },
    },
    ModuleFn {
        module: "net",
        name: "unix_connect",
        arity: 1,
        symbol: "lumen_net_unix_connect",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_unix_connect(&str_arg(
                a, 0,
            ))))
        },
    },
    ModuleFn {
        module: "net",
        name: "poll_many",
        arity: 2,
        symbol: "lumen_net_poll_many",
        eval: |a| {
            Ok(crate::stdlib_l2b::net_poll_many(
                arg(a, 0)?,
                int_of(arg(a, 1)?),
            ))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_connect",
        arity: 2,
        symbol: "lumen_net_tls_connect",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tls_connect(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_send",
        arity: 2,
        symbol: "lumen_net_tls_send",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tls_send(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_recv",
        arity: 2,
        symbol: "lumen_net_tls_recv",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2b::net_tls_recv(
                int_of(arg(a, 0)?),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_close",
        arity: 1,
        symbol: "lumen_net_tls_close",
        eval: |a| {
            crate::stdlib_l2b::net_tls_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "url",
        name: "parse",
        arity: 1,
        symbol: "lumen_url_parse",
        eval: |a| Ok(crate::stdlib_l2b::url_parse(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "url",
        name: "build",
        arity: 1,
        symbol: "lumen_url_build",
        eval: |a| crate::stdlib_l2b::url_build(arg(a, 0)?),
    },
    ModuleFn {
        module: "url",
        name: "encode",
        arity: 1,
        symbol: "lumen_url_encode",
        eval: |a| Ok(str_val(crate::http::url_encode(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "url",
        name: "decode",
        arity: 1,
        symbol: "lumen_url_decode",
        eval: |a| Ok(str_val(crate::http::url_decode(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "url",
        name: "query_parse",
        arity: 1,
        symbol: "lumen_url_query_parse",
        eval: |a| Ok(crate::stdlib_l2b::url_query_parse(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "url",
        name: "query_build",
        arity: 1,
        symbol: "lumen_url_query_build",
        eval: |a| crate::stdlib_l2b::url_query_build(arg(a, 0)?),
    },
    ModuleFn {
        module: "http",
        name: "request_ex",
        arity: 5,
        symbol: "lumen_http_request_ex",
        eval: |a| crate::stdlib_l2b::http_request_ex(a),
    },
    ModuleFn {
        module: "http",
        name: "server_listen",
        arity: 2,
        symbol: "lumen_http_server_listen",
        eval: |a| crate::stdlib_l2b::http_server_listen(a),
    },
    ModuleFn {
        module: "http",
        name: "server_accept",
        arity: 1,
        symbol: "lumen_http_server_accept",
        eval: |a| Ok(crate::stdlib_l2b::http_server_accept(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "http",
        name: "server_next",
        arity: 1,
        symbol: "lumen_http_server_next",
        eval: |a| Ok(crate::stdlib_l2b::http_server_next(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "http",
        name: "server_respond",
        arity: 4,
        symbol: "lumen_http_server_respond",
        eval: |a| crate::stdlib_l2b::http_server_respond(a),
    },
    ModuleFn {
        module: "http",
        name: "server_close",
        arity: 1,
        symbol: "lumen_http_server_close",
        eval: |a| {
            crate::stdlib_l2b::http_server_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "ws",
        name: "connect",
        arity: 1,
        symbol: "lumen_ws_connect",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::ws_connect(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "ws",
        name: "accept",
        arity: 1,
        symbol: "lumen_ws_accept",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::ws_accept(int_of(arg(a, 0)?)))),
    },
    ModuleFn {
        module: "ws",
        name: "send_text",
        arity: 2,
        symbol: "lumen_ws_send_text",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::ws_send_text(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "ws",
        name: "send_binary",
        arity: 2,
        symbol: "lumen_ws_send_binary",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::ws_send_binary(
                int_of(arg(a, 0)?),
                &val_bytes(arg(a, 1)?, "ws.send_binary")?,
            )))
        },
    },
    ModuleFn {
        module: "ws",
        name: "recv",
        arity: 1,
        symbol: "lumen_ws_recv",
        eval: |a| Ok(crate::stdlib_l2b::ws_recv(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "ws",
        name: "close",
        arity: 1,
        symbol: "lumen_ws_close",
        eval: |a| {
            crate::stdlib_l2b::ws_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "available",
        arity: 0,
        symbol: "lumen_sqlite_available",
        eval: |_| Ok(Value::Bool(crate::stdlib_l2b::sqlite_available())),
    },
    ModuleFn {
        module: "sqlite",
        name: "open",
        arity: 1,
        symbol: "lumen_sqlite_open",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::sqlite_open(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "sqlite",
        name: "exec",
        arity: 2,
        symbol: "lumen_sqlite_exec",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::sqlite_exec(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "query",
        arity: 2,
        symbol: "lumen_sqlite_query",
        eval: |a| crate::stdlib_l2b::sqlite_query(int_of(arg(a, 0)?), &str_arg(a, 1)),
    },
    ModuleFn {
        module: "sqlite",
        name: "query_params",
        arity: 3,
        symbol: "lumen_sqlite_query_params",
        eval: |a| {
            crate::stdlib_l2b::sqlite_query_params(int_of(arg(a, 0)?), &str_arg(a, 1), arg(a, 2)?)
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "exec_params",
        arity: 3,
        symbol: "lumen_sqlite_exec_params",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::sqlite_exec_params(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
                arg(a, 2)?,
            )))
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "error",
        arity: 1,
        symbol: "lumen_sqlite_error",
        eval: |a| Ok(str_val(crate::stdlib_l2b::sqlite_error(int_of(arg(a, 0)?)))),
    },
    ModuleFn {
        module: "sqlite",
        name: "close",
        arity: 1,
        symbol: "lumen_sqlite_close",
        eval: |a| {
            crate::stdlib_l2b::sqlite_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- Wave L.2c: tensor.nd_* multi-dtype N-D autograd engine ----
    ModuleFn {
        module: "tensor",
        name: "nd_zeros",
        arity: 2,
        symbol: "lumen_tensor_nd_zeros",
        eval: |a| crate::tensor_nd::nd_zeros(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_ones",
        arity: 2,
        symbol: "lumen_tensor_nd_ones",
        eval: |a| crate::tensor_nd::nd_ones(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_from_list",
        arity: 3,
        symbol: "lumen_tensor_nd_from_list",
        eval: |a| crate::tensor_nd::nd_from_list(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_shape",
        arity: 1,
        symbol: "lumen_tensor_nd_shape",
        eval: |a| crate::tensor_nd::nd_shape(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_ndim",
        arity: 1,
        symbol: "lumen_tensor_nd_ndim",
        eval: |a| crate::tensor_nd::nd_ndim(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_dtype",
        arity: 1,
        symbol: "lumen_tensor_nd_dtype",
        eval: |a| crate::tensor_nd::nd_dtype(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_numel",
        arity: 1,
        symbol: "lumen_tensor_nd_numel",
        eval: |a| crate::tensor_nd::nd_numel(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_to_list",
        arity: 1,
        symbol: "lumen_tensor_nd_to_list",
        eval: |a| crate::tensor_nd::nd_to_list(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_free",
        arity: 1,
        symbol: "lumen_tensor_nd_free",
        eval: |a| Ok(crate::tensor_nd::nd_free(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_reshape",
        arity: 2,
        symbol: "lumen_tensor_nd_reshape",
        eval: |a| crate::tensor_nd::nd_reshape(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_transpose",
        arity: 2,
        symbol: "lumen_tensor_nd_transpose",
        eval: |a| crate::tensor_nd::nd_transpose(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_slice",
        arity: 4,
        symbol: "lumen_tensor_nd_slice",
        eval: |a| crate::tensor_nd::nd_slice(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_cast",
        arity: 2,
        symbol: "lumen_tensor_nd_cast",
        eval: |a| crate::tensor_nd::nd_cast(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_add",
        arity: 2,
        symbol: "lumen_tensor_nd_add",
        eval: |a| crate::tensor_nd::nd_binop(0, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_sub",
        arity: 2,
        symbol: "lumen_tensor_nd_sub",
        eval: |a| crate::tensor_nd::nd_binop(1, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_mul",
        arity: 2,
        symbol: "lumen_tensor_nd_mul",
        eval: |a| crate::tensor_nd::nd_binop(2, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_div",
        arity: 2,
        symbol: "lumen_tensor_nd_div",
        eval: |a| crate::tensor_nd::nd_binop(3, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_exp",
        arity: 1,
        symbol: "lumen_tensor_nd_exp",
        eval: |a| crate::tensor_nd::nd_unary(0, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_log",
        arity: 1,
        symbol: "lumen_tensor_nd_log",
        eval: |a| crate::tensor_nd::nd_unary(1, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_relu",
        arity: 1,
        symbol: "lumen_tensor_nd_relu",
        eval: |a| crate::tensor_nd::nd_unary(2, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_softmax",
        arity: 1,
        symbol: "lumen_tensor_nd_softmax",
        eval: |a| crate::tensor_nd::nd_unary(3, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_sum",
        arity: 1,
        symbol: "lumen_tensor_nd_sum",
        eval: |a| crate::tensor_nd::nd_reduce(false, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_mean",
        arity: 1,
        symbol: "lumen_tensor_nd_mean",
        eval: |a| crate::tensor_nd::nd_reduce(true, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_matmul",
        arity: 2,
        symbol: "lumen_tensor_nd_matmul",
        eval: |a| crate::tensor_nd::nd_matmul(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_set_requires_grad",
        arity: 2,
        symbol: "lumen_tensor_nd_set_requires_grad",
        eval: |a| {
            crate::tensor_nd::nd_set_requires_grad(
                int_of(arg(a, 0)?),
                matches!(arg(a, 1)?, Value::Bool(true)) || int_of(arg(a, 1)?) != 0,
            )
        },
    },
    ModuleFn {
        module: "tensor",
        name: "nd_requires_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_requires_grad",
        eval: |a| crate::tensor_nd::nd_requires_grad(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_backward",
        arity: 1,
        symbol: "lumen_tensor_nd_backward",
        eval: |a| crate::tensor_nd::nd_backward(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_grad",
        eval: |a| crate::tensor_nd::nd_grad(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_zero_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_zero_grad",
        eval: |a| crate::tensor_nd::nd_zero_grad(int_of(arg(a, 0)?)),
    },
];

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
    let mut exp = ((h >> 10) & 0x1F) as u32;
    let mut mant = (h & 0x03FF) as u32;
    let f = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            exp = 1;
            while (mant & 0x0400) == 0 {
                mant <<= 1;
                exp -= 1;
            }
            mant &= 0x03FF;
            sign | ((exp + (127 - 15)) << 23) | (mant << 13)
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

fn interp_arena_new(cap: i64) -> usize {
    let cap = if cap > 0 { cap as usize } else { 64 };
    let base = unsafe { malloc(cap) as *mut u8 };
    if base.is_null() {
        return 0;
    }
    Box::into_raw(Box::new(InterpBumpArena { base, cap, used: 0 })) as usize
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

// ---- Wave L.1 Pure-Rust Backend Helpers (for interp/vm) --------------------
std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_DEQUES: std::cell::RefCell<Vec<Option<std::collections::VecDeque<Value>>>> = const { std::cell::RefCell::new(Vec::new()) };
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_HEAPS: std::cell::RefCell<Vec<Option<Vec<Value>>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn l1_deque_new() -> i64 {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        if v.is_empty() {
            v.push(None);
        }
        v.push(Some(std::collections::VecDeque::new()));
        (v.len() - 1) as i64
    })
}
fn l1_deque_op<R>(
    id: i64,
    f: impl FnOnce(&mut std::collections::VecDeque<Value>) -> R,
) -> Result<R, String> {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        let dq = v
            .get_mut(id.max(0) as usize)
            .and_then(|s| s.as_mut())
            .ok_or("deque: invalid handle")?;
        Ok(f(dq))
    })
}
fn l1_deque_free(id: i64) {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        if let Some(s) = v.get_mut(id.max(0) as usize) {
            *s = None;
        }
    });
}

fn l1_heap_new() -> i64 {
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        if v.is_empty() {
            v.push(None);
        }
        v.push(Some(Vec::new()));
        (v.len() - 1) as i64
    })
}
fn l1_heap_op<R>(id: i64, f: impl FnOnce(&mut Vec<Value>) -> R) -> Result<R, String> {
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        let hp = v
            .get_mut(id.max(0) as usize)
            .and_then(|s| s.as_mut())
            .ok_or("heap: invalid handle")?;
        Ok(f(hp))
    })
}
fn l1_heap_push(id: i64, val: Value) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        hp.push(val);
        let mut i = hp.len() - 1;
        while i > 0 {
            let p = (i - 1) / 2;
            if crate::interp::cmp_values(&hp[i], &hp[p]).unwrap_or(std::cmp::Ordering::Equal)
                == std::cmp::Ordering::Less
            {
                hp.swap(i, p);
                i = p;
            } else {
                break;
            }
        }
        Value::Nil
    })
}
fn l1_heap_pop(id: i64) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        if hp.is_empty() {
            return Value::Nil;
        }
        let top = hp.swap_remove(0);
        let mut i = 0;
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut best = i;
            if l < hp.len()
                && crate::interp::cmp_values(&hp[l], &hp[best]).unwrap_or(std::cmp::Ordering::Equal)
                    == std::cmp::Ordering::Less
            {
                best = l;
            }
            if r < hp.len()
                && crate::interp::cmp_values(&hp[r], &hp[best]).unwrap_or(std::cmp::Ordering::Equal)
                    == std::cmp::Ordering::Less
            {
                best = r;
            }
            if best == i {
                break;
            }
            hp.swap(i, best);
            i = best;
        }
        top
    })
}
fn l1_heap_to_list(id: i64) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        let mut copy = hp.clone();
        copy.sort_by(|a, b| crate::interp::cmp_values(a, b).unwrap_or(std::cmp::Ordering::Equal));
        list_val(copy)
    })
}
fn l1_heap_free(id: i64) {
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        if let Some(s) = v.get_mut(id.max(0) as usize) {
            *s = None;
        }
    });
}

fn l1_bb_table() -> &'static std::sync::Mutex<Vec<Option<Vec<u8>>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<Vec<u8>>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
fn l1_bb_new(init: Vec<u8>) -> i64 {
    let mut t = l1_bb_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(init);
            return i as i64;
        }
    }
    t.push(Some(init));
    (t.len() - 1) as i64
}
fn l1_bb_op<R>(id: i64, f: impl FnOnce(&mut Vec<u8>) -> R) -> Result<R, String> {
    let mut t = l1_bb_table().lock().unwrap();
    let v = t
        .get_mut(id.max(0) as usize)
        .and_then(|s| s.as_mut())
        .ok_or("bytes.buf: invalid handle")?;
    Ok(f(v))
}
fn l1_bb_free(id: i64) {
    let mut t = l1_bb_table().lock().unwrap();
    if let Some(s) = t.get_mut(id.max(0) as usize) {
        *s = None;
    }
}

// BigInt & Decimal in pure Rust (exact decimal digit representation matching lumen_rt.c)
fn l1_mag_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn l1_mag_add(a: &[u8], b: &[u8]) -> Vec<u8> {
    let (mut ia, mut ib, mut carry) = (a.len(), b.len(), 0u8);
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    while ia > 0 || ib > 0 || carry > 0 {
        let da = if ia > 0 {
            ia -= 1;
            a[ia]
        } else {
            0
        };
        let db = if ib > 0 {
            ib -= 1;
            b[ib]
        } else {
            0
        };
        let s = da + db + carry;
        out.push(s % 10);
        carry = s / 10;
    }
    out.reverse();
    while out.len() > 1 && out[0] == 0 {
        out.remove(0);
    }
    out
}
fn l1_mag_sub(a: &[u8], b: &[u8]) -> Vec<u8> {
    let (mut ia, mut ib, mut borrow) = (a.len(), b.len(), 0i8);
    let mut out = Vec::with_capacity(a.len());
    while ia > 0 {
        ia -= 1;
        let da = a[ia] as i8 - borrow;
        let db = if ib > 0 {
            ib -= 1;
            b[ib] as i8
        } else {
            0
        };
        let d = if da < db {
            borrow = 1;
            da + 10 - db
        } else {
            borrow = 0;
            da - db
        };
        out.push(d as u8);
    }
    out.reverse();
    while out.len() > 1 && out[0] == 0 {
        out.remove(0);
    }
    out
}
fn l1_mag_mul(a: &[u8], b: &[u8]) -> Vec<u8> {
    if a == [0] || b == [0] {
        return vec![0];
    }
    let mut acc = vec![0u32; a.len() + b.len()];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            acc[i + j + 1] += (a[i] as u32) * (b[j] as u32);
        }
    }
    for i in (1..acc.len()).rev() {
        acc[i - 1] += acc[i] / 10;
        acc[i] %= 10;
    }
    let z = acc.iter().position(|&d| d != 0).unwrap_or(acc.len() - 1);
    acc[z..].iter().map(|&d| d as u8).collect()
}
fn l1_mag_divmod(a: &[u8], b: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    if b == [0] {
        return Err("bigint: division by zero".into());
    }
    let mut rem = Vec::new();
    let mut q = Vec::with_capacity(a.len());
    for &d in a {
        if rem == [0] {
            rem.clear();
        }
        rem.push(d);
        let mut digit = 0u8;
        while l1_mag_cmp(&rem, b) != std::cmp::Ordering::Less {
            rem = l1_mag_sub(&rem, b);
            digit += 1;
        }
        if !q.is_empty() || digit > 0 {
            q.push(digit);
        }
    }
    if q.is_empty() {
        q.push(0);
    }
    if rem.is_empty() {
        rem.push(0);
    }
    Ok((q, rem))
}
fn l1_big_parse(s: &str) -> (i32, Vec<u8>) {
    let t = s.trim();
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (1, r)
    } else {
        (1, t)
    };
    let mut digs: Vec<u8> = rest
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .map(|b| b - b'0')
        .collect();
    let z = digs.iter().position(|&d| d != 0).unwrap_or(digs.len());
    if z >= digs.len() {
        return (1, vec![0]);
    }
    digs.drain(..z);
    (sign, digs)
}
fn l1_big_fmt(sign: i32, digs: &[u8]) -> String {
    if digs == [0] {
        return "0".into();
    }
    let mut s = if sign < 0 {
        "-".to_string()
    } else {
        String::new()
    };
    for &d in digs {
        s.push((b'0' + d) as char);
    }
    s
}
fn l1_big_add_s((sa, da): (i32, Vec<u8>), (sb, db): (i32, Vec<u8>)) -> String {
    if sa == sb {
        l1_big_fmt(sa, &l1_mag_add(&da, &db))
    } else {
        match l1_mag_cmp(&da, &db) {
            std::cmp::Ordering::Equal => "0".into(),
            std::cmp::Ordering::Greater => l1_big_fmt(sa, &l1_mag_sub(&da, &db)),
            std::cmp::Ordering::Less => l1_big_fmt(sb, &l1_mag_sub(&db, &da)),
        }
    }
}
fn l1_big_add(a: &str, b: &str) -> String {
    l1_big_add_s(l1_big_parse(a), l1_big_parse(b))
}
fn l1_big_sub(a: &str, b: &str) -> String {
    let (sb, db) = l1_big_parse(b);
    l1_big_add_s(l1_big_parse(a), (-sb, db))
}
fn l1_big_mul(a: &str, b: &str) -> String {
    let (sa, da) = l1_big_parse(a);
    let (sb, db) = l1_big_parse(b);
    l1_big_fmt(sa * sb, &l1_mag_mul(&da, &db))
}
fn l1_big_div(a: &str, b: &str) -> Result<String, String> {
    let (sa, da) = l1_big_parse(a);
    let (sb, db) = l1_big_parse(b);
    Ok(l1_big_fmt(sa * sb, &l1_mag_divmod(&da, &db)?.0))
}
fn l1_big_mod(a: &str, b: &str) -> Result<String, String> {
    let (sa, da) = l1_big_parse(a);
    let (_, db) = l1_big_parse(b);
    Ok(l1_big_fmt(sa, &l1_mag_divmod(&da, &db)?.1))
}
fn l1_big_pow(a: &str, e: i64) -> String {
    if e < 0 {
        return "0".into();
    }
    if e == 0 {
        return "1".into();
    }
    let (sa, mut cur) = l1_big_parse(a);
    let rsign = if sa < 0 && (e & 1) != 0 { -1 } else { 1 };
    let (mut res, mut ue) = (vec![1u8], e as u64);
    while ue > 0 {
        if ue & 1 != 0 {
            res = l1_mag_mul(&res, &cur);
        }
        ue >>= 1;
        if ue > 0 {
            cur = l1_mag_mul(&cur, &cur);
        }
    }
    l1_big_fmt(rsign, &res)
}
fn l1_big_cmp(a: &str, b: &str) -> i64 {
    let (sa, da) = l1_big_parse(a);
    let (sb, db) = l1_big_parse(b);
    if da == [0] && db == [0] {
        return 0;
    }
    if sa != sb {
        return if sa < sb { -1 } else { 1 };
    }
    match l1_mag_cmp(&da, &db) {
        std::cmp::Ordering::Less => -sa as i64,
        std::cmp::Ordering::Greater => sa as i64,
        std::cmp::Ordering::Equal => 0,
    }
}
fn l1_big_abs(a: &str) -> String {
    let (_, da) = l1_big_parse(a);
    l1_big_fmt(1, &da)
}
fn l1_big_neg(a: &str) -> String {
    let (sa, da) = l1_big_parse(a);
    l1_big_fmt(-sa, &da)
}
fn l1_big_from_hex(s: &str) -> String {
    let t = s.trim();
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1, r)
    } else {
        (1, t)
    };
    let hex = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))
        .unwrap_or(rest);
    let mut acc = vec![0u8];
    for c in hex.bytes() {
        let Some(d) = (c as char).to_digit(16) else {
            continue;
        };
        acc = l1_mag_mul(&acc, &[1, 6]);
        let dd = if d >= 10 {
            vec![1, (d - 10) as u8]
        } else {
            vec![d as u8]
        };
        acc = l1_mag_add(&acc, &dd);
    }
    l1_big_fmt(sign, &acc)
}
fn l1_big_to_hex(a: &str) -> String {
    let (sa, mut cur) = l1_big_parse(a);
    if cur == [0] {
        return "0".into();
    }
    let mut hx = Vec::new();
    while cur != [0] {
        let (q, r) = l1_mag_divmod(&cur, &[1, 6]).unwrap();
        let rv = r.iter().fold(0usize, |acc, &d| acc * 10 + d as usize);
        hx.push(b"0123456789abcdef"[rv & 15] as char);
        cur = q;
    }
    hx.reverse();
    let mut out = if sa < 0 {
        "-".to_string()
    } else {
        String::new()
    };
    out.extend(hx);
    out
}

fn l1_dec_parse(s: &str) -> (i32, Vec<u8>, usize) {
    let t = s.trim();
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (1, r)
    } else {
        (1, t)
    };
    let (mut digs, mut scale, mut seen_dot) = (Vec::new(), 0usize, false);
    for b in rest.bytes() {
        if b == b'.' && !seen_dot {
            seen_dot = true;
        } else if b.is_ascii_digit() {
            digs.push(b - b'0');
            if seen_dot {
                scale += 1;
            }
        }
    }
    let z = digs.iter().position(|&d| d != 0).unwrap_or(digs.len());
    if z >= digs.len() {
        return (1, vec![0], 0);
    }
    digs.drain(..z);
    (sign, digs, scale)
}
fn l1_scale_up(mut d: Vec<u8>, k: usize) -> Vec<u8> {
    if d != [0] {
        d.resize(d.len() + k, 0);
    }
    d
}
fn l1_dec_fmt(sign: i32, mut d: Vec<u8>, mut sc: usize) -> String {
    if d == [0] {
        return "0".into();
    }
    while sc > 0 && d.last() == Some(&0) {
        d.pop();
        sc -= 1;
    }
    if d.is_empty() || d == [0] {
        return "0".into();
    }
    let mut out = if sign < 0 {
        "-".to_string()
    } else {
        String::new()
    };
    if sc == 0 {
        for x in d {
            out.push((b'0' + x) as char);
        }
    } else if d.len() <= sc {
        out.push_str("0.");
        for _ in 0..(sc - d.len()) {
            out.push('0');
        }
        for x in d {
            out.push((b'0' + x) as char);
        }
    } else {
        let intp = d.len() - sc;
        for &x in &d[..intp] {
            out.push((b'0' + x) as char);
        }
        out.push('.');
        for &x in &d[intp..] {
            out.push((b'0' + x) as char);
        }
    }
    out
}
fn l1_dec_add_s(
    (sa, da, sca): (i32, Vec<u8>, usize),
    (sb, db, scb): (i32, Vec<u8>, usize),
) -> String {
    let sc = sca.max(scb);
    let ad = l1_scale_up(da, sc - sca);
    let bd = l1_scale_up(db, sc - scb);
    if sa == sb {
        l1_dec_fmt(sa, l1_mag_add(&ad, &bd), sc)
    } else {
        match l1_mag_cmp(&ad, &bd) {
            std::cmp::Ordering::Equal => "0".into(),
            std::cmp::Ordering::Greater => l1_dec_fmt(sa, l1_mag_sub(&ad, &bd), sc),
            std::cmp::Ordering::Less => l1_dec_fmt(sb, l1_mag_sub(&bd, &ad), sc),
        }
    }
}
fn l1_dec_add(a: &str, b: &str) -> String {
    l1_dec_add_s(l1_dec_parse(a), l1_dec_parse(b))
}
fn l1_dec_sub(a: &str, b: &str) -> String {
    let (sb, db, scb) = l1_dec_parse(b);
    l1_dec_add_s(l1_dec_parse(a), (-sb, db, scb))
}
fn l1_dec_mul(a: &str, b: &str) -> String {
    let (sa, da, sca) = l1_dec_parse(a);
    let (sb, db, scb) = l1_dec_parse(b);
    l1_dec_fmt(sa * sb, l1_mag_mul(&da, &db), sca + scb)
}
fn l1_dec_div(a: &str, b: &str, sc: usize) -> Result<String, String> {
    let (sa, da, sca) = l1_dec_parse(a);
    let (sb, db, scb) = l1_dec_parse(b);
    let ad = l1_scale_up(da, scb + sc);
    let bd = l1_scale_up(db, sca);
    Ok(l1_dec_fmt(sa * sb, l1_mag_divmod(&ad, &bd)?.0, sc))
}
fn l1_dec_round(a: &str, sc: usize) -> String {
    let (sa, da, sca) = l1_dec_parse(a);
    if sca <= sc {
        return l1_dec_fmt(sa, da, sca);
    }
    let drop = sca - sc;
    let ql = da.len().saturating_sub(drop);
    let up = da.len() >= drop && da[da.len() - drop] >= 5;
    let mut q = if ql == 0 { vec![0] } else { da[..ql].to_vec() };
    if up {
        q = l1_mag_add(&q, &[1]);
    }
    l1_dec_fmt(sa, q, sc)
}
fn l1_dec_cmp(a: &str, b: &str) -> i64 {
    let (sa, da, sca) = l1_dec_parse(a);
    let (sb, db, scb) = l1_dec_parse(b);
    let sc = sca.max(scb);
    let ad = l1_scale_up(da, sc - sca);
    let bd = l1_scale_up(db, sc - scb);
    if ad == [0] && bd == [0] {
        return 0;
    }
    if sa != sb {
        return if sa < sb { -1 } else { 1 };
    }
    match l1_mag_cmp(&ad, &bd) {
        std::cmp::Ordering::Less => -sa as i64,
        std::cmp::Ordering::Greater => sa as i64,
        std::cmp::Ordering::Equal => 0,
    }
}
fn l1_dec_abs(a: &str) -> String {
    let (_, da, sca) = l1_dec_parse(a);
    l1_dec_fmt(1, da, sca)
}
fn l1_dec_neg(a: &str) -> String {
    let (sa, da, sca) = l1_dec_parse(a);
    l1_dec_fmt(-sa, da, sca)
}

fn l1_io_table() -> &'static std::sync::Mutex<Vec<Option<std::fs::File>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<std::fs::File>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
fn l1_io_open(path: &str, mode: &str) -> i64 {
    let mut oo = std::fs::OpenOptions::new();
    let m = mode.replace('b', "");
    match m.as_str() {
        "r" => {
            oo.read(true);
        }
        "r+" => {
            oo.read(true).write(true);
        }
        "w" => {
            oo.write(true).create(true).truncate(true);
        }
        "w+" => {
            oo.read(true).write(true).create(true).truncate(true);
        }
        "a" => {
            oo.append(true).create(true);
        }
        "a+" => {
            oo.read(true).append(true).create(true);
        }
        _ => {
            oo.read(true);
        }
    }
    let Ok(f) = oo.open(path) else {
        return 0;
    };
    let mut t = l1_io_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(f);
            return i as i64;
        }
    }
    t.push(Some(f));
    (t.len() - 1) as i64
}
fn l1_io_op<R>(id: i64, f: impl FnOnce(&mut std::fs::File) -> R) -> Result<R, String> {
    let mut t = l1_io_table().lock().unwrap();
    let fp = t
        .get_mut(id.max(0) as usize)
        .and_then(|s| s.as_mut())
        .ok_or("io: invalid handle")?;
    Ok(f(fp))
}
fn l1_io_read(id: i64, n: i64) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(str_val(String::new()));
    }
    l1_io_op(id, |fp| {
        let mut buf = vec![0u8; n as usize];
        let got = fp.read(&mut buf).unwrap_or(0);
        str_val(String::from_utf8_lossy(&buf[..got]).into_owned())
    })
}
fn l1_io_read_bytes(id: i64, n: i64) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(list_val(Vec::new()));
    }
    l1_io_op(id, |fp| {
        let mut buf = vec![0u8; n as usize];
        let got = fp.read(&mut buf).unwrap_or(0);
        list_val(buf[..got].iter().map(|&b| Value::Int(b as i64)).collect())
    })
}
fn l1_io_read_line(id: i64) -> Result<Value, String> {
    use std::io::Read;
    l1_io_op(id, |fp| {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while fp.read(&mut byte).unwrap_or(0) == 1 {
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        if buf.is_empty() {
            Value::Nil
        } else {
            str_val(String::from_utf8_lossy(&buf).into_owned())
        }
    })
}
fn l1_io_read_all(id: i64) -> Result<Value, String> {
    use std::io::Read;
    l1_io_op(id, |fp| {
        let mut buf = Vec::new();
        let _ = fp.read_to_end(&mut buf);
        str_val(String::from_utf8_lossy(&buf).into_owned())
    })
}
fn l1_io_write(id: i64, b: &[u8]) -> Result<Value, String> {
    use std::io::Write;
    l1_io_op(id, |fp| Value::Int(fp.write(b).unwrap_or(0) as i64))
}
fn l1_io_seek(id: i64, off: i64, whence: i64) -> Result<Value, String> {
    use std::io::{Seek, SeekFrom};
    let pos = match whence {
        1 => SeekFrom::Current(off),
        2 => SeekFrom::End(off),
        _ => SeekFrom::Start(off.max(0) as u64),
    };
    l1_io_op(id, |fp| Value::Bool(fp.seek(pos).is_ok()))
}
fn l1_io_tell(id: i64) -> Result<Value, String> {
    use std::io::Seek;
    l1_io_op(
        id,
        |fp| Value::Int(fp.stream_position().unwrap_or(0) as i64),
    )
}
fn l1_io_flush(id: i64) -> Result<Value, String> {
    use std::io::Write;
    l1_io_op(id, |fp| Value::Bool(fp.flush().is_ok()))
}
fn l1_io_close(id: i64) {
    let mut t = l1_io_table().lock().unwrap();
    if let Some(s) = t.get_mut(id.max(0) as usize) {
        *s = None;
    }
}
fn l1_io_flock(id: i64, lock: bool) -> bool {
    let t = l1_io_table().lock().unwrap();
    let Some(Some(fp)) = t.get(id.max(0) as usize) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: std::ffi::c_int, op: std::ffi::c_int) -> std::ffi::c_int;
        }
        let op = if lock {
            2 /* LOCK_EX */
        } else {
            8 /* LOCK_UN */
        };
        unsafe { flock(fp.as_raw_fd(), op) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (fp, lock);
        true
    }
}

fn l1_sig_flags() -> &'static [std::sync::atomic::AtomicBool; 64] {
    static FLAGS: [std::sync::atomic::AtomicBool; 64] =
        [const { std::sync::atomic::AtomicBool::new(false) }; 64];
    &FLAGS
}
extern "C" fn l1_c_sig_handler(sig: std::ffi::c_int) {
    if (0..64).contains(&sig) {
        l1_sig_flags()[sig as usize].store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
extern "C" {
    fn signal(sig: std::ffi::c_int, handler: usize) -> usize;
}
fn l1_sig_trap(sig: i64) -> bool {
    if !(1..64).contains(&sig) {
        return false;
    }
    l1_sig_flags()[sig as usize].store(false, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        signal(
            sig as std::ffi::c_int,
            l1_c_sig_handler as *const () as usize,
        ) != usize::MAX
    }
}
fn l1_sig_poll(sig: i64) -> bool {
    if !(1..64).contains(&sig) {
        return false;
    }
    l1_sig_flags()[sig as usize].swap(false, std::sync::atomic::Ordering::SeqCst)
}

fn l1_glob_match(p: &[u8], t: &[u8]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p[0] == b'*' {
        let mut i = 0;
        while i < p.len() && p[i] == b'*' {
            i += 1;
        }
        let rest = &p[i..];
        if rest.is_empty() {
            return true;
        }
        for j in 0..=t.len() {
            if l1_glob_match(rest, &t[j..]) {
                return true;
            }
        }
        return false;
    }
    if p[0] == b'?' && !t.is_empty() {
        return l1_glob_match(&p[1..], &t[1..]);
    }
    !t.is_empty() && p[0] == t[0] && l1_glob_match(&p[1..], &t[1..])
}
fn l1_fs_glob(pat: &str) -> Value {
    let p = std::path::Path::new(pat);
    let dir = p
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let fpat = p.file_name().and_then(|s| s.to_str()).unwrap_or(pat);
    let has_dir = p.parent().is_some_and(|d| !d.as_os_str().is_empty());
    let mut res = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if l1_glob_match(fpat.as_bytes(), name.as_bytes()) {
                let s = if has_dir {
                    format!("{}/{}", dir.to_string_lossy(), name)
                } else {
                    name
                };
                res.push(s);
            }
        }
    }
    res.sort();
    list_val(res.into_iter().map(str_val).collect())
}
fn l1_fs_symlink(target: &str, link: &str) -> bool {
    #[cfg(windows)]
    {
        if std::path::Path::new(target).is_dir() {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        } else {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}
fn l1_fs_stat(path: &str) -> Value {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return Value::Nil;
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        (md.permissions().mode() & 0o7777) as i64
    };
    #[cfg(not(unix))]
    let mode = if md.permissions().readonly() {
        0o444
    } else {
        0o644
    };
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("size".into()), Value::Int(md.len() as i64)),
        (str_val("is_file".into()), Value::Bool(md.is_file())),
        (str_val("is_dir".into()), Value::Bool(md.is_dir())),
        (
            str_val("is_symlink".into()),
            Value::Bool(md.file_type().is_symlink()),
        ),
        (str_val("mtime".into()), Value::Int(mtime)),
        (str_val("mode".into()), Value::Int(mode)),
    ]))
}
fn l1_fs_chmod(path: &str, mode: i64) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode as u32)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let Ok(md) = std::fs::metadata(path) else {
            return false;
        };
        let mut p = md.permissions();
        p.set_readonly((mode & 0o200) == 0);
        std::fs::set_permissions(path, p).is_ok()
    }
}
fn l1_fs_mkstemp(prefix: &str) -> Value {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let td = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..64 {
        let s = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = td.join(format!("{prefix}{s}_{pid}.tmp"));
        if std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&p)
            .is_ok()
        {
            return str_val(p.to_string_lossy().into_owned());
        }
    }
    Value::Nil
}

struct L1Spawn {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
}
fn l1_proc_table() -> &'static std::sync::Mutex<Vec<Option<L1Spawn>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<L1Spawn>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
fn l1_proc_spawn(cmd: &str, args_v: &Value) -> Result<Value, String> {
    let Value::List(al) = args_v else {
        return Err("proc.spawn: args must be list".into());
    };
    let args: Vec<String> = al.borrow().iter().map(as_str).collect();
    let mut c = match std::process::Command::new(cmd)
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Ok(Value::Int(0)),
    };
    let entry = L1Spawn {
        stdin: c.stdin.take(),
        stdout: c.stdout.take(),
        stderr: c.stderr.take(),
        child: c,
    };
    let mut t = l1_proc_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(entry);
            return Ok(Value::Int(i as i64));
        }
    }
    t.push(Some(entry));
    Ok(Value::Int((t.len() - 1) as i64))
}
fn l1_proc_write_stdin(id: i64, b: &[u8]) -> Result<Value, String> {
    use std::io::Write;
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    let n = s
        .stdin
        .as_mut()
        .and_then(|st| st.write(b).ok())
        .unwrap_or(0);
    Ok(Value::Int(n as i64))
}
fn l1_proc_close_stdin(id: i64) -> Result<(), String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    s.stdin = None;
    Ok(())
}
fn l1_proc_read(id: i64, n: i64, is_err: bool) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(str_val(String::new()));
    }
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    let mut buf = vec![0u8; n as usize];
    let got = if is_err {
        s.stderr
            .as_mut()
            .and_then(|p| p.read(&mut buf).ok())
            .unwrap_or(0)
    } else {
        s.stdout
            .as_mut()
            .and_then(|p| p.read(&mut buf).ok())
            .unwrap_or(0)
    };
    Ok(str_val(String::from_utf8_lossy(&buf[..got]).into_owned()))
}
fn l1_proc_try_wait(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    match s.child.try_wait() {
        Ok(Some(st)) => Ok(Value::Int(st.code().unwrap_or(-1) as i64)),
        _ => Ok(Value::Int(-1)),
    }
}
fn l1_proc_wait(id: i64) -> Result<Value, String> {
    let mut s = {
        let mut t = l1_proc_table().lock().unwrap();
        t.get_mut(id.max(0) as usize)
            .and_then(|x| x.take())
            .ok_or("proc: invalid handle")?
    };
    let code = s.child.wait().ok().and_then(|st| st.code()).unwrap_or(-1) as i64;
    Ok(Value::Int(code))
}
fn l1_proc_kill(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    Ok(Value::Bool(s.child.kill().is_ok()))
}

/// Error for a call to a function the module does not have, with the closest
/// existing name when one is near.
pub fn unknown_module_fn(module: &str, name: &str) -> String {
    let hint = module_index()
        .get(module)
        .and_then(|fns| crate::interp::closest_name(name, fns.keys().copied()));
    match hint {
        Some(h) => format!("{module}: no function '{name}'; did you mean '{h}'?"),
        None => format!("{module}: no function '{name}'"),
    }
}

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

pub fn accepts_arity(module: &str, name: &str, declared: u8, actual: usize) -> bool {
    if module == "cffi" && name == "callback" {
        matches!(actual, 1 | 2)
    } else {
        declared as usize == actual
    }
}

#[cfg(test)]
mod tests {
    use super::{cbuf_bounds, lookup, Value};
    use std::cell::RefCell;
    use std::rc::Rc;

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
    fn cffi_utf16_roundtrips_supplementary_unicode() {
        let source = Value::Str(Rc::new("A💡Z".to_string()));
        let encoded = super::cffi_utf16_buf(&[source]).unwrap();
        let Value::CBuf(bytes) = &encoded else {
            panic!("utf16_buf must return a cbuf")
        };
        assert_eq!(
            *bytes.borrow(),
            [0x41, 0, 0x3d, 0xd8, 0xa1, 0xdc, 0x5a, 0, 0, 0]
        );
        assert!(matches!(
            super::cffi_utf16_read(&[encoded]).unwrap(),
            Value::Str(text) if text.as_str() == "A💡Z"
        ));
    }

    #[test]
    fn cffi_utf16_rejects_invalid_or_unterminated_buffers() {
        let odd = Value::CBuf(Rc::new(RefCell::new(vec![0])));
        assert!(error_of(super::cffi_utf16_read(&[odd])).contains("size must be even"));

        let unterminated = Value::CBuf(Rc::new(RefCell::new(vec![0x41, 0])));
        assert!(
            error_of(super::cffi_utf16_read(&[unterminated])).contains("missing NUL terminator")
        );

        let unpaired = Value::CBuf(Rc::new(RefCell::new(vec![0x00, 0xd8, 0, 0])));
        assert!(error_of(super::cffi_utf16_read(&[unpaired])).contains("surrogate sequence"));

        let embedded_nul = Value::Str(Rc::new("before\0after".into()));
        assert!(error_of(super::cffi_utf16_buf(&[embedded_nul])).contains("interior NUL"));
    }

    #[test]
    fn cbuf_helpers_report_active_mutable_pins_and_checked_offsets() {
        let value = Value::CBuf(Rc::new(RefCell::new(vec![0; 8])));
        let guard = if let Value::CBuf(buffer) = &value {
            buffer.borrow_mut()
        } else {
            unreachable!()
        };
        let get = lookup("cffi", "get_i64").unwrap();
        assert!(error_of((get.eval)(&[value.clone(), Value::Int(0)]))
            .contains("pinned by an active native call"));
        drop(guard);
        assert!(cbuf_bounds(8, i64::MAX, 8, "test").is_err());
        assert!(cbuf_bounds(8, -1, 1, "test").is_err());
    }

    fn error_of<T>(result: Result<T, String>) -> String {
        match result {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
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
        use std::rc::Rc;
        let strn = lookup("json", "stringify").expect("json.stringify missing");
        let parse = lookup("json", "parse").expect("json.parse missing");

        let list = Value::new_list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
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
        assert!(matches!(
            (ri32.eval)(std::slice::from_ref(&p)).unwrap(),
            Value::Int(-42)
        ));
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
