//! Deterministic + director-backed routing for group channels and contact task attachment,
//! plus structured assistant message envelopes and exchange-loop termination helpers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use monoharness_reason::ModelRequest;
use serde::{Deserialize, Serialize};

/// One channel member described for matching and the director prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingMember {
    pub soul_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bio: Option<String>,
}

/// Optional explicit recipient passed by the client on send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplicitTo {
    All,
    Members(Vec<String>),
}

/// Why a message was routed to its recipient(s) — matches `contract.md` verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteWhy {
    Chosen,
    Called,
    All,
    OnlyOne,
    Replied,
    Asked,
    Director,
    Unsure,
    Off,
}

/// Routing result stored on a person's message item in a channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteInfo {
    pub to: Vec<String>,
    pub in_turn: bool,
    pub sure: bool,
    pub why: RouteWhy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Optional task reference attached to a person's message in a contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutTask {
    pub task_id: String,
    pub title: String,
}

/// Structured envelope carried on an assistant message in a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeKind {
    #[default]
    Answer,
    Question,
    Handover,
    News,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageEnvelope {
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub kind: EnvelopeKind,
    #[serde(default)]
    pub needs_reply: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default)]
    pub passed: bool,
}

/// Parses an optional structured envelope from a `chat.speak` payload.
/// A broken envelope returns `None` (the message is still shown and wakes nobody).
#[must_use]
pub fn parse_message_envelope(raw_bytes: &[u8]) -> Option<MessageEnvelope> {
    let v: serde_json::Value = serde_json::from_slice(raw_bytes).ok()?;
    let env_val = v.get("envelope")?;
    if !env_val.is_object() {
        return None;
    }
    serde_json::from_value::<MessageEnvelope>(env_val.clone()).ok()
}

/// Checks whether a byte index in `s` is on a whole-word boundary (not ASCII/Unicode alphanumeric).
fn is_word_boundary_char(c: Option<char>) -> bool {
    match c {
        None => true,
        Some(ch) => !ch.is_alphanumeric() && ch != '_' && ch != '-',
    }
}

/// Matches `@Name`, `@all`, or a member name at the start or right after a comma.
/// Whole names only, longest first, case-insensitive, zero language-specific word lists.
#[must_use]
pub fn match_called_members(text: &str, members: &[RoutingMember]) -> Option<(Vec<String>, RouteWhy)> {
    let lower = text.to_lowercase();
    let chars: Vec<(usize, char)> = lower.char_indices().collect();

    // Check `@all` token first.
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        if ch == '@' {
            let prev = idx.checked_sub(1).map(|i| chars[i].1);
            if !is_word_boundary_char(prev) {
                continue;
            }
            let rest = &lower[byte_pos + 1..];
            if let Some(after_all) = rest.strip_prefix("all") {
                let after = after_all.chars().next();
                if is_word_boundary_char(after) {
                    return Some((
                        members.iter().map(|m| m.soul_id.clone()).collect(),
                        RouteWhy::All,
                    ));
                }
            }
        }
    }

    // Build candidate aliases (display_name and soul_id), longest first so "Alice Smith" wins over "Alice".
    let mut aliases: Vec<(String, String)> = Vec::new();
    for m in members {
        let dn = m.display_name.trim().to_lowercase();
        if !dn.is_empty() {
            aliases.push((dn, m.soul_id.clone()));
        }
        let sid = m.soul_id.trim().to_lowercase();
        if !sid.is_empty() && sid != m.display_name.trim().to_lowercase() {
            aliases.push((sid, m.soul_id.clone()));
        }
    }
    aliases.sort_by_key(|a| std::cmp::Reverse(a.0.chars().count()));

    // Track matched `(start_byte, end_byte, soul_id)` to avoid overlapping shorter matches.
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    let mut record = |start: usize, end: usize, soul_id: &str| {
        if spans.iter().any(|(s, e, _)| start < *e && end > *s) {
            return;
        }
        spans.push((start, end, soul_id.to_owned()));
    };

    for (alias, soul_id) in &aliases {
        let alen = alias.len();
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(alias.as_str()) {
            let pos = search_from + rel;
            let end = pos + alen;
            search_from = pos + alias.chars().next().map_or(1, char::len_utf8);
            let after_ch = lower[end..].chars().next();
            if !is_word_boundary_char(after_ch) {
                continue;
            }
            let before = &lower[..pos];
            // 1. `@name`
            if let Some(stripped) = before.strip_suffix('@') {
                let prev = stripped.chars().next_back();
                if is_word_boundary_char(prev) {
                    record(pos - 1, end, soul_id);
                    continue;
                }
            }
            // 2. Name at the very start of the message (ignoring leading whitespace).
            let before_trimmed = before.trim_end();
            if before_trimmed.is_empty() {
                record(pos, end, soul_id);
                continue;
            }
            // 3. Name immediately after a comma (optionally followed by whitespace).
            if before_trimmed.ends_with(',') {
                record(pos, end, soul_id);
            }
        }
    }

    if spans.is_empty() {
        return None;
    }
    spans.sort_by_key(|(s, _, _)| *s);
    let mut out = Vec::new();
    for (_, _, sid) in spans {
        if !out.contains(&sid) {
            out.push(sid);
        }
    }
    Some((out, RouteWhy::Called))
}

