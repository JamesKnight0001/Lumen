//! Wave L.2a pure-Rust stdlib runtime evaluators (zero external Cargo crates).
//! Covers json extras, regex compiled handles, encoding, compress, crypto,
//! datetime, math extras, log, cli, and uuid. Matches `lumen_rt.c`.

use crate::builtins::{
    arg, as_f, text_of, b64_decode_vec, b64_encode_bytes, bytes_to_hex_str, crc32_bytes,
    fill_csprng, hmac_sha256_bytes, int_of, json_escape, json_key, json_num, json_val, json_ws,
    data_arg, list_val, str_val, val_bytes,
};
use crate::interp::{LumenMap, Value};
use crate::regex_engine::Regex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

mod formats;
mod archives;
mod tar_zip;
mod ciphers;
pub(crate) use formats::*;
pub(crate) use archives::*;
pub(crate) use tar_zip::*;
pub(crate) use ciphers::*;

mod curve25519;
mod datetime;
mod password;
pub(crate) use curve25519::*;
pub(crate) use datetime::*;
pub(crate) use password::*;

fn bytes_to_list(b: &[u8]) -> Value {
    list_val(b.iter().map(|&x| Value::Int(x as i64)).collect())
}

fn map_val(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = LumenMap::default();
    for (k, v) in pairs {
        m.set(str_val(k.to_string()), v);
    }
    Value::new_map(m)
}

// ============================================================================
// json.pretty & json.parse_result
// ============================================================================

fn json_write_pretty(v: &Value, indent: usize, depth: usize, out: &mut Vec<u8>) -> Result<(), String> {
    if matches!(v, Value::List(_) | Value::Map(_)) {
        crate::builtins::json_check_depth(depth)?;
    }
    let pad = |d: usize, o: &mut Vec<u8>| {
        for _ in 0..(d * indent) {
            o.push(b' ');
        }
    };
    match v {
        // JSON has no infinity and no NaN.
        Value::Float(x) if !x.is_finite() => out.extend_from_slice(b"null"),
        Value::Int(_) | Value::Float(_) => out.extend_from_slice(json_num(v).as_bytes()),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Nil => out.extend_from_slice(b"null"),
        Value::Str(s) => json_escape(s.as_bytes(), out),
        Value::List(items) => {
            let b = items.borrow();
            if b.is_empty() {
                out.extend_from_slice(b"[]");
                return Ok(());
            }
            out.push(b'[');
            for (i, el) in b.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                if indent > 0 {
                    out.push(b'\n');
                    pad(depth + 1, out);
                }
                json_write_pretty(el, indent, depth + 1, out)?;
            }
            if indent > 0 {
                out.push(b'\n');
                pad(depth, out);
            }
            out.push(b']');
        }
        Value::Map(entries) => {
            let b = entries.borrow();
            if b.len() == 0 {
                out.extend_from_slice(b"{}");
                return Ok(());
            }
            out.push(b'{');
            for (i, (k, val)) in b.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                if indent > 0 {
                    out.push(b'\n');
                    pad(depth + 1, out);
                }
                json_escape(json_key(k).as_bytes(), out);
                if indent > 0 {
                    out.extend_from_slice(b": ");
                } else {
                    out.push(b':');
                }
                json_write_pretty(val, indent, depth + 1, out)?;
            }
            if indent > 0 {
                out.push(b'\n');
                pad(depth, out);
            }
            out.push(b'}');
        }
        _ => out.extend_from_slice(b"null"),
    }
    Ok(())
}

pub(crate) fn json_pretty(a: &[Value]) -> Result<Value, String> {
    let v = arg(a, 0)?;
    let indent = int_of(arg(a, 1)?).clamp(0, 16) as usize;
    let mut out = Vec::new();
    json_write_pretty(v, indent, 0, &mut out)?;
    Ok(str_val(out))
}

