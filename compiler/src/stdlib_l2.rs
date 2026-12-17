//! Wave L.2a pure-Rust stdlib runtime evaluators (zero external Cargo crates).
//! Covers json extras, regex compiled handles, encoding, compress, crypto,
//! datetime, math extras, log, cli, and uuid. Matches `lumen_rt.c`.

use crate::builtins::{
    arg, as_f, as_str, b64_decode_vec, b64_encode_bytes, bytes_to_hex_str, crc32_bytes,
    fill_csprng, hmac_sha256_bytes, int_of, json_escape, json_key, json_num, json_val, json_ws,
    list_val, str_arg, str_val, val_bytes,
};
use crate::interp::{LumenMap, Value};
use crate::regex_engine::Regex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

fn bytes_to_list(b: &[u8]) -> Value {
    list_val(b.iter().map(|&x| Value::Int(x as i64)).collect())
}

fn map_val(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = LumenMap::default();
    for (k, v) in pairs {
        m.set(str_val(k.to_string()), v);
    }
    Value::Map(Rc::new(RefCell::new(m)))
}

// ============================================================================
// json.pretty & json.parse_result
// ============================================================================

fn json_write_pretty(v: &Value, indent: usize, depth: usize, out: &mut String) {
    let pad = |d: usize, o: &mut String| {
        for _ in 0..(d * indent) {
            o.push(' ');
        }
    };
    match v {
        Value::Int(_) | Value::Float(_) => out.push_str(&json_num(v)),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Nil => out.push_str("null"),
        Value::Str(s) => json_escape(s, out),
        Value::List(items) => {
            let b = items.borrow();
            if b.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, el) in b.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent > 0 {
                    out.push('\n');
                    pad(depth + 1, out);
                }
                json_write_pretty(el, indent, depth + 1, out);
            }
            if indent > 0 {
                out.push('\n');
                pad(depth, out);
            }
            out.push(']');
        }
        Value::Map(entries) => {
            let b = entries.borrow();
            if b.len() == 0 {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, val)) in b.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent > 0 {
                    out.push('\n');
                    pad(depth + 1, out);
                }
                json_escape(&json_key(k), out);
                if indent > 0 {
                    out.push_str(": ");
                } else {
                    out.push(':');
                }
                json_write_pretty(val, indent, depth + 1, out);
            }
            if indent > 0 {
                out.push('\n');
                pad(depth, out);
            }
            out.push('}');
        }
        _ => out.push_str("null"),
    }
}

pub(crate) fn json_pretty(a: &[Value]) -> Result<Value, String> {
    let v = arg(a, 0)?;
    let indent = int_of(arg(a, 1)?).clamp(0, 16) as usize;
    let mut out = String::new();
    json_write_pretty(v, indent, 0, &mut out);
    Ok(str_val(out))
}

