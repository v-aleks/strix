//! Small helpers shared by the transport modules.

use std::time::{SystemTime, UNIX_EPOCH};

/// The current UTC time as an ISO-8601 string with second precision.
///
/// The Python engine stamps its request log with `datetime.now(UTC).isoformat()`,
/// so the Rust engine uses the same shape: `2026-11-17T12:34:56.789012+00:00`.
#[must_use]
pub fn now_iso8601() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_iso8601(now.as_secs(), now.subsec_micros())
}

/// Format a Unix timestamp as an ISO-8601 UTC string.
#[must_use]
pub fn format_iso8601(unix_seconds: u64, micros: u32) -> String {
    let days = i64::try_from(unix_seconds / 86_400).unwrap_or(i64::MAX);
    let seconds_of_day = unix_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;

    if micros == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}+00:00")
    }
}

/// Convert a day count since the Unix epoch into a calendar date.
///
/// This is the civil-from-days algorithm of Howard Hinnant: the epoch is
/// 1970-01-01 and the calendar is proleptic Gregorian.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// The host part of a URL, as the Python request log records it.
#[must_use]
pub fn api_host(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn formats_the_epoch() {
        assert_eq!(format_iso8601(0, 0), "1970-01-01T00:00:00+00:00");
    }

    #[test]
    fn formats_a_known_moment() {
        // 2026-11-17T12:34:56Z
        assert_eq!(
            format_iso8601(1_794_918_896, 0),
            "2026-11-17T12:34:56+00:00"
        );
    }

    #[test]
    fn formats_microseconds() {
        assert_eq!(
            format_iso8601(1_794_918_896, 123_456),
            "2026-11-17T12:34:56.123456+00:00"
        );
    }

    #[test]
    fn extracts_the_api_host() {
        assert_eq!(
            api_host("http://127.0.0.1:8080/v1/chat/completions"),
            Some("127.0.0.1".to_owned())
        );
        assert_eq!(api_host("not-a-url"), None);
    }
}