/// Runs steps 1–5 of channel routing (zero model calls). Returns `None` when the director
/// must decide.
#[must_use]
pub fn route_deterministic(
    text: &str,
    members: &[RoutingMember],
    explicit_to: Option<&ExplicitTo>,
    reply_to_soul_id: Option<&str>,
    last_asking_soul: Option<&str>,
) -> Option<RouteInfo> {
    let valid = |sid: &str| members.iter().any(|m| m.soul_id == sid);

    // 1. Explicit `to` from the interface.
    if let Some(exp) = explicit_to {
        return match exp {
            ExplicitTo::All => Some(RouteInfo {
                to: members.iter().map(|m| m.soul_id.clone()).collect(),
                in_turn: false,
                sure: true,
                why: RouteWhy::All,
                note: None,
            }),
            ExplicitTo::Members(ids) => {
                let mut filtered = Vec::new();
                for id in ids {
                    if valid(id) && !filtered.contains(id) {
                        filtered.push(id.clone());
                    }
                }
                if filtered.is_empty() {
                    None
                } else {
                    Some(RouteInfo {
                        to: filtered,
                        in_turn: false,
                        sure: true,
                        why: RouteWhy::Chosen,
                        note: None,
                    })
                }
            }
        };
    }

    // 2. `@Name` / `@all` / name at start or after comma.
    if let Some((called, why)) = match_called_members(text, members) {
        return Some(RouteInfo {
            to: called,
            in_turn: false,
            sure: true,
            why,
            note: None,
        });
    }

    // 3. Only one member.
    if members.len() == 1 {
        return Some(RouteInfo {
            to: vec![members[0].soul_id.clone()],
            in_turn: false,
            sure: true,
            why: RouteWhy::OnlyOne,
            note: None,
        });
    }

    // 4. Reply to a member's message.
    if let Some(rs) = reply_to_soul_id.filter(|s| valid(s)) {
        return Some(RouteInfo {
            to: vec![rs.to_owned()],
            in_turn: false,
            sure: true,
            why: RouteWhy::Replied,
            note: None,
        });
    }

    // 5. The assistant that asked last is being answered.
    if let Some(ak) = last_asking_soul.filter(|s| valid(s)) {
        return Some(RouteInfo {
            to: vec![ak.to_owned()],
            in_turn: false,
            sure: true,
            why: RouteWhy::Asked,
            note: None,
        });
    }

    None
}

/// Strict output parsed from the harness director `Classify` call.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectorOutput {
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub sure: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub task_id: Option<String>,
}