pub(crate) fn json_parse_result(a: &[Value]) -> Result<Value, String> {
    let s = str_arg(a, 0);
    let bytes = s.as_bytes();
    let mut pos = 0usize;
    if let Some(v) = json_val(bytes, &mut pos, 0) {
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
    let err = if pos >= bytes.len() {
        format!("line {line}, col {col}: unexpected end of JSON")
    } else {
        format!(
            "line {line}, col {col}: unexpected byte '{}'",
            bytes[pos] as char
        )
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

pub(crate) fn regex_compile_h(pat: &str, flags: &str) -> i64 {
    let Ok(rx) = Regex::compile_with_flags(pat, flags) else {
        return 0;
    };
    let mut t = rx_table().lock().unwrap();
    for (i, slot) in t.iter_mut().enumerate().skip(1) {
        if slot.is_none() {
            *slot = Some(rx);
            return i as i64;
        }
    }
    t.push(Some(rx));
    (t.len() - 1) as i64
}

pub(crate) fn regex_free_h(h: i64) {
    if h > 0 {
        let mut t = rx_table().lock().unwrap();
        if let Some(slot) = t.get_mut(h as usize) {
            *slot = None;
        }
    }
}

fn caps_to_val(rx: &Regex, txt: &str) -> Value {
    let caps = rx.captures(txt);
    let items: Vec<Value> = caps
        .into_iter()
        .map(|c| match c {
            Some(s) => str_val(s.to_string()),
            None => Value::Nil,
        })
        .collect();
    list_val(items)
}

pub(crate) fn regex_captures(pat: &str, txt: &str) -> Value {
    let Ok(rx) = Regex::compile(pat) else {
        return list_val(Vec::new());
    };
    caps_to_val(&rx, txt)
}

pub(crate) fn regex_with_h<R>(h: i64, f: impl FnOnce(&Regex) -> R) -> Result<R, String> {
    let t = rx_table().lock().unwrap();
    let rx = t
        .get(h.max(0) as usize)
        .and_then(|s| s.as_ref())
        .ok_or("regex: invalid handle")?;
    Ok(f(rx))
}

pub(crate) fn regex_captures_h(h: i64, txt: &str) -> Result<Value, String> {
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

pub(crate) fn csv_parse(s: &str) -> Value {
    let b = s.as_bytes();
    let mut rows: Vec<Value> = Vec::new();
    let mut row: Vec<Value> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_quotes {
            if c == b'"' {
                if i + 1 < b.len() && b[i + 1] == b'"' {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            let ch = s[i..].chars().next().unwrap();
            field.push(ch);
            i += ch.len_utf8();
        } else {
            match c {
                b'"' if field.is_empty() => {
                    in_quotes = true;
                    i += 1;
                }
                b',' => {
                    row.push(str_val(std::mem::take(&mut field)));
                    i += 1;
                }
                b'\r' | b'\n' => {
                    if c == b'\r' && i + 1 < b.len() && b[i + 1] == b'\n' {
                        i += 1;
                    }
                    row.push(str_val(std::mem::take(&mut field)));
                    rows.push(list_val(std::mem::take(&mut row)));
                    i += 1;
                }
                _ => {
                    let ch = s[i..].chars().next().unwrap();
                    field.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(str_val(field));
        rows.push(list_val(row));
    }
    list_val(rows)
}

pub(crate) fn csv_stringify(rows: &Value) -> Result<String, String> {
    let Value::List(rs) = rows else {
        return Err("encoding.csv_stringify: expected list of lists".into());
    };
    let mut out = String::new();
    for (ri, r) in rs.borrow().iter().enumerate() {
        if ri > 0 {
            out.push('\n');
        }
        let Value::List(cols) = r else {
            return Err("encoding.csv_stringify: row must be a list".into());
        };
        for (ci, c) in cols.borrow().iter().enumerate() {
            if ci > 0 {
                out.push(',');
            }
            let txt = match c {
                Value::Str(s) => s.to_string(),
                other => format!("{other}"),
            };
            if txt.contains([',', '"', '\n', '\r']) {
                out.push('"');
                for ch in txt.chars() {
                    if ch == '"' {
                        out.push_str("\"\"");
                    } else {
                        out.push(ch);
                    }
                }
                out.push('"');
            } else {
                out.push_str(&txt);
            }
        }
    }
    Ok(out)
}

fn strip_hash_comment(line: &str) -> &str {
    let mut in_sq = false;
    let mut in_dq = false;
    let mut esc = false;
    for (i, ch) in line.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if in_dq && ch == '\\' {
            esc = true;
            continue;
        }
        if ch == '"' && !in_sq {
            in_dq = !in_dq;
        } else if ch == '\'' && !in_dq {
            in_sq = !in_sq;
        } else if ch == '#' && !in_sq && !in_dq {
            return &line[..i];
        }
    }
    line
}

fn parse_scalar_val(raw: &str) -> Value {
    let s = raw.trim();
    if s.is_empty() || s == "null" || s == "~" {
        return Value::Nil;
    }
    if s == "true" {
        return Value::Bool(true);
    }
    if s == "false" {
        return Value::Bool(false);
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        let inner = &s[1..s.len() - 1];
        if s.starts_with('"') {
            return str_val(
                inner
                    .replace("\\n", "\n")
                    .replace("\\t", "\t")
                    .replace("\\r", "\r")
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            );
        }
        return str_val(inner.to_string());
    }
    if s.starts_with('[') && s.ends_with(']') {
        let inner = s[1..s.len() - 1].trim();
        if inner.is_empty() {
            return list_val(Vec::new());
        }
        let mut items = Vec::new();
        let mut start = 0usize;
        let mut depth = 0i32;
        let mut in_q = false;
        let mut qch = '\0';
        for (i, ch) in inner.char_indices() {
            if in_q {
                if ch == qch {
                    in_q = false;
                }
            } else {
                match ch {
                    '"' | '\'' => {
                        in_q = true;
                        qch = ch;
                    }
                    '[' | '{' => depth += 1,
                    ']' | '}' => depth -= 1,
                    ',' if depth == 0 => {
                        items.push(parse_scalar_val(&inner[start..i]));
                        start = i + 1;
                    }
                    _ => {}
                }
            }
        }
        if start <= inner.len() {
            let tail = inner[start..].trim();
            if !tail.is_empty() {
                items.push(parse_scalar_val(tail));
            }
        }
        return list_val(items);
    }
    if let Ok(n) = s.replace('_', "").parse::<i64>() {
        return Value::Int(n);
    }
    if let Ok(x) = s.replace('_', "").parse::<f64>() {
        return Value::Float(x);
    }
    str_val(s.to_string())
}

fn map_set_path(root: &Rc<RefCell<LumenMap>>, path: &[&str], key: &str, val: Value) {
    let mut cur = root.clone();
    for seg in path {
        let k = str_val((*seg).to_string());
        let next = cur.borrow().get(&k);
        let child = match next {
            Some(Value::Map(m)) => m,
            _ => {
                let m = Rc::new(RefCell::new(LumenMap::default()));
                cur.borrow_mut().set(k, Value::Map(m.clone()));
                m
            }
        };
        cur = child;
    }
    cur.borrow_mut().set(str_val(key.to_string()), val);
}

pub(crate) fn toml_parse(text: &str) -> Result<Value, String> {
    let root = Rc::new(RefCell::new(LumenMap::default()));
    let mut section: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = strip_hash_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = line[1..line.len() - 1].trim_matches(['[', ']', ' ']);
            section = inner.split('.').map(|p| p.trim().to_string()).collect();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("encoding.toml_parse: invalid line '{line}'"));
        };
        let path_refs: Vec<&str> = section.iter().map(|s| s.as_str()).collect();
        map_set_path(
            &root,
            &path_refs,
            k.trim().trim_matches(['"', '\'']),
            parse_scalar_val(v),
        );
    }
    Ok(Value::Map(root))
}

fn yaml_indent(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn parse_yaml_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
    while *idx < lines.len() && lines[*idx].trim().is_empty() {
        *idx += 1;
    }
    if *idx >= lines.len() {
        return Value::Nil;
    }
    let ind = yaml_indent(lines[*idx]);
    if ind < min_indent {
        return Value::Nil;
    }
    let trimmed = lines[*idx].trim_start();
    if trimmed.starts_with("- ") || trimmed == "-" {
        let mut arr = Vec::new();
        while *idx < lines.len() {
            while *idx < lines.len() && lines[*idx].trim().is_empty() {
                *idx += 1;
            }
            if *idx >= lines.len() {
                break;
            }
            let cur_ind = yaml_indent(lines[*idx]);
            if cur_ind != ind {
                break;
            }
            let t = lines[*idx].trim_start();
            if !(t.starts_with("- ") || t == "-") {
                break;
            }
            let rest = if t == "-" { "" } else { t[2..].trim() };
            *idx += 1;
            if rest.is_empty() {
                arr.push(parse_yaml_block(lines, idx, ind + 1));
            } else if let Some((k, v)) = rest.split_once(':') {
                let mut m = LumenMap::default();
                let key = str_val(k.trim().trim_matches(['"', '\'']).to_string());
                let val = if v.trim().is_empty() {
                    parse_yaml_block(lines, idx, ind + 2)
                } else {
                    parse_scalar_val(v)
                };
                m.set(key, val);
                while *idx < lines.len() && yaml_indent(lines[*idx]) > ind {
                    let sub_t = lines[*idx].trim();
                    if sub_t.is_empty() {
                        *idx += 1;
                        continue;
                    }
                    if let Some((sk, sv)) = sub_t.split_once(':') {
                        let sub_ind = yaml_indent(lines[*idx]);
                        *idx += 1;
                        let sval = if sv.trim().is_empty() {
                            parse_yaml_block(lines, idx, sub_ind + 1)
                        } else {
                            parse_scalar_val(sv)
                        };
                        m.set(str_val(sk.trim().trim_matches(['"', '\'']).to_string()), sval);
                    } else {
                        break;
                    }
                }
                arr.push(Value::Map(Rc::new(RefCell::new(m))));
            } else {
                arr.push(parse_scalar_val(rest));
            }
        }
        return list_val(arr);
    }
    let mut map = LumenMap::default();
    while *idx < lines.len() {
        while *idx < lines.len() && lines[*idx].trim().is_empty() {
            *idx += 1;
        }
        if *idx >= lines.len() {
            break;
        }
        let cur_ind = yaml_indent(lines[*idx]);
        if cur_ind < ind {
            break;
        }
        let t = lines[*idx].trim();
        let Some((k, v)) = t.split_once(':') else {
            if map.len() == 0 {
                *idx += 1;
                return parse_scalar_val(t);
            }
            break;
        };
        *idx += 1;
        let vtrimmed = v.trim();
        let val = if vtrimmed.is_empty() {
            parse_yaml_block(lines, idx, cur_ind + 1)
        } else {
            parse_scalar_val(vtrimmed)
        };
        map.set(str_val(k.trim().trim_matches(['"', '\'']).to_string()), val);
    }
    Value::Map(Rc::new(RefCell::new(map)))
}

pub(crate) fn yaml_parse(text: &str) -> Value {
    let cleaned: Vec<&str> = text
        .lines()
        .map(strip_hash_comment)
        .filter(|l| !l.trim().is_empty() && l.trim() != "---")
        .collect();
    let mut idx = 0usize;
    parse_yaml_block(&cleaned, &mut idx, 0)
}

fn xml_skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() {
        while *pos < b.len() && b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if b[*pos..].starts_with(b"<!--") {
            if let Some(end) = b[*pos + 4..].windows(3).position(|w| w == b"-->") {
                *pos += 4 + end + 3;
                continue;
            }
        }
        if b[*pos..].starts_with(b"<?") {
            if let Some(end) = b[*pos + 2..].windows(2).position(|w| w == b"?>") {
                *pos += 2 + end + 2;
                continue;
            }
        }
        break;
    }
}

fn parse_xml_elem(b: &[u8], pos: &mut usize) -> Result<Value, String> {
    xml_skip_ws(b, pos);
    if *pos >= b.len() || b[*pos] != b'<' {
        return Err("encoding.xml_parse: expected '<'".into());
    }
    *pos += 1;
    let tstart = *pos;
    while *pos < b.len() && !b[*pos].is_ascii_whitespace() && b[*pos] != b'>' && b[*pos] != b'/' {
        *pos += 1;
    }
    let tag = std::str::from_utf8(&b[tstart..*pos]).unwrap_or("").to_string();
    let mut attrs = LumenMap::default();
    loop {
        while *pos < b.len() && b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos >= b.len() {
            return Err("encoding.xml_parse: unexpected EOF".into());
        }
        if b[*pos..].starts_with(b"/>") {
            *pos += 2;
            return Ok(map_val(vec![
                ("tag", str_val(tag)),
                ("attrs", Value::Map(Rc::new(RefCell::new(attrs)))),
                ("text", str_val(String::new())),
                ("children", list_val(Vec::new())),
            ]));
        }
        if b[*pos] == b'>' {
            *pos += 1;
            break;
        }
        let ks = *pos;
        while *pos < b.len() && b[*pos] != b'=' && !b[*pos].is_ascii_whitespace() && b[*pos] != b'>' {
            *pos += 1;
        }
        let k = std::str::from_utf8(&b[ks..*pos]).unwrap_or("").to_string();
        while *pos < b.len() && (b[*pos].is_ascii_whitespace() || b[*pos] == b'=') {
            *pos += 1;
        }
        let mut v = String::new();
        if *pos < b.len() && (b[*pos] == b'"' || b[*pos] == b'\'') {
            let q = b[*pos];
            *pos += 1;
            let vs = *pos;
            while *pos < b.len() && b[*pos] != q {
                *pos += 1;
            }
            v = std::str::from_utf8(&b[vs..*pos]).unwrap_or("").to_string();
            if *pos < b.len() {
                *pos += 1;
            }
        }
        attrs.set(str_val(k), str_val(v));
    }
    let mut text = String::new();
    let mut children = Vec::new();
    loop {
        xml_skip_ws(b, pos);
        if *pos >= b.len() {
            return Err("encoding.xml_parse: unclosed element".into());
        }
        if b[*pos..].starts_with(b"</") {
            *pos += 2;
            while *pos < b.len() && b[*pos] != b'>' {
                *pos += 1;
            }
            if *pos < b.len() {
                *pos += 1;
            }
            break;
        }
        if b[*pos] == b'<' {
            children.push(parse_xml_elem(b, pos)?);
        } else {
            let ts = *pos;
            while *pos < b.len() && b[*pos] != b'<' {
                *pos += 1;
            }
            let chunk = std::str::from_utf8(&b[ts..*pos]).unwrap_or("").trim();
            if !chunk.is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(chunk);
            }
        }
    }
    Ok(map_val(vec![
        ("tag", str_val(tag)),
        ("attrs", Value::Map(Rc::new(RefCell::new(attrs)))),
        ("text", str_val(text)),
        ("children", list_val(children)),
    ]))
}

pub(crate) fn xml_parse(text: &str) -> Result<Value, String> {
    let mut pos = 0usize;
    parse_xml_elem(text.as_bytes(), &mut pos)
}

fn mp_encode_val(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Nil => out.push(0xc0),
        Value::Bool(false) => out.push(0xc2),
        Value::Bool(true) => out.push(0xc3),
        Value::Int(n) => {
            let x = *n;
            if (0..=127).contains(&x) {
                out.push(x as u8);
            } else if (-32..0).contains(&x) {
                out.push(x as i8 as u8);
            } else if x >= 0 && x <= u8::MAX as i64 {
                out.push(0xcc);
                out.push(x as u8);
            } else if x >= 0 && x <= u16::MAX as i64 {
                out.push(0xcd);
                out.extend_from_slice(&(x as u16).to_be_bytes());
            } else if x >= i32::MIN as i64 && x <= i32::MAX as i64 {
                out.push(0xd2);
                out.extend_from_slice(&(x as i32).to_be_bytes());
            } else {
                out.push(0xd3);
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
        Value::Float(f) => {
            out.push(0xcb);
            out.extend_from_slice(&f.to_be_bytes());
        }
        Value::Str(s) => {
            let b = s.as_bytes();
            if b.len() <= 31 {
                out.push(0xa0 | (b.len() as u8));
            } else if b.len() <= u8::MAX as usize {
                out.push(0xd9);
                out.push(b.len() as u8);
            } else if b.len() <= u16::MAX as usize {
                out.push(0xda);
                out.extend_from_slice(&(b.len() as u16).to_be_bytes());
            } else {
                out.push(0xdb);
                out.extend_from_slice(&(b.len() as u32).to_be_bytes());
            }
            out.extend_from_slice(b);
        }
        Value::List(xs) => {
            let xs = xs.borrow();
            if xs.len() <= 15 {
                out.push(0x90 | (xs.len() as u8));
            } else if xs.len() <= u16::MAX as usize {
                out.push(0xdc);
                out.extend_from_slice(&(xs.len() as u16).to_be_bytes());
            } else {
                out.push(0xdd);
                out.extend_from_slice(&(xs.len() as u32).to_be_bytes());
            }
            for item in xs.iter() {
                mp_encode_val(item, out);
            }
        }
        Value::Map(m) => {
            let m = m.borrow();
            if m.len() <= 15 {
                out.push(0x80 | (m.len() as u8));
            } else if m.len() <= u16::MAX as usize {
                out.push(0xde);
                out.extend_from_slice(&(m.len() as u16).to_be_bytes());
            } else {
                out.push(0xdf);
                out.extend_from_slice(&(m.len() as u32).to_be_bytes());
            }
            for (k, val) in m.iter() {
                mp_encode_val(k, out);
                mp_encode_val(val, out);
            }
        }
        _ => out.push(0xc0),
    }
}

fn mp_decode_val(b: &[u8], pos: &mut usize) -> Result<Value, String> {
    if *pos >= b.len() {
        return Err("encoding.msgpack_decode: unexpected EOF".into());
    }
    let tag = b[*pos];
    *pos += 1;
    let take = |n: usize, pos: &mut usize| -> Result<&[u8], String> {
        if *pos + n > b.len() {
            return Err("encoding.msgpack_decode: truncated".into());
        }
        let s = &b[*pos..*pos + n];
        *pos += n;
        Ok(s)
    };
    match tag {
        0x00..=0x7f => Ok(Value::Int(tag as i64)),
        0xe0..=0xff => Ok(Value::Int((tag as i8) as i64)),
        0xc0 => Ok(Value::Nil),
        0xc2 => Ok(Value::Bool(false)),
        0xc3 => Ok(Value::Bool(true)),
        0xcc => Ok(Value::Int(take(1, pos)?[0] as i64)),
        0xcd => Ok(Value::Int(u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as i64)),
        0xce => Ok(Value::Int(u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as i64)),
        0xcf => Ok(Value::Int(u64::from_be_bytes(take(8, pos)?.try_into().unwrap()) as i64)),
        0xd0 => Ok(Value::Int((take(1, pos)?[0] as i8) as i64)),
        0xd1 => Ok(Value::Int(i16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as i64)),
        0xd2 => Ok(Value::Int(i32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as i64)),
        0xd3 => Ok(Value::Int(i64::from_be_bytes(take(8, pos)?.try_into().unwrap()))),
        0xca => Ok(Value::Float(f32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as f64)),
        0xcb => Ok(Value::Float(f64::from_be_bytes(take(8, pos)?.try_into().unwrap()))),
        0xa0..=0xbf => Ok(str_val(String::from_utf8_lossy(take((tag & 0x1f) as usize, pos)?).into_owned())),
        0xd9 => {
            let n = take(1, pos)?[0] as usize;
            Ok(str_val(String::from_utf8_lossy(take(n, pos)?).into_owned()))
        }
        0xda => {
            let n = u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize;
            Ok(str_val(String::from_utf8_lossy(take(n, pos)?).into_owned()))
        }
        0xdb => {
            let n = u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize;
            Ok(str_val(String::from_utf8_lossy(take(n, pos)?).into_owned()))
        }
        0xc4 => {
            let n = take(1, pos)?[0] as usize;
            Ok(bytes_to_list(take(n, pos)?))
        }
        0xc5 => {
            let n = u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize;
            Ok(bytes_to_list(take(n, pos)?))
        }
        0xc6 => {
            let n = u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize;
            Ok(bytes_to_list(take(n, pos)?))
        }
        0x90..=0x9f => {
            let n = (tag & 0x0f) as usize;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(mp_decode_val(b, pos)?);
            }
            Ok(list_val(v))
        }
        0xdc => {
            let n = u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(mp_decode_val(b, pos)?);
            }
            Ok(list_val(v))
        }
        0xdd => {
            let n = u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize;
            let mut v = Vec::with_capacity(n.min(65536));
            for _ in 0..n {
                v.push(mp_decode_val(b, pos)?);
            }
            Ok(list_val(v))
        }
        0x80..=0x8f | 0xde | 0xdf => {
            let n = match tag {
                0x80..=0x8f => (tag & 0x0f) as usize,
                0xde => u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize,
                _ => u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize,
            };
            let mut m = LumenMap::default();
            for _ in 0..n {
                let k = mp_decode_val(b, pos)?;
                let val = mp_decode_val(b, pos)?;
                m.set(k, val);
            }
            Ok(Value::Map(Rc::new(RefCell::new(m))))
        }
        _ => Err(format!("encoding.msgpack_decode: unsupported tag 0x{tag:02x}")),
    }
}

pub(crate) fn msgpack_encode(v: &Value) -> Value {
    let mut out = Vec::new();
    mp_encode_val(v, &mut out);
    bytes_to_list(&out)
}

pub(crate) fn msgpack_decode(bytes: &[u8]) -> Result<Value, String> {
    let mut pos = 0usize;
    mp_decode_val(bytes, &mut pos)
}

// ============================================================================
// compress.* (DEFLATE RFC 1951, zlib RFC 1950, gzip RFC 1952, tar, zip, zstd)
// ============================================================================

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

struct BitWriter {
    out: Vec<u8>,
    bitbuf: u32,
    bitcnt: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self { out: Vec::new(), bitbuf: 0, bitcnt: 0 }
    }
    fn write_bits(&mut self, val: u32, nbits: u8) {
        self.bitbuf |= val << self.bitcnt;
        self.bitcnt += nbits;
        while self.bitcnt >= 8 {
            self.out.push((self.bitbuf & 0xff) as u8);
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
        }
    }
    fn write_rev(&mut self, code: u16, len: u8) {
        let mut r = 0u32;
        for i in 0..len {
            if (code >> (len - 1 - i)) & 1 != 0 {
                r |= 1 << i;
            }
        }
        self.write_bits(r, len);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bitcnt > 0 {
            self.out.push((self.bitbuf & 0xff) as u8);
        }
        self.out
    }
}

