//! Strict `R | null` schema generation, output parsing, and rubric decoding.
//!
//! Enforces strict nullable JSON schemas for `think`, `act`, `expect`, `resolve`,
//! `revise`, and `consolidate` (`gist`, `lesson`, `procedure`), decodes `[0, 20]`
//! confidence (`c_raw = k / 20`) and balanced `1..=5` motivation, falls back to a
//! single `think` act on act-less plain text, and returns diagnostic [`FailedWake`]
//! errors naming the offending field on any schema violation.

use core::fmt;

use monoharness_protocol::schema::generate_json_schema;
use monoharness_protocol::{
    CURRENT_PROTOCOL_VERSION, ClassificationVerdict, ConsolidateOutput, OpaquePayload,
    ProtocolVersion, ThoughtAct, ThoughtBatch, check_version,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Balanced `1..=5` motivation level decoded from `think` / `act` acts (`A-10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotivationLevel {
    /// `1`: strong preference to stay silent.
    DoNotSpeak = 1,
    /// `2`: mild preference to stay silent.
    PreferSilence = 2,
    /// `3`: balanced / neutral.
    Neutral = 3,
    /// `4`: mild preference to speak / act.
    PreferSpeak = 4,
    /// `5`: strong necessity to speak / act.
    MustSpeak = 5,
}

impl MotivationLevel {
    /// Decodes a `1..=5` integer into [`MotivationLevel`].
    pub fn from_u8(value: u8) -> Result<Self, FailedWake> {
        match value {
            1 => Ok(Self::DoNotSpeak),
            2 => Ok(Self::PreferSilence),
            3 => Ok(Self::Neutral),
            4 => Ok(Self::PreferSpeak),
            5 => Ok(Self::MustSpeak),
            _ => Err(FailedWake::new(
                "motivation",
                format!("motivation {value} must be an integer in 1..=5"),
            )),
        }
    }
}

/// Decoded rubric values for a `think` or `act` step (`A-10`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DecodedRubric {
    pub motivation: u8,
    pub motivation_level: MotivationLevel,
    pub confidence_0_20: u8,
    /// Raw uncalibrated confidence `k / 20.0` in `[0.0, 1.0]`.
    pub c_raw: f64,
}

/// Decodes and validates `[1, 5]` motivation and `[0, 20]` confidence into `c_raw = k / 20`.
pub fn decode_rubric(motivation: u8, confidence_0_20: u8) -> Result<DecodedRubric, FailedWake> {
    let motivation_level = MotivationLevel::from_u8(motivation)?;
    if confidence_0_20 > 20 {
        return Err(FailedWake::new(
            "confidence_0_20",
            format!("confidence_0_20 {confidence_0_20} must be an integer in 0..=20"),
        ));
    }
    Ok(DecodedRubric {
        motivation,
        motivation_level,
        confidence_0_20,
        c_raw: f64::from(confidence_0_20) / 20.0,
    })
}

/// Diagnostic error returned when model output violates the strict `R | null` contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedWake {
    pub field: String,
    pub reason: String,
    pub act_index: Option<usize>,
    pub act_kind: Option<String>,
}

impl FailedWake {
    /// Constructs a `FailedWake` error naming the wrong `field`.
    #[must_use]
    pub fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            reason: reason.into(),
            act_index: None,
            act_kind: None,
        }
    }

    /// Attaches the offending act index and act kind for diagnostics.
    #[must_use]
    pub fn with_act(mut self, index: usize, kind: Option<String>) -> Self {
        self.act_index = Some(index);
        self.act_kind = kind;
        self
    }
}

impl fmt::Display for FailedWake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed_wake on field '{}': {}", self.field, self.reason)
    }
}

impl std::error::Error for FailedWake {}

/// Options controlling strict `R | null` output decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParseOptions {
    /// When `true`, every optional `R | null` field must be explicitly present (either `R` or `null`).
    pub require_explicit_nulls: bool,
    /// Protocol version supported by this caller (defaults to `CURRENT_PROTOCOL_VERSION`).
    pub supported_version: Option<ProtocolVersion>,
}

/// Payload key carrying the agent-written natural-language permission question
/// (`human_prompt`) on JSON-object action payloads. The wire protocol is frozen, so an
/// `act`'s optional top-level `human_prompt` is folded into its payload under this key at
/// parse time; Core copies payloads verbatim into held actions and the gateway surface
/// extracts the prompt for the approvals UI.
pub const HUMAN_PROMPT_PAYLOAD_KEY: &str = "human_prompt";

/// Decoded output of a reasoning or consolidation model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedModelActs {
    pub protocol_version: ProtocolVersion,
    pub acts: Vec<ThoughtAct>,
    pub rubrics: Vec<Option<DecodedRubric>>,
    /// `true` when the model returned act-less plain text and fell back to one `think` act.
    pub fallback_plain_text: bool,
}

/// Generates the strict JSON Schema Draft 2020-12 for [`ThoughtBatch`] with
/// `additionalProperties: false` and all properties listed in `required` (`R | null`).
#[must_use]
pub fn strict_thought_batch_schema() -> Value {
    let mut schema = generate_json_schema::<ThoughtBatch>();
    tighten_object_schemas(&mut schema);
    tighten_thought_batch_constraints(&mut schema);
    schema
}

/// Generates the strict JSON Schema Draft 2020-12 for [`ClassificationVerdict`].
#[must_use]
pub fn strict_classification_verdict_schema() -> Value {
    let mut schema = generate_json_schema::<ClassificationVerdict>();
    tighten_object_schemas(&mut schema);
    tighten_classification_verdict_constraints(&mut schema);
    schema
}

/// Converts a strict JSON Schema Draft 2020-12 (`oneOf` + `$schema`) into a
/// `responseJsonSchema`-compatible schema (`anyOf`, no `$schema`) without altering
/// [`strict_thought_batch_schema`] or [`strict_classification_verdict_schema`].
#[must_use]
pub fn anyof_response_schema(mut schema: Value) -> Value {
    normalize_anyof_schema(&mut schema);
    schema
}

fn normalize_anyof_schema(val: &mut Value) {
    match val {
        Value::Object(map) => {
            map.remove("$schema");
            if let Some(one_of) = map.remove("oneOf") {
                match map.get_mut("anyOf") {
                    Some(Value::Array(existing)) => {
                        if let Value::Array(items) = one_of {
                            existing.extend(items);
                        }
                    }
                    _ => {
                        map.insert("anyOf".to_owned(), one_of);
                    }
                }
            }
            for child in map.values_mut() {
                normalize_anyof_schema(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_anyof_schema(item);
            }
        }
        _ => {}
    }
}

fn tighten_thought_batch_constraints(val: &mut Value) {
    match val {
        Value::Object(map) => {
            let mut is_act_variant = false;
            if let Some(Value::Object(props)) = map.get_mut("properties") {
                if let Some(Value::Object(mot)) = props.get_mut("motivation") {
                    mot.insert("minimum".to_owned(), Value::from(1));
                    mot.insert("maximum".to_owned(), Value::from(5));
                }
                if let Some(Value::Object(conf)) = props.get_mut("confidence_0_20") {
                    conf.insert("minimum".to_owned(), Value::from(0));
                    conf.insert("maximum".to_owned(), Value::from(20));
                }
                if let Some(Value::Object(cap)) = props.get_mut("capability_id") {
                    cap.insert("minLength".to_owned(), Value::from(1));
                }
                is_act_variant = props.get("act").is_some_and(|act_prop| {
                    act_prop.get("const").and_then(Value::as_str) == Some("act")
                        || act_prop
                            .get("enum")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| arr.len() == 1 && arr[0].as_str() == Some("act"))
                });
                if is_act_variant {
                    if let Some(Value::Object(places)) = props.get_mut("places") {
                        places.insert("minItems".to_owned(), Value::from(1));
                    }
                    if props.contains_key("payload") {
                        props.insert(
                            "payload".to_owned(),
                            serde_json::json!({
                                "anyOf": [
                                    { "type": "string" },
                                    {
                                        "type": "array",
                                        "items": {
                                            "type": "integer",
                                            "minimum": 0,
                                            "maximum": 255
                                        }
                                    }
                                ]
                            }),
                        );
                    }
                    props.insert(
                        HUMAN_PROMPT_PAYLOAD_KEY.to_owned(),
                        serde_json::json!({
                            "anyOf": [{ "type": "string" }, { "type": "null" }]
                        }),
                    );
                }
            }
            if is_act_variant
                && let Some(Value::Array(required)) = map.get_mut("required")
                && !required
                    .iter()
                    .any(|v| v.as_str() == Some(HUMAN_PROMPT_PAYLOAD_KEY))
            {
                required.push(Value::String(HUMAN_PROMPT_PAYLOAD_KEY.to_owned()));
                required.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            }
            for child in map.values_mut() {
                tighten_thought_batch_constraints(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                tighten_thought_batch_constraints(item);
            }
        }
        _ => {}
    }
}

fn tighten_classification_verdict_constraints(val: &mut Value) {
    if let Value::Object(map) = val
        && let Some(Value::Object(props)) = map.get_mut("properties")
        && let Some(Value::Object(label)) = props.get_mut("label")
    {
        label.insert("minLength".to_owned(), Value::from(1));
    }
}

fn tighten_object_schemas(val: &mut Value) {
    match val {
        Value::Object(map) => {
            // `format` annotations (uint64/int64/...) are advisory for our
            // parsers and rejected by some strict-schema providers.
            map.remove("format");
            if let Some(Value::Object(props)) = map.get("properties") {
                let mut req_keys: Vec<Value> =
                    props.keys().map(|k| Value::String(k.clone())).collect();
                req_keys.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                map.insert("additionalProperties".to_owned(), Value::Bool(false));
                map.insert("required".to_owned(), Value::Array(req_keys));
            }
            for child in map.values_mut() {
                tighten_object_schemas(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                tighten_object_schemas(item);
            }
        }
        _ => {}
    }
}

/// Strips one surrounding markdown code fence (optionally tagged `json`)
/// from the whole trimmed text; returns the trimmed text unchanged when no
/// single fence wraps it. Used to detect act JSON that models wrap in
/// fences so it salvages into real acts instead of leaking as spoken text.
pub(crate) fn strip_json_code_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(body) = rest.strip_suffix("```") else {
        return trimmed;
    };
    let body = body
        .strip_prefix("json")
        .or_else(|| body.strip_prefix("JSON"))
        .unwrap_or(body);
    body.trim()
}

