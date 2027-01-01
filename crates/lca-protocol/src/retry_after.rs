//! The delay a throttled provider asks for, inside its failure message (gh #750).

use std::time::Duration;

/// Append the header's value as the last thing in a failure message.
/// `None` or a blank value changes nothing.
pub fn append_retry_after(message: String, value: Option<&str>) -> String {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => format!("{message} retry-after: {value}"),
        None => message,
    }
}

/// The delay a failure message asks for. `now_ms` is Unix time in milliseconds.
///
/// A server-requested delay rides the error text as a trailing
/// `retry-after` / `retry-after-ms` token. Seconds (a float; `retry-after-ms`
/// is millis) first, then an HTTP-date minus now; anything else is `None` and
/// the caller falls back to exponential backoff (pi's NaN branch). The last
/// token in the message counts, because the real header is appended last.
pub fn requested_delay(message: &str, now_ms: u64) -> Option<Duration> {
    const RETRY_AFTER: &str = "retry-after:";
    const RETRY_AFTER_MS: &str = "retry-after-ms:";
    let lower = message.to_ascii_lowercase();
    let ms = lower.rfind(RETRY_AFTER_MS);
    let seconds = lower.rfind(RETRY_AFTER);
    let (index, marker, is_ms) = match (ms, seconds) {
        (Some(ms), Some(seconds)) if ms > seconds => (ms, RETRY_AFTER_MS, true),
        (_, Some(seconds)) => (seconds, RETRY_AFTER, false),
        (Some(ms), None) => (ms, RETRY_AFTER_MS, true),
        (None, None) => return None,
    };
    let raw = lower[index + marker.len()..].trim_start();
    if is_ms {
        // Already millis (pi's `retry-after-ms`): clamp negatives to
        // due-now the way a sleep does; only non-finite falls back.
        return first_token(raw).parse::<f64>().ok().and_then(|ms| {
            ms.is_finite()
                .then(|| Duration::from_millis(ms.max(0.0) as u64))
        });
    }
    // Seconds are one token; an HTTP-date has spaces, so try the
    // token first and the line remainder as a date second.
    if let Ok(secs) = first_token(raw).parse::<f64>()
        && let Some(delay) = millis_from_secs(secs)
    {
        return Some(delay);
    }
    let date_text = raw
        .trim_end_matches(['"', '\'', '}', ']', ')', '.', ','])
        .trim_end();
    let date_ms = http_date_ms(date_text)?;
    Some(Duration::from_millis(date_ms.saturating_sub(now_ms)))
}

/// The first whitespace-delimited token, stripped of JSON wrapping.
fn first_token(raw: &str) -> &str {
    raw.split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(['"', '\'', '{', '['])
        .trim_end_matches(['"', '\'', ',', '}', ']'])
}

/// Finite seconds to a `Duration`, clamped at zero; non-finite
/// falls back to backoff.
fn millis_from_secs(secs: f64) -> Option<Duration> {
    if !secs.is_finite() {
        return None;
    }
    Some(Duration::from_millis(
        secs.max(0.0).mul_add(1000.0, 0.0) as u64
    ))
}