pub(crate) fn json_parse_result(a: &[Value]) -> Result<Value, String> {
    let s = data_arg(a, 0)?;
    let bytes = s.as_slice();
    let (mut pos, mut deep) = (0usize, false);
    if let Some(v) = json_val(bytes, &mut pos, 0, &mut deep) {
        json_ws(bytes, &mut pos);
        if pos == bytes.len() {
            return Ok(map_val(vec![("ok", Value::Bool(true)), ("value", v)]));
        }
    }
    let prefix = &bytes[..pos.min(bytes.len())];
    let line = prefix.iter().filter(|&&b| b == b'\n').count() + 1;
    let col = prefix
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|p| prefix.len() - p)
        .unwrap_or(prefix.len() + 1);
    let err = if deep {
        format!("line {line}, col {col}: nested more than {} deep", crate::builtins::JSON_MAX_DEPTH)
    } else if pos >= bytes.len() {
        format!("line {line}, col {col}: unexpected end of JSON")
    } else if matches!(bytes[pos], b' '..=b'~') {
        format!("line {line}, col {col}: unexpected byte '{}'", bytes[pos] as char)
    } else {
        format!("line {line}, col {col}: unexpected byte 0x{:02x}", bytes[pos])
    };
    Ok(map_val(vec![
        ("ok", Value::Bool(false)),
        ("error", str_val(err)),
    ]))
}

// ============================================================================
// regex compiled handles + captures
// ============================================================================

fn rx_table() -> &'static Mutex<Vec<Option<Regex>>> {
    static T: OnceLock<Mutex<Vec<Option<Regex>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

/// The compiled pattern, or the error that names what is wrong with it.
pub(crate) fn regex(pat: impl AsRef<[u8]>, flags: &str) -> Result<Regex, String> {
    let pat = pat.as_ref();
    Regex::compile_with_flags(pat, flags).map_err(|why| crate::wrong_text::pattern(pat, &why))
}

pub(crate) fn regex_compile_h(pat: &[u8], flags: &str) -> Result<i64, String> {
    let rx = regex(pat, flags)?;
    let mut t = rx_table().lock().unwrap();
    for (i, slot) in t.iter_mut().enumerate().skip(1) {
        if slot.is_none() {
            *slot = Some(rx);
            return Ok(i as i64);
        }
    }
    t.push(Some(rx));
    Ok((t.len() - 1) as i64)
}

pub(crate) fn regex_free_h(h: i64) {
    if h > 0 {
        let mut t = rx_table().lock().unwrap();
        if let Some(slot) = t.get_mut(h as usize) {
            *slot = None;
        }
    }
}

fn caps_to_val(rx: &Regex, txt: &[u8]) -> Value {
    let caps = rx.captures(txt);
    let items: Vec<Value> = caps
        .into_iter()
        .map(|c| match c {
            Some(s) => str_val(s),
            None => Value::Nil,
        })
        .collect();
    list_val(items)
}

pub(crate) fn regex_captures(pat: &[u8], txt: &[u8]) -> Result<Value, String> {
    Ok(caps_to_val(&regex(pat, "")?, txt))
}

pub(crate) fn regex_with_h<R>(h: i64, f: impl FnOnce(&Regex) -> R) -> Result<R, String> {
    let t = rx_table().lock().unwrap();
    let rx = t
        .get(h.max(0) as usize)
        .and_then(|s| s.as_ref())
        .ok_or("regex: invalid handle")?;
    Ok(f(rx))
}

pub(crate) fn regex_captures_h(h: i64, txt: &[u8]) -> Result<Value, String> {
    regex_with_h(h, |rx| caps_to_val(rx, txt))
}

// ============================================================================
// encoding.* (csv, base64url, toml, yaml, xml, msgpack)
// ============================================================================

pub(crate) fn b64url_encode(data: &[u8]) -> String {
    b64_encode_bytes(data)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

pub(crate) fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut std_s = s.replace('-', "+").replace('_', "/");
    while std_s.len() % 4 != 0 {
        std_s.push('=');
    }
    b64_decode_vec(&std_s).ok_or_else(|| "encoding.b64url_decode: invalid base64url".into())
}

