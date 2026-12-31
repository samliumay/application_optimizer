//! Usage limits: is this output about a used-up limit, and when does it reset
//! (`claude_limit_reset`, `agy_limit_reset`, `parse_agy_usage`, `limit_reset`).
//!
//! All results are Unix timestamps (seconds). `now` is passed in so tests can fix it; the regular
//! expressions are Python's, verbatim (docs/rust-port/inventory.md, "Limit parsing").
//!
//! Python's date arithmetic on two datetimes with the same time zone is wall-clock arithmetic, so it
//! is done here on civil date-times and only turned into an instant at the end (an ambiguous or
//! skipped local time resolves like Python's `fold=0`, jiff's "compatible" rule).

use std::sync::OnceLock;

use jiff::ZonedDateTime;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp};
use regex::{Captures, Regex};

use crate::names::AiEngine;
use crate::status::QuotaRow;

/// `LIMIT_RE`.
pub const LIMIT_PATTERN: &str = r"(?i)hit your [^\n]{0,30}\blimit|usage limit reached";
/// `LIMIT_RESET_RE` (named groups month, day, hour, minute, half, zone).
pub const LIMIT_RESET_PATTERN: &str = r"(?i)resets?\s+(?:at\s+)?(?:(?P<month>[A-Z][a-z]{2})[a-z]*\s+(?P<day>\d{1,2}),?\s+(?:at\s+)?)?(?P<hour>\d{1,2})(?::(?P<minute>\d{2}))?\s*(?P<half>[ap]m)?(?:\s*\((?P<zone>[\w/+-]+)\))?";
/// `AGY_LIMIT_RE`.
pub const AGY_LIMIT_PATTERN: &str = r"(?i)reached your [^\n]{0,60}?quota limit|quota limit reached|model quota (?:reached|exhausted)|(?:5-hour|five[- ]hour|weekly|daily)(?: third-party)? usage limit reached|usage limit reached|exhausted your quota|individual quota reached|third-party quota reached|out of quota until|RESOURCE_EXHAUSTED";
/// `_ISO`.
pub const ISO_PATTERN: &str = r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?";
/// `AGY_RESET_ISO_RE` (with [`ISO_PATTERN`] in the `iso` group).
pub const AGY_RESET_ISO_PATTERN: &str = r"(?i)(?:resets?|until|after)\s+(?:at\s+|on\s+)?(?P<iso>\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)";
/// `AGY_RESET_IN_RE` without the look-ahead `(?=\d)` after `in\s+`, which the port checks by hand:
/// the empty group `at` marks the place, and a match counts only if a digit follows it.
pub const AGY_RESET_IN_PATTERN: &str = r"(?i)(?:resets?|try again)\s+in\s+(?P<at>)(?:(?P<d>\d+)\s*d(?:ays?)?[\s,]*)?(?:(?P<h>\d+)\s*h(?:ours?|rs?)?[\s,]*)?(?:(?P<m>\d+)\s*m(?:in(?:ute)?s?)?)?";
/// `LIMIT_JUST_RESET`: a reset this close behind `now` means "just reset", retry in a minute.
pub const LIMIT_JUST_RESET_SECS: i64 = 600;
/// `LIMIT_RETRY_SECONDS`: when the message gives no usable time.
pub const LIMIT_RETRY_SECONDS: f64 = 1800.0;

/// A reset further away than this is not believed (`8 * 86400`).
const MAX_AHEAD_SECS: f64 = 8.0 * 86400.0;

fn compiled(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    // The patterns are constants of this module and covered by the tests.
    cell.get_or_init(|| Regex::new(pattern).unwrap_or_else(|e| unreachable!("bad pattern {pattern}: {e}")))
}

fn limit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, LIMIT_PATTERN)
}
fn limit_reset_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, LIMIT_RESET_PATTERN)
}
fn agy_limit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, AGY_LIMIT_PATTERN)
}
fn agy_reset_iso_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, AGY_RESET_ISO_PATTERN)
}
fn agy_reset_in_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, AGY_RESET_IN_PATTERN)
}
fn digit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"^\d")
}
fn percent_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    compiled(&RE, r"^(\d{1,3})%$")
}