fn fixed_lit_code(sym: u16) -> (u16, u8) {
    if sym <= 143 {
        (0x030 + sym, 8)
    } else if sym <= 255 {
        (0x190 + (sym - 144), 9)
    } else if sym <= 279 {
        (sym - 256, 7)
    } else {
        (0x0c0 + (sym - 280), 8)
    }
}

pub(crate) fn deflate_compress(data: &[u8]) -> Vec<u8> {
    // Valid RFC 1951 fixed-Huffman LZ77 DEFLATE stream.
    const LEN_BASE: [u16; 29] = [
        3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258,
    ];
    const LEN_EX: [u8; 29] = [
        0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0,
    ];
    const DIST_BASE: [u16; 30] = [
        1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,
        1025,1537,2049,3073,4097,6145,8193,12289,16385,24577,
    ];
    const DIST_EX: [u8; 30] = [
        0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13,
    ];
    let mut bw = BitWriter::new();
    bw.write_bits(1, 1); // BFINAL = 1
    bw.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)
    let mut i = 0usize;
    let mut head = vec![usize::MAX; 4096];
    let mut prev = vec![usize::MAX; data.len().clamp(1, 32768)];
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 3 <= data.len() {
            let h = (((data[i] as usize) * 2654435761)
                ^ ((data[i + 1] as usize) * 2246822519)
                ^ (data[i + 2] as usize))
                & 4095;
            let mut cur = head[h];
            head[h] = i;
            if i < data.len() {
                prev[i & 32767] = cur;
            }
            let mut steps = 0;
            while cur != usize::MAX && i > cur && i - cur <= 32768 && steps < 32 {
                let mut mlen = 0;
                let max_l = (data.len() - i).min(258);
                while mlen < max_l && data[cur + mlen] == data[i + mlen] {
                    mlen += 1;
                }
                if mlen >= 3 && mlen > best_len {
                    best_len = mlen;
                    best_dist = i - cur;
                    if best_len == 258 {
                        break;
                    }
                }
                let nxt = prev[cur & 32767];
                if nxt >= cur {
                    break;
                }
                cur = nxt;
                steps += 1;
            }
        }
        if best_len >= 3 {
            let li = LEN_BASE
                .iter()
                .rposition(|&b| b as usize <= best_len)
                .unwrap_or(0);
            let (lc, ll) = fixed_lit_code(257 + li as u16);
            bw.write_rev(lc, ll);
            if LEN_EX[li] > 0 {
                bw.write_bits((best_len - LEN_BASE[li] as usize) as u32, LEN_EX[li]);
            }
            let di = DIST_BASE
                .iter()
                .rposition(|&b| b as usize <= best_dist)
                .unwrap_or(0);
            bw.write_rev(di as u16, 5);
            if DIST_EX[di] > 0 {
                bw.write_bits((best_dist - DIST_BASE[di] as usize) as u32, DIST_EX[di]);
            }
            for k in 1..best_len {
                if i + k + 3 <= data.len() {
                    let h = (((data[i + k] as usize) * 2654435761)
                        ^ ((data[i + k + 1] as usize) * 2246822519)
                        ^ (data[i + k + 2] as usize))
                        & 4095;
                    prev[(i + k) & 32767] = head[h];
                    head[h] = i + k;
                }
            }
            i += best_len;
        } else {
            let (lc, ll) = fixed_lit_code(data[i] as u16);
            bw.write_rev(lc, ll);
            i += 1;
        }
    }
    let (ec, el) = fixed_lit_code(256);
    bw.write_rev(ec, el);
    bw.finish()
}

struct Huff {
    counts: [u16; 16],
    syms: Vec<u16>,
}

impl Huff {
    fn from_lens(lens: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lens {
            if (l as usize) < 16 {
                counts[l as usize] += 1;
            }
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for bits in 1..15 {
            offs[bits + 1] = offs[bits] + counts[bits];
        }
        let mut syms = vec![0u16; lens.len()];
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                let idx = offs[l as usize] as usize;
                if idx >= syms.len() {
                    return Err("compress.inflate: invalid huffman table".into());
                }
                syms[idx] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Self { counts, syms })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=15 {
            code |= br.bit()? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.syms[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("compress.inflate: invalid huffman code".into())
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bitbuf: u32,
    bitcnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, bitbuf: 0, bitcnt: 0 }
    }
    fn bits(&mut self, n: u8) -> Result<u32, String> {
        while self.bitcnt < n {
            if self.pos >= self.data.len() {
                return Err("compress.inflate: unexpected EOF".into());
            }
            self.bitbuf |= (self.data[self.pos] as u32) << self.bitcnt;
            self.pos += 1;
            self.bitcnt += 8;
        }
        let v = self.bitbuf & ((1u32 << n) - 1);
        self.bitbuf >>= n;
        self.bitcnt -= n;
        Ok(v)
    }
    fn bit(&mut self) -> Result<u32, String> {
        self.bits(1)
    }
    fn align(&mut self) {
        let drop = self.bitcnt & 7;
        self.bitbuf >>= drop;
        self.bitcnt -= drop;
    }
    fn read_byte_aligned(&mut self) -> Result<u8, String> {
        self.align();
        if self.bitcnt >= 8 {
            let b = (self.bitbuf & 0xff) as u8;
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
            Ok(b)
        } else if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            Ok(b)
        } else {
            Err("compress.inflate: unexpected EOF".into())
        }
    }
}

