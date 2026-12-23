//! CSV, TOML, YAML, XML and MessagePack.

use super::*;

pub(crate) fn csv_parse(b: &[u8]) -> Value {
    let mut rows: Vec<Value> = Vec::new();
    let mut row: Vec<Value> = Vec::new();
    let mut field: Vec<u8> = Vec::new();
    // A last row without a line end counts as soon as it has a field, also an
    // empty one in quotes.
    let mut started = false;
    let mut in_quotes = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_quotes {
            if c == b'"' {
                if i + 1 < b.len() && b[i + 1] == b'"' {
                    field.push(b'"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            field.push(c);
            i += 1;
        } else {
            match c {
                b'"' if field.is_empty() => {
                    in_quotes = true;
                    started = true;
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
                    started = false;
                    i += 1;
                }
                _ => {
                    field.push(c);
                    i += 1;
                }
            }
        }
    }
    if started || !field.is_empty() || !row.is_empty() {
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

pub(super) fn strip_hash_comment(line: &str) -> &str {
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

pub(super) fn parse_scalar_val(raw: &str) -> Value {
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

pub(super) fn map_set_path(root: &Rc<RefCell<LumenMap>>, path: &[&str], key: &str, val: Value) {
    let mut cur = root.clone();
    for seg in path {
        let k = str_val((*seg).to_string());
        let next = cur.borrow().get(&k);
        let child = match next {
            Some(Value::Map(m)) => m,
            _ => {
                let m = Rc::new(RefCell::new(LumenMap::default()));
                crate::cycles::track_map(&m);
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
    crate::cycles::track_map(&root);
    let mut section: Vec<String> = Vec::new();
    // The names of the `[[list]]` headers seen so far.
    let mut lists: std::collections::HashSet<Vec<String>> = Default::default();
    for raw in text.lines() {
        let line = strip_hash_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = line[1..line.len() - 1].trim_matches(['[', ']', ' ']);
            section = inner.split('.').map(|p| p.trim().to_string()).collect();
            if line.starts_with("[[") && !lists.insert(section.clone()) {
                return Err(format!(
                    "encoding.toml_parse: a second '{line}' would replace the first; use toml.parse"
                ));
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|(_, v)| !v.trim().is_empty()) else {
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

pub(super) fn yaml_indent(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

pub(super) fn parse_yaml_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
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
                arr.push(Value::new_map(m));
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
    Value::new_map(map)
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

pub(super) fn xml_skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() {
        while *pos < b.len() && is_white(b[*pos]) {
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

/// White space as XML has it: a form feed is text.
fn is_white(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// `b` without the white space around it. (`trim_ascii` needs Rust 1.80.)
fn trim_bytes(b: &[u8]) -> &[u8] {
    let start = b.iter().position(|c| !is_white(*c)).unwrap_or(b.len());
    let end = b.iter().rposition(|c| !is_white(*c)).map_or(start, |i| i + 1);
    &b[start..end]
}

fn parse_xml_elem(b: &[u8], pos: &mut usize, depth: usize) -> Result<Value, String> {
    if depth > 256 {
        return Err("encoding.xml_parse: nested more than 256 deep".into());
    }
    xml_skip_ws(b, pos);
    if *pos >= b.len() || b[*pos] != b'<' {
        return Err("encoding.xml_parse: expected '<'".into());
    }
    *pos += 1;
    let tstart = *pos;
    while *pos < b.len() && !is_white(b[*pos]) && b[*pos] != b'>' && b[*pos] != b'/' {
        *pos += 1;
    }
    let tag = &b[tstart..*pos];
    let mut attrs = LumenMap::default();
    loop {
        while *pos < b.len() && is_white(b[*pos]) {
            *pos += 1;
        }
        if *pos >= b.len() {
            return Err("encoding.xml_parse: unexpected EOF".into());
        }
        if b[*pos..].starts_with(b"/>") {
            *pos += 2;
            return Ok(map_val(vec![
                ("tag", str_val(tag)),
                ("attrs", Value::new_map(attrs)),
                ("text", str_val(Vec::new())),
                ("children", list_val(Vec::new())),
            ]));
        }
        if b[*pos] == b'>' {
            *pos += 1;
            break;
        }
        let ks = *pos;
        while *pos < b.len() && b[*pos] != b'=' && !is_white(b[*pos]) && b[*pos] != b'>' {
            *pos += 1;
        }
        let k = &b[ks..*pos].to_vec();
        while *pos < b.len() && (is_white(b[*pos]) || b[*pos] == b'=') {
            *pos += 1;
        }
        let mut v = Vec::new();
        if *pos < b.len() && (b[*pos] == b'"' || b[*pos] == b'\'') {
            let q = b[*pos];
            *pos += 1;
            let vs = *pos;
            while *pos < b.len() && b[*pos] != q {
                *pos += 1;
            }
            v = b[vs..*pos].to_vec();
            if *pos < b.len() {
                *pos += 1;
            }
        }
        attrs.set(str_val(k), str_val(v));
    }
    let mut text: Vec<u8> = Vec::new();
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
            children.push(parse_xml_elem(b, pos, depth + 1)?);
        } else {
            let ts = *pos;
            while *pos < b.len() && b[*pos] != b'<' {
                *pos += 1;
            }
            let chunk = trim_bytes(&b[ts..*pos]);
            if !chunk.is_empty() {
                if !text.is_empty() {
                    text.push(b' ');
                }
                text.extend_from_slice(chunk);
            }
        }
    }
    Ok(map_val(vec![
        ("tag", str_val(tag)),
        ("attrs", Value::new_map(attrs)),
        ("text", str_val(text)),
        ("children", list_val(children)),
    ]))
}

pub(crate) fn xml_parse(text: &[u8]) -> Result<Value, String> {
    let mut pos = 0usize;
    parse_xml_elem(text, &mut pos, 0)
}

pub(super) fn mp_encode_val(v: &Value, out: &mut Vec<u8>) {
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

fn mp_decode_val(b: &[u8], pos: &mut usize, depth: usize) -> Result<Value, String> {
    if depth > 128 {
        return Err("encoding.msgpack_decode: nested more than 128 deep".into());
    }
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
    // A list or map holds at least one byte for each part.
    let count = |n: usize, pos: &usize| -> Result<usize, String> {
        if n > b.len() - *pos {
            return Err("encoding.msgpack_decode: truncated".into());
        }
        Ok(n)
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
        0xa0..=0xbf => Ok(str_val(take((tag & 0x1f) as usize, pos)?)),
        0xd9 => {
            let n = take(1, pos)?[0] as usize;
            Ok(str_val(take(n, pos)?))
        }
        0xda => {
            let n = u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize;
            Ok(str_val(take(n, pos)?))
        }
        0xdb => {
            let n = u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize;
            Ok(str_val(take(n, pos)?))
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
        0x90..=0x9f | 0xdc | 0xdd => {
            let n = match tag {
                0x90..=0x9f => (tag & 0x0f) as usize,
                0xdc => u16::from_be_bytes(take(2, pos)?.try_into().unwrap()) as usize,
                _ => u32::from_be_bytes(take(4, pos)?.try_into().unwrap()) as usize,
            };
            let n = count(n, pos)?;
            let mut v = Vec::with_capacity(n.min(65536));
            for _ in 0..n {
                v.push(mp_decode_val(b, pos, depth + 1)?);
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
            for _ in 0..count(n, pos)? {
                let k = mp_decode_val(b, pos, depth + 1)?;
                let val = mp_decode_val(b, pos, depth + 1)?;
                m.set(k, val);
            }
            Ok(Value::new_map(m))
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
    mp_decode_val(bytes, &mut pos, 0)
}
