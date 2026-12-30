//! Timestamps written like the Python code writes them.
//!
//! Stored timestamps are UTC ISO strings that sort and compare as text, so the exact format matters:
//! Python's `datetime.isoformat()` writes `2026-12-30T09:15:02+00:00`, with `.ffffff` only when the
//! microseconds are not zero.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ZonedDateTime as Zoned};

/// Seconds since the Unix epoch, as Python's `time.time()`.
pub fn unix_now() -> f64 {
    Timestamp::now().as_microsecond() as f64 / 1_000_000.0
}

/// Python's `datetime.isoformat()` for a UTC instant: `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00`.
pub fn utc_iso(ts: Timestamp) -> String {
    let utc = ts.to_zoned_datetime(TimeZone::UTC);
    let micros = utc.subsec_nanosecond() / 1_000;
    let base = utc.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    if micros == 0 { format!("{base}+00:00") } else { format!("{base}.{micros:06}+00:00") }
}

/// `datetime.now(timezone.utc).replace(microsecond=0).isoformat()`: the stamp every row gets.
pub fn now_iso() -> String {
    let now = Timestamp::now();
    utc_iso(Timestamp::from_second(now.as_second()).unwrap_or(now))
}

/// `(datetime.now(timezone.utc) - timedelta(seconds=secs)).isoformat()` (with microseconds).
pub fn utc_iso_ago(secs: i64) -> String {
    let ts = Timestamp::now().checked_sub(SignedDuration::from_secs(secs)).unwrap_or_else(|_| Timestamp::now());
    utc_iso(ts)
}

/// `db._local_midnight_iso()`: the start of the user's local day, written in UTC.
pub fn local_midnight_utc_iso() -> String {
    let now = Zoned::now();
    match now.start_of_day() {
        Ok(midnight) => utc_iso(midnight.timestamp()),
        Err(_) => now_iso(),
    }
}

/// `datetime.now().date().isoformat()` plus `days` days: a local date, `YYYY-MM-DD`.
pub fn local_date_in_days(days: i64) -> String {
    let now = Zoned::now();
    let date = now.date().checked_add(jiff::Span::new().days(days)).unwrap_or(now.date());
    date.to_string()
}

/// `datetime.now().strftime('%H:%M:%S')`, for the "last event" line.
pub fn local_clock() -> String {
    Zoned::now().strftime("%H:%M:%S").to_string()
}

/// The local time of a Unix timestamp (`datetime.fromtimestamp(ts)`), or now if it is out of range.
pub fn local_from_unix(ts: f64) -> Zoned {
    let micros = (ts * 1_000_000.0) as i64;
    Timestamp::from_microsecond(micros).unwrap_or_else(|_| Timestamp::now()).to_zoned_datetime(TimeZone::system())
}