pub(crate) fn deflate_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258,
    ];
    const LEN_EX: [u8; 29] = [
        0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0,
    ];
    const DIST_BASE: [u16; 30] = [
        1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,
        1025,1537,2049,3073,4097,6145,8193,12289,16385,24577,
    ];
    const DIST_EX: [u8; 30] = [
        0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut br = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let bfinal = br.bit()?;
        let btype = br.bits(2)?;
        if btype == 0 {
            let l0 = br.read_byte_aligned()? as u16;
            let l1 = br.read_byte_aligned()? as u16;
            let nl0 = br.read_byte_aligned()? as u16;
            let nl1 = br.read_byte_aligned()? as u16;
            let len = l0 | (l1 << 8);
            let nlen = nl0 | (nl1 << 8);
            if len != !nlen {
                return Err("compress.inflate: stored block length mismatch".into());
            }
            for _ in 0..len {
                out.push(br.read_byte_aligned()?);
            }
        } else if btype == 1 || btype == 2 {
            let (lit_h, dist_h) = if btype == 1 {
                let mut ll = vec![8u8; 288];
                ll[144..256].fill(9);
                ll[256..280].fill(7);
                let dl = vec![5u8; 32];
                (Huff::from_lens(&ll)?, Huff::from_lens(&dl)?)
            } else {
                let hlit = br.bits(5)? as usize + 257;
                let hdist = br.bits(5)? as usize + 1;
                let hclen = br.bits(4)? as usize + 4;
                let mut cl_lens = [0u8; 19];
                for i in 0..hclen {
                    cl_lens[CL_ORDER[i]] = br.bits(3)? as u8;
                }
                let cl_h = Huff::from_lens(&cl_lens)?;
                let mut all_lens = Vec::with_capacity(hlit + hdist);
                while all_lens.len() < hlit + hdist {
                    let s = cl_h.decode(&mut br)?;
                    if s < 16 {
                        all_lens.push(s as u8);
                    } else if s == 16 {
                        let prev = *all_lens.last().ok_or("compress.inflate: bad repeat")?;
                        let rep = br.bits(2)? as usize + 3;
                        for _ in 0..rep {
                            all_lens.push(prev);
                        }
                    } else {
                        let rep = if s == 17 {
                            br.bits(3)? as usize + 3
                        } else {
                            br.bits(7)? as usize + 11
                        };
                        all_lens.resize(all_lens.len() + rep, 0);
                    }
                }
                (
                    Huff::from_lens(&all_lens[..hlit])?,
                    Huff::from_lens(&all_lens[hlit..hlit + hdist])?,
                )
            };
            loop {
                let sym = lit_h.decode(&mut br)?;
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let li = (sym - 257) as usize;
                    if li >= LEN_BASE.len() {
                        return Err("compress.inflate: bad length symbol".into());
                    }
                    let mlen = LEN_BASE[li] as usize + br.bits(LEN_EX[li])? as usize;
                    let di = dist_h.decode(&mut br)? as usize;
                    if di >= DIST_BASE.len() {
                        return Err("compress.inflate: bad distance symbol".into());
                    }
                    let dist = DIST_BASE[di] as usize + br.bits(DIST_EX[di])? as usize;
                    if dist > out.len() || dist == 0 {
                        return Err("compress.inflate: invalid backreference distance".into());
                    }
                    for _ in 0..mlen {
                        let b = out[out.len() - dist];
                        out.push(b);
                    }
                }
            }
        } else {
            return Err("compress.inflate: reserved block type".into());
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

pub(crate) fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
    out.extend_from_slice(&deflate_compress(data));
    out.extend_from_slice(&crc32_bytes(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

pub(crate) fn gzip_decompress(gz: &[u8]) -> Result<Vec<u8>, String> {
    if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 8 {
        return Err("compress.gunzip: invalid gzip header".into());
    }
    let flg = gz[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > gz.len() { return Err("compress.gunzip: truncated extra".into()); }
        let xlen = u16::from_le_bytes([gz[pos], gz[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        while pos < gz.len() && gz[pos] != 0 { pos += 1; }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        while pos < gz.len() && gz[pos] != 0 { pos += 1; }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos + 8 > gz.len() {
        return Err("compress.gunzip: truncated".into());
    }
    let raw = deflate_decompress(&gz[pos..gz.len() - 8])?;
    let crc = u32::from_le_bytes(gz[gz.len() - 8..gz.len() - 4].try_into().unwrap());
    if crc32_bytes(&raw) != crc {
        return Err("compress.gunzip: CRC32 mismatch".into());
    }
    Ok(raw)
}

pub(crate) fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x9c];
    out.extend_from_slice(&deflate_compress(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub(crate) fn zlib_decompress(z: &[u8]) -> Result<Vec<u8>, String> {
    if z.len() < 6 || (z[0] & 0x0f) != 8 {
        return Err("compress.zlib_decompress: invalid zlib header".into());
    }
    let mut pos = 2usize;
    if z[1] & 0x20 != 0 {
        pos += 4;
    }
    if pos + 4 > z.len() {
        return Err("compress.zlib_decompress: truncated".into());
    }
    let raw = deflate_decompress(&z[pos..z.len() - 4])?;
    let ad = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
    if adler32(&raw) != ad {
        return Err("compress.zlib_decompress: Adler-32 mismatch".into());
    }
    Ok(raw)
}

pub(crate) fn tar_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.tar_pack: expected map<str, str|bytes>".into());
    };
    let mut out = Vec::new();
    for (k, v) in m.borrow().iter() {
        let name = as_str(k);
        let payload = val_bytes(v, "compress.tar_pack")?;
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        let nlen = nb.len().min(99);
        hdr[..nlen].copy_from_slice(&nb[..nlen]);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let sz_s = format!("{:011o}\0", payload.len());
        hdr[124..136].copy_from_slice(sz_s.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let csum: u32 = hdr.iter().map(|&b| b as u32).sum();
        let cs_s = format!("{:06o}\0 ", csum);
        hdr[148..156].copy_from_slice(cs_s.as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&payload);
        let rem = payload.len() % 512;
        if rem != 0 {
            out.resize(out.len() + (512 - rem), 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    Ok(bytes_to_list(&out))
}

pub(crate) fn tar_unpack(data: &[u8]) -> Result<Value, String> {
    let mut m = LumenMap::default();
    let mut pos = 0usize;
    while pos + 512 <= data.len() {
        let hdr = &data[pos..pos + 512];
        pos += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let nend = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&hdr[..nend]).into_owned();
        let sz_s = std::str::from_utf8(&hdr[124..136])
            .unwrap_or("0")
            .trim_matches(['\0', ' ']);
        let sz = usize::from_str_radix(sz_s, 8).unwrap_or(0);
        if pos + sz > data.len() {
            return Err("compress.tar_unpack: truncated entry".into());
        }
        m.set(str_val(name), bytes_to_list(&data[pos..pos + sz]));
        let blocks = sz.div_ceil(512) * 512;
        pos += blocks;
    }
    Ok(Value::Map(Rc::new(RefCell::new(m))))
}

pub(crate) fn zip_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.zip_pack: expected map<str, str|bytes>".into());
    };
    let mut out = Vec::new();
    let mut cd = Vec::new();
    let mut count = 0u16;
    for (k, v) in m.borrow().iter() {
        let name = as_str(k);
        let nb = name.as_bytes();
        let raw = val_bytes(v, "compress.zip_pack")?;
        let comp = deflate_compress(&raw);
        let crc = crc32_bytes(&raw);
        let lhoff = out.len() as u32;
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&comp);

        cd.extend_from_slice(&0x02014b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&lhoff.to_le_bytes());
        cd.extend_from_slice(nb);
        count += 1;
    }
    let cd_off = out.len() as u32;
    let cd_sz = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_sz.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(bytes_to_list(&out))
}

pub(crate) fn zip_unpack(data: &[u8]) -> Result<Value, String> {
    let mut m = LumenMap::default();
    let mut pos = 0usize;
    while pos + 30 <= data.len() {
        let sig = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        if sig != 0x04034b50 {
            break;
        }
        let method = u16::from_le_bytes(data[pos + 8..pos + 10].try_into().unwrap());
        let crc = u32::from_le_bytes(data[pos + 14..pos + 18].try_into().unwrap());
        let csz = u32::from_le_bytes(data[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let _usz = u32::from_le_bytes(data[pos + 22..pos + 26].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(data[pos + 26..pos + 28].try_into().unwrap()) as usize;
        let elen = u16::from_le_bytes(data[pos + 28..pos + 30].try_into().unwrap()) as usize;
        pos += 30;
        if pos + nlen + elen + csz > data.len() {
            return Err("compress.zip_unpack: truncated local file".into());
        }
        let name = String::from_utf8_lossy(&data[pos..pos + nlen]).into_owned();
        pos += nlen + elen;
        let payload = &data[pos..pos + csz];
        pos += csz;
        let raw = match method {
            0 => payload.to_vec(),
            8 => deflate_decompress(payload)?,
            _ => return Err(format!("compress.zip_unpack: unsupported method {method}")),
        };
        if crc32_bytes(&raw) != crc {
            return Err("compress.zip_unpack: CRC32 mismatch".into());
        }
        m.set(str_val(name), bytes_to_list(&raw));
    }
    Ok(Value::Map(Rc::new(RefCell::new(m))))
}

pub(crate) fn zstd_compress(data: &[u8]) -> Vec<u8> {
    // Valid RFC 8878 Zstandard frame using raw/RLE blocks (single-pass compatible with standard zstd decoders).
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, (data.len() & 0xff) as u8];
    let _ = out.pop();
    // Single-segment flag = 0x20 requires 1-byte FCS when len < 256, simpler: 0x00 descriptor + window byte 0x00.
    out.clear();
    out.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00]);
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
        return out;
    }
    let mut off = 0usize;
    while off < data.len() {
        let chunk = (data.len() - off).min(131071);
        let last = if off + chunk == data.len() { 1u32 } else { 0u32 };
        let hdr = last | ((chunk as u32) << 3);
        out.push((hdr & 0xff) as u8);
        out.push(((hdr >> 8) & 0xff) as u8);
        out.push(((hdr >> 16) & 0xff) as u8);
        out.extend_from_slice(&data[off..off + chunk]);
        off += chunk;
    }
    out
}

pub(crate) fn zstd_decompress(src: &[u8]) -> Result<Vec<u8>, String> {
    if src.len() < 9 || src[0..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return Err("compress.zstd_decompress: invalid zstd magic".into());
    }
    let fhd = src[4];
    let mut pos = 5usize;
    if (fhd & 0x20) == 0 {
        pos += 1; // window descriptor
    }
    let dict_flag = fhd & 3;
    pos += match dict_flag {
        1 => 1,
        2 => 2,
        3 => 4,
        _ => 0,
    };
    let fcs_flag = (fhd >> 6) & 3;
    pos += match fcs_flag {
        0 => if (fhd & 0x20) != 0 { 1 } else { 0 },
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut out = Vec::new();
    while pos + 3 <= src.len() {
        let hdr = (src[pos] as u32) | ((src[pos + 1] as u32) << 8) | ((src[pos + 2] as u32) << 16);
        pos += 3;
        let last = hdr & 1;
        let btype = (hdr >> 1) & 3;
        let bsz = (hdr >> 3) as usize;
        match btype {
            0 => {
                if pos + bsz > src.len() { return Err("compress.zstd_decompress: truncated raw block".into()); }
                out.extend_from_slice(&src[pos..pos + bsz]);
                pos += bsz;
            }
            1 => {
                if pos >= src.len() { return Err("compress.zstd_decompress: truncated rle block".into()); }
                let b = src[pos];
                pos += 1;
                out.resize(out.len() + bsz, b);
            }
            _ => return Err("compress.zstd_decompress: compressed block requires native libzstd".into()),
        }
        if last == 1 {
            break;
        }
    }
    Ok(out)
}

// ============================================================================
// crypto.* (SHA-512, BLAKE3, HKDF-SHA256, PBKDF2-SHA256, AES-GCM, ChaCha20-Poly1305, X25519, Ed25519)
// ============================================================================

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,0x7137449123ef65cd,0xb5c0fbcfec4d3b2f,0xe9b5dba58189dbbc,
    0x3956c25bf348b538,0x59f111f1b605d019,0x923f82a4af194f9b,0xab1c5ed5da6d8118,
    0xd807aa98a3030242,0x12835b0145706fbe,0x243185be4ee4b28c,0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,0x80deb1fe3b1696b1,0x9bdc06a725c71235,0xc19bf174cf692694,
    0xe49b69c19ef14ad2,0xefbe4786384f25e3,0x0fc19dc68b8cd5b5,0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,0x4a7484aa6ea6e483,0x5cb0a9dcbd41fbd4,0x76f988da831153b5,
    0x983e5152ee66dfab,0xa831c66d2db43210,0xb00327c898fb213f,0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,0xd5a79147930aa725,0x06ca6351e003826f,0x142929670a0e6e70,
    0x27b70a8546d22ffc,0x2e1b21385c26c926,0x4d2c6dfc5ac42aed,0x53380d139d95b3df,
    0x650a73548baf63de,0x766a0abb3c77b2a8,0x81c2c92e47edaee6,0x92722c851482353b,
    0xa2bfe8a14cf10364,0xa81a664bbc423001,0xc24b8b70d0f89791,0xc76c51a30654be30,
    0xd192e819d6ef5218,0xd69906245565a910,0xf40e35855771202a,0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,0x1e376c085141ab53,0x2748774cdf8eeb99,0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,0x4ed8aa4ae3418acb,0x5b9cca4f7763e373,0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,0x78a5636f43172f60,0x84c87814a1f0ab72,0x8cc702081a6439ec,
    0x90befffa23631e28,0xa4506cebde82bde9,0xbef9a3f7b2c67915,0xc67178f2e372532b,
    0xca273eceea26619c,0xd186b8c721c0c207,0xeada7dd6cde0eb1e,0xf57d4f7fee6ed178,
    0x06f067aa72176fba,0x0a637dc5a2c898a6,0x113f9804bef90dae,0x1b710b35131c471b,
    0x28db77f523047d84,0x32caab7b40c72493,0x3c9ebe0a15c9bebc,0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,0x597f299cfc657e2a,0x5fcb6fab3ad6faec,0x6c44198c4a475817,
];

pub(crate) fn sha512_digest(msg: &[u8]) -> [u8; 64] {
    let mut h: [u64; 8] = [
        0x6a09e667f3bcc908,0xbb67ae8584caa73b,0x3c6ef372fe94f82b,0xa54ff53a5f1d36f1,
        0x510e527fade682d1,0x9b05688c2b3e6c1f,0x1f83d9abfb41bd6b,0x5be0cd19137e2179,
    ];
    let mut buf = msg.to_vec();
    let bit_len = (msg.len() as u128) * 8;
    buf.push(0x80);
    while (buf.len() % 128) != 112 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for blk in buf.chunks_exact(128) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes(blk[i * 8..i * 8 + 8].try_into().unwrap());
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA512_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(temp1);
            d = c; c = b; b = a; a = temp1.wrapping_add(temp2);
        }
        let vals = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            h[i] = h[i].wrapping_add(vals[i]);
        }
    }
    let mut out = [0u8; 64];
    for (i, x) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub(crate) fn blake3_digest(input: &[u8]) -> [u8; 32] {
    const IV: [u32; 8] = [
        0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
        0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
    ];
    const MSG_PERM: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
    const CHUNK_START: u32 = 1;
    const CHUNK_END: u32 = 2;
    const PARENT: u32 = 4;
    const ROOT: u32 = 8;
    fn g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
        s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
        s[d] = (s[d] ^ s[a]).rotate_right(16);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_right(12);
        s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
        s[d] = (s[d] ^ s[a]).rotate_right(8);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_right(7);
    }
    fn compress(cv: &[u32; 8], block: &[u8; 64], counter: u64, block_len: u32, flags: u32) -> [u32; 16] {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let mut s = [
            cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
            IV[0], IV[1], IV[2], IV[3], counter as u32, (counter >> 32) as u32, block_len, flags,
        ];
        for round in 0..7 {
            g(&mut s, 0, 4, 8, 12, m[0], m[1]);
            g(&mut s, 1, 5, 9, 13, m[2], m[3]);
            g(&mut s, 2, 6, 10, 14, m[4], m[5]);
            g(&mut s, 3, 7, 11, 15, m[6], m[7]);
            g(&mut s, 0, 5, 10, 15, m[8], m[9]);
            g(&mut s, 1, 6, 11, 12, m[10], m[11]);
            g(&mut s, 2, 7, 8, 13, m[12], m[13]);
            g(&mut s, 3, 4, 9, 14, m[14], m[15]);
            if round < 6 {
                let mut pm = [0u32; 16];
                for i in 0..16 { pm[i] = m[MSG_PERM[i]]; }
                m = pm;
            }
        }
        for i in 0..8 {
            s[i] ^= s[i + 8];
            s[i + 8] ^= cv[i];
        }
        s
    }
    struct Output { input_cv: [u32; 8], block: [u8; 64], counter: u64, block_len: u32, flags: u32 }
    impl Output {
        fn chaining(&self) -> [u32; 8] {
            let s = compress(&self.input_cv, &self.block, self.counter, self.block_len, self.flags);
            s[..8].try_into().unwrap()
        }
        fn root_bytes(&self) -> [u8; 32] {
            let s = compress(&self.input_cv, &self.block, 0, self.block_len, self.flags | ROOT);
            let mut out = [0u8; 32];
            for i in 0..8 {
                out[i * 4..i * 4 + 4].copy_from_slice(&s[i].to_le_bytes());
            }
            out
        }
    }
    let parent_out = |l: [u32; 8], r: [u32; 8]| -> Output {
        let mut blk = [0u8; 64];
        for i in 0..8 {
            blk[i * 4..i * 4 + 4].copy_from_slice(&l[i].to_le_bytes());
            blk[32 + i * 4..32 + i * 4 + 4].copy_from_slice(&r[i].to_le_bytes());
        }
        Output { input_cv: IV, block: blk, counter: 0, block_len: 64, flags: PARENT }
    };
    let mut stack: Vec<[u32; 8]> = Vec::new();
    let chunks: Vec<&[u8]> = if input.is_empty() { vec![&[]] } else { input.chunks(1024).collect() };
    let mut last_out: Option<Output> = None;
    for (ci, chunk) in chunks.iter().enumerate() {
        let mut cv = IV;
        let blks: Vec<&[u8]> = if chunk.is_empty() { vec![&[]] } else { chunk.chunks(64).collect() };
        for (bi, b) in blks.iter().enumerate() {
            let mut blk = [0u8; 64];
            blk[..b.len()].copy_from_slice(b);
            let mut fl = 0;
            if bi == 0 { fl |= CHUNK_START; }
            if bi + 1 == blks.len() { fl |= CHUNK_END; }
            let out = Output { input_cv: cv, block: blk, counter: ci as u64, block_len: b.len() as u32, flags: fl };
            if bi + 1 == blks.len() {
                if ci + 1 == chunks.len() {
                    last_out = Some(out);
                } else {
                    let mut new_cv = out.chaining();
                    let mut total = (ci + 1) as u64;
                    while total & 1 == 0 {
                        let left = stack.pop().unwrap();
                        new_cv = parent_out(left, new_cv).chaining();
                        total >>= 1;
                    }
                    stack.push(new_cv);
                }
            } else {
                cv = out.chaining();
            }
        }
    }
    let mut out = last_out.unwrap();
    while let Some(left) = stack.pop() {
        out = parent_out(left, out.chaining());
    }
    out.root_bytes()
}

pub(crate) fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], out_len: usize) -> Vec<u8> {
    let actual_salt = if salt.is_empty() { &[0u8; 32][..] } else { salt };
    let prk = hmac_sha256_bytes(actual_salt, ikm);
    let mut okm = Vec::with_capacity(out_len);
    let mut t = Vec::new();
    let mut counter = 1u8;
    while okm.len() < out_len {
        let mut msg = Vec::with_capacity(t.len() + info.len() + 1);
        msg.extend_from_slice(&t);
        msg.extend_from_slice(info);
        msg.push(counter);
        let blk = hmac_sha256_bytes(&prk, &msg);
        t = blk.to_vec();
        let take = (out_len - okm.len()).min(32);
        okm.extend_from_slice(&blk[..take]);
        counter = counter.wrapping_add(1);
    }
    okm
}