/// Builds the stateless harness director `ModelRequest` (no soul, no memory, no voice).
#[must_use]
pub fn build_director_request(
    model: &str,
    members: &[RoutingMember],
    recent_messages: &[(String, String)],
    user_text: &str,
    running_tasks: &[(String, String)],
) -> ModelRequest {
    let mut member_lines = String::new();
    for m in members {
        match m.bio.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(bio) => member_lines.push_str(&format!("- {}: {} — {}\n", m.soul_id, m.display_name, bio)),
            None => member_lines.push_str(&format!("- {}: {}\n", m.soul_id, m.display_name)),
        }
    }
    let mut history = String::new();
    let start = recent_messages.len().saturating_sub(40);
    for (who, msg) in &recent_messages[start..] {
        let clipped: String = msg.chars().take(400).collect();
        history.push_str(&format!("{who}: {clipped}\n"));
    }
    let task_block = if running_tasks.is_empty() {
        String::new()
    } else {
        let mut s = String::from("\nRunning tasks:\n");
        for (id, title) in running_tasks {
            s.push_str(&format!("- {id}: {title}\n"));
        }
        s
    };
    let prompt = format!(
        "You are a stateless message router for a group channel. Return JSON ONLY matching \
         {{\"to\":[\"<soul_id>\"],\"mode\":\"parallel\"|\"sequential\",\"sure\":true|false,\"reason\":\"<short>\",\"task_id\":null|\"<id>\"}}.\n\
         Pick 1 to 3 member soul_ids. Use \"sequential\" when one answer depends on the previous one, else \"parallel\". \
         Set sure=false when ambiguous.\n\n\
         Members:\n{member_lines}{task_block}\nRecent messages:\n{history}\nNew message from person:\n{user_text}"
    );
    let mut req = monoharness_reason::ModelRequest::text(
        monoharness_protocol::EventId::new(0),
        monoharness_core::ModelPurpose::Classify,
        model,
        "You are a stateless message router for a group channel. Return JSON ONLY.",
        prompt,
    );
    req.response_schema = monoharness_reason::model::ResponseSchemaMode::None;
    req
}

/// Parses a director response into `(RouteInfo, Option<task_id>)`, falling back to `main` with `sure: false`.
#[must_use]
pub fn parse_director_output(
    raw: &str,
    members: &[RoutingMember],
    main: &str,
) -> (RouteInfo, Option<String>) {
    let trimmed = raw
        .trim()
        .strip_prefix("```json")
        .or_else(|| raw.trim().strip_prefix("```"))
        .map(|s| s.trim().strip_suffix("```").unwrap_or(s).trim())
        .unwrap_or_else(|| raw.trim());
    let Ok(out) = serde_json::from_str::<DirectorOutput>(trimmed) else {
        return (
            RouteInfo {
                to: vec![main.to_owned()],
                in_turn: false,
                sure: false,
                why: RouteWhy::Unsure,
                note: Some("director output unreadable".to_owned()),
            },
            None,
        );
    };
    let valid = |sid: &str| members.iter().any(|m| m.soul_id == sid);
    let mut picked: Vec<String> = Vec::new();
    for id in out.to {
        if valid(&id) && !picked.contains(&id) {
            picked.push(id);
            if picked.len() == 3 {
                break;
            }
        }
    }
    if !out.sure || picked.is_empty() {
        return (
            RouteInfo {
                to: vec![main.to_owned()],
                in_turn: false,
                sure: false,
                why: RouteWhy::Unsure,
                note: (!out.reason.trim().is_empty()).then(|| out.reason.trim().to_owned()),
            },
            out.task_id.filter(|s| !s.trim().is_empty()),
        );
    }
    let in_turn = out.mode.eq_ignore_ascii_case("sequential") && picked.len() > 1;
    (
        RouteInfo {
            to: picked,
            in_turn,
            sure: true,
            why: RouteWhy::Director,
            note: (!out.reason.trim().is_empty()).then(|| out.reason.trim().to_owned()),
        },
        out.task_id.filter(|s| !s.trim().is_empty()),
    )
}

