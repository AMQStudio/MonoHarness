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
        let has_backslash = text.contains('\\');
        let mut out = text.to_owned();
        for (variant, has_pct) in &self.variants {
            out = if has_backslash {
                replace_tolerant(&out, variant, *has_pct, replacement)
            } else if *has_pct {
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
            let step = haystack[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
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

/// Replaces `needle` in `haystack` allowing JSON escapes (any number of backslashes with
/// `\uXXXX`, surrogate pairs for non-BMP chars, short escapes `\n`/`\t`/`\r`/`\b`/`\f`,
/// and backslash-escaped non-alphanumeric chars such as `\/`, `\"`, `\\`). When `has_pct`
/// is true, the two hex digits immediately after `%` match ASCII case-insensitively.
fn replace_tolerant(haystack: &str, needle: &str, has_pct: bool, replacement: &str) -> String {
    let chars: Vec<char> = needle.chars().collect();
    if chars.is_empty() {
        return haystack.to_owned();
    }
    let pct_hex = compile_percent_hex_mask(&chars, has_pct);
    let mut first_buf = [0u8; 4];
    let first_b = chars[0].encode_utf8(&mut first_buf).as_bytes()[0];
    let h = haystack.as_bytes();
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    while i < h.len() {
        // UTF-8 leading bytes and `\` never match continuation bytes (0x80..=0xBF),
        // so byte-stepping here always stops on a valid UTF-8 boundary.
        let b = h[i];
        if b != first_b && b != b'\\' {
            i += 1;
            continue;
        }
        let bs_end = if b == b'\\' {
            skip_backslashes(h, i)
        } else {
            i
        };
        if let Some(end) =
            match_tolerant_from(h, i, (bs_end > i).then_some(bs_end), &chars, &pct_hex)
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(haystack.len()));
            buf.push_str(&haystack[last..i]);
            buf.push_str(replacement);
            i = end;
            last = i;
        } else if bs_end > i {
            // Every start inside this backslash run reaches the same `bs_end`, so skip it once.
            i = bs_end;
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

fn compile_percent_hex_mask(chars: &[char], has_pct: bool) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    if !has_pct {
        return mask;
    }
    let mut i = 0usize;
    while i + 2 < chars.len() {
        if chars[i] == '%' && chars[i + 1].is_ascii_hexdigit() && chars[i + 2].is_ascii_hexdigit() {
            mask[i + 1] = true;
            mask[i + 2] = true;
            i += 3;
        } else {
            i += 1;
        }
    }
    mask
}

fn skip_backslashes(h: &[u8], mut pos: usize) -> usize {
    while h.get(pos) == Some(&b'\\') {
        pos += 1;
    }
    pos
}

fn match_tolerant_from(
    h: &[u8],
    start: usize,
    first_bs_end: Option<usize>,
    needle: &[char],
    pct_hex: &[bool],
) -> Option<usize> {
    let mut p = start;
    let mut i = 0usize;
    while i < needle.len() {
        let c = needle[i];
        let ci = pct_hex[i];
        let pre_bs = if i == 0 { first_bs_end } else { None };
        if c == '\\' {
            let mut r = 0usize;
            while i + r < needle.len() && needle[i + r] == '\\' {
                r += 1;
            }
            let next = needle.get(i + r).copied();
            let next_ci = pct_hex.get(i + r).copied().unwrap_or(false);
            p = match_backslash_run(h, p, pre_bs, r, next, next_ci)?;
            i += r;
            continue;
        }
        p = match_literal_char(h, p, c, ci)
            .or_else(|| match_backslash_escape(h, p, pre_bs, c, ci))?;
        i += 1;
    }
    Some(p)
}

fn match_backslash_run(
    h: &[u8],
    mut p: usize,
    mut pre_bs_end: Option<usize>,
    r: usize,
    next: Option<char>,
    next_ci: bool,
) -> Option<usize> {
    let mut matched = 0usize;
    while matched < r {
        if h.get(p) != Some(&b'\\') {
            return None;
        }
        let q = pre_bs_end.take().unwrap_or_else(|| skip_backslashes(h, p));
        let k = q - p;
        let remaining_bs = r - matched;
        if let Some((_, after_u)) = match_u_escape_code(h, q).filter(|(u, _)| *u == 0x005c) {
            if remaining_bs == 1 || (k >= remaining_bs && h.get(after_u) != Some(&b'\\')) {
                return Some(after_u);
            }
            p = after_u;
            matched += 1;
            continue;
        }
        if k < remaining_bs {
            return None;
        }
        if let Some(nc) = next
            && k > remaining_bs
            && has_structured_backslash_escape(h, q, nc, next_ci)
        {
            return Some(q - 1);
        }
        return Some(q);
    }
    Some(p)
}

fn match_literal_char(h: &[u8], pos: usize, c: char, ascii_ci: bool) -> Option<usize> {
    if c.is_ascii() {
        let cb = c as u8;
        let hit = h.get(pos).is_some_and(|&b| {
            if ascii_ci {
                b.eq_ignore_ascii_case(&cb)
            } else {
                b == cb
            }
        });
        return hit.then_some(pos + 1);
    }
    let mut buf = [0u8; 4];
    let cb = c.encode_utf8(&mut buf).as_bytes();
    h.get(pos..)?.starts_with(cb).then_some(pos + cb.len())
}

fn match_backslash_escape(
    h: &[u8],
    pos: usize,
    pre_bs_end: Option<usize>,
    c: char,
    ascii_ci: bool,
) -> Option<usize> {
    if h.get(pos) != Some(&b'\\') {
        return None;
    }
    let q = pre_bs_end.unwrap_or_else(|| skip_backslashes(h, pos));
    if let Some(end) = match_structured_escape_at(h, q, c, ascii_ci) {
        return Some(end);
    }
    if !c.is_ascii_alphanumeric() {
        return match_literal_char(h, q, c, false);
    }
    None
}

fn has_structured_backslash_escape(h: &[u8], q: usize, c: char, ascii_ci: bool) -> bool {
    match_structured_escape_at(h, q, c, ascii_ci).is_some()
}

fn match_structured_escape_at(h: &[u8], q: usize, c: char, ascii_ci: bool) -> Option<usize> {
    if let Some((unit, after_u)) = match_u_escape_code(h, q) {
        if let Ok(cp) = u16::try_from(c as u32) {
            if unit_matches(unit, cp, ascii_ci) {
                return Some(after_u);
            }
        } else {
            let (expected_hi, expected_lo) = encode_surrogate_pair(c);
            if unit == expected_hi {
                let mut m = 0usize;
                while h.get(after_u + m) == Some(&b'\\') {
                    m += 1;
                }
                if m >= 1
                    && let Some((lo, after_lo)) = match_u_escape_code(h, after_u + m)
                    && lo == expected_lo
                {
                    return Some(after_lo);
                }
            }
        }
    }
    match (c, h.get(q)) {
        ('\n', Some(b'n'))
        | ('\t', Some(b't'))
        | ('\r', Some(b'r'))
        | ('\x08', Some(b'b'))
        | ('\x0c', Some(b'f')) => Some(q + 1),
        _ => None,
    }
}

fn match_u_escape_code(h: &[u8], pos: usize) -> Option<(u16, usize)> {
    if pos + 5 > h.len() || h[pos] != b'u' {
        return None;
    }
    let mut val = 0u16;
    for &b in &h[pos + 1..pos + 5] {
        let digit = hex_val(b)?;
        val = (val << 4) | u16::from(digit);
    }
    Some((val, pos + 5))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn unit_matches(unit: u16, expected: u16, ascii_ci: bool) -> bool {
    if unit == expected {
        return true;
    }
    if ascii_ci
        && let (Ok(u), Ok(e)) = (u8::try_from(unit), u8::try_from(expected))
        && u.is_ascii_alphabetic()
        && e.is_ascii_alphabetic()
    {
        return u.eq_ignore_ascii_case(&e);
    }
    false
}

fn encode_surrogate_pair(c: char) -> (u16, u16) {
    let code = c as u32 - 0x1_0000;
    let hi = 0xD800 + (code >> 10) as u16;
    let lo = 0xDC00 + (code & 0x3FF) as u16;
    (hi, lo)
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

    fn escape_json_unicode(s: &str, backslashes: usize, uppercase_hex: bool) -> String {
        let prefix = "\\".repeat(backslashes);
        let mut out = String::new();
        for c in s.chars() {
            if matches!(c, '+' | '/' | '=' | '&' | ' ' | '"' | '\\') || !c.is_ascii() {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    if uppercase_hex {
                        out.push_str(&format!("{prefix}u{u:04X}"));
                    } else {
                        out.push_str(&format!("{prefix}u{u:04x}"));
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn escape_json_literal(s: &str, backslashes: usize) -> String {
        let prefix = "\\".repeat(backslashes);
        let mut out = String::new();
        for c in s.chars() {
            if matches!(c, '/' | '"' | '\\') {
                out.push_str(&prefix);
                out.push(c);
            } else {
                out.push(c);
            }
        }
        out
    }

    fn escape_json_mixed(s: &str, backslashes: usize) -> String {
        let p = "\\".repeat(backslashes);
        let mut out = String::new();
        for c in s.chars() {
            match c {
                '+' => out.push_str(&format!("{p}u002B")),
                '/' => out.push_str(&format!("{p}/")),
                '=' => out.push_str(&format!("{p}u003d")),
                '&' => out.push_str(&format!("{p}u0026")),
                ' ' => out.push_str(&format!("{p}u0020")),
                '"' => out.push_str(&format!("{p}\"")),
                '\\' => out.push_str(&format!("{p}u005C")),
                other if !other.is_ascii() => {
                    let mut units = [0u16; 2];
                    for u in other.encode_utf16(&mut units) {
                        out.push_str(&format!("{p}u{u:04x}"));
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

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
        assert_eq!(
            redact_encoded("a\\u002bb\\u003dc", &["a+b=c"], "***"),
            "a\\u002bb\\u003dc"
        );
    }

    fn lowercase_percent_hex(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit()
            {
                out.push('%');
                out.push((bytes[i + 1] as char).to_ascii_lowercase());
                out.push((bytes[i + 2] as char).to_ascii_lowercase());
                i += 3;
            } else {
                let ch = s[i..].chars().next().expect("valid utf8");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }

    #[test]
    fn tolerant_json_escape_matrix_across_styles_backslashes_and_forms() {
        // Contains + / = & space " \ and a non-ASCII letter (é).
        let secret = "Kp+1/2=3&4 5\"6\\é7";
        let bytes = secret.as_bytes();
        let b64_std = base64_encode(bytes, STD_ALPHABET, true);
        let pct_upper = percent_encode(
            bytes,
            |b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'),
            false,
        );
        let pct_lower = lowercase_percent_hex(&pct_upper);
        let pct_plus = percent_encode(
            bytes,
            |b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'),
            true,
        );
        // Also escape `%` as `\u0025` for percent forms.
        let escape_pct_u = |s: &str, bs: usize, upper: bool| {
            let p = "\\".repeat(bs);
            let plus = if upper {
                format!("{p}u002B")
            } else {
                format!("{p}u002b")
            };
            s.replace('%', &format!("{p}u0025")).replace('+', &plus)
        };

        let redactor = PreparedRedactor::new(&[secret]);
        let forms = [
            ("plain", secret.to_owned()),
            ("b64_std", b64_std),
            ("pct_upper", pct_upper),
            ("pct_lower", pct_lower),
            ("pct_plus", pct_plus),
        ];

        for (form_name, form_val) in &forms {
            for bs in 1..=4 {
                let styles = [
                    ("unicode_lower", escape_json_unicode(form_val, bs, false)),
                    ("unicode_upper", escape_json_unicode(form_val, bs, true)),
                    ("literal", escape_json_literal(form_val, bs)),
                    ("mixed", escape_json_mixed(form_val, bs)),
                ];
                for (style_name, encoded) in styles {
                    let text = format!("before={encoded};after=ok");
                    let got = redactor.redact(&text, "***");
                    assert_eq!(
                        got, "before=***;after=ok",
                        "leaked form={form_name} bs={bs} style={style_name} encoded={encoded}"
                    );
                }
                if form_name.starts_with("pct_") {
                    let pct_u = escape_pct_u(form_val, bs, bs % 2 == 0);
                    let text = format!("before={pct_u};after=ok");
                    let got = redactor.redact(&text, "***");
                    assert_eq!(
                        got, "before=***;after=ok",
                        "leaked form={form_name} bs={bs} style=pct_u0025 encoded={pct_u}"
                    );
                }
            }
        }
    }

    #[test]
    fn json_short_escapes_and_surrogate_pairs_are_redacted() {
        let ctrl_secret = "Ln\nTb\tCr\rBs\x08Ff\x0c!";
        let redactor = PreparedRedactor::new(&[ctrl_secret]);
        for bs in 1..=4 {
            let p = "\\".repeat(bs);
            let short_form = format!("Ln{p}nTb{p}tCr{p}rBs{p}bFf{p}f!");
            assert_eq!(
                redactor.redact(&short_form, "***"),
                "***",
                "short escape bs={bs} leaked: {short_form}"
            );
            let mixed_short = format!("Ln{p}u000aTb{p}tCr{p}u000DBs{p}bFf{p}u000c!");
            assert_eq!(
                redactor.redact(&mixed_short, "***"),
                "***",
                "mixed short escape bs={bs} leaked: {mixed_short}"
            );
        }

        // Outside-BMP character (U+1F600 = surrogate pair \uD83D\uDE00)
        let emoji_secret = "Key😀+End\\x";
        let emoji_redactor = PreparedRedactor::new(&[emoji_secret]);
        for (hi_bs, lo_bs) in [(1, 1), (2, 2), (3, 3), (4, 4), (2, 1), (1, 3)] {
            let hp = "\\".repeat(hi_bs);
            let lp = "\\".repeat(lo_bs);
            let text = format!("v=Key{hp}uD83D{lp}ude00{hp}u002bEnd{lp}u005cx!");
            assert_eq!(
                emoji_redactor.redact(&text, "***"),
                "v=***!",
                "surrogate pair hi_bs={hi_bs} lo_bs={lo_bs} leaked: {text}"
            );
        }
    }

    #[test]
    fn backslash_inside_key_followed_by_escaped_next_char_matches() {
        let secret = "ab\\cd+e";
        let redactor = PreparedRedactor::new(&[secret]);
        for text in [
            "ab\\cd+e",
            "ab\\\\cd+e",
            "ab\\\\\\cd+e",
            "ab\\\\\\\\cd+e",
            "ab\\u005ccd\\u002be",
            "ab\\\\u005ccd\\\\u002be",
            "ab\\\\u0063d+e",
            "ab\\\\\\u0063d+e",
            "ab\\\\\\\\\\u0063d\\u002Be",
        ] {
            assert_eq!(redactor.redact(text, "***"), "***", "failed on {text}");
        }
        // Double-backslash key.
        let dbl = "ab\\\\cd!";
        let dbl_redactor = PreparedRedactor::new(&[dbl]);
        assert_eq!(dbl_redactor.redact("ab\\\\cd!", "***"), "***");
        assert_eq!(dbl_redactor.redact("ab\\\\\\\\cd!", "***"), "***");
        assert_eq!(dbl_redactor.redact("ab\\u005c\\u005ccd!", "***"), "***");
        assert_eq!(dbl_redactor.redact("ab\\\\\\u005ccd!", "***"), "***");
        // Single backslash in text must not match double-backslash key.
        assert_eq!(dbl_redactor.redact("ab\\cd!", "***"), "ab\\cd!");
    }

    #[test]
    fn ordinary_words_wrong_keys_wrong_case_and_utf8_boundaries_stay_intact() {
        let secret = "Ab+Cd\\Ef=é";
        let redactor = PreparedRedactor::new(&[secret]);

        // Ordinary words (with and without backslashes) remain intact.
        for benign in [
            "Laporan penjualan kue nastar selesai, status pembayaran lunas.",
            "Line one\\nLine two\\tTabbed\\r\\n",
            "Different key Ab\\u002bCd\\u005cEf\\u003dè",
            "Wrong case ab\\u002bCd\\u005cEf\\u003dé",
            "Wrong case unicode A\\u0042+Cd\\Ef=é",
            "Short escape not letter: s3cr+\\t is not s3cr+t",
        ] {
            assert_eq!(
                redactor.redact(benign, "***"),
                benign,
                "corrupted: {benign}"
            );
        }

        // Multi-byte UTF-8 next to redacted secret stays valid UTF-8.
        let mixed = "halo 😀 Ab\\u002bCd\\u005cEf\\u003d\\u00e9 selesai 🎉";
        assert_eq!(redactor.redact(mixed, "***"), "halo 😀 *** selesai 🎉");
    }

    #[test]
    fn long_runs_of_backslashes_and_unicode_escapes_stay_linear() {
        let secret = "Ab+Cd\\Ef=é";
        let bs_secret = "\\b+Cd/Ef=1";
        let redactor = PreparedRedactor::new(&[secret, bs_secret]);
        let run = "\\".repeat(200_000);
        let limit = std::time::Duration::from_secs(1);

        // 200,000 backslashes alone.
        let t0 = std::time::Instant::now();
        let got_only = redactor.redact(&run, "***");
        assert!(t0.elapsed() < limit, "bare run took {:?}", t0.elapsed());
        assert_eq!(got_only.len(), run.len());

        // 200,000 backslashes followed by a key starting with a letter (plain and \u-escaped).
        let with_plain = format!("{run}{secret}");
        let t1 = std::time::Instant::now();
        let got_plain = redactor.redact(&with_plain, "***");
        assert!(
            t1.elapsed() < limit,
            "plain after run took {:?}",
            t1.elapsed()
        );
        assert_eq!(got_plain, format!("{run}***"));

        let with_esc_first = format!("{run}u0041b\\u002bCd\\u005cEf\\u003d\\u00e9");
        let t2 = std::time::Instant::now();
        let got_esc_first = redactor.redact(&with_esc_first, "***");
        assert!(
            t2.elapsed() < limit,
            "escaped first char after run took {:?}",
            t2.elapsed()
        );
        assert_eq!(got_esc_first, "***");

        // 200,000 backslashes followed by a key starting with a backslash.
        let with_bs_key = format!("{run}b+Cd/Ef=1");
        let t3 = std::time::Instant::now();
        let got_bs_key = redactor.redact(&with_bs_key, "***");
        assert!(
            t3.elapsed() < limit,
            "backslash-leading key after run took {:?}",
            t3.elapsed()
        );
        assert_eq!(got_bs_key, "***");

        // 200,000 repetitions of \u0041 (no match, and match right after).
        // Under parallel unoptimized debug builds, scanning 1.2 MB across ~28 variants
        // stays linear well within 3s (quadratic would take minutes).
        let u_limit = std::time::Duration::from_secs(3);
        let u_run = "\\u0041".repeat(200_000);
        let t4 = std::time::Instant::now();
        let got_u = redactor.redact(&u_run, "***");
        assert!(t4.elapsed() < u_limit, "u0041 run took {:?}", t4.elapsed());
        assert_eq!(got_u.len(), u_run.len());

        let with_u_key = format!("{u_run}{secret}");
        let t5 = std::time::Instant::now();
        let got_u_key = redactor.redact(&with_u_key, "***");
        assert!(
            t5.elapsed() < u_limit,
            "key after u0041 run took {:?}",
            t5.elapsed()
        );
        assert_eq!(got_u_key, format!("{u_run}***"));
    }
}
