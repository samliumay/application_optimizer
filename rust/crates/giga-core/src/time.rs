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
}