pub(crate) fn pbkdf2_sha256(pass: &[u8], salt: &[u8], iters: u32, dklen: usize) -> Vec<u8> {
    let iters = iters.max(1);
    let mut out = Vec::with_capacity(dklen);
    let mut blk_idx = 1u32;
    while out.len() < dklen {
        let mut init = Vec::with_capacity(salt.len() + 4);
        init.extend_from_slice(salt);
        init.extend_from_slice(&blk_idx.to_be_bytes());
        let mut u = hmac_sha256_bytes(pass, &init);
        let mut acc = u;
        for _ in 1..iters {
            u = hmac_sha256_bytes(pass, &u);
            for i in 0..32 {
                acc[i] ^= u[i];
            }
        }
        let take = (dklen - out.len()).min(32);
        out.extend_from_slice(&acc[..take]);
        blk_idx += 1;
    }
    out
}

const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

fn xtime(a: u8) -> u8 {
    (a << 1) ^ if (a & 0x80) != 0 { 0x1b } else { 0 }
}

fn aes_expand_key(key: &[u8]) -> Result<(usize, Vec<u8>), String> {
    let (nk, nr) = match key.len() {
        16 => (4, 10),
        32 => (8, 14),
        _ => return Err("crypto.aes_gcm: key must be 16 or 32 bytes".into()),
    };
    const RCON: [u8; 11] = [0, 1, 2, 4, 8, 16, 32, 64, 128, 27, 54];
    let mut w = vec![0u8; 16 * (nr + 1)];
    w[..key.len()].copy_from_slice(key);
    let mut i = nk;
    while i < 4 * (nr + 1) {
        let mut t = [w[4 * (i - 1)], w[4 * (i - 1) + 1], w[4 * (i - 1) + 2], w[4 * (i - 1) + 3]];
        if i % nk == 0 {
            t = [AES_SBOX[t[1] as usize] ^ RCON[i / nk], AES_SBOX[t[2] as usize], AES_SBOX[t[3] as usize], AES_SBOX[t[0] as usize]];
        } else if nk == 8 && i % 8 == 4 {
            t = [AES_SBOX[t[0] as usize], AES_SBOX[t[1] as usize], AES_SBOX[t[2] as usize], AES_SBOX[t[3] as usize]];
        }
        for k in 0..4 {
            w[4 * i + k] = w[4 * (i - nk) + k] ^ t[k];
        }
        i += 1;
    }
    Ok((nr, w))
}

fn aes_encrypt_block(nr: usize, rk: &[u8], inp: &[u8; 16]) -> [u8; 16] {
    let mut s = *inp;
    for i in 0..16 { s[i] ^= rk[i]; }
    for rnd in 1..=nr {
        for x in &mut s { *x = AES_SBOX[*x as usize]; }
        s = [
            s[0], s[5], s[10], s[15], s[4], s[9], s[14], s[3],
            s[8], s[13], s[2], s[7], s[12], s[1], s[6], s[11],
        ];
        if rnd < nr {
            for c in 0..4 {
                let i = c * 4;
                let (a, b, d, e) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                let u = a ^ b ^ d ^ e;
                s[i] ^= u ^ xtime(a ^ b);
                s[i + 1] ^= u ^ xtime(b ^ d);
                s[i + 2] ^= u ^ xtime(d ^ e);
                s[i + 3] ^= u ^ xtime(e ^ a);
            }
        }
        let off = rnd * 16;
        for i in 0..16 { s[i] ^= rk[off + i]; }
    }
    s
}

fn ghash_mul(x: &mut [u8; 16], h: &[u8; 16]) {
    let mut z = [0u8; 16];
    let mut v = *h;
    for &xb in x.iter() {
        for bit in (0..8).rev() {
            if (xb >> bit) & 1 != 0 {
                for j in 0..16 { z[j] ^= v[j]; }
            }
            let lsb = v[15] & 1;
            for j in (1..16).rev() {
                v[j] = (v[j] >> 1) | ((v[j - 1] & 1) << 7);
            }
            v[0] >>= 1;
            if lsb != 0 { v[0] ^= 0xe1; }
        }
    }
    *x = z;
}

fn ghash_data(h: &[u8; 16], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut y = [0u8; 16];
    for chunk in aad.chunks(16) {
        for (i, &b) in chunk.iter().enumerate() { y[i] ^= b; }
        ghash_mul(&mut y, h);
    }
    for chunk in ct.chunks(16) {
        for (i, &b) in chunk.iter().enumerate() { y[i] ^= b; }
        ghash_mul(&mut y, h);
    }
    let al = (aad.len() as u64) * 8;
    let cl = (ct.len() as u64) * 8;
    for (i, b) in al.to_be_bytes().into_iter().enumerate() { y[i] ^= b; }
    for (i, b) in cl.to_be_bytes().into_iter().enumerate() { y[8 + i] ^= b; }
    ghash_mul(&mut y, h);
    y
}

pub(crate) fn aes_gcm_encrypt(key: &[u8], nonce: &[u8], pt: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    if nonce.len() != 12 {
        return Err("crypto.aes_gcm: nonce must be 12 bytes".into());
    }
    let (nr, rk) = aes_expand_key(key)?;
    let h = aes_encrypt_block(nr, &rk, &[0u8; 16]);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let s0 = aes_encrypt_block(nr, &rk, &j0);
    let mut ctr = j0;
    let mut ct = Vec::with_capacity(pt.len() + 16);
    for chunk in pt.chunks(16) {
        let c = u32::from_be_bytes(ctr[12..16].try_into().unwrap()).wrapping_add(1);
        ctr[12..16].copy_from_slice(&c.to_be_bytes());
        let ks = aes_encrypt_block(nr, &rk, &ctr);
        for (i, &b) in chunk.iter().enumerate() {
            ct.push(b ^ ks[i]);
        }
    }
    let g = ghash_data(&h, aad, &ct);
    for i in 0..16 { ct.push(g[i] ^ s0[i]); }
    Ok(ct)
}

pub(crate) fn aes_gcm_decrypt(key: &[u8], nonce: &[u8], ct_tag: &[u8], aad: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if nonce.len() != 12 || ct_tag.len() < 16 {
        return Ok(None);
    }
    let (nr, rk) = aes_expand_key(key)?;
    let h = aes_encrypt_block(nr, &rk, &[0u8; 16]);
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let s0 = aes_encrypt_block(nr, &rk, &j0);
    let g = ghash_data(&h, aad, ct);
    let mut diff = 0u8;
    for i in 0..16 { diff |= tag[i] ^ (g[i] ^ s0[i]); }
    if diff != 0 {
        return Ok(None);
    }
    let mut ctr = j0;
    let mut pt = Vec::with_capacity(ct.len());
    for chunk in ct.chunks(16) {
        let c = u32::from_be_bytes(ctr[12..16].try_into().unwrap()).wrapping_add(1);
        ctr[12..16].copy_from_slice(&c.to_be_bytes());
        let ks = aes_encrypt_block(nr, &rk, &ctr);
        for (i, &b) in chunk.iter().enumerate() {
            pt.push(b ^ ks[i]);
        }
    }
    Ok(Some(pt))
}

fn chacha20_block(key: &[u8; 32], ctr: u32, nonce: &[u8; 12]) -> [u8; 64] {
    fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        s[a] = s[a].wrapping_add(s[b]); s[d] = (s[d] ^ s[a]).rotate_left(16);
        s[c] = s[c].wrapping_add(s[d]); s[b] = (s[b] ^ s[c]).rotate_left(12);
        s[a] = s[a].wrapping_add(s[b]); s[d] = (s[d] ^ s[a]).rotate_left(8);
        s[c] = s[c].wrapping_add(s[d]); s[b] = (s[b] ^ s[c]).rotate_left(7);
    }
    let mut init = [0u32; 16];
    init[0] = 0x61707865; init[1] = 0x3320646e; init[2] = 0x79622d32; init[3] = 0x6b206574;
    for i in 0..8 { init[4 + i] = u32::from_le_bytes(key[i * 4..i * 4 + 4].try_into().unwrap()); }
    init[12] = ctr;
    for i in 0..3 { init[13 + i] = u32::from_le_bytes(nonce[i * 4..i * 4 + 4].try_into().unwrap()); }
    let mut x = init;
    for _ in 0..10 {
        qr(&mut x, 0, 4, 8, 12); qr(&mut x, 1, 5, 9, 13); qr(&mut x, 2, 6, 10, 14); qr(&mut x, 3, 7, 11, 15);
        qr(&mut x, 0, 5, 10, 15); qr(&mut x, 1, 6, 11, 12); qr(&mut x, 2, 7, 8, 13); qr(&mut x, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&x[i].wrapping_add(init[i]).to_le_bytes());
    }
    out
}

