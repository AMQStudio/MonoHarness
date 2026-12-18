//! Server-sent-event reading and the two streaming aggregators.
//!
//! A streamed model call is folded back into the *same* JSON envelope the blocking call returns,
//! so everything after the HTTP read (usage accounting, refusal and limit handling, structured
//! output parsing) is byte-for-byte the code path of a non-streamed call. The only extra effect
//! is the `on_text` callback that sees each text delta while it arrives.

use std::io::{BufRead, BufReader, Read};

use serde_json::{Value, json};

/// Longest single SSE line accepted (a runaway line is a protocol error, not a memory sink).
const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Reads `data:` payloads from an SSE byte stream, calling `on_data` for each one. Stops early
/// when `on_data` returns `false` or the stream ends. Comment lines, `event:` / `id:` / `retry:`
/// fields and blank lines are skipped; a `data:` field that spans several lines is joined with
/// `\n` before it is handed over.
pub(crate) fn read_sse<R: Read>(
    reader: R,
    mut on_data: impl FnMut(&str) -> bool,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut data = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_SSE_LINE_BYTES as u64)
            .read_line(&mut line)?;
        if n == 0 {
            if !data.is_empty() {
                on_data(&data);
            }
            return Ok(());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data.is_empty() {
                let keep_going = on_data(&data);
                data.clear();
                if !keep_going {
                    return Ok(());
                }
            }
            continue;
        }
        if trimmed.starts_with(':') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
}

/// Outcome of folding a stream: the synthesized non-stream envelope and whether any text
/// was emitted to the sink.
pub(crate) struct Folded {
    pub envelope: Value,
    pub emitted_text: bool,
}

/// Folds `chat.completion.chunk` payloads into a `chat.completion` envelope.
pub(crate) struct ChatStreamFolder<'a, 'b> {
    content: String,
    refusal: String,
    finish_reason: Option<String>,
    model: Option<String>,
    usage: Option<Value>,
    emitted: bool,
    /// Native tool calls accumulated from `delta.tool_calls`, keyed by stream index:
    /// `(id, function name, arguments fragment)`. Wave 5 streaming contracts rely on
    /// these arriving incrementally alongside `delta.content` preambles.
    tool_calls: std::collections::BTreeMap<usize, (String, String, String)>,
    on_text: &'a mut (dyn FnMut(&str) + 'b),
    on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    done: bool,
}

