//! Usage limits: is this output about a used-up limit, and when does it reset
//! (`claude_limit_reset`, `agy_limit_reset`, `parse_agy_usage`, `limit_reset`).
//!
//! All results are Unix timestamps (seconds). `now` is passed in so tests can fix it; the regular
//! expressions are Python's, verbatim (docs/rust-port/inventory.md, "Limit parsing").

use jiff::ZonedDateTime;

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
/// `AGY_RESET_IN_RE` without the look-ahead `(?=\d)`, which the port checks by hand.
pub const AGY_RESET_IN_PATTERN: &str = r"(?i)(?:resets?|try again)\s+in\s+(?:(?P<d>\d+)\s*d(?:ays?)?[\s,]*)?(?:(?P<h>\d+)\s*h(?:ours?|rs?)?[\s,]*)?(?:(?P<m>\d+)\s*m(?:in(?:ute)?s?)?)?";
/// `LIMIT_JUST_RESET`: a reset this close behind `now` means "just reset", retry in a minute.
pub const LIMIT_JUST_RESET_SECS: i64 = 600;
/// `LIMIT_RETRY_SECONDS`: when the message gives no usable time.
pub const LIMIT_RETRY_SECONDS: f64 = 1800.0;

/// `claude_limit_reset(text, now)`: when a used-up Claude limit resets; `None` if the text is not about
/// a limit; now + 30 min if it gives no usable time.
pub fn claude_limit_reset(text: &str, now: &ZonedDateTime) -> Option<f64> {
    let _ = (text, now);
    todo!("WP3: engine.claude_limit_reset (+ _clock_reset)")
}

/// `parse_agy_usage(text)`: the tab-separated rows of `agy usage`.
pub fn parse_agy_usage(text: &str) -> Vec<QuotaRow> {
    let _ = text;
    todo!("WP3: engine.parse_agy_usage")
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
    let _ = (text, now, usage, model);
    todo!("WP3: engine.agy_limit_reset")
}

/// `limit_reset(text, engine, model, now)`: either engine's used-up limit in `text`.
pub fn limit_reset(
    text: &str,
    engine: AiEngine,
    model: &str,
    now: &ZonedDateTime,
    usage: Option<&dyn Fn() -> String>,
) -> Option<f64> {
    let _ = (text, engine, model, now, usage);
    todo!("WP3: engine.limit_reset")
}