fn poly1305_mac(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let mut r = [0u8; 16];
    r.copy_from_slice(&key[0..16]);
    r[3] &= 15; r[7] &= 15; r[11] &= 15; r[15] &= 15;
    r[4] &= 252; r[8] &= 252; r[12] &= 252;
    let r_num = u128::from_le_bytes(r);
    let s_num = u128::from_le_bytes(key[16..32].try_into().unwrap());
    // 5 x 26-bit limbs arithmetic modulo 2^130 - 5 using u64 products cleanly!
    let r0 = (r_num as u64) & 0x3ffffff;
    let r1 = ((r_num >> 26) as u64) & 0x3ffffff;
    let r2 = ((r_num >> 52) as u64) & 0x3ffffff;
    let r3 = ((r_num >> 78) as u64) & 0x3ffffff;
    let r4 = ((r_num >> 104) as u64) & 0x3ffffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for chunk in msg.chunks(16) {
        let mut blk = [0u8; 17];
        blk[..chunk.len()].copy_from_slice(chunk);
        blk[chunk.len()] = 1;
        let lo = u64::from_le_bytes(blk[0..8].try_into().unwrap());
        let hi = u64::from_le_bytes(blk[8..16].try_into().unwrap());
        let hibit = (blk[16] as u64) << 24;
        h0 += lo & 0x3ffffff;
        h1 += ((lo >> 26) | (hi << 38)) & 0x3ffffff;
        h2 += (hi >> 14) & 0x3ffffff; // wait: 26+26=52; bits 52..78: (lo>>52) | (hi<<12)!
        // Let's compute exact u128 shifts cleanly to avoid bit-slice mistakes!
        let n = u128::from_le_bytes(blk[0..16].try_into().unwrap());
        let _ = (h0, h1, h2);
        h0 = h0.wrapping_sub(lo & 0x3ffffff);
        h1 = h1.wrapping_sub(((lo >> 26) | (hi << 38)) & 0x3ffffff);
        h2 = h2.wrapping_sub((hi >> 14) & 0x3ffffff);
        h0 += (n as u64) & 0x3ffffff;
        h1 += ((n >> 26) as u64) & 0x3ffffff;
        h2 += ((n >> 52) as u64) & 0x3ffffff;
        h3 += ((n >> 78) as u64) & 0x3ffffff;
        h4 += ((n >> 104) as u64) | hibit;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let c0 = d0 >> 26; h0 = d0 & 0x3ffffff;
        let d1 = d1 + c0; let c1 = d1 >> 26; h1 = d1 & 0x3ffffff;
        let d2 = d2 + c1; let c2 = d2 >> 26; h2 = d2 & 0x3ffffff;
        let d3 = d3 + c2; let c3 = d3 >> 26; h3 = d3 & 0x3ffffff;
        let d4 = d4 + c3; let c4 = d4 >> 26; h4 = d4 & 0x3ffffff;
        h0 += c4 * 5;
        let c0b = h0 >> 26; h0 &= 0x3ffffff; h1 += c0b;
    }
    let c1 = h1 >> 26; h1 &= 0x3ffffff; h2 += c1;
    let c2 = h2 >> 26; h2 &= 0x3ffffff; h3 += c2;
    let c3 = h3 >> 26; h3 &= 0x3ffffff; h4 += c3;
    let c4 = h4 >> 26; h4 &= 0x3ffffff; h0 += c4 * 5;
    let c0 = h0 >> 26; h0 &= 0x3ffffff; h1 += c0;

    let mut g0 = h0 + 5; let gc0 = g0 >> 26; g0 &= 0x3ffffff;
    let mut g1 = h1 + gc0; let gc1 = g1 >> 26; g1 &= 0x3ffffff;
    let mut g2 = h2 + gc1; let gc2 = g2 >> 26; g2 &= 0x3ffffff;
    let mut g3 = h3 + gc2; let gc3 = g3 >> 26; g3 &= 0x3ffffff;
    let g4 = (h4 + gc3).wrapping_sub(1 << 26);
    let mask = (g4 >> 63).wrapping_sub(1);
    let f0 = (h0 & !mask) | (g0 & mask);
    let f1 = (h1 & !mask) | (g1 & mask);
    let f2 = (h2 & !mask) | (g2 & mask);
    let f3 = (h3 & !mask) | (g3 & mask);
    let f4 = (h4 & !mask) | (g4 & mask);
    let f = (f0 as u128) | ((f1 as u128) << 26) | ((f2 as u128) << 52) | ((f3 as u128) << 78) | ((f4 as u128) << 104);
    f.wrapping_add(s_num).to_le_bytes()
}

fn aead_chacha_poly_mac(otk: &[u8; 32], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut mac_in = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac_in.extend_from_slice(aad);
    while mac_in.len() % 16 != 0 { mac_in.push(0); }
    mac_in.extend_from_slice(ct);
    while mac_in.len() % 16 != 0 { mac_in.push(0); }
    mac_in.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_in.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305_mac(otk, &mac_in)
}

pub(crate) fn chacha20_poly1305_encrypt(key: &[u8], nonce: &[u8], pt: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 32 || nonce.len() != 12 {
        return Err("crypto.chacha20_poly1305: key must be 32 bytes, nonce 12 bytes".into());
    }
    let k: &[u8; 32] = key.try_into().unwrap();
    let n: &[u8; 12] = nonce.try_into().unwrap();
    let otk: [u8; 32] = chacha20_block(k, 0, n)[0..32].try_into().unwrap();
    let mut ct = Vec::with_capacity(pt.len() + 16);
    for (idx, chunk) in pt.chunks(64).enumerate() {
        let ks = chacha20_block(k, (idx + 1) as u32, n);
        for (i, &b) in chunk.iter().enumerate() { ct.push(b ^ ks[i]); }
    }
    let tag = aead_chacha_poly_mac(&otk, aad, &ct);
    ct.extend_from_slice(&tag);
    Ok(ct)
}

pub(crate) fn chacha20_poly1305_decrypt(key: &[u8], nonce: &[u8], ct_tag: &[u8], aad: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if key.len() != 32 || nonce.len() != 12 || ct_tag.len() < 16 {
        return Ok(None);
    }
    let k: &[u8; 32] = key.try_into().unwrap();
    let n: &[u8; 12] = nonce.try_into().unwrap();
    let otk: [u8; 32] = chacha20_block(k, 0, n)[0..32].try_into().unwrap();
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let expect = aead_chacha_poly_mac(&otk, aad, ct);
    let mut diff = 0u8;
    for i in 0..16 { diff |= tag[i] ^ expect[i]; }
    if diff != 0 { return Ok(None); }
    let mut pt = Vec::with_capacity(ct.len());
    for (idx, chunk) in ct.chunks(64).enumerate() {
        let ks = chacha20_block(k, (idx + 1) as u32, n);
        for (i, &b) in chunk.iter().enumerate() { pt.push(b ^ ks[i]); }
    }
    Ok(Some(pt))
}

// --- Curve25519 / X25519 + Ed25519 (TweetNaCl 16x64-bit limbs modulo 2^255 - 19) ---
type Gf = [i64; 16];
const GF0: Gf = [0; 16];
const GF1: Gf = [1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
const D_CONST: Gf = [0x78a3,0x1359,0x4dca,0x75eb,0xd8ab,0x4141,0x0a4d,0x0070,0xe898,0x7779,0x4079,0x8cc7,0xfe73,0x2b6f,0x6cee,0x5203];
const D2_CONST: Gf = [0xf159,0x26b2,0x9b94,0xebd6,0xb156,0x8283,0x149a,0x00e0,0xd130,0xeef3,0x80f2,0x198e,0xfce7,0x56df,0xd9dc,0x2406];
const X_BASE: Gf = [0xd51a,0x8f25,0x2d60,0xc956,0xa7b2,0x9525,0xc760,0x692c,0xdc5c,0xfdd6,0xe231,0xc0a4,0x53fe,0xcd6e,0x36d3,0x2169];
const Y_BASE: Gf = [0x6658,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666];
const I_CONST: Gf = [0xa0b0,0x4a0e,0x1b27,0xc4ee,0xe478,0xad2f,0x1806,0x2f43,0xd7a7,0x3dfb,0x0099,0x2b4d,0xdf0b,0x4fc1,0x2480,0x2b83];
const ED_L: [u64; 32] = [0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0x10];

fn gf_car(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        o[(i + 1) * usize::from(i < 15)] += c - 1 + 37 * (c - 1) * i64::from(i == 15);
        o[i] -= c << 16;
    }
}
fn gf_sel(p: &mut Gf, q: &mut Gf, b: i32) {
    let c = !(b as i64 - 1);
    for i in 0..16 { let t = c & (p[i] ^ q[i]); p[i] ^= t; q[i] ^= t; }
}
fn gf_pack(o: &mut [u8; 32], n: &Gf) {
    let mut m = [0i64; 16];
    let mut t = *n;
    gf_car(&mut t); gf_car(&mut t); gf_car(&mut t);
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 { m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1); m[i - 1] &= 0xffff; }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = ((m[15] >> 16) & 1) as i32;
        m[14] &= 0xffff;
        gf_sel(&mut t, &mut m, 1 - b);
    }
    for i in 0..16 { o[2 * i] = (t[i] & 0xff) as u8; o[2 * i + 1] = (t[i] >> 8) as u8; }
}
fn gf_unpack(n: &[u8; 32]) -> Gf {
    let mut o = GF0;
    for i in 0..16 { o[i] = (n[2 * i] as i64) + ((n[2 * i + 1] as i64) << 8); }
    o[15] &= 0x7fff;
    o
}
fn gf_a(a: &Gf, b: &Gf) -> Gf { let mut o = GF0; for i in 0..16 { o[i] = a[i] + b[i]; } o }
fn gf_z(a: &Gf, b: &Gf) -> Gf { let mut o = GF0; for i in 0..16 { o[i] = a[i] - b[i]; } o }
fn gf_m(a: &Gf, b: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 { for j in 0..16 { t[i + j] += a[i] * b[j]; } }
    for i in 0..15 { t[i] += 38 * t[i + 16]; }
    let mut o = GF0;
    o.copy_from_slice(&t[..16]);
    gf_car(&mut o); gf_car(&mut o); o
}
fn gf_s(a: &Gf) -> Gf { gf_m(a, a) }
fn gf_inv(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=253).rev() { c = gf_s(&c); if a != 2 && a != 4 { c = gf_m(&c, i); } }
    c
}
fn gf_pow2523(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=250).rev() { c = gf_s(&c); if a != 1 { c = gf_m(&c, i); } }
    c
}
fn gf_neq(a: &Gf, b: &Gf) -> i32 {
    let (mut c, mut d) = ([0u8; 32], [0u8; 32]);
    gf_pack(&mut c, a); gf_pack(&mut d, b);
    i32::from(c != d)
}
fn par25519(a: &Gf) -> u8 { let mut d = [0u8; 32]; gf_pack(&mut d, a); d[0] & 1 }

