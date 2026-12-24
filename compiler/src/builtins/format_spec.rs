//! Format specs, the part after `:` in `f"{price:>10,.2f}"`:
//! `[[fill]align][sign][#][0][width][, or _][.precision][type]`, as in Python.
//!
//! `runtime/lumen_rt/format.c` holds the same steps for native programs.
//! Width and precision count characters, and a string keeps its bytes.
use crate::interp::Value;

/// Digits after the point that a number can ask for.
const MAX_DIGITS: usize = 100;
const MAX_WIDTH: usize = 1 << 20;
const TYPES: &str = "dboxXeEfFgG%s";

struct Spec {
    fill: String,
    align: Option<char>,
    sign: char,
    prefix: bool,
    width: usize,
    group: Option<char>,
    precision: Option<usize>,
    kind: Option<char>,
}

impl Spec {
    fn parse(text: &str) -> Result<Spec, String> {
        let chars: Vec<char> = text.chars().collect();
        let at = |i: usize| chars.get(i).copied();
        let is_align = |c: Option<char>| matches!(c, Some('<' | '>' | '^' | '='));
        let mut spec = Spec {
            fill: " ".into(),
            align: None,
            sign: '-',
            prefix: false,
            width: 0,
            group: None,
            precision: None,
            kind: None,
        };
        let mut i = 0;
        let mut own_fill = false;
        if is_align(at(1)) {
            spec.fill = chars[0].to_string();
            spec.align = at(1);
            own_fill = true;
            i = 2;
        } else if is_align(at(0)) {
            spec.align = at(0);
            i = 1;
        }
        if let Some(sign @ ('+' | '-' | ' ')) = at(i) {
            spec.sign = sign;
            i += 1;
        }
        if at(i) == Some('#') {
            spec.prefix = true;
            i += 1;
        }
        if at(i) == Some('0') {
            if !own_fill {
                spec.fill = "0".into();
            }
            spec.align = spec.align.or(Some('='));
            i += 1;
        }
        let number = |i: &mut usize| {
            let mut n = 0usize;
            while let Some(d) = at(*i).and_then(|c| c.to_digit(10)) {
                n = n.saturating_mul(10).saturating_add(d as usize);
                *i += 1;
            }
            n
        };
        spec.width = number(&mut i);
        if let Some(group @ (',' | '_')) = at(i) {
            spec.group = Some(group);
            i += 1;
        }
        if at(i) == Some('.') && at(i + 1).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
            spec.precision = Some(number(&mut i));
        }
        spec.kind = at(i);
        let known = spec.kind.map_or(true, |c| TYPES.contains(c));
        if !known || i + 1 < chars.len() {
            let rest: String = chars[i..].iter().collect();
            return Err(format!("format '{text}': '{rest}' is not a type; use one of d b o x X e E f F g G % s"));
        }
        Ok(spec)
    }
}

/// A number as text: whether it is negative, `0x` and the like, and the rest.
struct Number {
    negative: bool,
    prefix: &'static str,
    digits: String,
}

fn integer(value: &Value) -> i64 {
    match value {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Float(x) => *x as i64,
        _ => 0,
    }
}

fn float(value: &Value) -> f64 {
    match value {
        Value::Float(x) => *x,
        other => integer(other) as f64,
    }
}