/// Python's `datetime.fromisoformat(text)`, only as a check: `Ok` when Python accepts the text, else
/// Python's `ValueError` message (`update_job` shows it on the page for a bad interview date).
///
/// This ports CPython's C parser (`Modules/_datetimemodule.c`, the one that runs), not the pure-Python
/// fallback: the two differ on odd inputs such as `10:00 Z`. It works on the UTF-8 bytes with a NUL
/// after them, as the C code does, so even its reads past a segment's end give the same answers.
pub fn py_fromisoformat_check(text: &str) -> crate::Result<()> {
    let invalid = || crate::Error::Value(format!("Invalid isoformat string: {}", crate::pyjson::py_str_repr(text)));
    if text.chars().count() < 7 {
        return Err(invalid());
    }
    let mut buf = text.as_bytes().to_vec();
    buf.push(0);
    let len = text.len();
    let sep = iso_separator(&buf, len);
    let mut date = (0i64, 0i64, 0i64);
    let mut rv = if sep < 0 { -1 } else { iso_parse_date(&buf, sep as usize, &mut date) };
    let mut time = IsoTime::default();
    if rv == 0 && (len as isize) > sep {
        let mut p = sep as usize;
        p += match buf[p] {
            b if b & 0x80 == 0 => 1,
            b if b & 0xf0 == 0xe0 => 3,
            b if b & 0xf0 == 0xf0 => 4,
            _ => 2,
        };
        rv = if p > len { -1 } else { iso_parse_time(&buf, p, len, &mut time) };
    }
    if rv < 0 {
        return Err(invalid());
    }
    if rv == 1 && time.tz_seconds != 0 {
        let total_us = time.tz_seconds * 1_000_000 + time.tz_micros;
        if total_us <= -86_400_000_000 || total_us >= 86_400_000_000 {
            return Err(crate::Error::Value(format!(
                "offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24), not {}",
                timedelta_repr(total_us)
            )));
        }
    }
    let (mut year, mut month, mut day) = date;
    let mut hour = time.hour;
    if hour == 24 && month <= 12 {
        let dim = days_in_month(year, month);
        if day <= dim {
            if time.minute == 0 && time.second == 0 && time.micro == 0 {
                hour = 0;
                day += 1;
                if day > dim {
                    day = 1;
                    month += 1;
                    if month > 12 {
                        month = 1;
                        year += 1;
                    }
                }
            } else {
                return Err(crate::Error::value("minute, second, and microsecond must be 0 when hour is 24"));
            }
        }
    }
    let value = |msg: String| Err(crate::Error::Value(msg));
    if !(1..=9999).contains(&year) {
        return value(format!("year must be in 1..9999, not {year}"));
    }
    if !(1..=12).contains(&month) {
        return value(format!("month must be in 1..12, not {month}"));
    }
    let dim = days_in_month(year, month);
    if day < 1 || day > dim {
        return value(format!("day {day} must be in range 1..{dim} for month {month} in year {year}"));
    }
    if !(0..=23).contains(&hour) {
        return value(format!("hour must be in 0..23, not {hour}"));
    }
    if !(0..=59).contains(&time.minute) {
        return value(format!("minute must be in 0..59, not {}", time.minute));
    }
    if !(0..=59).contains(&time.second) {
        return value(format!("second must be in 0..59, not {}", time.second));
    }
    Ok(())
}

