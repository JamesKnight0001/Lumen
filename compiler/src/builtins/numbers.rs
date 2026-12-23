//! Big integers and decimals for the interpreter and VM, digit for digit as the C
//! runtime computes them.
pub(super) fn l1_mag_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
pub(super) fn l1_mag_add(a: &[u8], b: &[u8]) -> Vec<u8> {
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
pub(super) fn l1_mag_sub(a: &[u8], b: &[u8]) -> Vec<u8> {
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
pub(super) fn l1_mag_mul(a: &[u8], b: &[u8]) -> Vec<u8> {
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
pub(super) fn l1_mag_divmod(a: &[u8], b: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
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
pub(super) fn l1_big_parse(s: &str) -> (i32, Vec<u8>) {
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
pub(super) fn l1_big_fmt(sign: i32, digs: &[u8]) -> String {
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
pub(super) fn l1_big_add_s((sa, da): (i32, Vec<u8>), (sb, db): (i32, Vec<u8>)) -> String {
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
pub(super) fn l1_big_add(a: &str, b: &str) -> String {
    l1_big_add_s(l1_big_parse(a), l1_big_parse(b))
}
pub(super) fn l1_big_sub(a: &str, b: &str) -> String {
    let (sb, db) = l1_big_parse(b);
    l1_big_add_s(l1_big_parse(a), (-sb, db))
}
pub(super) fn l1_big_mul(a: &str, b: &str) -> String {
    let (sa, da) = l1_big_parse(a);
    let (sb, db) = l1_big_parse(b);
    l1_big_fmt(sa * sb, &l1_mag_mul(&da, &db))
}
pub(super) fn l1_big_div(a: &str, b: &str) -> Result<String, String> {
    let (sa, da) = l1_big_parse(a);
    let (sb, db) = l1_big_parse(b);
    Ok(l1_big_fmt(sa * sb, &l1_mag_divmod(&da, &db)?.0))
}
pub(super) fn l1_big_mod(a: &str, b: &str) -> Result<String, String> {
    let (sa, da) = l1_big_parse(a);
    let (_, db) = l1_big_parse(b);
    Ok(l1_big_fmt(sa, &l1_mag_divmod(&da, &db)?.1))
}
pub(super) fn l1_big_pow(a: &str, e: i64) -> String {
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
pub(super) fn l1_big_cmp(a: &str, b: &str) -> i64 {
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
pub(super) fn l1_big_abs(a: &str) -> String {
    let (_, da) = l1_big_parse(a);
    l1_big_fmt(1, &da)
}
pub(super) fn l1_big_neg(a: &str) -> String {
    let (sa, da) = l1_big_parse(a);
    l1_big_fmt(-sa, &da)
}
pub(super) fn l1_big_from_hex(s: &str) -> String {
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
pub(super) fn l1_big_to_hex(a: &str) -> String {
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

pub(super) fn l1_dec_parse(s: &str) -> (i32, Vec<u8>, usize) {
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
pub(super) fn l1_scale_up(mut d: Vec<u8>, k: usize) -> Vec<u8> {
    if d != [0] {
        d.resize(d.len() + k, 0);
    }
    d
}
pub(super) fn l1_dec_fmt(sign: i32, mut d: Vec<u8>, mut sc: usize) -> String {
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
pub(super) fn l1_dec_add_s(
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
pub(super) fn l1_dec_add(a: &str, b: &str) -> String {
    l1_dec_add_s(l1_dec_parse(a), l1_dec_parse(b))
}
pub(super) fn l1_dec_sub(a: &str, b: &str) -> String {
    let (sb, db, scb) = l1_dec_parse(b);
    l1_dec_add_s(l1_dec_parse(a), (-sb, db, scb))
}
pub(super) fn l1_dec_mul(a: &str, b: &str) -> String {
    let (sa, da, sca) = l1_dec_parse(a);
    let (sb, db, scb) = l1_dec_parse(b);
    l1_dec_fmt(sa * sb, l1_mag_mul(&da, &db), sca + scb)
}
pub(super) fn l1_dec_div(a: &str, b: &str, sc: usize, who: &str) -> Result<String, String> {
    let (sa, da, sca) = l1_dec_parse(a);
    let (sb, db, scb) = l1_dec_parse(b);
    // Far more digits than fit in memory would end the program.
    if sc > 100_000_000 {
        return Err(format!("{who}: scale must be at most 100000000"));
    }
    let ad = l1_scale_up(da, scb + sc);
    let bd = l1_scale_up(db, sca);
    if bd == [0] {
        return Err(format!("{who}: division by zero"));
    }
    Ok(l1_dec_fmt(sa * sb, l1_mag_divmod(&ad, &bd)?.0, sc))
}
pub(super) fn l1_dec_round(a: &str, sc: usize) -> String {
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
pub(super) fn l1_dec_cmp(a: &str, b: &str) -> i64 {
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
pub(super) fn l1_dec_abs(a: &str) -> String {
    let (_, da, sca) = l1_dec_parse(a);
    l1_dec_fmt(1, da, sca)
}
pub(super) fn l1_dec_neg(a: &str) -> String {
    let (sa, da, sca) = l1_dec_parse(a);
    l1_dec_fmt(-sa, da, sca)
}

use crate::builtins::arg;
use crate::interp::Value;

/// A number in a string, with the spaces around it and the `_` between digits
/// removed: an optional sign, then digits. `point` allows one decimal point,
/// and `radix` is 10 or 16.
fn number_text(text: &str, point: bool, radix: u32) -> Option<String> {
    let body = text.trim_matches(|c| matches!(c, ' ' | '\t'..='\r'));
    let (sign, mut body) = match body.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", body.strip_prefix('+').unwrap_or(body)),
    };
    if radix == 16 {
        body = body
            .strip_prefix("0x")
            .or_else(|| body.strip_prefix("0X"))
            .unwrap_or(body);
    }
    let mut out = String::from(sign);
    let (mut digits, mut dot, mut last) = (0usize, false, ' ');
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_digit(radix) {
            out.push(c);
            digits += 1;
        } else if c == '.' && point && !dot {
            out.push(c);
            dot = true;
        } else if !(c == '_'
            && last.is_digit(radix)
            && chars.peek().is_some_and(|n| n.is_digit(radix)))
        {
            return None;
        }
        last = c;
    }
    (digits > 0).then_some(out)
}

/// An argument of `bigint.*`: an int, or a whole number in a string.
pub(super) fn big_arg(a: &[Value], i: usize, who: &str) -> Result<String, String> {
    let found = match arg(a, i)? {
        Value::Int(n) => Some(n.to_string()),
        Value::Str(s) => number_text(&s.text(), false, 10),
        _ => None,
    };
    found.ok_or_else(|| format!("{who}: expected an int or a string of digits"))
}

/// An argument of `decimal.*`: an int, or a decimal number in a string.
pub(super) fn dec_arg(a: &[Value], i: usize, who: &str) -> Result<String, String> {
    let found = match arg(a, i)? {
        Value::Int(n) => Some(n.to_string()),
        Value::Str(s) => number_text(&s.text(), true, 10),
        _ => None,
    };
    found.ok_or_else(|| format!("{who}: expected an int or a decimal number in a string"))
}

pub(super) fn hex_arg(a: &[Value], i: usize) -> Result<String, String> {
    let found = match arg(a, i)? {
        Value::Str(s) => number_text(&s.text(), false, 16),
        _ => None,
    };
    found.ok_or_else(|| "bigint.from_hex: expected a string of hex digits".into())
}

/// `decimal.to_float` also takes a float and the text of one.
pub(super) fn dec_to_float(v: &Value) -> Result<f64, String> {
    let found = match v {
        Value::Int(n) => Some(*n as f64),
        Value::Float(x) => Some(*x),
        Value::Str(s) => s
            .text()
            .trim_matches(|c| matches!(c, ' ' | '\t'..='\r'))
            .parse::<f64>()
            .ok(),
        _ => None,
    };
    found.ok_or_else(|| "decimal.to_float: expected a number or a string with one".into())
}
