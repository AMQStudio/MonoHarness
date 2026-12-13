//! Shared pure-Rust text-indexing helpers for recall (`[YYYY-MM-DD] {actor}: {text}` formatting
//! and English/Indonesian stopword filtering).

use monoharness_protocol::Time;

/// Sorted lowercase English + Indonesian stopwords stripped before FTS5/BM25 query construction.
///
/// Digits and numeric tokens (e.g. dates, years, counts) are intentionally excluded so date- and
/// count-scoped queries remain intact.
const STOPWORDS_EN_ID: &[&str] = &[
    "a", "about", "above", "ada", "adalah", "after", "again", "against", "agar", "akan", "aku",
    "all", "am", "an", "and", "anda", "antara", "any", "apa", "apakah", "are", "aren", "as", "at",
    "atau", "bagaimana", "bagi", "bahwa", "banyak", "baru", "be", "beberapa", "because", "been",
    "before", "being", "below", "belum", "berapa", "between", "bisa", "both", "buat", "bukan",
    "but", "by", "can", "cannot", "could", "couldn", "dalam", "dan", "dapat", "dari", "dengan",
    "di", "dia", "did", "didn", "do", "does", "doesn", "doing", "don", "down", "dulu", "during",
    "each", "engkau", "few", "for", "from", "further", "ga", "gak", "gimana", "gw", "had", "hadn",
    "hanya", "harus", "has", "hasn", "have", "haven", "having", "he", "her", "here", "hers",
    "herself", "him", "himself", "his", "how", "i", "ia", "if", "in", "ini", "into", "is", "isn",
    "it", "its", "itself", "itu", "jadi", "jika", "juga", "just", "kalau", "kalo", "kami", "kamu",
    "kapan", "karena", "ke", "kemana", "kenapa", "kepada", "kita", "kok", "ku", "lagi", "lain",
    "lalu", "lebih", "ll", "lu", "m", "maka", "mana", "masih", "mau", "me", "memang", "mereka",
    "more", "most", "mu", "mustn", "my", "myself", "no", "nor", "not", "now", "nya", "of", "off",
    "oleh", "on", "once", "only", "or", "other", "our", "ours", "ourselves", "out", "over", "own",
    "pada", "padahal", "para", "pasti", "pernah", "punya", "re", "s", "saat", "saja", "sama",
    "same", "sangat", "saya", "sebagai", "sebuah", "secara", "sedang", "sehingga", "sejak",
    "sekali", "sekarang", "selalu", "selama", "semua", "sendiri", "seperti", "serta", "setelah",
    "shan", "she", "should", "shouldn", "siapa", "so", "some", "such", "sudah", "supaya", "t",
    "tadi", "tahu", "tak", "tanpa", "tapi", "telah", "tentang", "tersebut", "tetapi", "than",
    "that", "the", "their", "theirs", "them", "themselves", "then", "there", "these", "they",
    "this", "those", "through", "tidak", "to", "too", "udah", "under", "until", "untuk", "up",
    "ve", "very", "was", "wasn", "we", "were", "weren", "what", "when", "where", "which", "while",
    "who", "whom", "why", "will", "with", "won", "would", "wouldn", "yang", "yg", "you", "your",
    "yours", "yourself", "yourselves",
];

/// Returns `true` when `token` (case-insensitive) is a common English or Indonesian stopword.
#[must_use]
pub fn is_recall_stopword(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    STOPWORDS_EN_ID.binary_search(&lower.as_str()).is_ok()
}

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
        format!("[{}] {clean_actor}: {body_text}", format_utc_date(timestamp_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopwords_table_is_sorted_and_excludes_digits() {
        for pair in STOPWORDS_EN_ID.windows(2) {
            assert!(
                pair[0] < pair[1],
                "stopwords must be strictly sorted and deduplicated: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
        assert!(is_recall_stopword("The"));
        assert!(is_recall_stopword("yang"));
        assert!(!is_recall_stopword("2023"));
        assert!(!is_recall_stopword("Caroline"));
    }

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