impl<'a, 'b> ChatStreamFolder<'a, 'b> {
    pub(crate) fn new(on_text: &'a mut (dyn FnMut(&str) + 'b)) -> Self {
        Self::with_reasoning(on_text, None)
    }

    pub(crate) fn with_reasoning(
        on_text: &'a mut (dyn FnMut(&str) + 'b),
        on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Self {
        Self {
            content: String::new(),
            refusal: String::new(),
            finish_reason: None,
            model: None,
            usage: None,
            emitted: false,
            tool_calls: std::collections::BTreeMap::new(),
            on_text,
            on_reasoning,
            done: false,
        }
    }

    /// Feeds one `data:` payload; returns `false` once `[DONE]` was seen.
    pub(crate) fn feed(&mut self, data: &str) -> bool {
        let data = data.trim();
        if data == "[DONE]" {
            self.done = true;
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return true;
        };
        if let Some(m) = v.get("model").and_then(Value::as_str)
            && !m.is_empty()
        {
            self.model = Some(m.to_owned());
        }
        if let Some(u) = v.get("usage")
            && !u.is_null()
        {
            self.usage = Some(u.clone());
        }
        if let Some(choice) = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
        {
            if let Some(delta) = choice.get("delta") {
                if let Some(t) = delta.get("content").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    self.content.push_str(t);
                    self.emitted = true;
                    (self.on_text)(t);
                }
                if let Some(r) = delta.get("refusal").and_then(Value::as_str) {
                    self.refusal.push_str(r);
                }
                // Native tool calls stream as indexed fragments: the first chunk for an
                // index carries `id` + function name, later chunks append argument text.
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for (pos, call) in calls.iter().enumerate() {
                        let index = call
                            .get("index")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .unwrap_or(pos);
                        let entry = self.tool_calls.entry(index).or_default();
                        if let Some(id) = call.get("id").and_then(Value::as_str)
                            && !id.is_empty()
                        {
                            entry.0 = id.to_owned();
                        }
                        let function = call.get("function");
                        let name = function
                            .and_then(|f| f.get("name"))
                            .or_else(|| call.get("name"))
                            .and_then(Value::as_str);
                        if let Some(name) = name
                            && !name.is_empty()
                        {
                            entry.1 = name.to_owned();
                        }
                        if let Some(args) = function
                            .and_then(|f| f.get("arguments"))
                            .or_else(|| call.get("arguments"))
                        {
                            match args {
                                Value::String(s) => entry.2.push_str(s),
                                other => entry.2.push_str(&other.to_string()),
                            }
                        }
                    }
                }
                if let Some(sink) = self.on_reasoning.as_deref_mut() {
                    // Reasoning-capable SSE streams often mirror the exact same reasoning delta
                    // across `reasoning`, `reasoning_content`, and `reasoning_details[]` in a
                    // single chunk; emit from at most one source per chunk to avoid doubling.
                    if let Some(t) = delta
                        .get("reasoning")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            delta
                                .get("reasoning_content")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        })
                    {
                        sink(t);
                    } else if let Some(details) =
                        delta.get("reasoning_details").and_then(Value::as_array)
                    {
                        for entry in details {
                            if let Some(t) = entry
                                .get("text")
                                .or_else(|| entry.get("summary"))
                                .and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                sink(t);
                            }
                        }
                    }
                }
            }
            if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish_reason = Some(f.to_owned());
            }
        }
        true
    }

    /// The envelope a blocking call would have returned.
    pub(crate) fn finish(self) -> Folded {
        let mut message = json!({ "role": "assistant", "content": self.content });
        if !self.refusal.is_empty() {
            message["refusal"] = json!(self.refusal);
        }
        if !self.tool_calls.is_empty() {
            let calls: Vec<Value> = self
                .tool_calls
                .values()
                .filter(|(_, name, _)| !name.is_empty())
                .map(|(id, name, arguments)| {
                    json!({
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": arguments },
                    })
                })
                .collect();
            if !calls.is_empty() {
                message["tool_calls"] = Value::Array(calls);
            }
        }
        let mut env = json!({
            "choices": [{ "index": 0, "message": message, "finish_reason": self.finish_reason }],
        });
        if let Some(m) = self.model {
            env["model"] = json!(m);
        }
        if let Some(u) = self.usage {
            env["usage"] = u;
        }
        Folded {
            envelope: env,
            emitted_text: self.emitted,
        }
    }
}

/// Folds Messages-API streaming events into a non-stream `message` envelope.
pub(crate) struct MessagesStreamFolder<'a, 'b> {
    text: String,
    model: Option<String>,
    stop_reason: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read: Option<u64>,
    cache_creation: Option<u64>,
    saw_usage: bool,
    emitted: bool,
    on_text: &'a mut (dyn FnMut(&str) + 'b),
    on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
}