/// Parse an IMF-fixdate (`Mon, 12 Oct 2026 00:01:00 GMT`) to epoch
/// millis. Hand-rolled (Howard Hinnant's days-from-civil): the one
/// header format worth honoring without a date crate.
/// ponytail: IMF-fixdate only; another date shape falls back to backoff.
fn http_date_ms(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let weekday = parts.next()?;
    if !weekday.ends_with(',') {
        return None;
    }
    let day: u64 = parts.next()?.parse().ok()?;
    let month = match parts.next()? {
        "Jan" | "jan" => 1,
        "Feb" | "feb" => 2,
        "Mar" | "mar" => 3,
        "Apr" | "apr" => 4,
        "May" | "may" => 5,
        "Jun" | "jun" => 6,
        "Jul" | "jul" => 7,
        "Aug" | "aug" => 8,
        "Sep" | "sep" => 9,
        "Oct" | "oct" => 10,
        "Nov" | "nov" => 11,
        "Dec" | "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let time = parts.next()?;
    let mut clock = time.split(':');
    let hour: u64 = clock.next()?.parse().ok()?;
    let minute: u64 = clock.next()?.parse().ok()?;
    let second: u64 = clock.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 || !parts.next()?.eq_ignore_ascii_case("GMT") {
        return None;
    }
    if !(1..=31).contains(&day) {
        return None;
    }
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let yoe = (shifted - era * 400) as u64;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as u64 * 146097 + doe - 719468;
    Some(days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000)
}

#[cfg(test)]
mod tests {
    use super::{append_retry_after, requested_delay};
    use std::time::Duration;

    // Verifies: gh #52 - a `retry-after` token in the provider error
    // (seconds, pi's `retry-after` / `retry-after-ms`) sets the delay.
    #[test]
    fn retry_after_seconds_are_honored() {
        assert_eq!(
            requested_delay("provider returned HTTP 429: busy retry-after: 2", 0),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            requested_delay("provider returned HTTP 503: busy retry-after-ms: 1500", 0),
            Some(Duration::from_millis(1500))
        );
    }

    // Verifies: gh #52 - an HTTP-date `retry-after` sleeps until the
    // named instant (pi's `Date.parse` branch); a past date is due now.
    #[test]
    fn retry_after_http_date_is_honored() {
        // 2026-10-12T00:01:00Z: 60s after the 00:00:00Z fixture now.
        let now_ms = 1_791_763_200_000u64; // 2026-10-12T00:00:00Z
        assert_eq!(
            requested_delay(
                "provider returned HTTP 429: busy retry-after: Mon, 12 Oct 2026 00:01:00 GMT",
                now_ms
            ),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            requested_delay(
                "provider returned HTTP 429: busy retry-after: Mon, 12 Oct 2026 00:00:00 GMT",
                now_ms + 5_000
            ),
            Some(Duration::ZERO)
        );
    }

    // Verifies: gh #52 - an unparseable `retry-after` (pi's NaN branch)
    // is not a delay: the caller falls back to exponential backoff.
    #[test]
    fn unparseable_retry_after_falls_back_to_backoff() {
        assert_eq!(
            requested_delay("provider returned HTTP 429: busy retry-after: soon", 0),
            None
        );
        assert_eq!(requested_delay("provider returned HTTP 429: busy", 0), None);
    }

    // Verifies: gh #750 - the last `retry-after:` in a message wins, so a
    // server repeating the words in its own error cannot hide the real header.
    #[test]
    fn the_last_retry_after_in_a_message_wins() {
        assert_eq!(
            requested_delay(
                "provider returned HTTP 429: server said retry-after: 1 retry-after: 9",
                0
            ),
            Some(Duration::from_secs(9))
        );
        assert_eq!(
            requested_delay(
                "provider returned HTTP 429: retry-after-ms: 10 retry-after-ms: 250",
                0
            ),
            Some(Duration::from_millis(250))
        );
    }

    // Verifies: gh #750 - a millisecond marker shorter than its own prefix
    // does not cut the slice out of range and the last marker wins.
    #[test]
    fn a_millisecond_marker_is_sliced_at_its_own_length() {
        assert_eq!(requested_delay("HTTP 429: busy retry-after-ms:", 0), None);
        assert_eq!(
            requested_delay("HTTP 429: retry-after-ms:1500", 0),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(requested_delay("HTTP 429: retry-after-ms:é", 0), None);
        assert_eq!(
            requested_delay("HTTP 429: retry-after-ms: 20 retry-after: 30", 0),
            Some(Duration::from_secs(30))
        );
    }

    // Verifies: gh #750 - a missing or blank header changes nothing.
    #[test]
    fn a_blank_header_adds_nothing() {
        assert_eq!(append_retry_after("busy".to_string(), None), "busy");
        assert_eq!(append_retry_after("busy".to_string(), Some("   ")), "busy");
        assert_eq!(
            append_retry_after("busy".to_string(), Some(" 5 ")),
            "busy retry-after: 5"
        );
    }
}