/// Verdict returned by the harness progress check on an inter-assistant exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeProgressVerdict {
    Progress,
    Finished,
    Looping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeAction {
    Continue,
    SummarizeAndEnd(&'static str),
}

/// Per-channel runtime state for sequential turns, `@all` rounds, and autonomous peer exchanges.
#[derive(Debug, Default)]
pub struct ChannelExchangeState {
    pub answer_count: u32,
    pub cost_usd: f64,
    pub seen_utterances: BTreeSet<String>,
    pub last_asking_soul: Option<String>,
    pub pending_sequential: VecDeque<String>,
    pub sequential_prompt: Option<String>,
    pub all_round_remaining: BTreeSet<String>,
    pub all_round_any_spoke: bool,
    pub last_user_message_id: Option<String>,
}

impl ChannelExchangeState {
    pub fn reset_for_person_message(&mut self, msg_id: Option<String>) {
        self.answer_count = 0;
        self.cost_usd = 0.0;
        self.seen_utterances.clear();
        self.pending_sequential.clear();
        self.sequential_prompt = None;
        self.all_round_remaining.clear();
        self.all_round_any_spoke = false;
        self.last_user_message_id = msg_id;
    }

    /// Evaluates whether an inter-assistant exchange continues or ends with a main summary.
    pub fn check_exchange_limits(
        &mut self,
        utterance: &str,
        added_cost_usd: f64,
        max_answers: u32,
        cost_cap_usd: Option<f64>,
    ) -> ExchangeAction {
        self.answer_count = self.answer_count.saturating_add(1);
        self.cost_usd += added_cost_usd;
        let norm: String = utterance
            .trim()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !norm.is_empty() && !self.seen_utterances.insert(norm) {
            return ExchangeAction::SummarizeAndEnd("duplicate_utterance");
        }
        if self.answer_count >= max_answers {
            return ExchangeAction::SummarizeAndEnd("max_answers");
        }
        if let Some(cap) = cost_cap_usd
            && cap > 0.0
            && self.cost_usd >= cap
        {
            return ExchangeAction::SummarizeAndEnd("cost_cap");
        }
        ExchangeAction::Continue
    }

    #[must_use]
    pub fn needs_progress_check(&self) -> bool {
        self.answer_count >= 4 && (self.answer_count - 4).is_multiple_of(2)
    }
}

/// Reason category for unsolicited channel speech at `important`/`active` level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakKind {
    Correction,
    MissingFact,
    Risk,
    Deadline,
    TaskDone,
}

/// Deterministic participation gate evaluated after the channel pause.
/// No raising of hands: either the assistant speaks directly or stays quiet with a reason.
#[must_use]
pub fn should_speak_at_level(
    level: crate::channels::ChannelLevel,
    kind: Option<SpeakKind>,
    is_quiet_hours: bool,
    has_new_fact: bool,
) -> (bool, &'static str) {
    match level {
        crate::channels::ChannelLevel::Called => (false, "level_called"),
        crate::channels::ChannelLevel::Important => {
            let Some(k) = kind else {
                return (false, "no_relevant_kind");
            };
            if is_quiet_hours && !matches!(k, SpeakKind::Risk | SpeakKind::Deadline) {
                return (false, "quiet_hours");
            }
            if !has_new_fact {
                return (false, "no_new_fact");
            }
            (true, "important_speak")
        }
        crate::channels::ChannelLevel::Active => {
            if is_quiet_hours && !matches!(kind, Some(SpeakKind::Risk | SpeakKind::Deadline)) {
                return (false, "quiet_hours");
            }
            if !has_new_fact {
                return (false, "no_new_fact");
            }
            (true, "active_speak")
        }
    }
}

/// Persisted message-level metadata (`route`, `about`) keyed by `(place, message_id)`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MessageMetaMap {
    #[serde(default)]
    pub routes: BTreeMap<String, RouteInfo>,
    #[serde(default)]
    pub abouts: BTreeMap<String, AboutTask>,
}

impl MessageMetaMap {
    fn key(place: &str, msg_id: &str) -> String {
        format!("{place}\0{msg_id}")
    }

    pub fn set_route(&mut self, place: &str, msg_id: &str, route: RouteInfo) {
        self.routes.insert(Self::key(place, msg_id), route);
    }

    #[must_use]
    pub fn get_route(&self, place: &str, msg_id: &str) -> Option<&RouteInfo> {
        self.routes.get(&Self::key(place, msg_id))
    }

    pub fn set_about(&mut self, place: &str, msg_id: &str, about: Option<AboutTask>) {
        let k = Self::key(place, msg_id);
        match about {
            Some(a) => {
                self.abouts.insert(k, a);
            }
            None => {
                self.abouts.remove(&k);
            }
        }
    }