/// Python's `aware_datetime.timestamp()`: seconds with microseconds.
fn seconds(ts: Timestamp) -> f64 {
    ts.as_microsecond() as f64 / 1_000_000.0
}

/// A number of `\d+` digits as Python's `int()` would read it (ASCII digits; anything else is None).
fn digits(text: &str) -> Option<f64> {
    text.chars().all(|c| c.is_ascii_digit()).then(|| text.parse::<f64>().ok()).flatten()
}

/// `claude_limit_reset(text, now)`: when a used-up Claude limit resets; `None` if the text is not about
/// a limit; now + 30 min if it gives no usable time.
pub fn claude_limit_reset(text: &str, now: &ZonedDateTime) -> Option<f64> {
    if !limit_re().is_match(text) {
        return None;
    }
    let fallback = seconds(now.timestamp()) + LIMIT_RETRY_SECONDS;
    match limit_reset_re().captures(text) {
        None => Some(fallback),
        Some(caps) => Some(clock_reset(&caps, now).unwrap_or(fallback)),
    }
}

/// `datetime.strptime(name.title(), "%b").month` in the C locale.
fn month_number(name: &str) -> Option<i8> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let lower = name.to_lowercase();
    MONTHS.iter().position(|m| *m == lower).map(|i| i as i8 + 1)
}

/// `_clock_reset(match, now)`: a clock time ("2am", "Dec 28, 9am", "6:10pm (Europe/Istanbul)") as
/// the next such moment; None when it cannot be read or is more than 8 days away.
fn clock_reset(caps: &Captures<'_>, now: &ZonedDateTime) -> Option<f64> {
    let local = match caps.name("zone") {
        Some(zone) => now.with_time_zone(TimeZone::get(zone.as_str()).ok()?),
        None => now.clone(),
    };
    let tz = local.time_zone().clone();
    let local_dt = local.datetime();
    let mut hour = digits(caps.name("hour")?.as_str())? as i64;
    if let Some(half) = caps.name("half") {
        hour = hour % 12 + if half.as_str().eq_ignore_ascii_case("pm") { 12 } else { 0 };
    }
    let minute = match caps.name("minute") {
        Some(m) => digits(m.as_str())? as i64,
        None => 0,
    };
    let (hour, minute) = (i8::try_from(hour).ok()?, i8::try_from(minute).ok()?);
    let mut reset = DateTime::new(local_dt.year(), local_dt.month(), local_dt.day(), hour, minute, 0, 0).ok()?;
    if let Some(month) = caps.name("month") {
        let month = month_number(month.as_str())?;
        let day = i8::try_from(digits(caps.name("day")?.as_str())? as i64).ok()?;
        reset = DateTime::new(reset.year(), month, day, hour, minute, 0, 0).ok()?;
        let day_before = local_dt.checked_sub(SignedDuration::from_hours(24)).ok()?;
        if reset < day_before {
            reset = DateTime::new(reset.year().checked_add(1)?, month, day, hour, minute, 0, 0).ok()?;
        }
    } else if reset <= local_dt {
        if local_dt.duration_since(reset) < SignedDuration::from_secs(LIMIT_JUST_RESET_SECS) {
            return Some(seconds(now.timestamp()) + 60.0); // the worker finished just after the reset
        }
        reset = reset.checked_add(SignedDuration::from_hours(24)).ok()?;
    }
    let ahead = reset.duration_since(local_dt).as_secs_f64();
    let at = reset.to_zoned_datetime(tz).ok()?;
    (0.0 < ahead && ahead < MAX_AHEAD_SECS).then(|| seconds(at.timestamp()) + 60.0)
}

/// Two ASCII digits at `s[i..i+2]`.
fn two(s: &[u8], i: usize) -> Option<i8> {
    let a = *s.get(i)?;
    let b = *s.get(i + 1)?;
    (a.is_ascii_digit() && b.is_ascii_digit()).then(|| ((a - b'0') * 10 + (b - b'0')) as i8)
}

