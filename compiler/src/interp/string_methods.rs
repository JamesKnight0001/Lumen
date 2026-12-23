//! String methods of the interpreter and VM. They work on bytes, like
//! `lumen_rt`: only ASCII letters change case, and positions count bytes.

use super::*;
use crate::lstr::{find_bytes, LStr};

const NAMES: &[&str] = &[
    "len", "upper", "lower", "trim", "lstrip", "rstrip", "starts_with", "ends_with", "contains", "split", "find",
    "rfind", "replace", "capitalize", "swapcase", "title", "count", "join", "repeat", "ljust", "rjust", "center",
    "zfill", "words",
];

pub(crate) fn is_string_method(name: &str) -> bool {
    NAMES.contains(&name)
}

fn is_space(b: &u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn trim(s: &[u8], start: bool, end: bool) -> &[u8] {
    let from = if start { s.iter().position(|b| !is_space(b)).unwrap_or(s.len()) } else { 0 };
    let to = if end { s.iter().rposition(|b| !is_space(b)).map_or(from, |i| i + 1) } else { s.len() };
    &s[from..to]
}

/// Where each occurrence of `sub`, which is not empty, starts. They do not overlap.
fn matches<'a>(s: &'a [u8], sub: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = find_bytes(s, sub, from)?;
        from = at + sub.len();
        Some(at)
    })
}

fn find_from(s: &[u8], sub: &[u8], start: i64) -> i64 {
    let len = s.len() as i64;
    let start = if start < 0 { (start + len).max(0) } else { start };
    if start > len {
        return -1;
    }
    find_bytes(s, sub, start as usize).map_or(-1, |i| i as i64)
}

/// Calls method `name` of `text`. The caller has checked the number of arguments.
/// `None` means that strings have no such method.
pub(crate) fn string_method(text: &Rc<LStr>, name: &str, args: &[Value]) -> Result<Option<Value>, String> {
    let s = text.as_bytes();
    let sub = |i: usize| match args.get(i) {
        Some(Value::Str(v)) => Ok(v.as_bytes()),
        _ => Err(format!("{name} arg must be a string")),
    };
    let int = |i: usize, message: &str| match args.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(message.to_string()),
    };
    let new = |bytes: Vec<u8>| Value::text(bytes);
    Ok(Some(match name {
        "len" => Value::Int(s.len() as i64),
        "upper" => new(s.to_ascii_uppercase()),
        "lower" => new(s.to_ascii_lowercase()),
        "trim" => new(trim(s, true, true).to_vec()),
        "lstrip" => new(trim(s, true, false).to_vec()),
        "rstrip" => new(trim(s, false, true).to_vec()),
        "starts_with" => Value::Bool(s.starts_with(sub(0)?)),
        "ends_with" => Value::Bool(s.ends_with(sub(0)?)),
        "contains" => Value::Bool(find_bytes(s, sub(0)?, 0).is_some()),
        "words" => {
            let words = s.split(is_space).filter(|w| !w.is_empty());
            Value::new_list(words.map(|w| new(w.to_vec())).collect())
        }
        "split" => {
            let sep = sub(0)?;
            if sep.is_empty() {
                return Ok(Some(Value::new_list(vec![Value::Str(Rc::clone(text))])));
            }
            let mut parts = Vec::new();
            let mut from = 0;
            for at in matches(s, sep) {
                parts.push(new(s[from..at].to_vec()));
                from = at + sep.len();
            }
            parts.push(new(s[from..].to_vec()));
            Value::new_list(parts)
        }
        "find" => {
            let start = if args.len() > 1 { int(1, "find start must be an int")? } else { 0 };
            Value::Int(find_from(s, sub(0)?, start))
        }
        "rfind" => {
            let sub = sub(0)?;
            let last = s.len().checked_sub(sub.len());
            Value::Int(last.and_then(|l| (0..=l).rev().find(|&i| s[i..].starts_with(sub))).map_or(-1, |i| i as i64))
        }
        "replace" => {
            let (old, with) = (sub(0)?, sub(1)?);
            if old.is_empty() {
                return Ok(Some(Value::Str(Rc::clone(text))));
            }
            let mut out = Vec::with_capacity(s.len());
            let mut from = 0;
            for at in matches(s, old) {
                out.extend_from_slice(&s[from..at]);
                out.extend_from_slice(with);
                from = at + old.len();
            }
            out.extend_from_slice(&s[from..]);
            new(out)
        }
        "capitalize" => {
            let mut out = s.to_ascii_lowercase();
            if let Some(first) = out.first_mut() {
                first.make_ascii_uppercase();
            }
            new(out)
        }
        "swapcase" => {
            let swap = |b: &u8| if b.is_ascii_uppercase() { b.to_ascii_lowercase() } else { b.to_ascii_uppercase() };
            new(s.iter().map(swap).collect())
        }
        "title" => {
            let mut word_start = true;
            let letter = |b: &u8| {
                let out = if word_start { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() };
                word_start = is_space(b);
                out
            };
            new(s.iter().map(letter).collect())
        }
        "count" => {
            let sub = sub(0)?;
            Value::Int(if sub.is_empty() { 0 } else { matches(s, sub).count() as i64 })
        }
        "join" => match args.first() {
            Some(Value::List(items)) => Value::text(join_values(&items.borrow(), s)),
            _ => return Err("join arg must be a list".into()),
        },
        "repeat" => new(s.repeat(int(0, "repeat arg must be an int")?.max(0) as usize)),
        "ljust" | "rjust" | "center" | "zfill" => {
            let width = int(0, "pad width must be an int")?;
            let pad = (width - s.len() as i64).max(0) as usize;
            let left = match name {
                "ljust" => 0,
                "center" => pad / 2,
                _ => pad,
            };
            let fill = if name == "zfill" { b'0' } else { b' ' };
            let mut out = vec![fill; left];
            out.extend_from_slice(s);
            out.resize(s.len() + pad, fill);
            new(out)
        }
        _ => return Ok(None),
    }))
}
