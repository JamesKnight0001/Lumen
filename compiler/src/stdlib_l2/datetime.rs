//! Dates and time zones.

use super::*;

// ============================================================================
// datetime.* (Howard Hinnant civil-from-days + ISO-8601 + monotonic)
// ============================================================================

pub(super) fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

pub(super) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}

pub(super) fn split_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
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

// English names in every locale. The first three letters are the short form.
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

fn month_length(year: i64, month: i64) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(crate) fn dt_format(secs: i64, fmt: &str) -> String {
    let (y, mo, d, h, mi, s, wd) = split_unix(secs);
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
                Some('a') => out.push_str(&WEEKDAYS[wd as usize][..3]),
                Some('A') => out.push_str(WEEKDAYS[wd as usize]),
                Some('b') => out.push_str(&MONTHS[mo as usize - 1][..3]),
                Some('B') => out.push_str(MONTHS[mo as usize - 1]),
                Some('j') => {
                    let day = days_from_civil(y, mo, d) - days_from_civil(y, 1, 1) + 1;
                    out.push_str(&format!("{day:03}"));
                }
                Some('I') => out.push_str(&format!("{:02}", (h + 11) % 12 + 1)),
                Some('p') => out.push_str(if h < 12 { "AM" } else { "PM" }),
                // Every time here is UTC.
                Some('z') => out.push_str("+0000"),
                Some('Z') => out.push_str("UTC"),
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

/// `YYYY-MM-DD`, then maybe `T` or a space and `HH:MM:SS`, a fraction (which
/// is dropped) and `Z` or `+HH:MM`. A date or time that does not exist is nil.
/// `lumen_datetime_parse` in the runtime has the same rules.
pub(crate) fn dt_parse(text: &[u8]) -> Value {
    let filled = |b: &u8| !matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let Some(start) = text.iter().position(filled) else {
        return Value::Nil;
    };
    let end = text.iter().rposition(filled).map_or(start, |i| i + 1);
    parse_time(&text[start..end]).map_or(Value::Nil, Value::Int)
}

/// The text being read by `dt_parse_format`, from the left.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    /// A number of 1 to `most` digits, from `low` to `high`; `exact` wants all of them.
    fn number(&mut self, most: usize, exact: bool, low: i64, high: i64) -> Option<i64> {
        let len = self.0.iter().take(most).take_while(|b| b.is_ascii_digit()).count();
        if len == 0 || (exact && len < most) {
            return None;
        }
        let n = self.0[..len].iter().fold(0, |n, b| n * 10 + i64::from(b - b'0'));
        self.0 = &self.0[len..];
        (low..=high).contains(&n).then_some(n)
    }

    /// Takes `word` from the front, in any case of letters.
    fn word(&mut self, word: &str) -> bool {
        let found = self.0.get(..word.len()).is_some_and(|s| s.eq_ignore_ascii_case(word.as_bytes()));
        if found {
            self.0 = &self.0[word.len()..];
        }
        found
    }

    /// The position of the name at the front, full or of three letters.
    fn name(&mut self, names: &[&str]) -> Option<usize> {
        let full = names.iter().position(|n| self.word(n));
        full.or_else(|| names.iter().position(|n| self.word(&n[..3])))
    }

    /// `Z`, `+HHMM` or `+HH:MM`, in seconds east of UTC.
    fn offset(&mut self) -> Option<i64> {
        if self.word("Z") {
            return Some(0);
        }
        let sign = if self.word("+") {
            1
        } else if self.word("-") {
            -1
        } else {
            return None;
        };
        let hours = self.number(2, true, 0, 23)?;
        self.word(":");
        Some(sign * (hours * 3600 + self.number(2, true, 0, 59)? * 60))
    }
}

/// `datetime.parse(text, format)`. `Ok(None)` is text that does not fit the
/// format; an error is a format that has a letter with no meaning.
/// `lumen_datetime_parse_format` in the runtime has the same rules.
pub(crate) fn dt_parse_format(text: &[u8], fmt: &[u8]) -> Result<Value, String> {
    const LETTERS: &[u8] = b"YmdHMSaAbBjIpzZ%";
    let mut at = 0;
    while at < fmt.len() {
        if fmt[at] == b'%' {
            if !fmt.get(at + 1).is_some_and(|c| LETTERS.contains(c)) {
                return Err("datetime.parse: unknown % code in the format; use %Y %m %d %H %M %S %a %A %b %B %j %I %p %z %Z %%".into());
            }
            at += 1;
        }
        at += 1;
    }
    let filled = |b: &u8| !matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let start = text.iter().position(filled).unwrap_or(text.len());
    let end = text.iter().rposition(filled).map_or(start, |i| i + 1);
    Ok(read_time(Reader(&text[start..end]), fmt).map_or(Value::Nil, Value::Int))
}