// ============================================================================
// math.* extras (erf, erfc, tgamma, lgamma, complex, stats)
// ============================================================================

// The functions of the C library, which native programs call too.
mod libm {
    extern "C" {
        pub(super) fn erf(x: f64) -> f64;
        pub(super) fn erfc(x: f64) -> f64;
        pub(super) fn lgamma(x: f64) -> f64;
        pub(super) fn tgamma(x: f64) -> f64;
    }
}

pub(crate) fn math_erf(x: f64) -> f64 {
    // SAFETY: a function of one float without side effects on memory.
    unsafe { libm::erf(x) }
}

pub(crate) fn math_erfc(x: f64) -> f64 {
    // SAFETY: a function of one float without side effects on memory.
    unsafe { libm::erfc(x) }
}

pub(crate) fn math_lgamma(x: f64) -> f64 {
    // SAFETY: a function of one float without side effects on memory.
    unsafe { libm::lgamma(x) }
}

pub(crate) fn math_tgamma(x: f64) -> f64 {
    // Too large for a float from here on. MinGW answers NaN far beyond it.
    // `datetime.c` has the same rule.
    if x > 171.7 {
        return f64::INFINITY;
    }
    // SAFETY: a function of one float without side effects on memory.
    unsafe { libm::tgamma(x) }
}

fn c_pair(v: &Value) -> Result<(f64, f64), String> {
    let Value::List(xs) = v else { return Err("math.complex: expected [re, im]".into()); };
    let b = xs.borrow();
    if b.len() < 2 { return Err("math.complex: expected [re, im]".into()); }
    Ok((as_f(&b[0])?, as_f(&b[1])?))
}

fn num_list(v: &Value) -> Result<Vec<f64>, String> {
    let Value::List(xs) = v else { return Err("math: expected list of numbers".into()); };
    xs.borrow().iter().map(as_f).collect()
}

pub(crate) fn math_complex_op(op: u8, a: &[Value]) -> Result<Value, String> {
    let (ar, ai) = c_pair(arg(a, 0)?)?;
    if op == 4 {
        return Ok(Value::Float(ar.hypot(ai)));
    }
    let (br, bi) = c_pair(arg(a, 1)?)?;
    let (rr, ri) = match op {
        0 => (ar + br, ai + bi),
        1 => (ar - br, ai - bi),
        2 => (ar * br - ai * bi, ar * bi + ai * br),
        _ => {
            let d = br * br + bi * bi;
            ((ar * br + ai * bi) / d, (ai * br - ar * bi) / d)
        }
    };
    Ok(list_val(vec![Value::Float(rr), Value::Float(ri)]))
}

pub(crate) fn math_stats_op(op: u8, a: &[Value]) -> Result<Value, String> {
    let mut xs = num_list(arg(a, 0)?)?;
    if xs.is_empty() {
        return Ok(Value::Float(0.0));
    }
    if op == 1 {
        xs.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let m = xs.len() / 2;
        return Ok(Value::Float(if xs.len() % 2 == 1 {
            xs[m]
        } else {
            0.5 * (xs[m - 1] + xs[m])
        }));
    }
    let mean = xs.iter().sum::<f64>() / (xs.len() as f64);
    if op == 0 {
        return Ok(Value::Float(mean));
    }
    let var = xs.iter().map(|&x| (x - mean) * (x - mean)).sum::<f64>() / (xs.len() as f64);
    Ok(Value::Float(if op == 2 { var } else { var.sqrt() }))
}

// ============================================================================
// log.*, cli.*, uuid.*
// ============================================================================

static LOG_LEVEL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

pub(crate) fn log_set_level(lvl: i64) {
    LOG_LEVEL.store(lvl, std::sync::atomic::Ordering::Relaxed);
}
pub(crate) fn log_emit(lvl: i64, tag: &str, msg: &str) {
    if lvl >= LOG_LEVEL.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("[{tag}] {msg}");
    }
}