/// The arguments of a call to speak, written as text without the name of the tool.
fn is_unnamed_speech(obj: &Map<String, Value>) -> bool {
    obj.get("text").is_some_and(Value::is_string)
        && (obj.contains_key("human_prompt") || obj.get("places").is_some_and(Value::is_array))
}

/// Structural act-shape test: an object carrying `act` / `capability_id` /
/// `acts`, or a non-empty array whose items all do. Content-shape only —
/// never matches on natural-language phrasing.
pub(crate) fn json_value_is_act_like(value: &Value) -> bool {
    match value {
        Value::Object(obj) => {
            obj.contains_key("act")
                || obj.contains_key("capability_id")
                || obj.contains_key("acts")
                || is_unnamed_speech(obj)
        }
        Value::Array(items) => !items.is_empty() && items.iter().all(json_value_is_act_like),
        _ => false,
    }
}

/// Result of attempting to salvage embedded acts from prose, trailing act JSON,
/// or legacy `[ACT: <capability_id> ...]` bracket notation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SalvageAttempt {
    /// Text contains no act-like JSON or bracket acts; safe as ordinary prose.
    NotActLike,
    /// Salvaged into a normalized `{"acts":[...]}` JSON envelope.
    SalvagedEnvelope(String),
    /// Text clearly attempted act JSON or `[ACT: ...]` syntax but could not be
    /// decoded cleanly; callers must fail/repair rather than leak raw text.
    Unparseable,
}

const SALVAGE_ACT_META_KEYS: &[&str] = &[
    "act",
    "capability_id",
    "places",
    "people",
    "payload",
    "motivation",
    "confidence_0_20",
    "used_ids",
    "expected",
    "domain",
    "human_prompt",
];

/// Builds a strict-schema-compatible `"act":"act"` JSON object from a
/// capability ID, raw argument object, resolved places, and fallback place.
pub(crate) fn build_normalized_act_object(
    capability_id: &str,
    args: &Value,
    places: Vec<String>,
) -> Value {
    let unwrapped = crate::disclosure::unwrap_tool_call(capability_id, args);
    let (capability_id, args) = unwrapped
        .as_ref()
        .map_or((capability_id, args), |(id, rest)| (id.as_str(), rest));
    let people: Vec<String> = args
        .get("people")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !places.iter().any(|p| p == s))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let motivation = args
        .get("motivation")
        .and_then(Value::as_i64)
        .unwrap_or(4)
        .clamp(1, 5);
    let confidence = args
        .get("confidence_0_20")
        .and_then(Value::as_i64)
        .unwrap_or(16)
        .clamp(0, 20);
    let used_ids: Vec<Value> = args
        .get("used_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(Value::from))
                .collect()
        })
        .unwrap_or_default();
    let payload = if let Some(p) = args.get("payload") {
        match p {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        }
    } else {
        let remaining: Map<String, Value> = args
            .as_object()
            .map(|obj| {
                obj.iter()
                    .filter(|(k, _)| !SALVAGE_ACT_META_KEYS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if remaining.is_empty() {
            String::new()
        } else {
            Value::Object(remaining).to_string()
        }
    };
    let mut act = serde_json::json!({
        "act": "act",
        "capability_id": capability_id,
        "places": places,
        "people": people,
        "payload": payload,
        "motivation": motivation,
        "confidence_0_20": confidence,
        "used_ids": used_ids,
    });
    if let Some(hp) = args.get("human_prompt") {
        match hp {
            Value::String(s) => act["human_prompt"] = Value::String(s.clone()),
            Value::Null => act["human_prompt"] = Value::Null,
            _ => {}
        }
    }
    for key in ["expected", "domain"] {
        if matches!(args.get(key), Some(Value::String(_)) | Some(Value::Null)) {
            act[key] = args[key].clone();
        }
    }
    act
}

pub(crate) type CapPlacesLookup<'a> = &'a dyn Fn(&str) -> Vec<String>;

fn resolve_salvaged_places(
    args: &Value,
    capability_id: &str,
    default_place: Option<&str>,
    cap_places: Option<CapPlacesLookup<'_>>,
) -> Vec<String> {
    let from_args: Vec<String> = args
        .get("places")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !from_args.is_empty() {
        return from_args;
    }
    if let Some(lookup) = cap_places {
        let looked = lookup(capability_id);
        if !looked.is_empty() {
            return looked;
        }
    }
    default_place
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_owned()])
        .unwrap_or_default()
}