/// `HH[:MM[:SS[.f+]]]` or `HHMM[SS[.f+]]` (Python 3.12's `fromisoformat` time part):
/// (hour, minute, second, nanoseconds).
fn parse_time(t: &[u8]) -> Option<(i8, i8, i8, i32)> {
    let hour = two(t, 0)?;
    let mut i = 2;
    let (mut minute, mut second, mut nanos) = (0, 0, 0);
    let extended = t.get(2) == Some(&b':');
    let mut fields = 1;
    while i < t.len() && fields < 3 {
        if extended {
            if t[i] != b':' {
                break;
            }
            i += 1;
        }
        let v = two(t, i)?;
        if fields == 1 {
            minute = v
        } else {
            second = v
        }
        fields += 1;
        i += 2;
    }
    if i < t.len() {
        if fields < 3 || !(t[i] == b'.' || t[i] == b',') {
            return None;
        }
        let frac = &t[i + 1..];
        if frac.is_empty() || !frac.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let mut micros = 0i32;
        for k in 0..6 {
            micros = micros * 10 + frac.get(k).map_or(0, |d| i32::from(d - b'0'));
        }
        nanos = micros * 1000;
    }
    Some((hour, minute, second, nanos))
}

/// `±HH[:MM[:SS[.f]]]` / `±HHMM[SS]` as seconds east of UTC.
fn parse_offset(sign: u8, t: &[u8]) -> Option<i32> {
    let (h, m, s, n) = parse_time(t)?;
    if n != 0 || h > 23 || m > 59 || s > 59 {
        return None;
    }
    let total = i32::from(h) * 3600 + i32::from(m) * 60 + i32::from(s);
    Some(if sign == b'-' { -total } else { total })
}

/// Python's `datetime.fromisoformat` for the forms an agy message or `agy usage` can hold: a date
/// (`YYYY-MM-DD` or `YYYYMMDD`), optionally any one separator and a time, optionally a `±HH:MM`
/// offset (`Z` is replaced by `+00:00` before, as `_parse_iso` does). Week dates and `24:00` are not
/// read (None, as for any other string Python would also refuse).
fn fromisoformat(value: &str, naive_zone: &TimeZone) -> Option<Timestamp> {
    let s = value.as_bytes();
    let (year, month, day, rest) = if s.get(4) == Some(&b'-') {
        if s.len() < 10 || s[7] != b'-' {
            return None;
        }
        let y = std::str::from_utf8(&s[..4]).ok()?.parse::<i16>().ok()?;
        (y, two(s, 5)?, two(s, 8)?, &s[10..])
    } else {
        if s.len() < 8 || !s[..4].iter().all(u8::is_ascii_digit) {
            return None;
        }
        let y = std::str::from_utf8(&s[..4]).ok()?.parse::<i16>().ok()?;
        (y, two(s, 4)?, two(s, 6)?, &s[8..])
    };
    if !s[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (mut h, mut mi, mut se, mut ns, mut offset) = (0, 0, 0, 0, None);
    if !rest.is_empty() {
        // The separator is one character (it may be more than one byte).
        let text = std::str::from_utf8(rest).ok()?;
        let sep = text.chars().next()?;
        let time = &text.as_bytes()[sep.len_utf8()..];
        let split = time.iter().position(|b| *b == b'+' || *b == b'-');
        let (clock, tail) = match split {
            Some(k) => (&time[..k], Some((time[k], &time[k + 1..]))),
            None => (time, None),
        };
        (h, mi, se, ns) = parse_time(clock)?;
        if let Some((sign, off)) = tail {
            offset = Some(parse_offset(sign, off)?);
        }
    }
    let dt = DateTime::new(year, month, day, h, mi, se, ns).ok()?;
    match offset {
        Some(secs) => Offset::from_seconds(secs).ok()?.to_timestamp(dt).ok(),
        None => naive_zone.to_timestamp(dt).ok(),
    }
}

/// `_parse_iso(value)`: a timestamp, or None. A stamp without an offset is local time: Python's
/// `astimezone()` uses the computer's zone; here `naive_zone` (the zone of `now`, which is the
/// computer's zone outside tests).
fn parse_iso(value: &str, naive_zone: &TimeZone) -> Option<f64> {
    let value = value.replace('Z', "+00:00").replacen(' ', "T", 1);
    fromisoformat(&value, naive_zone).map(seconds)
}

/// `parse_agy_usage(text)`: the tab-separated rows of `agy usage`.
pub fn parse_agy_usage(text: &str) -> Vec<QuotaRow> {
    parse_agy_usage_in(text, &TimeZone::system())
}

fn parse_agy_usage_in(text: &str, zone: &TimeZone) -> Vec<QuotaRow> {
    let mut rows = Vec::new();
    for line in crate::agy::py_splitlines(text) {
        let parts: Vec<&str> = line.split('\t').map(giga_core::text::py_strip).collect();
        if parts.len() < 3 {
            continue;
        }
        let Some(pct) = percent_re().captures(parts[2]) else {
            continue;
        };
        let Some(remaining) = pct.get(1).and_then(|m| digits(m.as_str())) else {
            continue;
        };
        let reset = match parts.get(3) {
            Some(p) if !p.is_empty() => parse_iso(p, zone),
            _ => None,
        };
        rows.push(QuotaRow {
            group: parts[0].to_string(),
            window: parts[1].to_string(),
            remaining: remaining as i64,
            reset,
        });
    }
    rows
}

/// `_usage_group(model)`: the `agy usage` group a model's quota belongs to.
fn usage_group(model: &str) -> &'static str {
    if model.starts_with("claude-") || model.starts_with("gpt-") { "claude and gpt" } else { "gemini" }
}

