//! String methods of the interpreter and VM. They work on bytes, like
//! `lumen_rt`: only ASCII letters change case, and positions count bytes.

use super::*;
use crate::lstr::{find_bytes, LStr};

const NAMES: &[&str] = &[
    "len", "upper", "lower", "trim", "lstrip", "rstrip", "starts_with", "ends_with", "contains", "split", "find",
    "rfind", "replace", "capitalize", "swapcase", "title", "count", "join", "repeat", "ljust", "rjust", "center",
    "zfill", "words", "chars", "char_count", "splitlines", "rsplit", "partition", "rpartition",
    "isalnum", "isalpha", "isdigit", "islower", "isspace", "isupper",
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

/// `s` without the characters of `set` at its ends.
fn trim_of<'a>(mut s: &'a [u8], set: &LStr, start: bool, end: bool) -> &'a [u8] {
    let set = set.pieces();
    while let Some(c) = set.iter().find(|c| start && s.starts_with(c.as_bytes())) {
        s = &s[c.len()..];
    }
    while let Some(c) = set.iter().find(|c| end && s.ends_with(c.as_bytes())) {
        s = &s[..s.len() - c.len()];
    }
    s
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

/// The length of the line break at the start of `s`, 0 if there is none. The
/// breaks are those of Python's `str.splitlines`.
fn line_break(s: &[u8]) -> usize {
    match s {
        [b'\r', b'\n', ..] => 2,
        [b'\n' | b'\r' | 0x0b | 0x0c | 0x1c..=0x1e, ..] => 1,
        [0xc2, 0x85, ..] => 2,
        [0xe2, 0x80, 0xa8 | 0xa9, ..] => 3,
        _ => 0,
    }
}

