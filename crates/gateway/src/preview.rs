//! Owner-only draft preview of the reply text while the model is still writing.
//!
//! Safety (owner decision D-3, ARCHITECTURE "the valve runs first and last in every door"):
//! a preview is *not* an action. It is a gateway-local channel to the TUI that submitted the
//! turn. It is never recorded as an event, never enters the input queue, is never read by any
//! decision, and no adapter, robot or other body is ever given a subscription. The delivered
//! `chat.speak` still exists only after the whole structured output was parsed and passed the
//! action door.
//!
//! * [`DraftExtractor`] turns the streamed structured output into the speech text written so
//!   far (a tolerant incremental JSON reader; text only ever grows).
//! * [`PreviewHub`] holds the subscriptions (the in-process TUI, or the admin socket's
//!   `preview.subscribe`) and the set of model requests allowed to stream.

use crate::sync_util::{
    BoundedSendOutcome, DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt, try_send_bounded,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

/// Capability whose payload is the reply text shown in a chat.
pub const SPEAK_CAPABILITY: &str = "chat.speak";

// ---------------------------------------------------------------------------------------------
// Tolerant partial JSON
// ---------------------------------------------------------------------------------------------

struct Partial<'a> {
    s: &'a [char],
    i: usize,
}

impl Partial<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }

    /// Parses a value; `None` when nothing usable was written yet.
    fn value(&mut self) -> Option<Value> {
        self.skip_ws();
        match *self.s.get(self.i)? {
            '{' => Some(self.object()),
            '[' => Some(self.array()),
            '"' => self.string().map(|(s, _)| Value::String(s)),
            't' | 'f' | 'n' => self.literal(),
            _ => self.number(),
        }
    }

    fn literal(&mut self) -> Option<Value> {
        for (word, v) in [
            ("true", Value::Bool(true)),
            ("false", Value::Bool(false)),
            ("null", Value::Null),
        ] {
            let rest = &self.s[self.i..];
            if rest.len() >= word.len() && rest.iter().take(word.len()).copied().eq(word.chars()) {
                self.i += word.len();
                return Some(v);
            }
        }
        // A partial word at the end, or garbage: consume it, report nothing.
        while !self.eof() && self.s[self.i].is_ascii_alphabetic() {
            self.i += 1;
        }
        None
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        while !self.eof() && matches!(self.s[self.i], '-' | '+' | '.' | 'e' | 'E' | '0'..='9') {
            self.i += 1;
        }
        if start == self.i {
            // Not a value we know; skip one char so the caller makes progress.
            self.i += 1;
            return None;
        }
        if self.eof() {
            // A number cut by the end of the input may still grow ("7" before "72").
            return None;
        }
        let text: String = self.s[start..self.i].iter().collect();
        serde_json::from_str::<Value>(&text).ok()
    }

    /// Parses a string. Returns the text decoded so far and whether the closing quote was seen.
    /// An incomplete escape (or a high surrogate waiting for its pair) at the end is dropped.
    fn string(&mut self) -> Option<(String, bool)> {
        debug_assert_eq!(self.s.get(self.i), Some(&'"'));
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return Some((out, false));
            };
            self.i += 1;
            match c {
                '"' => return Some((out, true)),
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return Some((out, false));
                    };
                    self.i += 1;
                    match e {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        '/' => out.push('/'),
                        '\\' => out.push('\\'),
                        '"' => out.push('"'),
                        'u' => {
                            let Some(hi) = self.hex4() else {
                                return Some((out, false));
                            };
                            if (0xD800..0xDC00).contains(&hi) {
                                // Needs the low half; at the end of input wait for it.
                                let save = self.i;
                                if self.s.get(self.i) == Some(&'\\')
                                    && self.s.get(self.i + 1) == Some(&'u')
                                {
                                    self.i += 2;
                                    match self.hex4() {
                                        Some(lo) if (0xDC00..0xE000).contains(&lo) => {
                                            let cp =
                                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                                        }
                                        Some(_) => {
                                            out.push('\u{fffd}');
                                            self.i = save;
                                        }
                                        None => return Some((out, false)),
                                    }
                                } else if self.eof()
                                    || (self.s.get(self.i) == Some(&'\\')
                                        && self.i + 1 >= self.s.len())
                                {
                                    return Some((out, false));
                                } else {
                                    out.push('\u{fffd}');
                                }
                            } else {
                                out.push(char::from_u32(hi).unwrap_or('\u{fffd}'));
                            }
                        }
                        other => out.push(other),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        if self.i + 4 > self.s.len() {
            self.i = self.s.len();
            return None;
        }
        let mut v = 0u32;
        for k in 0..4 {
            v = v * 16 + self.s[self.i + k].to_digit(16).unwrap_or(0);
        }
        self.i += 4;
        Some(v)
    }

    fn object(&mut self) -> Value {
        self.i += 1;
        let mut map = serde_json::Map::new();
        loop {
            self.skip_ws();
            match self.s.get(self.i) {
                None => break,
                Some('}') => {
                    self.i += 1;
                    break;
                }
                Some(',') => {
                    self.i += 1;
                    continue;
                }
                Some('"') => {}
                Some(_) => {
                    self.i += 1;
                    continue;
                }
            }
            let Some((key, complete)) = self.string() else {
                break;
            };
            if !complete {
                break;
            }
            self.skip_ws();
            if self.s.get(self.i) != Some(&':') {
                break;
            }
            self.i += 1;
            match self.value() {
                Some(v) => {
                    map.insert(key, v);
                }
                None => {
                    if self.eof() {
                        break;
                    }
                }
            }
        }
        Value::Object(map)
    }

    fn array(&mut self) -> Value {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            match self.s.get(self.i) {
                None => break,
                Some(']') => {
                    self.i += 1;
                    break;
                }
                Some(',') => {
                    self.i += 1;
                    continue;
                }
                Some(_) => {}
            }
            match self.value() {
                Some(v) => items.push(v),
                None => {
                    if self.eof() {
                        break;
                    }
                }
            }
        }
        Value::Array(items)
    }
}