/// The first `AGY_RESET_IN_RE` match whose `in\s+` is followed by a digit (the look-ahead).
fn reset_in<'t>(text: &'t str) -> Option<Captures<'t>> {
    agy_reset_in_re()
        .captures_iter(text)
        .find(|caps| caps.name("at").is_some_and(|at| digit_re().is_match(&text[at.end()..])))
}

/// `agy_limit_reset(text, now, usage, model)`: the time from the message (ISO, "in 2h 5m", a clock
/// time), else from `usage()` (`agy usage`: the latest reset among used-up windows of the model's
/// quota group), else now + 30 min. `None` if the text is not about a quota.
pub fn agy_limit_reset(
    text: &str,
    now: &ZonedDateTime,
    usage: Option<&dyn Fn() -> String>,
    model: &str,
) -> Option<f64> {
    if !agy_limit_re().is_match(text) {
        return None;
    }
    let now_ts = seconds(now.timestamp());
    let mut found: Option<f64> = None;
    if let Some(iso) = agy_reset_iso_re().captures(text).and_then(|c| c.name("iso")) {
        found = parse_iso(iso.as_str(), now.time_zone());
    }
    if found.is_none()
        && let Some(rel) = reset_in(text)
        && ["d", "h", "m"].iter().any(|k| rel.name(k).is_some_and(|g| !g.as_str().is_empty()))
    {
        let part = |k: &str| rel.name(k).map_or(Some(0.0), |g| digits(g.as_str()));
        if let (Some(d), Some(h), Some(m)) = (part("d"), part("h"), part("m")) {
            found = Some(now_ts + 86400.0 * d + 3600.0 * h + 60.0 * m);
        }
    }
    if found.is_none()
        && let Some(clock) = limit_reset_re().captures(text)
        && let Some(at) = clock_reset(&clock, now)
    {
        return Some(at);
    }
    if found.is_none()
        && let Some(usage) = usage
    {
        let rows = parse_agy_usage_in(&usage(), now.time_zone());
        let group = if model.is_empty() { "" } else { usage_group(model) };
        found = rows
            .iter()
            .filter(|r| r.remaining <= 0 && (group.is_empty() || r.group.to_lowercase().contains(group)))
            .filter_map(|r| r.reset.filter(|t| *t != 0.0))
            .reduce(f64::max);
    }
    match found {
        Some(at) if 0.0 < at - now_ts && at - now_ts < MAX_AHEAD_SECS => Some(at + 60.0),
        _ => Some(now_ts + LIMIT_RETRY_SECONDS),
    }
}