fn normalize_salvaged_value(
    val: Value,
    default_place: Option<&str>,
    cap_places: Option<CapPlacesLookup<'_>>,
    out: &mut Vec<Value>,
) -> bool {
    let Value::Object(obj) = val else {
        return false;
    };
    if let Some(Value::Array(items)) = obj.get("acts") {
        let mut ok = !items.is_empty();
        for item in items {
            ok &= normalize_salvaged_value(item.clone(), default_place, cap_places, out);
        }
        return ok;
    }
    let act_kind = obj.get("act").and_then(Value::as_str);
    if matches!(
        act_kind,
        Some("think" | "expect" | "resolve" | "revise" | "consolidate")
    ) {
        out.push(Value::Object(obj));
        return true;
    }
    let Some(cap_id) = obj
        .get("capability_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| is_unnamed_speech(&obj).then_some("chat.speak"))
    else {
        return false;
    };
    let val_obj = Value::Object(obj.clone());
    let places = resolve_salvaged_places(&val_obj, cap_id, default_place, cap_places);
    if places.is_empty() {
        return false;
    }
    out.push(build_normalized_act_object(cap_id, &val_obj, places));
    true
}

fn finalize_salvaged_acts(
    preamble: &str,
    mut acts: Vec<Value>,
    default_place: Option<&str>,
    cap_places: Option<CapPlacesLookup<'_>>,
) -> Option<String> {
    if acts.is_empty() {
        return None;
    }
    let preamble = preamble.trim();
    let has_speak = acts
        .iter()
        .any(|a| a.get("capability_id").and_then(Value::as_str) == Some("chat.speak"));
    if !preamble.is_empty() && !has_speak {
        let mut speak_places = cap_places.map(|f| f("chat.speak")).unwrap_or_default();
        if speak_places.is_empty()
            && let Some(dp) = default_place.map(str::trim).filter(|s| !s.is_empty())
        {
            speak_places.push(dp.to_owned());
        }
        if speak_places.is_empty() {
            speak_places = acts
                .iter()
                .find_map(|a| {
                    a.get("places").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default();
        }
        if !speak_places.is_empty() {
            let speak_act = build_normalized_act_object(
                "chat.speak",
                &serde_json::json!({ "payload": preamble }),
                speak_places,
            );
            acts.insert(0, speak_act);
        }
    }
    Some(serde_json::json!({ "acts": acts }).to_string())
}

fn find_bracket_act_start(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i + 5 <= bytes.len() {
        if bytes[i] == b'['
            && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"ACT")
            && bytes[i + 4] == b':'
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_bracket_end(text: &str, open_idx: usize) -> Option<usize> {
    let mut square_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escape = false;
    for (rel, b) in text[open_idx..].bytes().enumerate() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => square_depth += 1,
            b']' if brace_depth == 0 => {
                square_depth = square_depth.saturating_sub(1);
                if square_depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_kv_scalar(raw: &str) -> Value {
    if raw == "true" {
        return Value::Bool(true);
    }
    if raw == "false" {
        return Value::Bool(false);
    }
    if raw == "null" {
        return Value::Null;
    }
    if (raw == "0" || (!raw.starts_with('0') && raw.bytes().all(|b| b.is_ascii_digit())))
        && let Ok(n) = raw.parse::<i64>()
    {
        return Value::Number(n.into());
    }
    if (raw.starts_with('{') || raw.starts_with('['))
        && let Ok(v) = serde_json::from_str::<Value>(raw)
    {
        return v;
    }
    Value::String(raw.to_owned())
}

fn parse_bracket_kv_args(rest: &str) -> Option<Map<String, Value>> {
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    let mut out = Map::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' || i == key_start {
            return None;
        }
        let key = &rest[key_start..i];
        i += 1; // skip '='
        if i >= bytes.len() {
            out.insert(key.to_owned(), Value::String(String::new()));
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let mut s = String::new();
            let mut escaped = false;
            while i < bytes.len() {
                let ch = rest[i..].chars().next()?;
                if escaped {
                    s.push(ch);
                    escaped = false;
                    i += ch.len_utf8();
                } else if ch == '\\' {
                    escaped = true;
                    i += 1;
                } else if ch as u32 == u32::from(q) {
                    i += 1;
                    break;
                } else {
                    s.push(ch);
                    i += ch.len_utf8();
                }
            }
            Value::String(s)
        } else if bytes[i] == b'{' || bytes[i] == b'[' {
            let start = i;
            let mut depth = 0usize;
            let mut quote: Option<u8> = None;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = quote {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == q {
                        quote = None;
                    }
                } else {
                    match b {
                        b'"' | b'\'' => quote = Some(b),
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            parse_kv_scalar(&rest[start..i])
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            parse_kv_scalar(&rest[start..i])
        };
        out.insert(key.to_owned(), val);
    }
    if out.is_empty() { None } else { Some(out) }
}

fn unquote_bracket_text(text: &str) -> String {
    let t = text.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        return t[1..t.len() - 1].to_owned();
    }
    t.to_owned()
}

fn try_salvage_bracket_acts(
    raw: &str,
    default_place: Option<&str>,
    cap_places: Option<CapPlacesLookup<'_>>,
) -> Option<SalvageAttempt> {
    let first = find_bracket_act_start(raw, 0)?;
    let mut cursor = 0usize;
    let mut preamble_parts = Vec::new();
    let mut acts = Vec::new();
    let mut search_from = first;
    let mut saw_valid_cap = false;

    while let Some(start) = find_bracket_act_start(raw, search_from) {
        let between = raw[cursor..start].trim();
        if !between.is_empty() {
            preamble_parts.push(between);
        }
        let Some(end) = find_matching_bracket_end(raw, start) else {
            return Some(if saw_valid_cap {
                SalvageAttempt::Unparseable
            } else {
                SalvageAttempt::NotActLike
            });
        };
        let inner = raw[start + 5..end].trim();
        let (cap_id, rest) = match inner.find(char::is_whitespace) {
            Some(ws) => (&inner[..ws], inner[ws..].trim()),
            None => (inner, ""),
        };
        let valid_cap = !cap_id.is_empty()
            && cap_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            && (cap_id.contains('.') || matches!(cap_id, "question" | "task"));
        if !valid_cap {
            if acts.is_empty() {
                return None;
            }
            return Some(SalvageAttempt::Unparseable);
        }
        saw_valid_cap = true;
        let args = if rest.starts_with('{') {
            match serde_json::from_str::<Value>(rest) {
                Ok(Value::Object(map)) => Value::Object(map),
                _ => return Some(SalvageAttempt::Unparseable),
            }
        } else if cap_id == "chat.speak" {
            let cleaned = rest.strip_prefix("payload=").map_or(rest, str::trim);
            serde_json::json!({ "payload": unquote_bracket_text(cleaned) })
        } else if rest.is_empty() {
            serde_json::json!({})
        } else if let Some(kv) = parse_bracket_kv_args(rest) {
            Value::Object(kv)
        } else {
            serde_json::json!({ "payload": unquote_bracket_text(rest) })
        };

        let places = resolve_salvaged_places(&args, cap_id, default_place, cap_places);
        if places.is_empty() {
            return Some(SalvageAttempt::Unparseable);
        }
        acts.push(build_normalized_act_object(cap_id, &args, places));
        cursor = end + 1;
        search_from = cursor;
    }

    if acts.is_empty() {
        return None;
    }
    let tail = raw[cursor..].trim();
    if !tail.is_empty() {
        preamble_parts.push(tail);
    }
    let preamble = preamble_parts.join("\n\n");
    Some(
        finalize_salvaged_acts(&preamble, acts, default_place, cap_places).map_or(
            SalvageAttempt::Unparseable,
            SalvageAttempt::SalvagedEnvelope,
        ),
    )
}

fn strip_trailing_fence_opener(text: &str) -> &str {
    let trimmed = text.trim_end();
    for suffix in ["```json", "```JSON", "```"] {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            return prefix.trim_end();
        }
    }
    trimmed
}

/// Salvages trailing/fenced/burst act JSON objects and `[ACT: ...]` bracket
/// syntax from mixed model replies so structured capabilities execute cleanly
/// instead of leaking raw syntax into the chat bubble.
pub(crate) fn salvage_embedded_acts(
    raw: &str,
    default_place: Option<&str>,
    cap_places: Option<CapPlacesLookup<'_>>,
) -> SalvageAttempt {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SalvageAttempt::NotActLike;
    }
    if let Some(bracket_attempt) = try_salvage_bracket_acts(trimmed, default_place, cap_places) {
        return bracket_attempt;
    }

    let unfenced = strip_json_code_fence(trimmed);
    let candidate_root = if unfenced != trimmed {
        unfenced
    } else {
        trimmed
    };

    for (idx, _) in candidate_root.match_indices('{') {
        let tail = candidate_root[idx..].trim_end();
        let tail = tail.strip_suffix("```").map_or(tail, str::trim_end);
        let mut stream = serde_json::Deserializer::from_str(tail).into_iter::<Value>();
        let mut parsed = Vec::new();
        let mut had_err = false;
        for item in stream.by_ref() {
            match item {
                Ok(val) => parsed.push(val),
                Err(_) => {
                    had_err = true;
                    break;
                }
            }
        }
        let consumed = stream.byte_offset();
        let remainder = tail.get(consumed..).unwrap_or("").trim();
        let all_act_like = !parsed.is_empty() && parsed.iter().all(json_value_is_act_like);
        if !had_err && remainder.is_empty() && all_act_like {
            let preamble = strip_trailing_fence_opener(&candidate_root[..idx]);
            if preamble.is_empty()
                && parsed.len() == 1
                && parsed[0]
                    .as_object()
                    .is_some_and(|o| o.contains_key("acts"))
            {
                return SalvageAttempt::NotActLike;
            }
            let mut normalized = Vec::new();
            for val in parsed {
                if !normalize_salvaged_value(val, default_place, cap_places, &mut normalized) {
                    return SalvageAttempt::Unparseable;
                }
            }
            return finalize_salvaged_acts(preamble, normalized, default_place, cap_places).map_or(
                SalvageAttempt::Unparseable,
                SalvageAttempt::SalvagedEnvelope,
            );
        }
    }

    if candidate_root.contains('{')
        && (candidate_root.contains("\"capability_id\"")
            || (candidate_root.contains("\"acts\"") && candidate_root.contains('[')))
    {
        SalvageAttempt::Unparseable
    } else {
        SalvageAttempt::NotActLike
    }
}

/// Parses raw model output using default [`ParseOptions`].
pub fn parse_thought_output(raw: &str) -> Result<ParsedModelActs, FailedWake> {
    parse_thought_output_with_options(raw, ParseOptions::default())
}

/// Parses raw model output into ordered [`ThoughtAct`]s or a diagnostic [`FailedWake`].
///
/// - Non-JSON, non-empty plain text falls back to a single `ThoughtAct::Think`.
/// - Empty text returns `FailedWake` naming `"output"`.
/// - JSON starting with `{` or `[` is validated strictly against the `R | null` schemas,
///   preserving model act order and rejecting malformed or unknown fields with the field name.
pub fn parse_thought_output_with_options(
    raw: &str,
    opts: ParseOptions,
) -> Result<ParsedModelActs, FailedWake> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FailedWake::new("output", "model returned empty output"));
    }

    // Act JSON wrapped in a markdown fence must salvage into real acts,
    // never fall back to speaking the raw contract JSON. Only structural
    // act shape diverts; legitimate fenced JSON answers stay plain text.
    let fenced = strip_json_code_fence(trimmed);
    let effective = if fenced != trimmed
        && (fenced.starts_with('{') || fenced.starts_with('['))
        && serde_json::from_str::<Value>(fenced)
            .map(|v| json_value_is_act_like(&v))
            .unwrap_or(false)
    {
        fenced
    } else {
        trimmed
    };

    if !effective.starts_with('{') && !effective.starts_with('[') {
        match salvage_embedded_acts(trimmed, None, None) {
            SalvageAttempt::SalvagedEnvelope(envelope) => {
                return parse_thought_output_with_options(&envelope, opts);
            }
            SalvageAttempt::Unparseable => {
                return Err(FailedWake::new(
                    "output",
                    "model output contained unparseable act JSON or [ACT: ...] syntax",
                ));
            }
            SalvageAttempt::NotActLike => {}
        }
        let rubric = decode_rubric(3, 0)?;
        let think = ThoughtAct::Think {
            thought: trimmed.to_owned(),
            motivation: rubric.motivation,
            confidence_0_20: rubric.confidence_0_20,
            used_ids: Vec::new(),
            importance: None,
            basis: None,
            value: None,
            cost: None,
            domain: None,
        };
        return Ok(ParsedModelActs {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            acts: vec![think],
            rubrics: vec![Some(rubric)],
            fallback_plain_text: true,
        });
    }

    let json_val: Value = match serde_json::from_str(effective) {
        Ok(val) => val,
        Err(err) => {
            // Concatenated top-level act objects (burst) salvage into acts;
            // anything else stays a strict InvalidOutput for the repair path.
            let burst: Vec<Value> = serde_json::Deserializer::from_str(effective)
                .into_iter::<Value>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_default();
            if burst.len() > 1 && burst.iter().all(json_value_is_act_like) {
                return parse_act_array(&burst, CURRENT_PROTOCOL_VERSION, false, opts);
            }
            return Err(FailedWake::new(
                "json",
                format!("malformed JSON output: {err}"),
            ));
        }
    };

    let supported = opts.supported_version.unwrap_or(CURRENT_PROTOCOL_VERSION);

    match json_val {
        Value::Array(items) => parse_act_array(&items, CURRENT_PROTOCOL_VERSION, false, opts),
        Value::Object(obj) => {
            if obj.contains_key("acts") {
                for key in obj.keys() {
                    if !matches!(key.as_str(), "acts" | "protocol_version") {
                        return Err(FailedWake::new(
                            key.as_str(),
                            format!("unknown top-level field '{key}'"),
                        ));
                    }
                }
                let protocol_version = match obj.get("protocol_version") {
                    Some(v) => {
                        let pv: ProtocolVersion =
                            serde_json::from_value(v.clone()).map_err(|err| {
                                FailedWake::new(
                                    "protocol_version",
                                    format!("invalid protocol_version: {err}"),
                                )
                            })?;
                        check_version(pv, supported)
                            .map_err(|err| FailedWake::new("protocol_version", err.to_string()))?;
                        pv
                    }
                    None => CURRENT_PROTOCOL_VERSION,
                };
                let acts_val = obj
                    .get("acts")
                    .and_then(Value::as_array)
                    .ok_or_else(|| FailedWake::new("acts", "field 'acts' must be an array"))?;
                parse_act_array(acts_val, protocol_version, false, opts)
            } else if obj.contains_key("act") {
                let items = vec![Value::Object(obj)];
                parse_act_array(&items, CURRENT_PROTOCOL_VERSION, false, opts)
            } else if obj.contains_key("capability_id") {
                let mut normalized = Vec::new();
                if normalize_salvaged_value(Value::Object(obj), None, None, &mut normalized) {
                    parse_act_array(&normalized, CURRENT_PROTOCOL_VERSION, false, opts)
                } else {
                    Err(FailedWake::new(
                        "places",
                        "act object carrying capability_id could not resolve places",
                    ))
                }
            } else {
                Err(FailedWake::new(
                    "acts",
                    "missing required top-level field 'acts'",
                ))
            }
        }
        _ => Err(FailedWake::new(
            "json",
            "top-level JSON must be a ThoughtBatch object or act array",
        )),
    }
}