pub(crate) fn cli_parse(args_v: &Value, spec_v: &Value) -> Result<Value, String> {
    let Value::List(args_l) = args_v else { return Err("cli.parse: arg 1 must be list<str>".into()); };
    // An argument that is not a string counts as its text, as natively.
    let args: Vec<String> = args_l.borrow().iter().map(|v| v.to_string()).collect();
    let mut flag_names: Vec<String> = Vec::new();
    let mut opts = LumenMap::default();
    if let Value::Map(sm) = spec_v {
        if let Some(Value::List(fl)) = sm.borrow().get(&str_val("flags")) {
            for f in fl.borrow().iter() { flag_names.push(f.to_string()); }
        }
        if let Some(Value::Map(dm)) = sm.borrow().get(&str_val("defaults")) {
            for (k, v) in dm.borrow().iter() { opts.set(k.clone(), v.clone()); }
        }
    } else if let Value::List(fl) = spec_v {
        for f in fl.borrow().iter() { flag_names.push(f.to_string()); }
    }
    let mut flags = LumenMap::default();
    for f in &flag_names { flags.set(str_val(f.clone()), Value::Bool(false)); }
    let mut pos = Vec::new();
    let mut i = 0usize;
    let mut stop_opts = false;
    while i < args.len() {
        let cur = &args[i];
        if !stop_opts && cur == "--" {
            stop_opts = true;
            i += 1;
            continue;
        }
        if !stop_opts && cur.starts_with("--") && cur.len() > 2 {
            let body = &cur[2..];
            if let Some((k, v)) = body.split_once('=') {
                opts.set(str_val(k.to_string()), str_val(v.to_string()));
            } else if flag_names.iter().any(|f| f == body) {
                flags.set(str_val(body.to_string()), Value::Bool(true));
            } else if i + 1 < args.len() {
                opts.set(str_val(body.to_string()), str_val(args[i + 1].clone()));
                i += 1;
            } else {
                flags.set(str_val(body.to_string()), Value::Bool(true));
            }
        } else if !stop_opts && cur.starts_with('-') && cur.len() > 1 {
            let k = &cur[1..];
            if flag_names.iter().any(|f| f == k) || i + 1 >= args.len() || args[i + 1].starts_with('-') {
                flags.set(str_val(k.to_string()), Value::Bool(true));
            } else {
                opts.set(str_val(k.to_string()), str_val(args[i + 1].clone()));
                i += 1;
            }
        } else {
            pos.push(str_val(cur.clone()));
        }
        i += 1;
    }
    Ok(map_val(vec![
        ("flags", Value::new_map(flags)),
        ("options", Value::new_map(opts)),
        ("positionals", list_val(pos)),
    ]))
}

fn format_uuid(b: &[u8; 16]) -> String {
    let h = bytes_to_hex_str(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub(crate) fn uuid_v4() -> Result<String, String> {
    let mut b = [0u8; 16];
    fill_csprng(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format_uuid(&b))
}

pub(crate) fn uuid_v7() -> Result<String, String> {
    let mut b = [0u8; 16];
    fill_csprng(&mut b)?;
    let ms = dt_now_ms() as u64;
    b[0] = ((ms >> 40) & 0xff) as u8;
    b[1] = ((ms >> 32) & 0xff) as u8;
    b[2] = ((ms >> 24) & 0xff) as u8;
    b[3] = ((ms >> 16) & 0xff) as u8;
    b[4] = ((ms >> 8) & 0xff) as u8;
    b[5] = (ms & 0xff) as u8;
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format_uuid(&b))
}

pub(crate) fn uuid_is_valid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' { return false; }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub(crate) fn crypto_blake3_hex(data: &[u8]) -> String {
    bytes_to_hex_str(&blake3_digest(data))
}
pub(crate) fn crypto_sha1_hex(data: &[u8]) -> String {
    bytes_to_hex_str(&sha1_digest(data))
}

