//! Secret redaction across plain, percent-encoded, base64, and JSON-escaped forms.

use std::collections::BTreeSet;

/// Minimum byte length before a secret value is redacted in plain or encoded form.
pub const MIN_REDACTED_SECRET_LEN: usize = 6;

const STD_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Precomputed encoded secret variants sorted longest-first for fast repeated redaction.
#[derive(Debug, Clone, Default)]
pub struct PreparedRedactor {
    /// Short secrets (< [`MIN_REDACTED_SECRET_LEN`]) matched only in exact form when requested.
    exact_short: Vec<String>,
    /// All plain and encoded variants for secrets >= [`MIN_REDACTED_SECRET_LEN`], longest first.
    /// Second tuple element is `true` when the variant contains `%` and needs case-insensitive hex matching.
    variants: Vec<(String, bool)>,
}

impl PreparedRedactor {
    /// Builds a [`PreparedRedactor`] for `secrets` (precomputing all encoded forms once).
    #[must_use]
    pub fn new(secrets: &[&str]) -> Self {
        let mut short_set = BTreeSet::new();
        let mut set = BTreeSet::new();
        for &raw in secrets {
            if raw.is_empty() {
                continue;
            }
            if raw.len() < MIN_REDACTED_SECRET_LEN {
                short_set.insert(raw.to_owned());
            } else {
                collect_variants(raw, &mut set);
            }
        }
        let mut exact_short: Vec<String> = short_set.into_iter().collect();
        exact_short.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let mut ordered: Vec<String> = set.into_iter().collect();
        ordered.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let variants = ordered
            .into_iter()
            .map(|v| {
                let has_pct = v.contains('%');
                (v, has_pct)
            })
            .collect();
        Self {
            exact_short,
            variants,
        }
    }

    /// Replaces encoded variants of secrets >= [`MIN_REDACTED_SECRET_LEN`] with `replacement`.
    #[must_use]
    pub fn redact(&self, text: &str, replacement: &str) -> String {
        if self.variants.is_empty() {
            return text.to_owned();
        }
        let mut out = text.to_owned();
        for (variant, has_pct) in &self.variants {
            out = if *has_pct {
                replace_percent_hex_ci(&out, variant, replacement)
            } else {
                out.replace(variant.as_str(), replacement)
            };
        }
        out
    }

    /// Replaces both short exact secrets (< [`MIN_REDACTED_SECRET_LEN`]) and all encoded forms
    /// of longer secrets with `replacement`.
    #[must_use]
    pub fn redact_including_short(&self, text: &str, replacement: &str) -> String {
        let mut out = self.redact(text, replacement);
        for raw in &self.exact_short {
            out = out.replace(raw.as_str(), replacement);
        }
        out
    }
}

/// Replaces occurrences of every secret (of length >= [`MIN_REDACTED_SECRET_LEN`])
/// and its percent-encoded, base64 (standard/URL-safe, padded/unpadded, and all
/// 3 byte alignments), and JSON-escaped forms with `replacement`, longest first.
#[must_use]
pub fn redact_encoded(text: &str, secrets: &[&str], replacement: &str) -> String {
    PreparedRedactor::new(secrets).redact(text, replacement)
}

