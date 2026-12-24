//! `\xNN` in strings: one byte, which need not be a part of a UTF-8 character.
//!
//! The text of a string token is a Rust `String`. A byte from 0x80 on is kept in
//! it as a character from U+10FF80 to U+10FFFF, which Unicode leaves to private
//! use, and the parser turns it back into the byte. Such a character that stands
//! in the source itself is kept as its four bytes, so nothing is ambiguous.

use crate::lstr::LStr;

const BASE: u32 = 0x10FF00;

fn byte_of(c: char) -> Option<u8> {
    (c as u32).checked_sub(BASE).and_then(|b| u8::try_from(b).ok()).filter(|b| *b >= 0x80)
}

/// Adds the byte of a `\xNN` to the text of a token.
pub(crate) fn push_byte(text: &mut Vec<u8>, byte: u8) {
    match char::from_u32(BASE + u32::from(byte)) {
        Some(c) if byte >= 0x80 => text.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        _ => text.push(byte),
    }
}

/// Adds a character of the source to the text of a token.
pub(crate) fn push_char(text: &mut Vec<u8>, c: char) {
    let mut buffer = [0; 4];
    let encoded = c.encode_utf8(&mut buffer).as_bytes();
    if byte_of(c).is_some() {
        encoded.iter().for_each(|b| push_byte(text, *b));
    } else {
        text.extend_from_slice(encoded);
    }
}

pub(crate) fn has_bytes(text: &str) -> bool {
    text.chars().any(|c| byte_of(c).is_some())
}

/// The value of a string token.
pub(crate) fn value(text: &str) -> LStr {
    if !has_bytes(text) {
        return text.into();
    }
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        match byte_of(c) {
            Some(b) => out.push(b),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_private_characters_come_back() {
        let mut text = Vec::new();
        for b in [0x41, 0x80, 0xff] {
            push_byte(&mut text, b);
        }
        for c in ['é', '\u{10FF80}', '\u{10FFFF}'] {
            push_char(&mut text, c);
        }
        let text = String::from_utf8(text).unwrap();
        let expected = [&[0x41, 0x80, 0xff][..], "é\u{10FF80}\u{10FFFF}".as_bytes()].concat();
        assert_eq!(value(&text).as_bytes(), expected);
    }
}