    #[must_use]
    pub fn get_about(&self, place: &str, msg_id: &str) -> Option<&AboutTask> {
        self.abouts.get(&Self::key(place, msg_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members() -> Vec<RoutingMember> {
        vec![
            RoutingMember {
                soul_id: "soul".into(),
                display_name: "Mono".into(),
                bio: Some("Generalist".into()),
            },
            RoutingMember {
                soul_id: "alice".into(),
                display_name: "Alice".into(),
                bio: Some("Research".into()),
            },
            RoutingMember {
                soul_id: "alice2".into(),
                display_name: "Alice Smith".into(),
                bio: Some("Design".into()),
            },
        ]
    }

    #[test]
    fn longest_name_wins_and_word_boundaries_respected() {
        let m = members();
        let (to, why) = match_called_members("Alice Smith, check this", &m).unwrap();
        assert_eq!(to, vec!["alice2"]);
        assert_eq!(why, RouteWhy::Called);

        let (to, why) = match_called_members("please ask @Alice and @Mono", &m).unwrap();
        assert_eq!(to, vec!["alice", "soul"]);
        assert_eq!(why, RouteWhy::Called);

        let (to, why) = match_called_members("hey @all what do you think?", &m).unwrap();
        assert_eq!(to, vec!["soul", "alice", "alice2"]);
        assert_eq!(why, RouteWhy::All);

        // Name inside a sentence (not @, not start, not after comma) does NOT call anyone.
        assert!(match_called_members("I think Alice would like this later", &m).is_none());
        // Substring inside a word does NOT match.
        assert!(match_called_members("Monologue about something", &m).is_none());
    }

    #[test]
    fn deterministic_priority_order() {
        let m = members();
        let r = route_deterministic(
            "@Alice hello",
            &m,
            Some(&ExplicitTo::Members(vec!["soul".into()])),
            Some("alice2"),
            Some("alice2"),
        )
        .unwrap();
        assert_eq!(r.to, vec!["soul"]);
        assert_eq!(r.why, RouteWhy::Chosen);

        let r = route_deterministic("plain reply", &m, None, Some("alice"), Some("alice2")).unwrap();
        assert_eq!(r.to, vec!["alice"]);
        assert_eq!(r.why, RouteWhy::Replied);

        let r = route_deterministic("yes do it", &m, None, None, Some("alice2")).unwrap();
        assert_eq!(r.to, vec!["alice2"]);
        assert_eq!(r.why, RouteWhy::Asked);

        assert!(route_deterministic("who can help?", &m, None, None, None).is_none());
    }

    #[test]
    fn broken_envelope_returns_none_and_exchange_stops_on_duplicate() {
        assert!(parse_message_envelope(br#"{"text":"hi","envelope":"bad"}"#).is_none());
        let env = parse_message_envelope(
            br#"{"text":"hi","envelope":{"to":["alice"],"kind":"question","needs_reply":true}}"#,
        )
        .unwrap();
        assert!(env.needs_reply);
        assert_eq!(env.to, vec!["alice"]);

        let mut st = ChannelExchangeState::default();
        assert_eq!(
            st.check_exchange_limits("Same question?", 0.0, 12, None),
            ExchangeAction::Continue
        );
        assert_eq!(
            st.check_exchange_limits("  same   question? ", 0.0, 12, None),
            ExchangeAction::SummarizeAndEnd("duplicate_utterance")
        );
    }

    #[test]
    fn parse_director_falls_back_when_unsure_or_invalid() {
        let m = members();
        let (r, _) = parse_director_output("not json", &m, "soul");
        assert_eq!(r.to, vec!["soul"]);
        assert!(!r.sure);
        assert_eq!(r.why, RouteWhy::Unsure);

        let (r, task) = parse_director_output(
            r#"{"to":["alice","alice2"],"mode":"sequential","sure":true,"reason":"research then design","task_id":"t1"}"#,
            &m,
            "soul",
        );
        assert_eq!(r.to, vec!["alice", "alice2"]);
        assert!(r.in_turn);
        assert!(r.sure);
        assert_eq!(r.why, RouteWhy::Director);
        assert_eq!(task.as_deref(), Some("t1"));
    }
}
