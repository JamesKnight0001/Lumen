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

pub(crate) fn dt_parse(s: &str) -> Value {
    let s = s.trim();
    if s.len() < 10 || s.as_bytes()[4] != b'-' || s.as_bytes()[7] != b'-' {
        return Value::Nil;
    }
    let Ok(y) = s[0..4].parse::<i64>() else { return Value::Nil; };
    let Ok(mo) = s[5..7].parse::<u32>() else { return Value::Nil; };
    let Ok(d) = s[8..10].parse::<u32>() else { return Value::Nil; };
    let (mut h, mut mi, mut sec, mut off_s) = (0i64, 0i64, 0i64, 0i64);
    if s.len() >= 19 && matches!(s.as_bytes()[10], b'T' | b' ') {
        h = s[11..13].parse().unwrap_or(0);
        mi = s[14..16].parse().unwrap_or(0);
        sec = s[17..19].parse().unwrap_or(0);
        let tz = &s[19..];
        if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
            let sign = if tz.starts_with('-') { -1 } else { 1 };
            let oh: i64 = tz[1..3].parse().unwrap_or(0);
            let om: i64 = tz[4..6].parse().unwrap_or(0);
            off_s = sign * (oh * 3600 + om * 60);
        }
    }
    let days = days_from_civil(y, mo, d);
    Value::Int(days * 86400 + h * 3600 + mi * 60 + sec - off_s)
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
