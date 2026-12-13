//! Shared pure-Rust text-indexing helpers for recall (`[YYYY-MM-DD] {actor}: {text}` formatting).
//!
//! Lexical relevance is intentionally language-agnostic: high-frequency function words in any
//! language are down-weighted mathematically by corpus BM25 IDF rather than hardcoded wordlists.

use monoharness_protocol::Time;

/// Formats `time` as a deterministic UTC calendar date `YYYY-MM-DD`.
#[must_use]
pub fn format_utc_date(time: Time) -> String {
    let total_secs = time.as_millis() / 1_000;
    let days = (total_secs / 86_400) as i64;
    // Howard Hinnant civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}")
}

/// Formats an event's clean body text with its UTC date and actor as `[YYYY-MM-DD] {actor}: {text}`.
///
/// Returns an empty string when `body_text` is blank so empty bookkeeping events are never indexed.
#[must_use]
pub fn format_indexed_event_text(timestamp_ms: Time, actor: &str, body_text: &str) -> String {
    if body_text.trim().is_empty() {
        return String::new();
    }
    let clean_actor = actor.trim();
    if clean_actor.is_empty() {
        format!("[{}] {body_text}", format_utc_date(timestamp_ms))
    } else {
        format!(
            "[{}] {clean_actor}: {body_text}",
            format_utc_date(timestamp_ms)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_indexed_event_text_prefixes_date_and_actor() {
        // 2023-05-08T13:14:00Z = 1683551640000 ms
        let ts = Time::from_millis(1_683_551_640_000);
        assert_eq!(
            format_indexed_event_text(ts, "Caroline", "I went to the support group"),
            "[2023-05-08] Caroline: I went to the support group"
        );
        assert_eq!(format_indexed_event_text(ts, "Caroline", "   "), "");
    }
}