/// `limit_reset(text, engine, model, now)`: either engine's used-up limit in `text`.
pub fn limit_reset(
    text: &str,
    engine: AiEngine,
    model: &str,
    now: &ZonedDateTime,
    usage: Option<&dyn Fn() -> String>,
) -> Option<f64> {
    if engine == AiEngine::Antigravity
        && let Some(reset) = agy_limit_reset(text, now, usage, model)
    {
        return Some(reset);
    }
    claude_limit_reset(text, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn golden() -> Value {
        serde_json::from_str(include_str!("../../../testdata/golden/limits.json")).expect("golden/limits.json")
    }

    fn at(ts: f64, zone: &str) -> ZonedDateTime {
        Timestamp::from_microsecond((ts * 1e6) as i64).unwrap().to_zoned_datetime(TimeZone::get(zone).unwrap())
    }

    fn golden_now(g: &Value) -> ZonedDateTime {
        at(g["now_timestamp"].as_f64().unwrap(), "Europe/Istanbul")
    }

    fn utc_minute(ts: f64) -> String {
        at(ts, "UTC").strftime("%Y-%m-%d %H:%M").to_string()
    }

    /// golden/limits.json "claude": claude_limit_reset with now = 2026-12-30T10:00 Europe/Istanbul.
    #[test]
    fn claude_golden() {
        let g = golden();
        let now = golden_now(&g);
        assert_eq!(now.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(), g["now"].as_str().unwrap());
        for case in g["claude"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(claude_limit_reset(text, &now), case["reset"].as_f64(), "{text}");
        }
    }

    /// golden/limits.json "agy" (with the usage text) and "agy_no_usage".
    #[test]
    fn agy_golden() {
        let g = golden();
        let now = golden_now(&g);
        let usage_text = g["usage_text"].as_str().unwrap().to_string();
        let usage = move || usage_text.clone();
        for case in g["agy"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let model = case["model"].as_str().unwrap();
            assert_eq!(agy_limit_reset(text, &now, Some(&usage), model), case["reset"].as_f64(), "{text} / {model}");
        }
        for case in g["agy_no_usage"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(agy_limit_reset(text, &now, None, ""), case["reset"].as_f64(), "{text}");
        }
    }

    /// golden/limits.json "usage_rows": parse_agy_usage.
    #[test]
    fn usage_golden() {
        let g = golden();
        let rows = parse_agy_usage(g["usage_text"].as_str().unwrap());
        assert_eq!(serde_json::to_value(&rows).unwrap(), g["usage_rows"]);
    }

    const USAGE: &str = "Gemini Models\tWeekly Limit Remaining\t97%\t2027-01-02T11:30:40Z\n\
                         Gemini Models\tFive Hour Limit Remaining\t0%\t2026-12-28T00:26:11Z\n\
                         Claude and GPT models\tWeekly Limit Remaining\t100%\t\n";

    fn test_now() -> ZonedDateTime {
        DateTime::new(2026, 12, 27, 20, 0, 0, 0)
            .unwrap()
            .to_zoned_datetime(TimeZone::get("Europe/Istanbul").unwrap())
            .unwrap()
    }

    fn agy_at(text: &str, usage: Option<&dyn Fn() -> String>, model: &str) -> String {
        utc_minute(agy_limit_reset(text, &test_now(), usage, model).unwrap())
    }

    /// tests/test_engine.py TestLimitParsing.test_reset_in_the_message
    #[test]
    fn reset_in_the_message() {
        assert_eq!(
            agy_at("You've reached your quota limit. Resets 2027-01-02T11:30:40Z.", None, ""),
            "2027-01-02 11:31"
        );
        assert_eq!(
            agy_at("You've reached your Gemini Neon quota limit. Resets in 2h 5m.", None, ""),
            "2026-12-27 19:06"
        );
        assert_eq!(
            agy_at("Error: 5-hour usage limit reached, resets 11pm (Europe/Istanbul)", None, ""),
            "2026-12-27 20:01"
        );
        assert_eq!(
            agy_at("model gemini-4-neon is out of quota until 2026-12-28T00:26:11Z; pick another", None, ""),
            "2026-12-28 00:27"
        );
    }

    /// tests/test_engine.py TestLimitParsing.test_reset_from_agy_usage
    #[test]
    fn reset_from_agy_usage() {
        let usage = || USAGE.to_string();
        assert_eq!(agy_at("Model quota exhausted", Some(&usage), "gemini-4-neon-medium"), "2026-12-28 00:27");
        // The Claude/GPT group has no used-up window, so only the fallback is left.
        assert_eq!(agy_at("RESOURCE_EXHAUSTED", Some(&usage), "claude-sonnet-5-5-high"), "2026-12-27 17:30");
    }

    /// tests/test_engine.py TestLimitParsing.test_fallback_and_unrelated_text
    #[test]
    fn fallback_and_unrelated_text() {
        assert_eq!(agy_at("You have exhausted your quota on this model.", None, ""), "2026-12-27 17:30");
        let now = test_now();
        assert_eq!(agy_limit_reset("LinkedIn says you reached the daily application limit", &now, None, ""), None);
        assert_eq!(agy_limit_reset("", &now, None, ""), None);
    }

    /// tests/test_engine.py TestLimitParsing.test_claude_parser_is_unchanged_for_claude
    #[test]
    fn claude_parser_is_unchanged_for_claude() {
        let now = test_now();
        let text = "You've hit your limit · resets 6:10pm (Europe/Istanbul)";
        assert_eq!(limit_reset(text, AiEngine::Claude, "", &now, None), claude_limit_reset(text, &now));
        assert_eq!(limit_reset("You've reached your quota limit.", AiEngine::Claude, "", &now, None), None);
        assert!(limit_reset("You've reached your quota limit.", AiEngine::Antigravity, "", &now, None).is_some());
    }

    const LIMIT: &str = "You've hit your limit · resets 6:10pm (Europe/Istanbul)";

    fn istanbul(d: i8, h: i8, m: i8) -> ZonedDateTime {
        DateTime::new(2026, 12, d, h, m, 0, 0)
            .unwrap()
            .to_zoned_datetime(TimeZone::get("Europe/Istanbul").unwrap())
            .unwrap()
    }

    /// tests/test_setup.py TestUsageLimit.test_reset_time
    #[test]
    fn reset_time() {
        let now = istanbul(24, 17, 50);
        let at = |text: &str| {
            at(claude_limit_reset(text, &now).unwrap(), "Europe/Istanbul").strftime("%d %H:%M").to_string()
        };
        assert_eq!(at(LIMIT), "24 18:11");
        assert_eq!(at("You've hit your session limit · resets 2am (Europe/Istanbul)"), "25 02:01");
        assert_eq!(at("You've hit your weekly limit · resets Dec 28, 9am (Europe/Istanbul)"), "28 09:01");
        assert_eq!(at("You've hit your limit"), "24 18:20");
        assert_eq!(claude_limit_reset("LinkedIn application limit: resets tomorrow", &now), None);
    }

    /// tests/test_setup.py TestUsageLimit.test_reset_that_has_just_passed
    #[test]
    fn reset_that_has_just_passed() {
        let now = istanbul(24, 18, 12);
        assert_eq!(claude_limit_reset(LIMIT, &now).unwrap() - seconds(now.timestamp()), 60.0);
    }

    /// The look-ahead: "resets in soon" is not a relative time, a later "try again in 5m" is.
    #[test]
    fn reset_in_needs_a_digit() {
        let now = test_now();
        let base = seconds(now.timestamp());
        assert_eq!(
            agy_limit_reset("RESOURCE_EXHAUSTED resets in soon; try again in 5m", &now, None, ""),
            Some(base + 360.0)
        );
        assert_eq!(
            agy_limit_reset("RESOURCE_EXHAUSTED resets in   x", &now, None, ""),
            Some(base + LIMIT_RETRY_SECONDS)
        );
    }

    #[test]
    fn iso_forms() {
        let utc = TimeZone::UTC;
        let p = |s: &str| fromisoformat(s, &utc).map(seconds);
        let base = p("2027-01-02T11:30:40+00:00").unwrap();
        assert_eq!(p("2027-01-02t11:30:40"), Some(base));
        assert_eq!(p("20270102T113040"), Some(base));
        assert_eq!(p("2027-01-02T11:30:40.5"), Some(base + 0.5));
        assert_eq!(p("2027-01-02T11:30:40,1234567"), Some(base + 0.123456));
        assert_eq!(p("2027-01-02T14:30:40+0300"), Some(base));
        assert_eq!(p("2027-01-02T14:30:40+03"), Some(base));
        assert_eq!(p("2027-01-02"), Some(base - 41440.0));
        assert_eq!(p("2027-01-02T11:30:40z"), None);
        assert_eq!(p("2027-13-02T11:30"), None);
        assert_eq!(p("garbage"), None);
        assert_eq!(p("2027-01-02T"), None);
    }
}