fn split_lines(s: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < s.len() {
        let n = line_break(&s[at..]);
        if n == 0 {
            at += 1;
            continue;
        }
        lines.push(&s[start..at]);
        at += n;
        start = at;
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// The parts of `s` between `sep`, at most `max` cuts from the left, or from
/// the right with `from_right`. A negative `max` is no limit.
fn split_at_most<'a>(s: &'a [u8], sep: &[u8], max: i64, from_right: bool) -> Vec<&'a [u8]> {
    let mut left = usize::try_from(max).unwrap_or(usize::MAX);
    let mut parts = Vec::new();
    if sep.is_empty() {
        return vec![s];
    }
    if from_right {
        let mut end = s.len();
        let mut at = s.len();
        while left > 0 && at >= sep.len() {
            if s[at - sep.len()..at] == *sep {
                parts.push(&s[at..end]);
                at -= sep.len();
                end = at;
                left -= 1;
            } else {
                at -= 1;
            }
        }
        parts.push(&s[..end]);
        parts.reverse();
    } else {
        let mut from = 0;
        for at in matches(s, sep).take(left) {
            parts.push(&s[from..at]);
            from = at + sep.len();
        }
        parts.push(&s[from..]);
    }
    parts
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
        "trim" | "lstrip" | "rstrip" => {
            let (start, end) = (name != "rstrip", name != "lstrip");
            let kept = if args.is_empty() { trim(s, start, end) } else { trim_of(s, &LStr::from(sub(0)?.to_vec()), start, end) };
            new(kept.to_vec())
        }
        "starts_with" => Value::Bool(s.starts_with(sub(0)?)),
        "ends_with" => Value::Bool(s.ends_with(sub(0)?)),
        "contains" => Value::Bool(find_bytes(s, sub(0)?, 0).is_some()),
        "words" => {
            let words = s.split(is_space).filter(|w| !w.is_empty());
            Value::new_list(words.map(|w| new(w.to_vec())).collect())
        }
        "chars" => Value::new_list(text.pieces().into_iter().map(Value::text).collect()),
        "char_count" => Value::Int(text.pieces().len() as i64),
        "splitlines" => Value::new_list(split_lines(s).into_iter().map(|p| new(p.to_vec())).collect()),
        "split" | "rsplit" => {
            let max = if args.len() > 1 { int(1, "the number of splits must be an int")? } else { -1 };
            let parts = split_at_most(s, sub(0)?, max, name == "rsplit");
            Value::new_list(parts.into_iter().map(|p| new(p.to_vec())).collect())
        }
        "partition" | "rpartition" => {
            let sep = sub(0)?;
            if sep.is_empty() {
                return Err(format!("{name}: the separator is empty; give at least one character"));
            }
            let at = if name == "partition" {
                find_bytes(s, sep, 0)
            } else {
                s.windows(sep.len()).rposition(|w| w == sep)
            };
            let (before, found, after) = match at {
                Some(at) => (&s[..at], sep, &s[at + sep.len()..]),
                None if name == "partition" => (s, &s[..0], &s[..0]),
                None => (&s[..0], &s[..0], s),
            };
            Value::new_list([before, found, after].into_iter().map(|p| new(p.to_vec())).collect())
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
        // As in Python for ASCII text: false for "", and a letter outside ASCII
        // is no letter here, as for `upper`.
        "isalnum" => Value::Bool(!s.is_empty() && s.iter().all(u8::is_ascii_alphanumeric)),
        "isalpha" => Value::Bool(!s.is_empty() && s.iter().all(u8::is_ascii_alphabetic)),
        "isdigit" => Value::Bool(!s.is_empty() && s.iter().all(u8::is_ascii_digit)),
        "isspace" => Value::Bool(!s.is_empty() && s.iter().all(is_space)),
        "islower" => Value::Bool(s.iter().any(u8::is_ascii_lowercase) && !s.iter().any(u8::is_ascii_uppercase)),
        "isupper" => Value::Bool(s.iter().any(u8::is_ascii_uppercase) && !s.iter().any(u8::is_ascii_lowercase)),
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
        "repeat" => {
            new(sequences::repeat_text(s, int(0, "repeat arg must be an int")?)?)
        }
        "ljust" | "rjust" | "center" | "zfill" => {
            let width = int(0, "pad width must be an int")?;
            let pad = width.saturating_sub(s.len() as i64).max(0) as usize;
            let left = match name {
                "ljust" => 0,
                "center" => pad / 2,
                _ => pad,
            };
            let fill = if name == "zfill" { b'0' } else { b' ' };
            let mut out = with_room(s.len() + pad, "padded string too large")?;
            out.resize(left, fill);
            out.extend_from_slice(s);
            out.resize(s.len() + pad, fill);
            new(out)
        }
        _ => return Ok(None),
    }))
}

/// An empty string with room for `size` bytes, or the error `message` when
/// there is not that much memory.
pub(super) fn with_room(size: usize, message: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|_| message)?;
    Ok(out)
}

/// `ord(s)`, `chr(n)` and `byte(n)`. `ord` gives the code point of the first
/// character. A string that starts with another byte, such as `s[i]` inside a
/// character, gives that byte.
pub(crate) fn code(name: &str, arg: Option<&Value>) -> Result<Value, String> {
    match (name, arg) {
        ("ord", Some(Value::Str(s))) => {
            let first = s.pieces().into_iter().next();
            let c = first.as_ref().and_then(|p| p.as_utf8()).and_then(|p| p.chars().next());
            let byte = || s.as_bytes().first().copied().map_or(0, i64::from);
            Ok(Value::Int(c.map_or_else(byte, |c| c as i64)))
        }
        ("chr", Some(Value::Int(n))) => match u32::try_from(*n).ok().and_then(char::from_u32) {
            Some(c) => Ok(Value::text(c.to_string())),
            None => Err(format!("chr({n}): not a code point; give 0 to 0x10FFFF, outside 0xD800 to 0xDFFF")),
        },
        ("byte", Some(Value::Int(n))) => match u8::try_from(*n) {
            Ok(b) => Ok(Value::text(vec![b])),
            Err(_) => Err(format!("byte({n}): give 0 to 255, or use chr(n) for a character")),
        },
        ("ord", _) => Err("ord() takes a string".into()),
        _ => Err(format!("{name}() takes an int")),
    }
}