/// Best-effort parse of a JSON text that may be cut off anywhere.
#[must_use]
pub fn parse_partial_json(text: &str) -> Option<Value> {
    let chars: Vec<char> = text.chars().collect();
    Partial { s: &chars, i: 0 }.value()
}

/// Payload of a speak act: a string, or an array of byte values (UTF-8). A trailing incomplete
/// UTF-8 sequence is left out until the rest arrives.
fn payload_text(payload: &Value) -> Option<String> {
    match payload {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let bytes: Vec<u8> = items
                .iter()
                .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect();
            match std::str::from_utf8(&bytes) {
                Ok(s) => Some(s.to_owned()),
                Err(e) if e.error_len().is_none() => {
                    Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
                }
                Err(_) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            }
        }
        _ => None,
    }
}

/// The speech text of a (possibly partial) structured model output: the payload of every
/// `chat.speak` act addressed to `place`, joined by a blank line.
#[must_use]
pub fn draft_text_of(output: &str, place: &str) -> String {
    let Some(root) = parse_partial_json(output) else {
        return String::new();
    };
    let Some(acts) = root.get("acts").and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for act in acts {
        if act.get("capability_id").and_then(Value::as_str) != Some(SPEAK_CAPABILITY) {
            continue;
        }
        let addressed = act
            .get("places")
            .and_then(Value::as_array)
            .is_some_and(|p| p.iter().any(|v| v.as_str() == Some(place)));
        if !addressed {
            continue;
        }
        if let Some(text) = act.get("payload").and_then(payload_text)
            && !text.is_empty()
        {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

/// Draft text of a streamed answer that may be written in either form: structured acts, or, when
/// `plain_text` is allowed (the model calls tools natively), the reply itself. The first
/// character tells them apart: acts are a JSON object, bare or in a code fence.
fn draft_text_in_either_form(output: &str, place: &str, plain_text: bool) -> String {
    let start = output.trim_start();
    let body = match start.strip_prefix("```") {
        Some(fenced) => fenced.split_once('\n').map_or("", |(_, body)| body),
        // One or two backticks may still grow into a fence.
        None if !start.is_empty() && "```".starts_with(start) => "",
        None => start,
    };
    match body.trim_start().chars().next() {
        None => String::new(),
        Some('{') => draft_text_of(body, place),
        Some(_) if plain_text => start.to_owned(),
        Some(_) => String::new(),
    }
}

/// Incremental draft extraction over the streamed output of one model call.
#[derive(Debug)]
pub struct DraftExtractor {
    place: String,
    plain_text: bool,
    buf: String,
    last: String,
}

impl DraftExtractor {
    #[must_use]
    pub fn new(place: &str, plain_text: bool) -> Self {
        Self {
            place: place.to_owned(),
            plain_text,
            buf: String::new(),
            last: String::new(),
        }
    }

    /// Adds a text delta; returns the new draft text when it changed.
    pub fn push(&mut self, delta: &str) -> Option<String> {
        self.buf.push_str(delta);
        let text = draft_text_in_either_form(&self.buf, &self.place, self.plain_text);
        // It may still become the answer that is not sent.
        let start = text.trim();
        if start.starts_with(monoharness_reason::NO_REPLY)
            || monoharness_reason::NO_REPLY.starts_with(start)
        {
            return None;
        }
        // The draft only grows: a re-parse that yields something shorter or different is held back
        // until it catches up (a half-written escape, a payload still reordering).
        if text.len() > self.last.len() && text.starts_with(&self.last) {
            self.last = text;
            return Some(self.last.clone());
        }
        None
    }

    /// Draft text so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.last
    }
}

// ---------------------------------------------------------------------------------------------
// Hub
// ---------------------------------------------------------------------------------------------

/// How a streamed model call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewEnd {
    /// The call finished and its output goes through the valve; the draft stays until the real
    /// outcome (reply, verdict, silence) is known.
    Completed,
    /// The provider failed.
    Failed,
    /// The owner cancelled it, or it timed out.
    Cancelled,
}

/// Canonical usage of one model call (see `PreviewEvent::ModelCall`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewUsage {
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// One preview notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewEvent {
    /// The full draft text so far for `request_id`.
    Draft { request_id: u64, text: String },
    /// One provider reasoning chunk for `request_id`. Provider reasoning deltas only —
    /// never `think` acts from structured output (those are never previewed).
    Reasoning { request_id: u64, text: String },
    /// Structured honest turn-execution phase update (`waiting_model`, `retry`, `tool_call`, ...).
    Phase {
        request_id: u64,
        phase: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// One finished model call attributed to the place (feeds the per-turn `turn.metrics`).
    /// Token counts follow the canonical definition (`input_tokens` includes cached); a field
    /// the provider did not report is `None`, never 0. Behaviour-neutral telemetry.
    ModelCall {
        request_id: u64,
        /// Route label of the provider that served the call.
        provider_route: String,
        /// Requested model alias.
        model: String,
        /// Upstream model id of the route that served the call.
        upstream_model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        latency_ms: u64,
        /// Whether the call succeeded (failed calls still count and may carry usage).
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<PreviewUsage>,
    },
    /// The streamed call for `request_id` is over.
    End {
        request_id: u64,
        outcome: PreviewEnd,
    },
}

impl PreviewEvent {
    /// The model call that this is about, named by the event that woke the model.
    #[must_use]
    pub const fn request_id(&self) -> u64 {
        match self {
            Self::Draft { request_id, .. }
            | Self::Reasoning { request_id, .. }
            | Self::Phase { request_id, .. }
            | Self::ModelCall { request_id, .. }
            | Self::End { request_id, .. } => *request_id,
        }
    }
}

type EligibleKey = (u64, Option<String>, Option<String>);

struct HubInner {
    place: String,
    next: AtomicU64,
    subs: Mutex<Vec<Subscriber>>,
    eligible: Mutex<HashMap<EligibleKey, String>>,
}

struct Subscriber {
    id: u64,
    soul: Option<String>,
    place: Option<String>,
    sender: mpsc::Sender<PreviewEvent>,
}

/// Subscriptions and eligibility of draft previews (cheap to clone, shared).
#[derive(Clone)]
pub struct PreviewHub {
    inner: Arc<HubInner>,
    publication_soul: Option<String>,
    publication_place: Option<String>,
}

impl std::fmt::Debug for PreviewHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewHub")
            .field("place", &self.inner.place)
            .field("subscribers", &self.subscriber_count())
            .finish()
    }
}

