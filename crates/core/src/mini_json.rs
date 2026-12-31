//! Minimal dependency-free JSON value, parser, and serializer for Core.
//!
//! Core has a strict runtime dependency boundary (protocol + serde only;
//! see `dependency_boundary` integration test), so turn metadata payloads
//! use this small internal representation instead of `serde_json`.
//! Float lexemes are validated but not retained (mirrors the original
//! working-memory parser); integer and string payloads round-trip exactly.

impl Value {
    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        }
    }

    pub(crate) fn set(&mut self, key: &str, value: Value) {
        if let Self::Obj(entries) = self {
            if let Some(entry) = entries.iter_mut().rev().find(|(k, _)| k == key) {
                entry.1 = value;
                return;
            }
            entries.push((key.to_owned(), value));
        }
    }
}

impl std::ops::Index<&str> for Value {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        static NULL: Value = Value::Null;
        self.get(key).unwrap_or(&NULL)
    }
}

fn escape_into(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

impl Value {
    fn write_json(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => out.push_str(&n.to_string()),
            // The minimal parser discards float lexemes; emit null rather than inventing digits.
            Self::Float => out.push_str("null"),
            Self::Str(s) => escape_into(out, s),
            Self::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            Self::Obj(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    escape_into(out, k);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        self.write_json(&mut out);
        f.write_str(&out)
    }
}

pub(crate) fn obj(fields: Vec<(String, Value)>) -> Value {
    Value::Obj(fields)
}

pub(crate) fn s(v: &str) -> Value {
    Value::Str(v.to_owned())
}

pub(crate) fn u(v: u64) -> Value {
    Value::Int(v as i64)
}

pub(crate) fn b(v: bool) -> Value {
    Value::Bool(v)
}

pub(crate) fn opt_s(v: Option<&str>) -> Value {
    match v {
        Some(text) => Value::Str(text.to_owned()),
        None => Value::Null,
    }
}

pub(crate) fn opt_string(v: Option<String>) -> Value {
    match v {
        Some(text) => Value::Str(text),
        None => Value::Null,
    }
}

// --- Minimal dependency-free JSON parser (Core uses strict no-serde_json runtime deps) ---

#[derive(Debug, Clone, Default)]
pub(crate) enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float,
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub(crate) fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Self::Obj(entries) => Some(entries),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()
            .and_then(|entries| entries.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v))
    }
}

pub(crate) fn get_key<'a>(obj: &'a [(String, Value)], keys: &[&str]) -> Option<&'a Value> {
    for &key in keys {
        if let Some((_, v)) = obj.iter().rev().find(|(k, _)| k == key) {
            return Some(v);
        }
    }
    None
}

pub(crate) fn parse(input: &str) -> Option<Value> {
    let mut p = JsonParser {
        input,
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        match self.peek()? {
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'"' => self.parse_string().map(Value::Str),
            b't' => self.consume_lit(b"true").then_some(Value::Bool(true)),
            b'f' => self.consume_lit(b"false").then_some(Value::Bool(false)),
            b'n' => self.consume_lit(b"null").then_some(Value::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn consume_lit(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<Value> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(Value::Obj(entries));
        }
        loop {
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value(depth + 1)?;
            entries.push((key, val));
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(Value::Obj(entries));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<Value> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(Value::Arr(items));
        }
        loop {
            let val = self.parse_value(depth + 1)?;
            items.push(val);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(Value::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                        {
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(u32::from(code))?);
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                // Scan a contiguous plain run; `input` is valid UTF-8 and the
                // stop bytes (`"`, `\`, `< 0x20`) are all ASCII, so every slice
                // boundary stays on a valid UTF-8 char boundary in O(n) total.
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let cur = self.bytes[self.pos];
                    if cur == b'"' || cur == b'\\' || cur < 0x20 {
                        break;
                    }
                    self.pos += 1;
                }
                out.push_str(&self.input[start..self.pos]);
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        let s = core::str::from_utf8(slice).ok()?;
        u16::from_str_radix(s, 16).ok()
    }

    fn parse_number(&mut self) -> Option<Value> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let mut has_digit = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
            has_digit = true;
        }
        if !has_digit {
            return None;
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let mut frac_digit = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                frac_digit = true;
            }
            if !frac_digit {
                return None;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digit = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                exp_digit = true;
            }
            if !exp_digit {
                return None;
            }
        }
        let raw = &self.input[start..self.pos];
        if is_float {
            Some(Value::Float)
        } else {
            raw.parse::<i64>().ok().map(Value::Int)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_large_strings_linearly_without_losing_escapes_or_utf8() {
        let sentence = "Laporan penjualan kue nastar selesai, status pembayaran lunas untuk pelanggan é. ";
        let big_id = sentence.repeat(16_000); // ~1.28 MB
        let u_run = "\\\\u0041".repeat(200_000); // 1.4 MB raw JSON with 200k escaped \u0041
        let expected_u = "\\u0041".repeat(200_000);

        for (label, raw_body, expected_body) in [
            ("indonesian", big_id.as_str(), big_id.as_str()),
            ("u0041", u_run.as_str(), expected_u.as_str()),
        ] {
            let doc = format!(r#"{{"status":200,"body":"{raw_body}"}}"#);
            let t0 = std::time::Instant::now();
            let parsed = parse(&doc).expect("valid json");
            let elapsed = t0.elapsed();
            assert!(
                elapsed < std::time::Duration::from_secs(5),
                "{label} parse took {elapsed:?} (must stay linear)"
            );
            assert_eq!(parsed["status"].as_u64(), Some(200));
            assert_eq!(parsed["body"].as_str(), Some(expected_body));
        }

        // Control chars inside strings must still be rejected.
        assert!(parse("{\"a\":\"bad\nline\"}").is_none());
        // Escaped surrogate pair and multi-byte UTF-8 still round-trip exactly.
        let emoji = parse(r#"{"e":"halo \uD83D\uDE00 é"}"#).expect("emoji");
        assert_eq!(emoji["e"].as_str(), Some("halo 😀 é"));
    }
}