impl<'a, 'b> MessagesStreamFolder<'a, 'b> {
    pub(crate) fn new(on_text: &'a mut (dyn FnMut(&str) + 'b)) -> Self {
        Self::with_reasoning(on_text, None)
    }

    pub(crate) fn with_reasoning(
        on_text: &'a mut (dyn FnMut(&str) + 'b),
        on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Self {
        Self {
            text: String::new(),
            model: None,
            stop_reason: None,
            input_tokens: 0,
            output_tokens: 0,
            cache_read: None,
            cache_creation: None,
            saw_usage: false,
            emitted: false,
            on_text,
            on_reasoning,
        }
    }

    /// Feeds one `data:` payload; returns `false` after `message_stop`.
    pub(crate) fn feed(&mut self, data: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
            return true;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(m) = v.pointer("/message/model").and_then(Value::as_str) {
                    self.model = Some(m.to_owned());
                }
                if let Some(u) = v.pointer("/message/usage") {
                    self.absorb_usage(u);
                }
            }
            Some("content_block_delta") => {
                if v.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                    && let Some(t) = v.pointer("/delta/text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    self.text.push_str(t);
                    self.emitted = true;
                    (self.on_text)(t);
                } else if v.pointer("/delta/type").and_then(Value::as_str) == Some("thinking_delta")
                    && let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str)
                    && !t.is_empty()
                    && let Some(sink) = self.on_reasoning.as_deref_mut()
                {
                    sink(t);
                }
            }
            Some("message_delta") => {
                if let Some(s) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(s.to_owned());
                }
                if let Some(u) = v.get("usage") {
                    self.absorb_usage(u);
                }
            }
            Some("message_stop") => return false,
            _ => {}
        }
        true
    }

    fn absorb_usage(&mut self, u: &Value) {
        self.saw_usage = true;
        if let Some(n) = u.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = n;
        }
        if let Some(n) = u.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = n;
        }
        if let Some(n) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read = Some(n);
        }
        if let Some(n) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
            self.cache_creation = Some(n);
        }
    }

    pub(crate) fn finish(self) -> Folded {
        let mut env = json!({
            "content": [{ "type": "text", "text": self.text }],
            "stop_reason": self.stop_reason,
        });
        if let Some(m) = self.model {
            env["model"] = json!(m);
        }
        if self.saw_usage {
            let mut usage = json!({
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
            });
            if let Some(c) = self.cache_read {
                usage["cache_read_input_tokens"] = json!(c);
            }
            if let Some(c) = self.cache_creation {
                usage["cache_creation_input_tokens"] = json!(c);
            }
            env["usage"] = usage;
        }
        Folded {
            envelope: env,
            emitted_text: self.emitted,
        }
    }
}

/// Folds `:streamGenerateContent?alt=sse` chunks into a `generateContent` response envelope.
pub(crate) struct GenerateContentStreamFolder<'a, 'b> {
    text: String,
    model_version: Option<String>,
    finish_reason: Option<String>,
    usage_metadata: Option<Value>,
    emitted: bool,
    on_text: &'a mut (dyn FnMut(&str) + 'b),
    on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
}