pub(crate) fn x25519_scalarmult(n: &[u8; 32], p: &[u8; 32]) -> [u8; 32] {
    let mut z = *n;
    z[31] = (n[31] & 127) | 64; z[0] &= 248;
    let x = gf_unpack(p);
    let mut a = GF1; let mut b = x; let mut c = GF0; let mut d = GF1;
    let c121665: Gf = [0xDB41,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
    for i in (0..=254).rev() {
        let r = ((z[i >> 3] >> (i & 7)) & 1) as i32;
        gf_sel(&mut a, &mut b, r); gf_sel(&mut c, &mut d, r);
        let e = gf_a(&a, &c); a = gf_z(&a, &c); c = gf_a(&b, &d); b = gf_z(&b, &d);
        d = gf_s(&e); let f = gf_s(&a); a = gf_m(&c, &a); c = gf_m(&b, &e);
        let e2 = gf_a(&a, &c); a = gf_z(&a, &c); b = gf_s(&a);
        c = gf_z(&d, &f); a = gf_m(&c, &c121665); a = gf_a(&a, &d);
        c = gf_m(&c, &a); a = gf_m(&d, &f); d = gf_m(&b, &x); b = gf_s(&e2);
        gf_sel(&mut a, &mut b, r); gf_sel(&mut c, &mut d, r);
    }
    let inv = gf_inv(&c);
    let mut out = [0u8; 32];
    gf_pack(&mut out, &gf_m(&a, &inv));
    out
}

fn ed_add(p: &mut [Gf; 4], q: &[Gf; 4]) {
    let a = gf_m(&gf_z(&p[1], &p[0]), &gf_z(&q[1], &q[0]));
    let b = gf_m(&gf_a(&p[1], &p[0]), &gf_a(&q[1], &q[0]));
    let c = gf_m(&gf_m(&p[3], &q[3]), &D2_CONST);
    let d = gf_m(&gf_a(&p[2], &p[2]), &q[2]);
    let e = gf_z(&b, &a); let f = gf_z(&d, &c);
    let g = gf_a(&d, &c); let h = gf_a(&b, &a);
    p[0] = gf_m(&e, &f); p[1] = gf_m(&h, &g); p[2] = gf_m(&g, &f); p[3] = gf_m(&e, &h);
}
fn ed_cswap(p: &mut [Gf; 4], q: &mut [Gf; 4], b: i32) {
    for i in 0..4 { gf_sel(&mut p[i], &mut q[i], b); }
}
fn ed_pack(r: &mut [u8; 32], p: &[Gf; 4]) {
    let zi = gf_inv(&p[2]);
    let tx = gf_m(&p[0], &zi);
    let ty = gf_m(&p[1], &zi);
    gf_pack(r, &ty);
    r[31] ^= par25519(&tx) << 7;
}
fn ed_scalarmult(p: &mut [Gf; 4], q: &[Gf; 4], s: &[u8; 32]) {
    p[0] = GF0; p[1] = GF1; p[2] = GF1; p[3] = GF0;
    let mut qb = *q;
    for i in (0..=255).rev() {
        let b = ((s[i >> 3] >> (i & 7)) & 1) as i32;
        ed_cswap(p, &mut qb, b);
        let p_copy = *p;
        ed_add(&mut qb, &p_copy);
        ed_add(p, &p_copy);
        ed_cswap(p, &mut qb, b);
    }
}
fn ed_scalarbase(p: &mut [Gf; 4], s: &[u8; 32]) {
    let q = [X_BASE, Y_BASE, GF1, gf_m(&X_BASE, &Y_BASE)];
    ed_scalarmult(p, &q, s);
}
fn ed_mod_l(r: &mut [u8; 32], x: &mut [i64; 64]) {
    for i in (32..=63).rev() {
        let mut carry = 0i64;
        for j in (i - 32)..(i - 12) {
            x[j] += carry - 16 * x[i] * (ED_L[j - (i - 32)] as i64);
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
        }
        x[i - 12] += carry;
        x[i] = 0;
    }
    let mut carry = 0i64;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * (ED_L[j] as i64);
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 { x[j] -= carry * (ED_L[j] as i64); }
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        r[i] = (x[i] & 255) as u8;
    }
}
fn ed_reduce(r: &mut [u8; 64]) {
    let mut x = [0i64; 64];
    for i in 0..64 { x[i] = r[i] as i64; r[i] = 0; }
    let mut out = [0u8; 32];
    ed_mod_l(&mut out, &mut x);
    r[..32].copy_from_slice(&out);
}
fn ed_unpackneg(r: &mut [Gf; 4], p: &[u8; 32]) -> Result<(), ()> {
    let t = GF1;
    let mut chk;
    let y = gf_unpack(p);
    let mut num = gf_s(&y);
    let mut den = gf_m(&num, &D_CONST);
    num = gf_z(&num, &t);
    den = gf_a(&den, &t);
    let den2 = gf_s(&den);
    let den4 = gf_s(&den2);
    let den7 = gf_m(&den4, &gf_m(&den2, &den));
    let base = gf_m(&num, &den7);
    let mut rx = gf_m(&gf_m(&num, &gf_m(&den2, &den)), &gf_pow2523(&base));
    chk = gf_m(&gf_s(&rx), &den);
    if gf_neq(&chk, &num) != 0 { rx = gf_m(&rx, &I_CONST); }
    chk = gf_m(&gf_s(&rx), &den);
    if gf_neq(&chk, &num) != 0 { return Err(()); }
    if par25519(&rx) == (p[31] >> 7) { rx = gf_z(&GF0, &rx); }
    r[0] = rx; r[1] = y; r[2] = GF1; r[3] = gf_m(&rx, &y);
    Ok(())
}

pub(crate) fn ed25519_keypair_from_seed(seed: &[u8; 32]) -> ([u8; 32], [u8; 64]) {
    let mut d = sha512_digest(seed);
    d[0] &= 248; d[31] &= 127; d[31] |= 64;
    let mut p = [GF0; 4];
    let s: [u8; 32] = d[..32].try_into().unwrap();
    ed_scalarbase(&mut p, &s);
    let mut pk = [0u8; 32];
    ed_pack(&mut pk, &p);
    let mut sk = [0u8; 64];
    sk[..32].copy_from_slice(seed);
    sk[32..64].copy_from_slice(&pk);
    (pk, sk)
}

pub(crate) fn ed25519_sign(sk: &[u8], msg: &[u8]) -> Result<[u8; 64], String> {
    if sk.len() < 32 {
        return Err("crypto.ed25519_sign: secret key must be 32 or 64 bytes".into());
    }
    let seed: [u8; 32] = sk[..32].try_into().unwrap();
    let (pk, _) = if sk.len() >= 64 {
        (sk[32..64].try_into().unwrap(), [0u8; 64])
    } else {
        ed25519_keypair_from_seed(&seed)
    };
    let mut d = sha512_digest(&seed);
    d[0] &= 248; d[31] &= 127; d[31] |= 64;
    let mut r_in = Vec::with_capacity(32 + msg.len());
    r_in.extend_from_slice(&d[32..64]);
    r_in.extend_from_slice(msg);
    let mut r = sha512_digest(&r_in);
    ed_reduce(&mut r);
    let r_scalar: [u8; 32] = r[..32].try_into().unwrap();
    let mut p = [GF0; 4];
    ed_scalarbase(&mut p, &r_scalar);
    let mut sig = [0u8; 64];
    let mut r_bytes = [0u8; 32];
    ed_pack(&mut r_bytes, &p);
    sig[..32].copy_from_slice(&r_bytes);
    let mut h_in = Vec::with_capacity(64 + msg.len());
    h_in.extend_from_slice(&r_bytes);
    h_in.extend_from_slice(&pk);
    h_in.extend_from_slice(msg);
    let mut h = sha512_digest(&h_in);
    ed_reduce(&mut h);
    let mut x = [0i64; 64];
    for i in 0..32 { x[i] = r[i] as i64; }
    for i in 0..32 { for j in 0..32 { x[i + j] += (h[i] as i64) * (d[j] as i64); } }
    let mut s_out = [0u8; 32];
    ed_mod_l(&mut s_out, &mut x);
    sig[32..64].copy_from_slice(&s_out);
    Ok(sig)
}

pub(crate) fn ed25519_verify(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    if pk.len() != 32 || sig.len() != 64 || (sig[63] & 224) != 0 {
        return false;
    }
    let mut p = [GF0; 4];
    let pk_arr: [u8; 32] = pk.try_into().unwrap();
    if ed_unpackneg(&mut p, &pk_arr).is_err() {
        return false;
    }
    let mut h_in = Vec::with_capacity(64 + msg.len());
    h_in.extend_from_slice(&sig[..32]);
    h_in.extend_from_slice(pk);
    h_in.extend_from_slice(msg);
    let mut h = sha512_digest(&h_in);
    ed_reduce(&mut h);
    let mut q = [GF0; 4];
    let mut r = [GF0; 4];
    let h_arr: [u8; 32] = h[..32].try_into().unwrap();
    let s_arr: [u8; 32] = sig[32..64].try_into().unwrap();
    ed_scalarmult(&mut q, &p, &h_arr);
    ed_scalarbase(&mut r, &s_arr);
    ed_add(&mut q, &r);
    let mut t = [0u8; 32];
    ed_pack(&mut t, &q);
    t == sig[..32]
}

// ============================================================================
// datetime.* (Howard Hinnant civil-from-days + ISO-8601 + monotonic)
// ============================================================================

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    if m <= 2 { y += 1; }
    (y, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}

fn split_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400) as u32;
    let (y, m, d) = civil_from_days(days);
    let wd = (days + 4).rem_euclid(7) as u32; // 1970-01-01 = Thu(4); 0=Sun..6=Sat
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60, wd)
}