/// What an assistant answers when it means to say nothing. Its words are sent as they stand, so
/// without such an answer it would write to the others why it stays silent.
pub const NO_REPLY: &str = "NO_REPLY";

/// A reply that begins or ends with [`NO_REPLY`] is not sent, and neither is a reason around it.
fn says_nothing(act: &ThoughtAct) -> bool {
    let ThoughtAct::Act {
        capability_id,
        payload,
        ..
    } = act
    else {
        return false;
    };
    if capability_id.as_str() != "chat.speak" {
        return false;
    }
    let text = String::from_utf8_lossy(payload.as_bytes());
    let bare = |line: &str| line.trim_matches(|c: char| !c.is_alphanumeric()) == NO_REPLY;
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    lines.next().is_some_and(bare) || lines.next_back().is_some_and(bare)
}

/// A message without words beside other steps.
fn is_blank(act: &ThoughtAct) -> bool {
    matches!(act, ThoughtAct::Act { capability_id, payload, .. }
        if capability_id.as_str() == "chat.speak" && payload.as_bytes().trim_ascii().is_empty())
}

fn parse_act_array(
    items: &[Value],
    protocol_version: ProtocolVersion,
    fallback_plain_text: bool,
    opts: ParseOptions,
) -> Result<ParsedModelActs, FailedWake> {
    let mut acts = Vec::with_capacity(items.len());
    let mut rubrics = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let (act, rubric) = parse_single_act(idx, item, opts)?;
        if says_nothing(&act) || (items.len() > 1 && is_blank(&act)) {
            continue;
        }
        acts.push(act);
        rubrics.push(rubric);
    }
    Ok(ParsedModelActs {
        protocol_version,
        acts,
        rubrics,
        fallback_plain_text,
    })
}