fn read_time(mut r: Reader, fmt: &[u8]) -> Option<i64> {
    let (mut year, mut month, mut day, mut yday) = (1970, 1, 1, 0);
    let (mut hour, mut minute, mut second, mut offset) = (0, 0, 0, 0);
    let mut half = None;
    let mut twelve = false;
    let mut codes = fmt.iter();
    while let Some(&c) = codes.next() {
        if c != b'%' {
            if r.0.first() != Some(&c) {
                return None;
            }
            r.0 = &r.0[1..];
            continue;
        }
        match *codes.next()? {
            b'Y' => year = r.number(4, true, 0, 9999)?,
            b'm' => month = r.number(2, false, 1, 12)?,
            b'd' => day = r.number(2, false, 1, 31)?,
            b'H' => hour = r.number(2, false, 0, 23)?,
            b'I' => {
                hour = r.number(2, false, 1, 12)?;
                twelve = true;
            }
            b'M' => minute = r.number(2, false, 0, 59)?,
            b'S' => second = r.number(2, false, 0, 60)?,
            b'j' => yday = r.number(3, false, 1, 366)?,
            b'a' | b'A' => {
                r.name(&WEEKDAYS)?;
            }
            b'b' | b'B' => month = r.name(&MONTHS)? as i64 + 1,
            b'p' => {
                half = Some(if r.word("AM") {
                    0
                } else if r.word("PM") {
                    12
                } else {
                    return None;
                });
            }
            b'z' => offset = r.offset()?,
            b'Z' => {
                if !(r.word("GMT") || r.word("UTC") || r.word("UT")) {
                    return None;
                }
            }
            _ => {
                if !r.word("%") {
                    return None;
                }
            }
        }
    }
    if !r.0.is_empty() {
        return None;
    }
    if twelve {
        hour = hour % 12 + half.unwrap_or(0);
    }
    let days = if yday > 0 {
        if yday > 337 + month_length(year, 2) {
            return None;
        }
        days_from_civil(year, 1, 1) + yday - 1
    } else {
        if day > month_length(year, month) {
            return None;
        }
        days_from_civil(year, month as u32, day as u32)
    };
    Some(days * 86400 + hour * 3600 + minute * 60 + second - offset)
}

/// Two digits at `at`, from `low` to `high`.
fn two_digits(s: &[u8], at: usize, low: i64, high: i64) -> Option<i64> {
    let (Some(a @ b'0'..=b'9'), Some(b @ b'0'..=b'9')) = (s.get(at), s.get(at + 1)) else {
        return None;
    };
    let n = i64::from(a - b'0') * 10 + i64::from(b - b'0');
    (low..=high).contains(&n).then_some(n)
}

fn parse_time(s: &[u8]) -> Option<i64> {
    let year = two_digits(s, 0, 0, 99)? * 100 + two_digits(s, 2, 0, 99)?;
    let (month, day) = (two_digits(s, 5, 1, 12)?, two_digits(s, 8, 1, 31)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let long = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if s[4] != b'-' || s[7] != b'-' || day > long {
        return None;
    }
    let date = days_from_civil(year, month as u32, day as u32) * 86400;
    if s.len() < 19 || !matches!(s[10], b'T' | b' ') {
        return Some(date);
    }
    let time = two_digits(s, 11, 0, 23)? * 3600 + two_digits(s, 14, 0, 59)? * 60 + two_digits(s, 17, 0, 60)?;
    let mut zone = &s[19..];
    if zone.first() == Some(&b'.') {
        let digits = zone[1..].iter().take_while(|b| b.is_ascii_digit()).count();
        zone = &zone[1 + digits..];
    }
    let sign = match zone.first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return Some(date + time),
    };
    let offset = two_digits(zone, 1, 0, 23)? * 3600 + two_digits(zone, 4, 0, 59)? * 60;
    Some(date + time - sign * offset)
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

/// `None` when the seconds since 1970 do not fit in an int.
pub(crate) fn dt_from_parts(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<i64> {
    if !(-100_000_000_000..=100_000_000_000).contains(&y) {
        return None;
    }
    (days_from_civil(y, mo.clamp(1, 12) as u32, d.clamp(1, 31) as u32) * 86400)
        .checked_add(h.checked_mul(3600)?)?
        .checked_add(mi.checked_mul(60)?)?
        .checked_add(s)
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