impl Default for PreviewHub {
    fn default() -> Self {
        Self::new("cli:terminal")
    }
}

/// A live subscription; dropping it unsubscribes.
pub struct PreviewSubscription {
    id: u64,
    hub: PreviewHub,
    rx: mpsc::Receiver<PreviewEvent>,
}

impl PreviewSubscription {
    /// Subscription id (as reported to admin clients).
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Whether a notification is there already.
    #[must_use]
    pub fn has_next(&self) -> bool {
        !self.rx.is_empty()
    }

    /// Next notification; `None` once unsubscribed.
    pub async fn recv(&mut self) -> Option<PreviewEvent> {
        self.rx.recv().await
    }
}

impl Drop for PreviewSubscription {
    fn drop(&mut self) {
        self.hub.unsubscribe(self.id);
    }
}

impl PreviewHub {
    /// A hub whose previews are only produced for model calls triggered at `place` (the TUI's
    /// own place).
    #[must_use]
    pub fn new(place: &str) -> Self {
        Self {
            inner: Arc::new(HubInner {
                place: place.to_owned(),
                next: AtomicU64::new(1),
                subs: Mutex::new(Vec::new()),
                eligible: Mutex::new(HashMap::new()),
            }),
            publication_soul: None,
            publication_place: None,
        }
    }

