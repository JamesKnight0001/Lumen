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