fn collect_variants(raw: &str, out: &mut BTreeSet<String>) {
    out.insert(raw.to_owned());
    let bytes = raw.as_bytes();

    // Percent-encoded forms (RFC 3986 unreserved, path-safe `/`, encodeURIComponent, all bytes),
    // with space as `%20` or `+`. Hex digits are matched case-insensitively during replacement.
    fn unreserved(b: u8) -> bool {
        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
    }
    fn path_safe(b: u8) -> bool {
        unreserved(b) || b == b'/'
    }
    fn js_safe(b: u8) -> bool {
        unreserved(b) || matches!(b, b'!' | b'\'' | b'(' | b')' | b'*')
    }
    for safe in [unreserved as fn(u8) -> bool, path_safe, js_safe] {
        out.insert(percent_encode(bytes, safe, false));
        out.insert(percent_encode(bytes, safe, true));
    }
    out.insert(percent_encode(bytes, |_| false, false));

    // Standard & URL-safe base64, padded and unpadded.
    let std_pad = base64_encode(bytes, STD_ALPHABET, true);
    let std_np = base64_encode(bytes, STD_ALPHABET, false);
    let url_pad = base64_encode(bytes, URL_ALPHABET, true);
    let url_np = base64_encode(bytes, URL_ALPHABET, false);
    if std_pad.contains(['+', '/', '=']) {
        out.insert(percent_encode(std_pad.as_bytes(), unreserved, false));
        out.insert(percent_encode(std_np.as_bytes(), unreserved, false));
    }
    out.insert(std_pad);
    out.insert(std_np);
    out.insert(url_pad);
    out.insert(url_np);

    // Base64 slices invariant to prefix length mod 3 (covers offsets 1 and 2 inside larger text).
    for alphabet in [STD_ALPHABET, URL_ALPHABET] {
        for off in [1usize, 2] {
            let mut padded = vec![0u8; off];
            padded.extend_from_slice(bytes);
            let enc = base64_encode(&padded, alphabet, true);
            let start = (8 * off).div_ceil(6);
            let end = (8 * (off + bytes.len())) / 6;
            if end > start && end - start >= MIN_REDACTED_SECRET_LEN && end <= enc.len() {
                out.insert(enc[start..end].to_owned());
            }
        }
    }

    // JSON-escaped forms (including `\/` and double-escaped strings embedded in JSON).
    if let Ok(quoted) = serde_json::to_string(raw) {
        let escaped = quoted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(&quoted);
        out.insert(escaped.to_owned());
        if escaped.contains('/') {
            out.insert(escaped.replace('/', "\\/"));
        }
        if let Ok(double_quoted) = serde_json::to_string(escaped) {
            let double_escaped = double_quoted
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(&double_quoted);
            out.insert(double_escaped.to_owned());
        }
    }
}

fn percent_encode(bytes: &[u8], is_safe: fn(u8) -> bool, plus_space: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if plus_space && b == b' ' {
            out.push('+');
        } else if is_safe(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn base64_encode(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((triple >> 18) & 0x3f) as usize] as char);
        out.push(alphabet[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[((triple >> 6) & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(triple & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

/// Replaces `needle` in `haystack`, matching exact bytes everywhere except the two ASCII hex
/// digits immediately following `%`, which match case-insensitively.
fn replace_percent_hex_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return haystack.to_owned();
    }
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    while i + n.len() <= h.len() {
        if matches_percent_hex_ci(&h[i..i + n.len()], n) {
            let buf = out.get_or_insert_with(|| String::with_capacity(haystack.len()));
            buf.push_str(&haystack[last..i]);
            buf.push_str(replacement);
            i += n.len();
            last = i;
        } else {
            i += 1;
        }
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&haystack[last..]);
            buf
        }
        None => haystack.to_owned(),
    }
}

fn matches_percent_hex_ci(slice: &[u8], needle: &[u8]) -> bool {
    let mut j = 0usize;
    while j < needle.len() {
        if slice[j] == b'%'
            && needle[j] == b'%'
            && j + 2 < needle.len()
            && needle[j + 1].is_ascii_hexdigit()
            && needle[j + 2].is_ascii_hexdigit()
        {
            if !slice[j + 1].eq_ignore_ascii_case(&needle[j + 1])
                || !slice[j + 2].eq_ignore_ascii_case(&needle[j + 2])
            {
                return false;
            }
            j += 3;
        } else if slice[j] == needle[j] {
            j += 1;
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_case_percent_hex_matches_but_letter_case_stays_exact() {
        let secret = "Ab+Cd/Ef=12";
        assert_eq!(redact_encoded("Ab%2bCd%2FEf%3d12", &[secret], "***"), "***");
        // Different casing of the secret's own letters is not the secret.
        assert_eq!(
            redact_encoded("ab%2Bcd%2Fef%3D12", &[secret], "***"),
            "ab%2Bcd%2Fef%3D12"
        );
    }

    #[test]
    fn short_values_below_minimum_are_left_alone() {
        assert_eq!(
            redact_encoded("hello world", &["hello"], "***"),
            "hello world"
        );
    }
}