pub(crate) fn crypto_sha512_hex(data: &[u8]) -> String {
    bytes_to_hex_str(&sha512_digest(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_l2a_crypto_and_compress_vectors() {
        // FIPS 180-4 SHA-512("abc")
        assert_eq!(
            crypto_sha512_hex(b"abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        // Official BLAKE3("")
        assert_eq!(
            crypto_blake3_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        // Argon2id deterministic derivation + salt sensitivity
        let dk1 = argon2id(b"lumen-pass", b"somesalt12345678", 32, 2, 32);
        let dk2 = argon2id(b"lumen-pass", b"somesalt12345678", 32, 2, 32);
        let dk3 = argon2id(b"lumen-pass", b"othersalt2345678", 32, 2, 32);
        assert_eq!(dk1.len(), 32);
        assert_eq!(dk1, dk2);
        assert_ne!(dk1, dk3);
        // AES-128-GCM roundtrip + auth reject
        let key = [0x42u8; 16];
        let nonce = [0x01u8; 12];
        let ct = aes_gcm_encrypt(&key, &nonce, b"hello aead!", b"aad").unwrap();
        assert_eq!(aes_gcm_decrypt(&key, &nonce, &ct, b"aad").unwrap().unwrap(), b"hello aead!");
        assert!(aes_gcm_decrypt(&key, &nonce, &ct, b"wrong").unwrap().is_none());
        // ChaCha20-Poly1305 roundtrip + auth reject
        let ckey = [0x77u8; 32];
        let cct = chacha20_poly1305_encrypt(&ckey, &nonce, b"secret payload", b"hdr").unwrap();
        assert_eq!(chacha20_poly1305_decrypt(&ckey, &nonce, &cct, b"hdr").unwrap().unwrap(), b"secret payload");
        assert!(chacha20_poly1305_decrypt(&ckey, &nonce, &cct, b"tamper").unwrap().is_none());
        // X25519 RFC 7748 test vector
        let alice_sk: [u8; 32] = [0x77,0x07,0x6d,0x0a,0x73,0x18,0xa5,0x7d,0x3c,0x16,0xc1,0x72,0x51,0xb2,0x66,0x45,0xdf,0x4c,0x2f,0x87,0xeb,0xc0,0x99,0x2a,0xb1,0x77,0xfb,0xa5,0x1d,0xb9,0x2c,0x2a];
        let bob_pk: [u8; 32] = [0xde,0x9e,0xdb,0x7d,0x7b,0x7d,0xc1,0xb4,0xd3,0x5b,0x61,0xc2,0xec,0xe4,0x35,0x37,0x3f,0x83,0x43,0xc8,0x5b,0x78,0x67,0x4d,0xad,0xfc,0x7e,0x14,0x6f,0x88,0x2b,0x4f];
        let shared = x25519_scalarmult(&alice_sk, &bob_pk);
        assert_eq!(bytes_to_hex_str(&shared), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        // Ed25519 sign + verify + tamper fail
        let (epk, esk) = ed25519_keypair_from_seed(&[0x11u8; 32]);
        let sig = ed25519_sign(&esk, b"lumen").unwrap();
        assert!(ed25519_verify(&epk, b"lumen", &sig));
        assert!(!ed25519_verify(&epk, b"lumen!", &sig));
        // DEFLATE / gzip / zlib / zstd roundtrip
        let msg = b"Lumen Wave L2a repeated repeated repeated data!";
        assert_eq!(gzip_decompress(&gzip_compress(msg), usize::MAX).unwrap(), msg);
        assert_eq!(zlib_decompress(&zlib_compress(msg), usize::MAX).unwrap(), msg);
        assert_eq!(zstd_decompress(&zstd_compress(msg), usize::MAX).unwrap(), msg);
    }
}