/// The parsed time part: `rv` 1 of `parse_isoformat_time` means these offsets are set.
#[derive(Default)]
struct IsoTime {
    hour: i64,
    minute: i64,
    second: i64,
    micro: i64,
    tz_seconds: i64,
    tz_micros: i64,
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// `days_in_month` of the C module (month 0 gives 0, as its table does).
fn days_in_month(year: i64, month: i64) -> i64 {
    const DAYS: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    match month {
        2 if is_leap(year) => 29,
        m @ 0..=12 => DAYS[m as usize],
        _ => 0,
    }
}

/// Proleptic Gregorian ordinal (1 = 0001-01-01), `ymd_to_ord`.
fn ymd_to_ord(year: i64, month: i64, day: i64) -> i64 {
    let y = year - 1;
    let before_year = y * 365 + y / 4 - y / 100 + y / 400;
    let before_month: i64 = (1..month).map(|m| days_in_month(year, m)).sum();
    before_year + before_month + day
}

/// `ord_to_ymd`.
fn ord_to_ymd(ordinal: i64) -> (i64, i64, i64) {
    // Start from an estimate and walk; the values here are always within a few years.
    let mut year = (ordinal as f64 / 365.2425).floor() as i64 + 1;
    while ymd_to_ord(year, 1, 1) > ordinal {
        year -= 1;
    }
    while ymd_to_ord(year + 1, 1, 1) <= ordinal {
        year += 1;
    }
    let mut rest = ordinal - ymd_to_ord(year, 1, 1) + 1;
    let mut month = 1;
    while month < 12 && rest > days_in_month(year, month) {
        rest -= days_in_month(year, month);
        month += 1;
    }
    (year, month, rest)
}

/// `iso_to_ymd`: 0 on success, else a negative code.
fn iso_to_ymd(iso_year: i64, week: i64, day: i64, out: &mut (i64, i64, i64)) -> i32 {
    if !(1..=9999).contains(&iso_year) {
        return -4;
    }
    if week <= 0 || week >= 53 {
        let mut out_of_range = true;
        if week == 53 {
            let first_weekday = (ymd_to_ord(iso_year, 1, 1) + 6) % 7;
            if first_weekday == 3 || (first_weekday == 2 && is_leap(iso_year)) {
                out_of_range = false;
            }
        }
        if out_of_range {
            return -2;
        }
    }
    if day <= 0 || day >= 8 {
        return -3;
    }
    let first_day = ymd_to_ord(iso_year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    let mut week1_monday = first_day - first_weekday;
    if first_weekday > 3 {
        week1_monday += 7;
    }
    *out = ord_to_ymd(week1_monday + (week - 1) * 7 + day - 1);
    0
}

/// `parse_digits`: reads `n` ASCII digits at `*p` into `var` (which keeps what it held, as in C).
fn iso_digits(buf: &[u8], p: &mut usize, var: &mut i64, n: usize) -> bool {
    for _ in 0..n {
        let c = buf.get(*p).copied().unwrap_or(0);
        *p += 1;
        if !c.is_ascii_digit() {
            return false;
        }
        *var = *var * 10 + i64::from(c - b'0');
    }
    true
}

fn byte(buf: &[u8], i: usize) -> u8 {
    buf.get(i).copied().unwrap_or(0)
}

/// `_find_isoformat_datetime_separator` (-1: invalid).
fn iso_separator(buf: &[u8], len: usize) -> isize {
    if len == 7 {
        return 7;
    }
    if byte(buf, 4) == b'-' {
        if byte(buf, 5) == b'W' {
            if len < 8 {
                return -1;
            }
            if len > 8 && byte(buf, 8) == b'-' {
                if len == 9 {
                    return -1;
                }
                if len > 10 && byte(buf, 10).is_ascii_digit() {
                    return 8;
                }
                return 10;
            }
            return 8;
        }
        return 10;
    }
    if byte(buf, 4) == b'W' {
        let mut idx = 7;
        while idx < len && byte(buf, idx).is_ascii_digit() {
            idx += 1;
        }
        if idx < 9 {
            return idx as isize;
        }
        return if idx % 2 == 0 { 7 } else { 8 };
    }
    8
}

/// `parse_isoformat_date`: 0 on success.
fn iso_parse_date(buf: &[u8], len: usize, out: &mut (i64, i64, i64)) -> i32 {
    let mut p = 0;
    let mut year = 0;
    if !iso_digits(buf, &mut p, &mut year, 4) {
        return -1;
    }
    let uses_separator = byte(buf, p) == b'-';
    if uses_separator {
        p += 1;
    }
    if byte(buf, p) == b'W' {
        p += 1;
        let (mut week, mut day) = (0, 0);
        if !iso_digits(buf, &mut p, &mut week, 2) {
            return -3;
        }
        if p < len {
            if uses_separator {
                let c = byte(buf, p);
                p += 1;
                if c != b'-' {
                    return -2;
                }
            }
            if !iso_digits(buf, &mut p, &mut day, 1) {
                return -4;
            }
        } else {
            day = 1;
        }
        let rv = iso_to_ymd(year, week, day, out);
        return if rv != 0 { -3 + rv } else { 0 };
    }
    let (mut month, mut day) = (0, 0);
    if !iso_digits(buf, &mut p, &mut month, 2) {
        return -1;
    }
    if uses_separator {
        let c = byte(buf, p);
        p += 1;
        if c != b'-' {
            return -2;
        }
    }
    if !iso_digits(buf, &mut p, &mut day, 2) {
        return -1;
    }
    *out = (year, month, day);
    0
}

/// `parse_hh_mm_ss_ff` over `buf[start..end]`: 0 at the end of the string, 1 if not, negative on error.
#[allow(clippy::needless_range_loop)] // the C loop, kept as it is
fn iso_hh_mm_ss_ff(buf: &[u8], start: usize, end: usize, vals: &mut [i64; 4]) -> i32 {
    *vals = [0; 4];
    let mut p = start;
    let mut has_separator = true;
    for i in 0..3 {
        if !iso_digits(buf, &mut p, &mut vals[i], 2) {
            return -3;
        }
        let c = byte(buf, p);
        p += 1;
        if i == 0 {
            has_separator = c == b':';
        }
        if p >= end {
            return i32::from(c != 0);
        } else if has_separator && c == b':' {
            if i == 2 {
                return -4;
            }
            continue;
        } else if c == b'.' || c == b',' {
            if i < 2 {
                return -3;
            }
            break;
        } else if !has_separator {
            p -= 1;
        } else {
            return -4;
        }
    }
    let remains = end.saturating_sub(p);
    let to_parse = remains.min(6);
    let mut micro = 0;
    if !iso_digits(buf, &mut p, &mut micro, to_parse) {
        return -3;
    }
    const CORRECTION: [i64; 5] = [100_000, 10_000, 1_000, 100, 10];
    if (1..6).contains(&to_parse) {
        micro *= CORRECTION[to_parse - 1];
    }
    vals[3] = micro;
    while byte(buf, p).is_ascii_digit() {
        p += 1;
    }
    i32::from(byte(buf, p) != 0)
}

/// `parse_isoformat_time` over `buf[start..end]`: 0 (no offset) or 1 (offset) on success.
fn iso_parse_time(buf: &[u8], start: usize, end: usize, out: &mut IsoTime) -> i32 {
    let mut tz = start;
    loop {
        if matches!(byte(buf, tz), b'Z' | b'+' | b'-') {
            break;
        }
        tz += 1;
        if tz >= end {
            break;
        }
    }
    let mut vals = [0; 4];
    let rv = iso_hh_mm_ss_ff(buf, start, tz, &mut vals);
    [out.hour, out.minute, out.second, out.micro] = vals;
    if rv < 0 {
        return rv;
    }
    if tz == end {
        return if rv == 1 { -5 } else { 0 };
    }
    if byte(buf, tz) == b'Z' {
        out.tz_seconds = 0;
        out.tz_micros = 0;
        return if byte(buf, tz + 1) != 0 { -5 } else { 1 };
    }
    let sign = if byte(buf, tz) == b'-' { -1 } else { 1 };
    let mut tzv = [0; 4];
    let rv = iso_hh_mm_ss_ff(buf, tz + 1, end, &mut tzv);
    out.tz_seconds = sign * (tzv[0] * 3600 + tzv[1] * 60 + tzv[2]);
    out.tz_micros = sign * tzv[3];
    if rv != 0 { -5 } else { 1 }
}

/// `repr(timedelta(microseconds=total_us))`.
fn timedelta_repr(total_us: i64) -> String {
    let days = total_us.div_euclid(86_400_000_000);
    let rest = total_us.rem_euclid(86_400_000_000);
    let (seconds, micros) = (rest / 1_000_000, rest % 1_000_000);
    let mut parts = Vec::new();
    if days != 0 {
        parts.push(format!("days={days}"));
    }
    if seconds != 0 {
        parts.push(format!("seconds={seconds}"));
    }
    if micros != 0 {
        parts.push(format!("microseconds={micros}"));
    }
    if parts.is_empty() {
        parts.push("0".into());
    }
    format!("datetime.timedelta({})", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isoformat_like_python() {
        let ts = Timestamp::from_second(1_798_622_102).unwrap();
        assert_eq!(utc_iso(ts), "2026-12-30T09:15:02+00:00");
        let with_micros = Timestamp::from_microsecond(1_798_622_102_000_042).unwrap();
        assert_eq!(utc_iso(with_micros), "2026-12-30T09:15:02.000042+00:00");
        assert!(now_iso().ends_with("+00:00") && now_iso().len() == 25);
        assert_eq!(local_date_in_days(0).len(), 10);
    }

    /// `datetime.fromisoformat` on 4551 strings (valid forms, their mutations and random text), with
    /// Python's error messages; generated with CPython 3.14 by tests/data/gen_fromisoformat.py.
    #[test]
    fn fromisoformat_like_cpython() {
        let cases: Vec<(String, Option<String>)> =
            serde_json::from_str(include_str!("../tests/data/fromisoformat.json")).unwrap();
        let mut wrong = Vec::new();
        for (text, expected) in &cases {
            let got = py_fromisoformat_check(text).err().map(|e| e.to_string());
            if &got != expected {
                wrong.push(format!("{text:?}: got {got:?}, Python {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
    }
}