impl<'a, 'b> GenerateContentStreamFolder<'a, 'b> {
    pub(crate) fn new(on_text: &'a mut (dyn FnMut(&str) + 'b)) -> Self {
        Self::with_reasoning(on_text, None)
    }

    pub(crate) fn with_reasoning(
        on_text: &'a mut (dyn FnMut(&str) + 'b),
        on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Self {
        Self {
            text: String::new(),
            model_version: None,
            finish_reason: None,
            usage_metadata: None,
            emitted: false,
            on_text,
            on_reasoning,
        }
    }

    /// Feeds one SSE `data:` payload; returns `false` on `[DONE]`.
    pub(crate) fn feed(&mut self, data: &str) -> bool {
        let trimmed = data.trim();
        if trimmed == "[DONE]" {
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            return true;
        };
        if let Some(m) = v.get("modelVersion").and_then(Value::as_str)
            && !m.is_empty()
        {
            self.model_version = Some(m.to_owned());
        }
        if let Some(u) = v.get("usageMetadata")
            && !u.is_null()
        {
            self.usage_metadata = Some(u.clone());
        }
        if let Some(cand) = v
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
        {
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        if let Some(t) = part.get("text").and_then(Value::as_str)
                            && !t.is_empty()
                            && let Some(sink) = self.on_reasoning.as_deref_mut()
                        {
                            sink(t);
                        }
                        continue;
                    }
                    if let Some(t) = part.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        self.text.push_str(t);
                        self.emitted = true;
                        (self.on_text)(t);
                    }
                }
            }
            if let Some(f) = cand.get("finishReason").and_then(Value::as_str)
                && !f.is_empty()
            {
                self.finish_reason = Some(f.to_owned());
            }
        }
        true
    }

    /// Synthesizes the non-stream `generateContent` JSON envelope.
    pub(crate) fn finish(self) -> Folded {
        let mut candidate = json!({
            "content": {
                "role": "model",
                "parts": [{ "text": self.text }],
            }
        });
        if let Some(f) = self.finish_reason {
            candidate["finishReason"] = json!(f);
        }
        let mut env = json!({
            "candidates": [candidate],
        });
        if let Some(m) = self.model_version {
            env["modelVersion"] = json!(m);
        }
        if let Some(u) = self.usage_metadata {
            env["usageMetadata"] = u;
        }
        Folded {
            envelope: env,
            emitted_text: self.emitted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_data_fields_across_lines_and_comments() {
        let raw = ": keep-alive\n\nevent: x\ndata: one\n\ndata: two\ndata: three\n\ndata: tail";
        let mut got = Vec::new();
        read_sse(raw.as_bytes(), |d| {
            got.push(d.to_owned());
            true
        })
        .unwrap();
        assert_eq!(got, vec!["one", "two\nthree", "tail"]);
    }

    #[test]
    fn chat_folder_matches_blocking_envelope() {
        let mut seen = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut f = ChatStreamFolder::new(&mut sink);
        for d in [
            r#"{"model":"m1","choices":[{"delta":{"role":"assistant","content":"He"}}]}"#,
            r#"{"choices":[{"delta":{"content":"llo"},"finish_reason":"stop"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#,
        ] {
            assert!(f.feed(d));
        }
        assert!(!f.feed("[DONE]"));
        let folded = f.finish();
        assert!(folded.emitted_text);
        let env = folded.envelope;
        assert_eq!(env["model"], "m1");
        assert_eq!(env["choices"][0]["message"]["content"], "Hello");
        assert_eq!(env["choices"][0]["finish_reason"], "stop");
        assert_eq!(env["usage"]["total_tokens"], 5);
        assert_eq!(seen, "Hello");
    }

    #[test]
    fn chat_folder_folds_delta_tool_calls_with_content() {
        let mut seen = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut f = ChatStreamFolder::new(&mut sink);
        for d in [
            r#"{"model":"m1","choices":[{"delta":{"role":"assistant","content":"Let me check. "}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"workspace_run","arguments":"{\"pay"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"load\":1}"}}]},"finish_reason":"tool_calls"}]}"#,
        ] {
            assert!(f.feed(d));
        }
        let folded = f.finish().envelope;
        assert_eq!(seen, "Let me check. ");
        assert_eq!(folded["choices"][0]["message"]["content"], "Let me check. ");
        let calls = folded["choices"][0]["message"]["tool_calls"]
            .as_array()
            .expect("tool_calls folded into envelope");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["function"]["name"], "workspace_run");
        assert_eq!(calls[0]["function"]["arguments"], "{\"payload\":1}");
    }

    #[test]
    fn messages_folder_matches_blocking_envelope() {
        let mut seen = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut f = MessagesStreamFolder::new(&mut sink);
        for d in [
            r#"{"type":"message_start","message":{"model":"m2","usage":{"input_tokens":7,"output_tokens":1,"cache_read_input_tokens":4}}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi "}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"there"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}"#,
        ] {
            assert!(f.feed(d));
        }
        assert!(!f.feed(r#"{"type":"message_stop"}"#));
        let env = f.finish().envelope;
        assert_eq!(env["content"][0]["text"], "Hi there");
        assert_eq!(env["usage"]["input_tokens"], 7);
        assert_eq!(env["usage"]["output_tokens"], 9);
        assert_eq!(env["usage"]["cache_read_input_tokens"], 4);
        assert_eq!(env["stop_reason"], "end_turn");
        assert_eq!(seen, "Hi there");
    }

    #[test]
    fn generate_content_folder_matches_blocking_envelope_and_skips_thoughts() {
        let mut seen = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut f = GenerateContentStreamFolder::new(&mut sink);
        for d in [
            r#"{"modelVersion":"m-flash","candidates":[{"content":{"parts":[{"text":"thinking","thought":true},{"text":"He"}],"role":"model"}}]}"#,
            r#"{"candidates":[{"content":{"parts":[{"text":"llo"}],"role":"model"},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":3,"thoughtsTokenCount":2,"totalTokenCount":12}}"#,
        ] {
            assert!(f.feed(d));
        }
        let folded = f.finish();
        assert!(folded.emitted_text);
        let env = folded.envelope;
        assert_eq!(env["modelVersion"], "m-flash");
        assert_eq!(env["candidates"][0]["content"]["parts"][0]["text"], "Hello");
        assert_eq!(env["candidates"][0]["finishReason"], "STOP");
        assert_eq!(env["usageMetadata"]["totalTokenCount"], 12);
        assert_eq!(seen, "Hello");
    }

    #[test]
    fn chat_reasoning_reaches_only_reasoning_sink() {
        let mut seen = String::new();
        let mut thought = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut rsink = |t: &str| thought.push_str(t);
        let mut f = ChatStreamFolder::with_reasoning(&mut sink, Some(&mut rsink));
        for d in [
            r#"{"choices":[{"delta":{"reasoning":"think ","content":"He"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"more","content":"llo"},"finish_reason":"stop"}]}"#,
        ] {
            assert!(f.feed(d));
        }
        assert!(!f.feed("[DONE]"));
        let env = f.finish().envelope;
        assert_eq!(env["choices"][0]["message"]["content"], "Hello");
        assert_eq!(seen, "Hello");
        assert_eq!(thought, "think more");
    }

    #[test]
    fn chat_reasoning_details_text_forwarded_encrypted_skipped() {
        let mut seen = String::new();
        let mut thought = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut rsink = |t: &str| thought.push_str(t);
        let mut f = ChatStreamFolder::with_reasoning(&mut sink, Some(&mut rsink));
        assert!(f.feed(
            r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"plain "},{"type":"reasoning.encrypted","data":"AAAA"}],"content":"Hi"}}]}"#
        ));
        let env = f.finish().envelope;
        assert_eq!(env["choices"][0]["message"]["content"], "Hi");
        assert_eq!(seen, "Hi");
        assert_eq!(thought, "plain ");
    }

    #[test]
    fn chat_reasoning_mirrored_fields_in_single_chunk_emitted_once() {
        let mut seen = String::new();
        let mut thought = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut rsink = |t: &str| thought.push_str(t);
        let mut f = ChatStreamFolder::with_reasoning(&mut sink, Some(&mut rsink));
        assert!(f.feed(
            r#"{"choices":[{"delta":{"reasoning":"Need ","reasoning_content":"Need ","reasoning_details":[{"type":"reasoning.text","text":"Need "}],"content":""}}]}"#
        ));
        assert!(f.feed(
            r#"{"choices":[{"delta":{"reasoning":"web search","reasoning_details":[{"type":"reasoning.text","text":"web search"}],"content":"Done"}}]}"#
        ));
        let env = f.finish().envelope;
        assert_eq!(env["choices"][0]["message"]["content"], "Done");
        assert_eq!(seen, "Done");
        assert_eq!(thought, "Need web search");
    }

    #[test]
    fn messages_thinking_delta_reaches_reasoning_sink_only() {
        let mut seen = String::new();
        let mut thought = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut rsink = |t: &str| thought.push_str(t);
        let mut f = MessagesStreamFolder::with_reasoning(&mut sink, Some(&mut rsink));
        assert!(f.feed(
            r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"deep "}}"#
        ));
        assert!(
            f.feed(r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi"}}"#)
        );
        let env = f.finish().envelope;
        assert_eq!(env["content"][0]["text"], "Hi");
        assert_eq!(seen, "Hi");
        assert_eq!(thought, "deep ");
    }

    #[test]
    fn generate_content_thought_part_reaches_reasoning_sink_only() {
        let mut seen = String::new();
        let mut thought = String::new();
        let mut sink = |t: &str| seen.push_str(t);
        let mut rsink = |t: &str| thought.push_str(t);
        let mut f = GenerateContentStreamFolder::with_reasoning(&mut sink, Some(&mut rsink));
        assert!(f.feed(
            r#"{"candidates":[{"content":{"parts":[{"text":"thinking","thought":true},{"text":"He"}]}}]}"#
        ));
        let env = f.finish().envelope;
        assert_eq!(env["candidates"][0]["content"]["parts"][0]["text"], "He");
        assert_eq!(seen, "He");
        assert_eq!(thought, "thinking");
    }
}