    /// The place previews are limited to.
    #[must_use]
    pub fn place(&self) -> &str {
        &self.inner.place
    }

    /// Number of subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.inner.subs.lock_unpoisoned("preview subs lock").len()
    }

    /// Whether anyone listens (no subscriber, no streaming request).
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.subscriber_count() > 0
    }

    /// Adds a subscriber.
    #[must_use]
    pub fn subscribe(&self) -> PreviewSubscription {
        self.subscribe_inner(None, None)
    }

    /// Listen only to preview activity for this conversation place.
    #[must_use]
    pub fn subscribe_for_place(&self, place: &str) -> PreviewSubscription {
        self.subscribe_inner(None, Some(place.to_owned()))
    }

    /// Listen only to preview activity for one assistant in one conversation place.
    #[must_use]
    pub fn subscribe_for_soul_place(&self, soul_id: &str, place: &str) -> PreviewSubscription {
        self.subscribe_inner(Some(soul_id.to_owned()), Some(place.to_owned()))
    }

    pub(crate) fn publisher_for_soul_place(&self, soul_id: &str, place: &str) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            publication_soul: Some(soul_id.to_owned()),
            publication_place: Some(place.to_owned()),
        }
    }

    fn subscribe_inner(&self, soul: Option<String>, place: Option<String>) -> PreviewSubscription {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        self.inner
            .subs
            .lock_unpoisoned("preview subs lock")
            .push(Subscriber {
                id,
                soul,
                place,
                sender: tx,
            });
        PreviewSubscription {
            id,
            hub: self.clone(),
            rx,
        }
    }

    /// Removes a subscriber (its receiver then yields `None`).
    pub fn unsubscribe(&self, id: u64) {
        self.inner
            .subs
            .lock_unpoisoned("preview subs lock")
            .retain(|subscriber| subscriber.id != id);
    }

    #[cfg(test)]
    pub(crate) fn mark_eligible_for(
        &self,
        request_id: u64,
        conversation: Option<String>,
        place: &str,
    ) {
        self.mark_eligible_for_soul(None, request_id, conversation, place);
    }

    pub(crate) fn mark_eligible_for_soul(
        &self,
        soul_id: Option<&str>,
        request_id: u64,
        conversation: Option<String>,
        place: &str,
    ) {
        let mut map = self.inner.eligible.lock_unpoisoned("preview eligible lock");
        if map.len() > 256 {
            map.clear();
        }
        map.insert(
            (request_id, conversation, soul_id.map(ToOwned::to_owned)),
            place.to_owned(),
        );
    }

    #[cfg(test)]
    pub(crate) fn take_eligible_for(
        &self,
        request_id: u64,
        conversation: Option<String>,
    ) -> Option<String> {
        self.take_eligible_for_soul(None, request_id, conversation)
    }

    pub(crate) fn take_eligible_for_soul(
        &self,
        soul_id: Option<&str>,
        request_id: u64,
        conversation: Option<String>,
    ) -> Option<String> {
        let mut map = self.inner.eligible.lock_unpoisoned("preview eligible lock");
        map.remove(&(
            request_id,
            conversation.clone(),
            soul_id.map(ToOwned::to_owned),
        ))
        .or_else(|| {
            soul_id
                .is_some()
                .then(|| map.remove(&(request_id, conversation, None)))
                .flatten()
        })
    }

    /// Sends a notification to every subscriber.
    pub fn publish(&self, event: &PreviewEvent) {
        let mut subs = self.inner.subs.lock_unpoisoned("preview subs lock");
        subs.retain(|subscriber| {
            if (subscriber.place.is_some() && subscriber.place != self.publication_place)
                || (subscriber.soul.is_some() && subscriber.soul != self.publication_soul)
            {
                return !subscriber.sender.is_closed();
            }
            !matches!(
                try_send_bounded(&subscriber.sender, event.clone(), "gateway.preview"),
                BoundedSendOutcome::Closed
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: &str = "cli:terminal";

    fn output(text: &str) -> String {
        let bytes: Vec<String> = text.bytes().map(|b| b.to_string()).collect();
        format!(
            r#"{{"protocol_version":{{"major":1,"minor":0}},"acts":[{{"act":"think","thought":"x","motivation":3,"confidence_0_20":10}},{{"act":"act","capability_id":"chat.speak","places":["{PLACE}"],"people":[],"payload":[{}],"motivation":4}}]}}"#,
            bytes.join(",")
        )
    }

    fn string_output(text: &str) -> String {
        format!(
            r#"{{"acts":[{{"act":"act","capability_id":"chat.speak","places":["{PLACE}"],"payload":{}}}]}}"#,
            serde_json::to_string(text).unwrap()
        )
    }

    /// Every prefix (at every char boundary) yields a draft that is a prefix of the final text,
    /// drafts never shrink, and the whole output yields exactly the final text.
    fn assert_monotonic(full: &str, expected: &str) {
        let mut prev = String::new();
        for (i, _) in full
            .char_indices()
            .chain(std::iter::once((full.len(), ' ')))
        {
            let d = draft_text_of(&full[..i], PLACE);
            assert!(
                expected.starts_with(&d),
                "prefix {i}: {d:?} is not a prefix of {expected:?}"
            );
            assert!(
                d.starts_with(&prev),
                "draft shrank at {i}: {prev:?} -> {d:?}"
            );
            prev = d;
        }
        assert_eq!(prev, expected);
    }

    #[test]
    fn byte_array_payload_every_offset() {
        let text = "Halo dunia 🙂 ünï\nbaris dua";
        assert_monotonic(&output(text), text);
    }

    #[test]
    fn string_payload_with_escapes_and_astral_chars_every_offset() {
        let text = "quote \" backslash \\ tab\t newline\n unicode é 🙂 end";
        let full = string_output(text);
        // serde_json writes the astral char raw; also test an explicit surrogate pair escape.
        assert_monotonic(&full, text);
        let escaped = r#"{"acts":[{"capability_id":"chat.speak","places":["cli:terminal"],"payload":"a😀bé\n"}]}"#;
        assert_monotonic(escaped, "a😀bé\n");
    }

    #[test]
    fn speech_field_order_does_not_matter_and_other_places_are_ignored() {
        let payload_first =
            r#"{"acts":[{"payload":"hi","capability_id":"chat.speak","places":["cli:terminal"]}]}"#;
        assert_eq!(draft_text_of(payload_first, PLACE), "hi");
        let elsewhere =
            r#"{"acts":[{"capability_id":"chat.speak","places":["wa:123"],"payload":"secret"}]}"#;
        assert_eq!(
            draft_text_of(elsewhere, PLACE),
            "",
            "a speak for another place is never previewed"
        );
        let other_cap =
            r#"{"acts":[{"capability_id":"fs.write","places":["cli:terminal"],"payload":"nope"}]}"#;
        assert_eq!(draft_text_of(other_cap, PLACE), "");
        let thought_only = r#"{"acts":[{"act":"think","thought":"private reasoning"}]}"#;
        assert_eq!(
            draft_text_of(thought_only, PLACE),
            "",
            "think acts are never a draft"
        );
    }

    #[test]
    fn extractor_publishes_only_growth() {
        let full = string_output("hello world");
        let mut ex = DraftExtractor::new(PLACE, false);
        let mut seen = Vec::new();
        for ch in full.chars() {
            if let Some(t) = ex.push(&ch.to_string()) {
                seen.push(t);
            }
        }
        assert_eq!(seen.last().map(String::as_str), Some("hello world"));
        assert!(
            seen.windows(2)
                .all(|w| w[1].len() > w[0].len() && w[1].starts_with(&w[0]))
        );
        assert_eq!(ex.text(), "hello world");
    }

    /// Every draft the extractor offers while `full` arrives one character at a time.
    fn drafts_of(full: &str, plain_text: bool) -> Vec<String> {
        let mut ex = DraftExtractor::new(PLACE, plain_text);
        full.chars()
            .filter_map(|ch| ex.push(&ch.to_string()))
            .collect()
    }

    #[test]
    fn a_reply_written_as_plain_text_grows_with_every_character() {
        for reply in [
            "Halo dunia",
            "```rust\nfn main() {}\n```\nDone.",
            "[1] a source",
        ] {
            let drafts = drafts_of(reply, true);
            assert_eq!(drafts.last().map(String::as_str), Some(reply));
            assert!(drafts.len() > reply.len() / 2, "{drafts:?}");
            assert!(drafts_of(reply, false).is_empty(), "plain text not allowed");
        }
    }

    #[test]
    fn structured_acts_never_show_as_plain_text() {
        let acts = string_output("hello");
        let thought = r#"{"acts":[{"act":"think","thought":"private reasoning"}]}"#;
        for full in [acts.clone(), format!("```json\n{acts}\n```")] {
            assert_eq!(drafts_of(&full, true).last().unwrap(), "hello");
            assert!(
                drafts_of(&full, true)
                    .iter()
                    .all(|d| "hello".starts_with(d.as_str()))
            );
        }
        assert!(drafts_of(thought, true).is_empty());
    }

    #[tokio::test]
    async fn hub_delivers_to_subscribers_only_and_unsubscribes_on_drop() {
        let hub = PreviewHub::new(PLACE);
        assert!(!hub.is_active());
        let mut sub = hub.subscribe();
        assert!(hub.is_active());
        hub.publish(&PreviewEvent::Draft {
            request_id: 1,
            text: "x".into(),
        });
        let got = tokio::time::timeout(std::time::Duration::from_secs(10), sub.recv())
            .await
            .expect("no hang");
        assert_eq!(
            got,
            Some(PreviewEvent::Draft {
                request_id: 1,
                text: "x".into()
            })
        );
        hub.mark_eligible_for(5, None, PLACE);
        assert_eq!(hub.take_eligible_for(5, None).as_deref(), Some(PLACE));
        assert_eq!(hub.take_eligible_for(5, None), None);
        hub.publish(&PreviewEvent::Reasoning {
            request_id: 2,
            text: "deep".into(),
        });
        let got_reasoning = tokio::time::timeout(std::time::Duration::from_secs(10), sub.recv())
            .await
            .expect("no hang");
        assert_eq!(
            got_reasoning,
            Some(PreviewEvent::Reasoning {
                request_id: 2,
                text: "deep".into()
            })
        );
        drop(sub);
        assert!(!hub.is_active());
    }

    #[test]
    fn channel_previews_and_eligibility_are_isolated_per_assistant() {
        let hub = PreviewHub::new("web:ch-1");
        let mono_sub = hub.subscribe_for_soul_place("soul", "web:ch-1");
        let mut nara_sub = hub.subscribe_for_soul_place("nara", "web:ch-1");
        hub.mark_eligible_for_soul(Some("soul"), 14, Some("conv_web:ch-1".into()), "web:ch-1");
        hub.mark_eligible_for_soul(Some("nara"), 14, Some("conv_web:ch-1".into()), "web:ch-1");
        assert_eq!(
            hub.take_eligible_for_soul(Some("nara"), 14, Some("conv_web:ch-1".into()))
                .as_deref(),
            Some("web:ch-1")
        );
        assert_eq!(
            hub.take_eligible_for_soul(Some("soul"), 14, Some("conv_web:ch-1".into()))
                .as_deref(),
            Some("web:ch-1")
        );
        hub.publisher_for_soul_place("nara", "web:ch-1")
            .publish(&PreviewEvent::Draft {
                request_id: 14,
                text: "Nara selesai cepat untuk ALPHA.".into(),
            });
        assert!(!mono_sub.has_next(), "nara draft must never reach mono");
        assert_eq!(
            nara_sub.rx.try_recv().ok(),
            Some(PreviewEvent::Draft {
                request_id: 14,
                text: "Nara selesai cepat untuk ALPHA.".into(),
            })
        );
    }
}