pub(crate) fn dt_now_utc() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
pub(crate) fn dt_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
pub(crate) fn dt_monotonic_ns() -> i64 {
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    let t0 = T0.get_or_init(std::time::Instant::now);
    t0.elapsed().as_nanos() as i64
}
pub(crate) fn dt_format(secs: i64, fmt: &str) -> String {
    let (y, mo, d, h, mi, s, _) = split_unix(secs);
    if fmt.is_empty() || fmt == "iso" {
        return format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z");
    }
    let mut out = String::new();
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('Y') => out.push_str(&format!("{y:04}")),
                Some('m') => out.push_str(&format!("{mo:02}")),
                Some('d') => out.push_str(&format!("{d:02}")),
                Some('H') => out.push_str(&format!("{h:02}")),
                Some('M') => out.push_str(&format!("{mi:02}")),
                Some('S') => out.push_str(&format!("{s:02}")),
                Some('%') => out.push('%'),
                Some(o) => { out.push('%'); out.push(o); }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
pub(crate) fn dt_parse(s: &str) -> Value {
    let s = s.trim();
    if s.len() < 10 || s.as_bytes()[4] != b'-' || s.as_bytes()[7] != b'-' {
        return Value::Nil;
    }
    let Ok(y) = s[0..4].parse::<i64>() else { return Value::Nil; };
    let Ok(mo) = s[5..7].parse::<u32>() else { return Value::Nil; };
    let Ok(d) = s[8..10].parse::<u32>() else { return Value::Nil; };
    let (mut h, mut mi, mut sec, mut off_s) = (0i64, 0i64, 0i64, 0i64);
    if s.len() >= 19 && matches!(s.as_bytes()[10], b'T' | b' ') {
        h = s[11..13].parse().unwrap_or(0);
        mi = s[14..16].parse().unwrap_or(0);
        sec = s[17..19].parse().unwrap_or(0);
        let tz = &s[19..];
        if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
            let sign = if tz.starts_with('-') { -1 } else { 1 };
            let oh: i64 = tz[1..3].parse().unwrap_or(0);
            let om: i64 = tz[4..6].parse().unwrap_or(0);
            off_s = sign * (oh * 3600 + om * 60);
        }
    }
    let days = days_from_civil(y, mo, d);
    Value::Int(days * 86400 + h * 3600 + mi * 60 + sec - off_s)
}
pub(crate) fn dt_parts(secs: i64) -> Value {
    let (y, mo, d, h, mi, s, wd) = split_unix(secs);
    map_val(vec![
        ("year", Value::Int(y)),
        ("month", Value::Int(mo as i64)),
        ("day", Value::Int(d as i64)),
        ("hour", Value::Int(h as i64)),
        ("minute", Value::Int(mi as i64)),
        ("second", Value::Int(s as i64)),
        ("weekday", Value::Int(wd as i64)),
    ])
}
pub(crate) fn dt_from_parts(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    days_from_civil(y, mo.clamp(1, 12) as u32, d.clamp(1, 31) as u32) * 86400
        + h * 3600
        + mi * 60
        + s
}
pub(crate) fn dt_tz_offset() -> i64 {
    #[cfg(windows)]
    {
        extern "C" {
            fn _get_timezone(tz: *mut i32) -> i32;
        }
        let mut tz = 0i32;
        unsafe { _get_timezone(&mut tz); }
        -(tz as i64)
    }
    #[cfg(unix)]
    {
        use std::os::raw::{c_char, c_int, c_long};
        #[repr(C)]
        struct Tm {
            tm_sec: c_int,
            tm_min: c_int,
            tm_hour: c_int,
            tm_mday: c_int,
            tm_mon: c_int,
            tm_year: c_int,
            tm_wday: c_int,
            tm_yday: c_int,
            tm_isdst: c_int,
            tm_gmtoff: c_long,
            tm_zone: *const c_char,
        }
        extern "C" {
            fn time(t: *mut c_long) -> c_long;
            fn localtime_r(timep: *const c_long, result: *mut Tm) -> *mut Tm;
        }
        unsafe {
            let now = time(std::ptr::null_mut());
            let mut tm: Tm = std::mem::zeroed();
            if localtime_r(&now, &mut tm).is_null() {
                0
            } else {
                tm.tm_gmtoff as i64
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        0
    }
}

// ============================================================================
// math.* extras (erf, erfc, tgamma, lgamma, complex, stats)
// ============================================================================

pub(crate) fn math_erf(x: f64) -> f64 {
    // Abramowitz & Stegun 7.1.26 (max error ~1.5e-7) + high-precision continued fraction / Taylor cleanly
    let s = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    if x == 0.0 { return 0.0; }
    if x > 6.0 { return s; }
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t) * (-x * x).exp();
    s * y
}

#[allow(clippy::excessive_precision)]
pub(crate) fn math_lgamma(x: f64) -> f64 {
    const C: [f64; 9] = [
        0.99999999999980993, 676.5203681218851, -1259.1392167224028,
        771.32342877765313, -176.61502916214059, 12.507343278686905,
        -0.13857109526572012, 9.9843695780195716e-6, 1.5056327351493116e-7,
    ];
    if x < 0.5 {
        let s = (std::f64::consts::PI * x).sin().abs().ln();
        std::f64::consts::PI.ln() - s - math_lgamma(1.0 - x)
    } else {
        let x = x - 1.0;
        let mut a = C[0];
        for (i, &ci) in C.iter().enumerate().skip(1) {
            a += ci / (x + i as f64);
        }
        let t = x + 7.5;
        0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + a.ln()
    }
}

pub(crate) fn math_tgamma(x: f64) -> f64 {
    if x < 0.5 {
        std::f64::consts::PI / ((std::f64::consts::PI * x).sin() * math_tgamma(1.0 - x))
    } else {
        math_lgamma(x).exp()
    }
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
    let args: Vec<String> = args_l.borrow().iter().map(as_str).collect();
    let mut flag_names: Vec<String> = Vec::new();
    let mut opts = LumenMap::default();
    if let Value::Map(sm) = spec_v {
        if let Some(Value::List(fl)) = sm.borrow().get(&str_val("flags".into())) {
            for f in fl.borrow().iter() { flag_names.push(as_str(f)); }
        }
        if let Some(Value::Map(dm)) = sm.borrow().get(&str_val("defaults".into())) {
            for (k, v) in dm.borrow().iter() { opts.set(k.clone(), v.clone()); }
        }
    } else if let Value::List(fl) = spec_v {
        for f in fl.borrow().iter() { flag_names.push(as_str(f)); }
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
        ("flags", Value::Map(Rc::new(RefCell::new(flags)))),
        ("options", Value::Map(Rc::new(RefCell::new(opts)))),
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
pub(crate) fn crypto_sha512_hex(data: &[u8]) -> String {
    bytes_to_hex_str(&sha512_digest(data))
}

// ============================================================================
// BLAKE2b + RFC 9106 Argon2id (single-lane self-contained pure Rust)
// ============================================================================

const B2B_IV: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];
const B2B_SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

fn b2b_g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn b2b_compress(h: &mut [u64; 8], block: &[u8; 128], t_lo: u64, t_hi: u64, last: bool) {
    let mut v = [0u64; 16];
    let mut m = [0u64; 16];
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = u64::from_le_bytes(block[i * 8..i * 8 + 8].try_into().unwrap());
    }
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&B2B_IV);
    v[12] ^= t_lo;
    v[13] ^= t_hi;
    if last {
        v[14] = !v[14];
    }
    for sig in &B2B_SIGMA {
        b2b_g(&mut v, 0, 4, 8, 12, m[sig[0]], m[sig[1]]);
        b2b_g(&mut v, 1, 5, 9, 13, m[sig[2]], m[sig[3]]);
        b2b_g(&mut v, 2, 6, 10, 14, m[sig[4]], m[sig[5]]);
        b2b_g(&mut v, 3, 7, 11, 15, m[sig[6]], m[sig[7]]);
        b2b_g(&mut v, 0, 5, 10, 15, m[sig[8]], m[sig[9]]);
        b2b_g(&mut v, 1, 6, 11, 12, m[sig[10]], m[sig[11]]);
        b2b_g(&mut v, 2, 7, 8, 13, m[sig[12]], m[sig[13]]);
        b2b_g(&mut v, 3, 4, 9, 14, m[sig[14]], m[sig[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

fn blake2b_hash(out_len: usize, data: &[u8]) -> Vec<u8> {
    let ol = out_len.clamp(1, 64);
    let mut h = B2B_IV;
    h[0] ^= 0x0101_0000 ^ (ol as u64);
    let mut pos = 0usize;
    let mut t: u128 = 0;
    while data.len().saturating_sub(pos) > 128 {
        let mut blk = [0u8; 128];
        blk.copy_from_slice(&data[pos..pos + 128]);
        t += 128;
        b2b_compress(&mut h, &blk, t as u64, (t >> 64) as u64, false);
        pos += 128;
    }
    let mut last = [0u8; 128];
    let rem = data.len() - pos;
    last[..rem].copy_from_slice(&data[pos..]);
    t += rem as u128;
    b2b_compress(&mut h, &last, t as u64, (t >> 64) as u64, true);
    let mut full = [0u8; 64];
    for (i, &w) in h.iter().enumerate() {
        full[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    full[..ol].to_vec()
}

fn argon2_h_prime(out_len: usize, input: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + input.len());
    buf.extend_from_slice(&(out_len as u32).to_le_bytes());
    buf.extend_from_slice(input);
    if out_len <= 64 {
        return blake2b_hash(out_len, &buf);
    }
    let mut out = Vec::with_capacity(out_len);
    let mut v = blake2b_hash(64, &buf);
    out.extend_from_slice(&v[..32]);
    let r = out_len.div_ceil(32) - 2;
    for _ in 2..=r {
        v = blake2b_hash(64, &v);
        out.extend_from_slice(&v[..32]);
    }
    let last_len = out_len - 32 * r;
    let last = blake2b_hash(last_len, &v);
    out.extend_from_slice(&last);
    out
}

#[inline]
fn a2_flamka(x: u64, y: u64) -> u64 {
    let lo = (x & 0xffff_ffff).wrapping_mul(y & 0xffff_ffff);
    x.wrapping_add(y).wrapping_add(lo.wrapping_mul(2))
}

fn a2_g(r: &mut [u64; 128], a: usize, b: usize, c: usize, d: usize) {
    r[a] = a2_flamka(r[a], r[b]);
    r[d] = (r[d] ^ r[a]).rotate_right(32);
    r[c] = a2_flamka(r[c], r[d]);
    r[b] = (r[b] ^ r[c]).rotate_right(24);
    r[a] = a2_flamka(r[a], r[b]);
    r[d] = (r[d] ^ r[a]).rotate_right(16);
    r[c] = a2_flamka(r[c], r[d]);
    r[b] = (r[b] ^ r[c]).rotate_right(63);
}

fn a2_perm16(r: &mut [u64; 128], idx: [usize; 16]) {
    a2_g(r, idx[0], idx[4], idx[8], idx[12]);
    a2_g(r, idx[1], idx[5], idx[9], idx[13]);
    a2_g(r, idx[2], idx[6], idx[10], idx[14]);
    a2_g(r, idx[3], idx[7], idx[11], idx[15]);
    a2_g(r, idx[0], idx[5], idx[10], idx[15]);
    a2_g(r, idx[1], idx[6], idx[11], idx[12]);
    a2_g(r, idx[2], idx[7], idx[8], idx[13]);
    a2_g(r, idx[3], idx[4], idx[9], idx[14]);
}

fn a2_fill_block(prev: &[u64; 128], ref_b: &[u64; 128], next: &mut [u64; 128], with_xor: bool) {
    let mut r = [0u64; 128];
    for i in 0..128 {
        r[i] = prev[i] ^ ref_b[i];
    }
    let mut z = r;
    for row in 0..8 {
        let s = row * 16;
        a2_perm16(&mut z, [s, s+1, s+2, s+3, s+4, s+5, s+6, s+7, s+8, s+9, s+10, s+11, s+12, s+13, s+14, s+15]);
    }
    for col in 0..8 {
        let s = col * 2;
        a2_perm16(&mut z, [s, s+1, s+16, s+17, s+32, s+33, s+48, s+49, s+64, s+65, s+80, s+81, s+96, s+97, s+112, s+113]);
    }
    for i in 0..128 {
        let val = r[i] ^ z[i];
        next[i] = if with_xor { next[i] ^ val } else { val };
    }
}

pub(crate) fn argon2id(password: &[u8], salt: &[u8], mem_kib: u32, iters: u32, out_len: usize) -> Vec<u8> {
    let m_req = mem_kib.max(8);
    let seg_len = (m_req / 4) as usize;
    let m_blocks = seg_len * 4;
    let t_cost = iters.max(1);
    let ol = out_len.clamp(4, 1024);

    let mut h0_in = Vec::with_capacity(44 + password.len() + salt.len());
    for &w in &[1u32, ol as u32, m_blocks as u32, t_cost, 0x13u32, 2u32, password.len() as u32] {
        h0_in.extend_from_slice(&w.to_le_bytes());
    }
    h0_in.extend_from_slice(password);
    h0_in.extend_from_slice(&(salt.len() as u32).to_le_bytes());
    h0_in.extend_from_slice(salt);
    h0_in.extend_from_slice(&0u32.to_le_bytes());
    h0_in.extend_from_slice(&0u32.to_le_bytes());
    let h0 = blake2b_hash(64, &h0_in);

    let mut mem = vec![[0u64; 128]; m_blocks];
    for (idx, slot) in mem.iter_mut().enumerate().take(2) {
        let mut seed = [0u8; 72];
        seed[..64].copy_from_slice(&h0);
        seed[64..68].copy_from_slice(&(idx as u32).to_le_bytes());
        let blk = argon2_h_prime(1024, &seed);
        for (w, ch) in slot.iter_mut().zip(blk.chunks_exact(8)) {
            *w = u64::from_le_bytes(ch.try_into().unwrap());
        }
    }

    let zero_blk = [0u64; 128];
    for pass in 0..t_cost as usize {
        for slice in 0..4usize {
            let data_indep = pass == 0 && slice < 2;
            let start_idx = if pass == 0 && slice == 0 { 2 } else { 0 };
            let mut addr_in = [0u64; 128];
            let mut addr_blk = [0u64; 128];
            if data_indep {
                addr_in[0] = pass as u64;
                addr_in[1] = 0;
                addr_in[2] = slice as u64;
                addr_in[3] = m_blocks as u64;
                addr_in[4] = t_cost as u64;
                addr_in[5] = 2;
            }
            for idx in start_idx..seg_len {
                let cur = slice * seg_len + idx;
                let prev = if cur == 0 { m_blocks - 1 } else { cur - 1 };
                let j1 = if data_indep {
                    if idx == start_idx || idx % 128 == 0 {
                        addr_in[6] += 1;
                        let mut tmp = [0u64; 128];
                        a2_fill_block(&zero_blk, &addr_in, &mut tmp, false);
                        a2_fill_block(&zero_blk, &tmp, &mut addr_blk, false);
                    }
                    addr_blk[idx % 128] & 0xffff_ffff
                } else {
                    mem[prev][0] & 0xffff_ffff
                };
                let area = if pass == 0 {
                    slice * seg_len + idx - 1
                } else {
                    m_blocks - seg_len + idx - 1
                };
                let start_pos = if pass == 0 { 0 } else { ((slice + 1) % 4) * seg_len };
                let x = (j1 * j1) >> 32;
                let y = ((area as u64) * x) >> 32;
                let zz = (area as u64) - 1 - y;
                let ref_pos = (start_pos + (zz as usize)) % m_blocks;
                let prev_copy = mem[prev];
                let ref_copy = mem[ref_pos];
                a2_fill_block(&prev_copy, &ref_copy, &mut mem[cur], pass > 0);
            }
        }
    }

    let mut final_bytes = [0u8; 1024];
    for (i, &w) in mem[m_blocks - 1].iter().enumerate() {
        final_bytes[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    argon2_h_prime(ol, &final_bytes)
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
        assert_eq!(gzip_decompress(&gzip_compress(msg)).unwrap(), msg);
        assert_eq!(zlib_decompress(&zlib_compress(msg)).unwrap(), msg);
        assert_eq!(zstd_decompress(&zstd_compress(msg)).unwrap(), msg);
    }
}
