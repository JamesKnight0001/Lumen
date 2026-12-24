//! The errors for a text that is not what a function reads: a number, a
//! pattern or a format. Each names the text and the way out.
//!
//! `runtime/lumen_rt/text.c` and `regex.c` hold the same texts for native
//! programs.
use crate::lstr::LStr;

/// Characters of the text that an error shows.
const SHOWN: usize = 40;

/// `text` in quotes. A long one is cut and ends in `...`.
pub(crate) fn shown(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    if text.chars().count() <= SHOWN {
        return format!("\"{text}\"");
    }
    let start: String = text.chars().take(SHOWN - 3).collect();
    format!("\"{start}...\"")
}

/// `text` without the spaces and line ends around it.
fn trimmed(text: &LStr) -> &[u8] {
    let space = |b: &u8| matches!(b, b' ' | b'\t'..=b'\r');
    let bytes = text.as_bytes();
    let start = bytes.iter().take_while(|b| space(b)).count();
    let end = bytes.iter().rev().take_while(|b| space(b)).count();
    bytes.get(start..bytes.len() - end).unwrap_or_default()
}

fn number<T: std::str::FromStr>(text: &[u8]) -> Option<T> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// `int(text)`
pub(crate) fn int(text: &LStr) -> Result<i64, String> {
    let text = trimmed(text);
    number(text).ok_or_else(|| {
        let digits = text.strip_prefix(b"-").or(text.strip_prefix(b"+")).unwrap_or(text);
        let hex = digits.strip_prefix(b"0x").or(digits.strip_prefix(b"0X")).unwrap_or_default();
        let why = if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
            "the number does not fit in 64 bits; use bigint"
        } else if !hex.is_empty() && hex.iter().all(u8::is_ascii_hexdigit) {
            "not a whole number; bigint.to_int(bigint.from_hex(s)) reads hex"
        } else if number::<f64>(text).is_some_and(f64::is_finite) {
            "not a whole number; int(float(s)) cuts the fraction"
        } else {
            "not a whole number"
        };
        format!("int({}): {why}", shown(text))
    })
}

/// `float(text)`
pub(crate) fn float(text: &LStr) -> Result<f64, String> {
    let text = trimmed(text);
    number(text).ok_or_else(|| format!("float({}): not a number", shown(text)))
}

/// `why` as the regex engine gives it.
pub(crate) fn pattern(pattern: &[u8], why: &str) -> String {
    format!("regex: {} is not a valid pattern: {why}", shown(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_is_cut_at_a_character() {
        assert_eq!(shown("é".repeat(40).as_bytes()), format!("\"{}\"", "é".repeat(40)));
        assert_eq!(shown("é".repeat(41).as_bytes()), format!("\"{}...\"", "é".repeat(37)));
    }

    #[test]
    fn numbers_ignore_the_spaces_around_them() {
        assert_eq!(int(&" 42\n".into()), Ok(42));
        assert_eq!(float(&"\t1.5 ".into()), Ok(1.5));
        assert!(int(&"4 2".into()).is_err());
        assert!(int(&"  ".into()).is_err());
    }
}