fn parse_single_act(
    idx: usize,
    val: &Value,
    opts: ParseOptions,
) -> Result<(ThoughtAct, Option<DecodedRubric>), FailedWake> {
    let prefix = format!("acts[{idx}]");
    let obj = val.as_object().ok_or_else(|| {
        FailedWake::new(&prefix, "each act entry must be a JSON object").with_act(idx, None)
    })?;

    let act_kind_val = obj.get("act").ok_or_else(|| {
        FailedWake::new(format!("{prefix}.act"), "missing required field 'act'").with_act(idx, None)
    })?;
    let act_kind = act_kind_val.as_str().ok_or_else(|| {
        FailedWake::new(format!("{prefix}.act"), "field 'act' must be a string").with_act(idx, None)
    })?;

    let (allowed, required, optional): (&[&str], &[&str], &[&str]) = match act_kind {
        "think" => (
            &[
                "act",
                "thought",
                "motivation",
                "confidence_0_20",
                "used_ids",
                "importance",
                "basis",
                "value",
                "cost",
                "domain",
            ],
            &[
                "act",
                "thought",
                "motivation",
                "confidence_0_20",
                "used_ids",
            ],
            &["importance", "basis", "value", "cost", "domain"],
        ),
        "act" => (
            &[
                "act",
                "capability_id",
                "places",
                "people",
                "payload",
                "motivation",
                "confidence_0_20",
                "used_ids",
                "expected",
                "domain",
                "human_prompt",
            ],
            &[
                "act",
                "capability_id",
                "places",
                "people",
                "payload",
                "motivation",
                "confidence_0_20",
                "used_ids",
            ],
            &["expected", "domain", "human_prompt"],
        ),
        "expect" => (
            &[
                "act",
                "expect_kind",
                "about_ids",
                "places",
                "people",
                "condition",
                "due_ms",
                "expiry_ms",
                "recurrence",
                "promise_meta",
                "domain",
            ],
            &["act", "expect_kind", "condition"],
            &[
                "about_ids",
                "places",
                "people",
                "due_ms",
                "expiry_ms",
                "recurrence",
                "promise_meta",
                "domain",
            ],
        ),
        "resolve" => (
            &[
                "act",
                "expectation_id",
                "outcome",
                "note",
                "places",
                "people",
                "domain",
            ],
            &["act", "expectation_id", "outcome", "places", "people"],
            &["note", "domain"],
        ),
        "revise" => (
            &[
                "act",
                "target_id",
                "new_version",
                "condition",
                "due_ms",
                "expiry_ms",
                "places",
                "people",
                "domain",
            ],
            &["act", "target_id", "new_version", "places", "people"],
            &["condition", "due_ms", "expiry_ms", "domain"],
        ),
        "consolidate" => (
            &["act", "output", "motivation", "confidence_0_20", "used_ids"],
            &["act", "output"],
            &[],
        ),
        other => {
            return Err(FailedWake::new(
                format!("{prefix}.act"),
                format!("unknown act kind '{other}'"),
            )
            .with_act(idx, Some(other.to_owned())));
        }
    };

    check_object_fields(
        obj,
        &prefix,
        allowed,
        required,
        optional,
        opts.require_explicit_nulls,
        Some((idx, act_kind)),
    )?;

    // Validate field types and semantic invariants with field-level diagnostics.
    match act_kind {
        "think" => {
            require_string(obj, &prefix, "thought", idx, act_kind)?;
            let rubric = check_rubric_fields(obj, &prefix, idx, act_kind)?;
            check_u64_array(obj, &prefix, "used_ids", idx, act_kind)?;
            check_opt_finite_f32(obj, &prefix, "importance", idx, act_kind)?;
            check_opt_string(obj, &prefix, "basis", idx, act_kind)?;
            check_opt_finite_f32(obj, &prefix, "value", idx, act_kind)?;
            check_opt_finite_f32(obj, &prefix, "cost", idx, act_kind)?;
            check_opt_string(obj, &prefix, "domain", idx, act_kind)?;
            let act: ThoughtAct = serde_json::from_value(val.clone()).map_err(|err| {
                FailedWake::new(&prefix, format!("failed to decode think act: {err}"))
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            act.validate().map_err(|err| {
                FailedWake::new(format!("{prefix}.act"), err.to_string())
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            Ok((act, Some(rubric)))
        }
        "act" => {
            let cap = require_string(obj, &prefix, "capability_id", idx, act_kind)?;
            if cap.trim().is_empty() {
                return Err(FailedWake::new(
                    format!("{prefix}.capability_id"),
                    "capability_id must not be empty",
                )
                .with_act(idx, Some(act_kind.to_owned())));
            }
            let places = check_string_array(obj, &prefix, "places", idx, act_kind)?;
            if places.is_empty() {
                return Err(FailedWake::new(
                    format!("{prefix}.places"),
                    "act must specify at least one place",
                )
                .with_act(idx, Some(act_kind.to_owned())));
            }
            check_string_array(obj, &prefix, "people", idx, act_kind)?;
            let mut normalized_val = val.clone();
            if let Some(Value::String(text_payload)) = obj.get("payload") {
                let bytes_json: Vec<Value> = text_payload
                    .as_bytes()
                    .iter()
                    .map(|&b| Value::from(b))
                    .collect();
                if let Some(norm_obj) = normalized_val.as_object_mut() {
                    norm_obj.insert("payload".to_owned(), Value::Array(bytes_json));
                }
            } else {
                check_u8_array(obj, &prefix, "payload", idx, act_kind)?;
            }
            let rubric = check_rubric_fields(obj, &prefix, idx, act_kind)?;
            check_u64_array(obj, &prefix, "used_ids", idx, act_kind)?;
            if let Some(exp) = obj.get("expected").filter(|v| !v.is_null()) {
                validate_typed_subfield::<monoharness_protocol::SensedEffect>(
                    exp,
                    &format!("{prefix}.expected"),
                    idx,
                    act_kind,
                )?;
            }
            check_opt_string(obj, &prefix, "domain", idx, act_kind)?;
            check_opt_string(obj, &prefix, "human_prompt", idx, act_kind)?;
            let human_prompt = obj
                .get("human_prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|prompt| !prompt.is_empty())
                .map(ToOwned::to_owned);
            if let Some(norm_obj) = normalized_val.as_object_mut() {
                norm_obj.remove(HUMAN_PROMPT_PAYLOAD_KEY);
            }
            let mut act: ThoughtAct = serde_json::from_value(normalized_val).map_err(|err| {
                FailedWake::new(&prefix, format!("failed to decode act: {err}"))
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            if let ThoughtAct::Act {
                places,
                people,
                payload,
                ..
            } = &mut act
            {
                people.retain(|person| !places.iter().any(|pl| pl.as_str() == person.as_str()));
                if let Some(prompt) = &human_prompt {
                    embed_human_prompt(payload, prompt);
                }
            }
            act.validate().map_err(|err| {
                FailedWake::new(format!("{prefix}.act"), err.to_string())
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            Ok((act, Some(rubric)))
        }
        "expect" => {
            validate_typed_subfield::<monoharness_protocol::ExpectKind>(
                &obj["expect_kind"],
                &format!("{prefix}.expect_kind"),
                idx,
                act_kind,
            )?;
            if obj.contains_key("about_ids") || opts.require_explicit_nulls {
                check_u64_array(obj, &prefix, "about_ids", idx, act_kind)?;
            }
            if obj.contains_key("places") || opts.require_explicit_nulls {
                check_string_array(obj, &prefix, "places", idx, act_kind)?;
            }
            if obj.contains_key("people") || opts.require_explicit_nulls {
                check_string_array(obj, &prefix, "people", idx, act_kind)?;
            }
            require_string(obj, &prefix, "condition", idx, act_kind)?;
            check_opt_u64(obj, &prefix, "due_ms", idx, act_kind)?;
            if opts.require_explicit_nulls
                || (obj.contains_key("expiry_ms")
                    && !obj.get("expiry_ms").is_some_and(Value::is_null))
            {
                require_u64(obj, &prefix, "expiry_ms", idx, act_kind)?;
            }
            if let Some(rec) = obj.get("recurrence").filter(|v| !v.is_null()) {
                validate_typed_subfield::<monoharness_protocol::RecurrenceSpec>(
                    rec,
                    &format!("{prefix}.recurrence"),
                    idx,
                    act_kind,
                )?;
            }
            if let Some(pm) = obj.get("promise_meta").filter(|v| !v.is_null()) {
                validate_typed_subfield::<monoharness_protocol::PromiseMeta>(
                    pm,
                    &format!("{prefix}.promise_meta"),
                    idx,
                    act_kind,
                )?;
            }
            check_opt_string(obj, &prefix, "domain", idx, act_kind)?;
            let mut normalized = val.clone();
            if let Value::Object(ref mut m) = normalized {
                if !m.contains_key("about_ids") {
                    m.insert("about_ids".to_owned(), Value::Array(Vec::new()));
                }
                if !m.contains_key("places") {
                    m.insert("places".to_owned(), Value::Array(Vec::new()));
                }
                if !m.contains_key("people") {
                    m.insert("people".to_owned(), Value::Array(Vec::new()));
                }
                if m.get("expiry_ms").is_none_or(Value::is_null) {
                    m.insert("expiry_ms".to_owned(), Value::from(0_u64));
                }
            }
            let act: ThoughtAct = serde_json::from_value(normalized).map_err(|err| {
                FailedWake::new(&prefix, format!("failed to decode expect act: {err}"))
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            Ok((act, None))
        }
        "resolve" => {
            require_u64(obj, &prefix, "expectation_id", idx, act_kind)?;
            validate_typed_subfield::<monoharness_protocol::ResolveOutcome>(
                &obj["outcome"],
                &format!("{prefix}.outcome"),
                idx,
                act_kind,
            )?;
            check_opt_string(obj, &prefix, "note", idx, act_kind)?;
            check_string_array(obj, &prefix, "places", idx, act_kind)?;
            check_string_array(obj, &prefix, "people", idx, act_kind)?;
            check_opt_string(obj, &prefix, "domain", idx, act_kind)?;
            let act: ThoughtAct = serde_json::from_value(val.clone()).map_err(|err| {
                FailedWake::new(&prefix, format!("failed to decode resolve act: {err}"))
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            Ok((act, None))
        }
        "revise" => {
            require_u64(obj, &prefix, "target_id", idx, act_kind)?;
            let new_ver = require_u64(obj, &prefix, "new_version", idx, act_kind)?;
            if u32::try_from(new_ver).is_err() {
                return Err(FailedWake::new(
                    format!("{prefix}.new_version"),
                    format!("new_version {new_ver} exceeds u32::MAX"),
                )
                .with_act(idx, Some(act_kind.to_owned())));
            }
            check_opt_string(obj, &prefix, "condition", idx, act_kind)?;
            check_opt_u64(obj, &prefix, "due_ms", idx, act_kind)?;
            check_opt_u64(obj, &prefix, "expiry_ms", idx, act_kind)?;
            check_string_array(obj, &prefix, "places", idx, act_kind)?;
            check_string_array(obj, &prefix, "people", idx, act_kind)?;
            check_opt_string(obj, &prefix, "domain", idx, act_kind)?;
            let act: ThoughtAct = serde_json::from_value(val.clone()).map_err(|err| {
                FailedWake::new(&prefix, format!("failed to decode revise act: {err}"))
                    .with_act(idx, Some(act_kind.to_owned()))
            })?;
            Ok((act, None))
        }
        "consolidate" => {
            let output_val = &obj["output"];
            let out_prefix = format!("{prefix}.output");
            validate_consolidate_output(output_val, &out_prefix, idx, opts)?;
            let output: ConsolidateOutput =
                serde_json::from_value(output_val.clone()).map_err(|err| {
                    FailedWake::new(
                        &out_prefix,
                        format!("failed to decode consolidate output: {err}"),
                    )
                    .with_act(idx, Some("consolidate".to_owned()))
                })?;
            Ok((ThoughtAct::Consolidate { output }, None))
        }
        _ => unreachable!(),
    }
}

/// Folds `prompt` into a JSON-object payload under [`HUMAN_PROMPT_PAYLOAD_KEY`] so it
/// survives Core and Valve untouched until the gateway approvals surface reads it back.
/// Non-JSON payloads (e.g. plain chat reply text) are left byte-identical: embedding there
/// would corrupt the user-visible text, and such communicative acts are not approval-gated
/// tool calls.
fn embed_human_prompt(payload: &mut OpaquePayload, prompt: &str) {
    let Ok(text) = std::str::from_utf8(payload.as_bytes()) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    obj.insert(
        HUMAN_PROMPT_PAYLOAD_KEY.to_owned(),
        Value::String(prompt.to_owned()),
    );
    if let Ok(bytes) = serde_json::to_vec(&value) {
        *payload = OpaquePayload::from_bytes(bytes);
    }
}

fn validate_consolidate_output(
    val: &Value,
    prefix: &str,
    idx: usize,
    opts: ParseOptions,
) -> Result<(), FailedWake> {
    let act_kind = "consolidate";
    let obj = val.as_object().ok_or_else(|| {
        FailedWake::new(prefix, "consolidate output must be a JSON object")
            .with_act(idx, Some(act_kind.to_owned()))
    })?;
    let kind = obj
        .get("consolidate_kind")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            FailedWake::new(
                format!("{prefix}.consolidate_kind"),
                "missing or non-string field 'consolidate_kind'",
            )
            .with_act(idx, Some(act_kind.to_owned()))
        })?;

    let (allowed, required, optional): (&[&str], &[&str], &[&str]) = match kind {
        "gist" => (
            &[
                "consolidate_kind",
                "summary",
                "about_ids",
                "places",
                "people",
                "domain",
                "motivation",
                "confidence_0_20",
            ],
            &[
                "consolidate_kind",
                "summary",
                "about_ids",
                "places",
                "people",
            ],
            &["domain"],
        ),
        "lesson" => (
            &[
                "consolidate_kind",
                "pattern",
                "failure_signature",
                "contrastive_success_ids",
                "failure_ids",
                "domain",
                "motivation",
                "confidence_0_20",
            ],
            &[
                "consolidate_kind",
                "pattern",
                "failure_signature",
                "contrastive_success_ids",
                "failure_ids",
            ],
            &["domain"],
        ),
        "procedure" => (
            &[
                "consolidate_kind",
                "name",
                "steps",
                "required_cap_ids",
                "capability_schema_hash",
                "domain",
                "motivation",
                "confidence_0_20",
            ],
            &[
                "consolidate_kind",
                "name",
                "steps",
                "required_cap_ids",
                "capability_schema_hash",
            ],
            &["domain"],
        ),
        other => {
            return Err(FailedWake::new(
                format!("{prefix}.consolidate_kind"),
                format!("unknown consolidate_kind '{other}'"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        }
    };

    check_object_fields(
        obj,
        prefix,
        allowed,
        required,
        optional,
        opts.require_explicit_nulls,
        Some((idx, act_kind)),
    )?;

    match kind {
        "gist" => {
            require_string(obj, prefix, "summary", idx, act_kind)?;
            check_u64_array(obj, prefix, "about_ids", idx, act_kind)?;
            check_string_array(obj, prefix, "places", idx, act_kind)?;
            check_string_array(obj, prefix, "people", idx, act_kind)?;
            check_opt_string(obj, prefix, "domain", idx, act_kind)?;
        }
        "lesson" => {
            require_string(obj, prefix, "pattern", idx, act_kind)?;
            require_string(obj, prefix, "failure_signature", idx, act_kind)?;
            check_u64_array(obj, prefix, "contrastive_success_ids", idx, act_kind)?;
            check_u64_array(obj, prefix, "failure_ids", idx, act_kind)?;
            check_opt_string(obj, prefix, "domain", idx, act_kind)?;
        }
        "procedure" => {
            require_string(obj, prefix, "name", idx, act_kind)?;
            check_string_array(obj, prefix, "steps", idx, act_kind)?;
            check_string_array(obj, prefix, "required_cap_ids", idx, act_kind)?;
            let hash = require_string(obj, prefix, "capability_schema_hash", idx, act_kind)?;
            if hash.trim().is_empty() {
                return Err(FailedWake::new(
                    format!("{prefix}.capability_schema_hash"),
                    "capability_schema_hash must not be empty",
                )
                .with_act(idx, Some(act_kind.to_owned())));
            }
            check_opt_string(obj, prefix, "domain", idx, act_kind)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// Parses a `ModelPurpose::Classify` response into [`ClassificationVerdict`].
pub fn parse_classification_verdict(raw: &str) -> Result<ClassificationVerdict, FailedWake> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FailedWake::new("output", "classification output is empty"));
    }
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|err| FailedWake::new("json", format!("malformed classification JSON: {err}")))?;
    let obj = val
        .as_object()
        .ok_or_else(|| FailedWake::new("json", "classification verdict must be a JSON object"))?;
    check_object_fields(
        obj,
        "$",
        &["protocol_version", "label", "score", "rationale"],
        &["label"],
        &["score", "rationale"],
        false,
        None,
    )?;
    let label = match obj.get("label").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s,
        _ => {
            return Err(FailedWake::new(
                "label",
                "classification 'label' must be a non-empty string",
            ));
        }
    };
    if let Some(score_val) = obj.get("score").filter(|v| !v.is_null()) {
        let Some(score) = score_val.as_f64() else {
            return Err(FailedWake::new(
                "score",
                "classification 'score' must be a number or null",
            ));
        };
        if !score.is_finite() {
            return Err(FailedWake::new(
                "score",
                "classification 'score' must be finite",
            ));
        }
    }
    if let Some(rat_val) = obj.get("rationale").filter(|v| !v.is_null())
        && !rat_val.is_string()
    {
        return Err(FailedWake::new(
            "rationale",
            "classification 'rationale' must be a string or null",
        ));
    }
    let _ = label;
    let verdict: ClassificationVerdict = serde_json::from_value(val).map_err(|err| {
        FailedWake::new(
            "classification_verdict",
            format!("invalid ClassificationVerdict: {err}"),
        )
    })?;
    check_version(verdict.protocol_version, CURRENT_PROTOCOL_VERSION)
        .map_err(|err| FailedWake::new("protocol_version", err.to_string()))?;
    Ok(verdict)
}

fn check_object_fields(
    obj: &Map<String, Value>,
    prefix: &str,
    allowed: &[&str],
    required: &[&str],
    optional: &[&str],
    require_explicit_nulls: bool,
    act_ctx: Option<(usize, &str)>,
) -> Result<(), FailedWake> {
    let wrap = |fw: FailedWake| match act_ctx {
        Some((idx, kind)) => fw.with_act(idx, Some(kind.to_owned())),
        None => fw,
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(wrap(FailedWake::new(
                format!("{prefix}.{key}"),
                format!("unknown field '{key}'"),
            )));
        }
    }
    for req in required {
        match obj.get(*req) {
            None => {
                return Err(wrap(FailedWake::new(
                    format!("{prefix}.{req}"),
                    format!("missing required field '{req}'"),
                )));
            }
            Some(Value::Null) => {
                return Err(wrap(FailedWake::new(
                    format!("{prefix}.{req}"),
                    format!("non-nullable required field '{req}' cannot be null"),
                )));
            }
            Some(_) => {}
        }
    }
    if require_explicit_nulls {
        for opt in optional {
            if !obj.contains_key(*opt) {
                return Err(wrap(FailedWake::new(
                    format!("{prefix}.{opt}"),
                    format!("strict R | null schema requires explicit key '{opt}' (value or null)"),
                )));
            }
        }
    }
    Ok(())
}

fn check_rubric_fields(
    obj: &Map<String, Value>,
    prefix: &str,
    idx: usize,
    act_kind: &str,
) -> Result<DecodedRubric, FailedWake> {
    let mot_u64 = require_u64(obj, prefix, "motivation", idx, act_kind)?;
    let mot = u8::try_from(mot_u64).map_err(|_| {
        FailedWake::new(
            format!("{prefix}.motivation"),
            format!("motivation {mot_u64} must be in 1..=5"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })?;
    let conf_u64 = require_u64(obj, prefix, "confidence_0_20", idx, act_kind)?;
    let conf = u8::try_from(conf_u64).map_err(|_| {
        FailedWake::new(
            format!("{prefix}.confidence_0_20"),
            format!("confidence_0_20 {conf_u64} must be in 0..=20"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })?;
    decode_rubric(mot, conf).map_err(|err| {
        FailedWake::new(format!("{prefix}.{}", err.field), err.reason)
            .with_act(idx, Some(act_kind.to_owned()))
    })
}

fn require_string<'a>(
    obj: &'a Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<&'a str, FailedWake> {
    obj.get(field).and_then(Value::as_str).ok_or_else(|| {
        FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be a string"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })
}

fn check_opt_string(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    if let Some(v) = obj.get(field)
        && !v.is_null()
        && !v.is_string()
    {
        return Err(FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be a string or null"),
        )
        .with_act(idx, Some(act_kind.to_owned())));
    }
    Ok(())
}

fn require_u64(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<u64, FailedWake> {
    obj.get(field).and_then(Value::as_u64).ok_or_else(|| {
        FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be a non-negative integer"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })
}

fn check_opt_u64(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    if let Some(v) = obj.get(field)
        && !v.is_null()
        && v.as_u64().is_none()
    {
        return Err(FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be a non-negative integer or null"),
        )
        .with_act(idx, Some(act_kind.to_owned())));
    }
    Ok(())
}

fn check_opt_finite_f32(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    if let Some(v) = obj.get(field)
        && !v.is_null()
    {
        let Some(num) = v.as_f64() else {
            return Err(FailedWake::new(
                format!("{prefix}.{field}"),
                format!("field '{field}' must be a finite number or null"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        };
        if !num.is_finite() || !(num as f32).is_finite() {
            return Err(FailedWake::new(
                format!("{prefix}.{field}"),
                format!("field '{field}' must be finite"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        }
    }
    Ok(())
}

fn check_u64_array(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    let arr = obj.get(field).and_then(Value::as_array).ok_or_else(|| {
        FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be an array of integer IDs"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })?;
    for (elem_idx, elem) in arr.iter().enumerate() {
        if elem.as_u64().is_none() {
            return Err(FailedWake::new(
                format!("{prefix}.{field}[{elem_idx}]"),
                format!("element {elem_idx} of '{field}' must be a non-negative integer"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        }
    }
    Ok(())
}

fn check_u8_array(
    obj: &Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    let arr = obj.get(field).and_then(Value::as_array).ok_or_else(|| {
        FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be a byte array"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })?;
    for (elem_idx, elem) in arr.iter().enumerate() {
        let Some(n) = elem.as_u64() else {
            return Err(FailedWake::new(
                format!("{prefix}.{field}[{elem_idx}]"),
                format!("byte {elem_idx} of '{field}' must be an integer in 0..=255"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        };
        if n > 255 {
            return Err(FailedWake::new(
                format!("{prefix}.{field}[{elem_idx}]"),
                format!("byte {elem_idx} of '{field}' exceeds 255"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        }
    }
    Ok(())
}

fn check_string_array<'a>(
    obj: &'a Map<String, Value>,
    prefix: &str,
    field: &str,
    idx: usize,
    act_kind: &str,
) -> Result<Vec<&'a str>, FailedWake> {
    let arr = obj.get(field).and_then(Value::as_array).ok_or_else(|| {
        FailedWake::new(
            format!("{prefix}.{field}"),
            format!("field '{field}' must be an array of strings"),
        )
        .with_act(idx, Some(act_kind.to_owned()))
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for (elem_idx, elem) in arr.iter().enumerate() {
        let Some(s) = elem.as_str() else {
            return Err(FailedWake::new(
                format!("{prefix}.{field}[{elem_idx}]"),
                format!("element {elem_idx} of '{field}' must be a string"),
            )
            .with_act(idx, Some(act_kind.to_owned())));
        };
        out.push(s);
    }
    Ok(out)
}

fn validate_typed_subfield<T: serde::de::DeserializeOwned>(
    val: &Value,
    field_path: &str,
    idx: usize,
    act_kind: &str,
) -> Result<(), FailedWake> {
    serde_json::from_value::<T>(val.clone())
        .map(|_| ())
        .map_err(|err| {
            FailedWake::new(field_path, format!("invalid '{field_path}': {err}"))
                .with_act(idx, Some(act_kind.to_owned()))
        })
}
