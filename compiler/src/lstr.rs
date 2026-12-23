//! Lumen's string value: any bytes, normally UTF-8 (LANG-57).
//!
//! A string can hold a piece of a character or binary data, as in native
//! code, so it is not a Rust `String`. It does not convert to `&str` by
//! itself: `text` replaces what is not UTF-8, which is right for names, paths
//! and messages, and `as_bytes` is right for everything that must keep data.

use std::borrow::{Borrow, Cow};
use std::fmt;

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LStr(Vec<u8>);

impl LStr {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    /// The text, with U+FFFD in place of bytes that are not UTF-8.
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }
    /// The text if all of it is UTF-8.
    pub fn as_utf8(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Its characters. A byte that belongs to none is a piece of its own.
    pub fn pieces(&self) -> Vec<LStr> {
        let mut out = Vec::with_capacity(self.0.len());
        let mut rest = self.as_bytes();
        loop {
            let (valid, broken) = match std::str::from_utf8(rest) {
                Ok(_) => (rest.len(), 0),
                Err(e) => (e.valid_up_to(), e.error_len().unwrap_or(rest.len() - e.valid_up_to())),
            };
            let (text, after) = rest.split_at(valid);
            out.extend(String::from_utf8_lossy(text).split_inclusive(|_: char| true).map(LStr::from));
            if after.is_empty() {
                return out;
            }
            out.extend(after[..broken].iter().map(|b| LStr(vec![*b])));
            rest = &after[broken..];
        }
    }
    /// `open`, the parts with a comma between them, and `close`.
    pub fn listing(open: &str, parts: &[LStr], close: &str) -> LStr {
        let mut out = open.as_bytes().to_vec();
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(b", ");
            }
            out.extend_from_slice(&p.0);
        }
        out.extend_from_slice(close.as_bytes());
        LStr(out)
    }
    /// The string in quotes, as it is printed inside a list.
    pub fn quoted(&self) -> LStr {
        LStr([b"\"", self.as_bytes(), b"\""].concat())
    }
    /// `key: value`
    pub fn entry(key: impl AsRef<[u8]>, value: &LStr) -> LStr {
        LStr([key.as_ref(), b": ", value.as_bytes()].concat())
    }
    pub fn concat(&self, other: &LStr) -> LStr {
        LStr([self.as_bytes(), other.as_bytes()].concat())
    }
    pub fn push_bytes(&mut self, more: &[u8]) {
        self.0.extend_from_slice(more);
    }
}

impl fmt::Display for LStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.text())
    }
}

/// Like the text it holds.
impl fmt::Debug for LStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.text(), f)
    }
}

impl From<String> for LStr {
    fn from(s: String) -> Self {
        LStr(s.into_bytes())
    }
}
impl From<&str> for LStr {
    fn from(s: &str) -> Self {
        LStr(s.as_bytes().to_vec())
    }
}
impl From<Vec<u8>> for LStr {
    fn from(bytes: Vec<u8>) -> Self {
        LStr(bytes)
    }
}
impl From<&[u8]> for LStr {
    fn from(bytes: &[u8]) -> Self {
        LStr(bytes.to_vec())
    }
}
impl From<&Vec<u8>> for LStr {
    fn from(bytes: &Vec<u8>) -> Self {
        LStr(bytes.clone())
    }
}
impl From<LStr> for Vec<u8> {
    fn from(s: LStr) -> Self {
        s.0
    }
}
impl AsRef<[u8]> for LStr {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
/// `Hash` and `Eq` of the bytes alone, so a map can be searched by bytes.
impl Borrow<[u8]> for LStr {
    fn borrow(&self) -> &[u8] {
        &self.0
    }
}
impl PartialEq<str> for LStr {
    fn eq(&self, other: &str) -> bool {
        self.0 == other.as_bytes()
    }
}
impl PartialEq<&str> for LStr {
    fn eq(&self, other: &&str) -> bool {
        self.0 == other.as_bytes()
    }
}

/// `print`: the parts with a space between them, and the end of the line.
pub fn print_line(parts: &[LStr]) {
    let mut line = parts.iter().map(LStr::as_bytes).collect::<Vec<_>>().join(&b' ');
    line.push(b'\n');
    write_stdout(&line);
}

/// Writes to standard output, in order with `print`.
pub fn write_stdout(data: &[u8]) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let result = match out.write_all(data) {
        // A Windows console takes text only.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            out.write_all(String::from_utf8_lossy(data).as_bytes())
        }
        other => other,
    };
    if let Err(e) = result {
        panic!("failed printing to stdout: {e}");
    }
}

/// Where `byte` first occurs. It looks at blocks, which the Rust compiler turns
/// into vector instructions.
fn position(hay: &[u8], byte: u8) -> Option<usize> {
    let blocks = hay.chunks_exact(32).take_while(|b| !b.iter().fold(false, |found, x| found | (*x == byte)));
    let skipped = blocks.count() * 32;
    hay[skipped..].iter().position(|x| *x == byte).map(|i| skipped + i)
}

/// Where `needle` first occurs in `hay` at or after `from`.
pub fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let rest = hay.get(from..)?;
    match needle {
        [] => Some(from),
        [b] => position(rest, *b).map(|i| from + i),
        // Skip to each place that has the first byte.
        [first, ..] => {
            let mut at = 0;
            loop {
                at += position(&rest[at..], *first)?;
                if rest[at..].starts_with(needle) {
                    return Some(from + at);
                }
                at += 1;
            }
        }
    }
}

/// The exact bytes of a raised string. Errors travel as `String`, which cannot
/// hold all of them; `catch` puts them back.
#[derive(Default, Clone)]
pub struct Raised(Option<LStr>);

impl Raised {
    /// Remember `message` and give the text that travels.
    pub fn raise(&mut self, message: LStr) -> String {
        let text = message.to_string();
        self.0 = message.as_utf8().is_none().then_some(message);
        text
    }

    /// The message of an error that arrives as `text`.
    pub fn catch(&mut self, text: String) -> LStr {
        self.0.take().filter(|message| message.text() == text).unwrap_or_else(|| text.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_characters_and_lone_bytes() {
        let s = LStr::from([b"a\xa9".as_slice(), "é😀".as_bytes(), b"\xf0\x9f"].concat());
        let pieces: Vec<Vec<u8>> = s.pieces().into_iter().map(Vec::from).collect();
        let want: Vec<Vec<u8>> =
            vec![b"a".to_vec(), vec![0xa9], "é".into(), "😀".into(), vec![0xf0], vec![0x9f]];
        assert_eq!(pieces, want);
        assert!(LStr::default().pieces().is_empty());
    }

    #[test]
    fn bytes_are_found_in_and_after_whole_blocks() {
        let mut hay = vec![b'a'; 100];
        hay[31] = b'x';
        hay[70] = b'x';
        hay[71] = b'y';
        assert_eq!(find_bytes(&hay, b"x", 0), Some(31));
        assert_eq!(find_bytes(&hay, b"x", 32), Some(70));
        assert_eq!(find_bytes(&hay, b"xy", 0), Some(70));
        assert_eq!(find_bytes(&hay, b"ya", 0), Some(71));
        assert_eq!(find_bytes(&hay, b"yx", 0), None);
        assert_eq!(find_bytes(&hay, b"", 100), Some(100));
        assert_eq!(find_bytes(&hay, b"a", 101), None);
    }
}