/// `1.50e+10`: two digits of exponent or more, as in C and Python.
fn scientific(x: f64, precision: usize) -> (String, i32) {
    let text = format!("{x:.precision$e}");
    let Some((digits, exponent)) = text.split_once('e') else {
        return (text, 0);
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    (digits.to_string(), exponent)
}

fn with_exponent(digits: &str, exponent: i32) -> String {
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{digits}e{sign}{:02}", exponent.abs())
}

fn without_trailing_zeros(digits: &str) -> &str {
    if digits.contains('.') {
        digits.trim_end_matches('0').trim_end_matches('.')
    } else {
        digits
    }
}

/// `g`: the shorter of the plain and the scientific form.
fn general(x: f64, precision: usize) -> String {
    let precision = precision.max(1);
    let (digits, exponent) = scientific(x, precision - 1);
    if exponent < -4 || exponent >= precision as i32 {
        return with_exponent(without_trailing_zeros(&digits), exponent);
    }
    let after_point = (precision as i32 - 1 - exponent) as usize;
    without_trailing_zeros(&format!("{x:.after_point$}")).to_string()
}

impl Number {
    fn new(value: &Value, spec: &Spec) -> Number {
        let bits = integer(value) as u64;
        let precision = spec.precision.unwrap_or(6).min(MAX_DIGITS);
        let (prefix, text) = match spec.kind {
            Some('d') => ("", integer(value).to_string()),
            Some('x') => ("0x", format!("{bits:x}")),
            Some('X') => ("0X", format!("{bits:X}")),
            Some('o') => ("0o", format!("{bits:o}")),
            Some('b') => ("0b", format!("{bits:b}")),
            Some(kind @ ('f' | 'F' | 'e' | 'E' | 'g' | 'G' | '%')) => {
                let x = float(value);
                let mut text = match kind {
                    'e' | 'E' | 'g' | 'G' if !x.is_finite() => x.to_string(),
                    'e' | 'E' => {
                        let (digits, exponent) = scientific(x, precision);
                        with_exponent(&digits, exponent)
                    }
                    'g' | 'G' => general(x, precision),
                    '%' => format!("{:.precision$}%", x * 100.0),
                    _ => format!("{x:.precision$}"),
                };
                if matches!(kind, 'E' | 'G') && x.is_finite() {
                    text = text.to_uppercase();
                }
                ("", text)
            }
            _ if spec.precision.is_some() => ("", format!("{:.precision$}", float(value))),
            _ => ("", value.to_string()),
        };
        let digits = text.strip_prefix('-').unwrap_or(&text);
        Number {
            negative: digits.len() < text.len(),
            prefix: if spec.prefix { prefix } else { "" },
            digits: digits.to_string(),
        }
    }

    /// Put `separator` between groups of the digits before the point. Zeros
    /// in front, up to `width` characters in all, get separators too.
    fn group(&mut self, separator: char, size: usize, width: usize) {
        let whole = if size == 4 {
            self.digits.len()
        } else {
            self.digits.bytes().take_while(u8::is_ascii_digit).count()
        };
        if whole == 0 {
            return;
        }
        let rest = self.digits.split_off(whole);
        let mut width = width.saturating_sub(rest.len());
        let digits = self.digits.as_bytes();
        let mut left = digits.len();
        let mut reversed = Vec::new();
        loop {
            let group = size.min(left.max(width).max(1));
            for _ in 0..group {
                if left > 0 {
                    left -= 1;
                    reversed.push(digits[left]);
                } else {
                    reversed.push(b'0');
                }
            }
            width = width.saturating_sub(group);
            if left == 0 && width == 0 {
                break;
            }
            width = width.saturating_sub(1);
            reversed.push(separator as u8);
        }
        self.digits = reversed.iter().rev().map(|&b| b as char).chain(rest.chars()).collect();
    }
}

fn characters(text: &[u8]) -> usize {
    text.iter().filter(|&&b| b & 0xC0 != 0x80).count()
}

/// The first `count` characters.
fn first_characters(text: &[u8], count: usize) -> &[u8] {
    let mut starts = text.iter().enumerate().filter(|(_, &b)| b & 0xC0 != 0x80);
    match starts.nth(count) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// The error of a wrong spec, for the parser.
pub(crate) fn check(text: &str) -> Result<(), String> {
    Spec::parse(text).map(|_| ())
}

pub(super) fn apply(value: &Value, text: &str) -> Result<Value, String> {
    let spec = Spec::parse(text)?;
    if spec.width > MAX_WIDTH {
        return Err(format!("format '{text}': the width can be at most {MAX_WIDTH}"));
    }
    let needs_number = matches!(
        spec.kind,
        Some('d' | 'x' | 'X' | 'o' | 'b' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G' | '%')
    );
    let is_number = matches!(value, Value::Int(_) | Value::Float(_));
    if needs_number && !is_number && !matches!(value, Value::Bool(_)) {
        return Err(format!("format '{text}' needs a number"));
    }

    if matches!((spec.kind, value), (Some('d' | 'x' | 'X' | 'o' | 'b'), Value::Float(_))) {
        return Err(format!("format '{text}' needs a whole number; use int(x), or .0f to round"));
    }

    // What stands in front of the padding of `=`, and what comes after it.
    let mut front = String::new();
    let mut body = Vec::new();
    if is_number || needs_number {
        let mut number = Number::new(value, &spec);
        if number.negative {
            front.push('-');
        } else if spec.sign != '-' {
            front.push(spec.sign);
        }
        front.push_str(number.prefix);
        if let Some(separator) = spec.group {
            let size = if matches!(spec.kind, Some('x' | 'X' | 'o' | 'b')) { 4 } else { 3 };
            let zeros = spec.align == Some('=') && spec.fill == "0";
            let width = if zeros { spec.width.saturating_sub(front.len()) } else { 0 };
            number.group(separator, size, width);
        }
        body.extend_from_slice(number.digits.as_bytes());
    } else {
        value.write_to(&mut body);
        if let Some(count) = spec.precision {
            body.truncate(first_characters(&body, count).len());
        }
        if spec.align == Some('=') && matches!(body.first(), Some(b'-' | b'+')) {
            front.push(body.remove(0) as char);
        }
    }

    let padding = spec.width.saturating_sub(front.len() + characters(&body));
    let align = spec.align.unwrap_or(if is_number || needs_number { '>' } else { '<' });
    let (before, between, after) = match align {
        '<' => (0, 0, padding),
        '^' => (padding / 2, 0, padding - padding / 2),
        '=' => (0, padding, 0),
        _ => (padding, 0, 0),
    };
    let mut out = spec.fill.repeat(before).into_bytes();
    out.extend_from_slice(front.as_bytes());
    out.extend_from_slice(spec.fill.repeat(between).as_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(spec.fill.repeat(after).as_bytes());
    Ok(Value::text(out))
}
