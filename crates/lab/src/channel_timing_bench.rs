//! Real-provider and offline evaluation runners for `channel-turns.jsonl` and
//! `channel-timing.jsonl`. Executes the exact same `monoharness_reason::channel_routing`
//! functions that the gateway runs.

use std::fs;
use std::path::Path;

use monoharness_reason::channel_routing::{
    ChannelLevel, GroupQuestion, GroupRole, RoutingMember, build_director_request,
    build_group_request, parse_director_output, parse_group_output, route_deterministic,
};
use monoharness_reason::model::ModelProvider;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct DatasetMember {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub main: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DatasetMessage {
    pub from: String,
    #[serde(default)]
    pub to: Option<Vec<String>>,
    pub text: String,
}

/// Who should answer: named members, `"all"` of them, or nobody because it was said to a `"person"`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ExpectedTo {
    Members(Vec<String>),
    Everybody(EverybodyWord),
    Nobody(NobodyWord),
}

#[derive(Debug, Clone, Deserialize)]
pub enum EverybodyWord {
    #[serde(rename = "all")]
    All,
}

#[derive(Debug, Clone, Deserialize)]
pub enum NobodyWord {
    #[serde(rename = "person")]
    Person,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DatasetTurnExpect {
    pub to: ExpectedTo,
    #[serde(default)]
    pub sure: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelTurnCase {
    pub id: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub split: Option<String>,
    pub members: Vec<DatasetMember>,
    pub messages: Vec<DatasetMessage>,
    pub expect: DatasetTurnExpect,
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelTimingCase {
    pub id: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub split: Option<String>,
    pub members: Vec<DatasetMember>,
    pub messages: Vec<DatasetMessage>,
    pub expect: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelTurnsReport {
    pub total: usize,
    pub called_total: usize,
    pub called_correct: usize,
    pub called_rate: f64,
    pub implied_total: usize,
    pub implied_correct: usize,
    pub implied_rate: f64,
    pub director_calls: usize,
    pub goals_met: bool,
}

impl ChannelTurnsReport {
    #[must_use]
    pub fn format_table(&self) -> String {
        format!(
            "channel-turns ({} cases, {} director calls)\n\
             metric          value    goal    status\n\
             called          {:>5.1}%   100.0%  {}\n\
             implied         {:>5.1}%  >=85.0%  {}\n",
            self.total,
            self.director_calls,
            self.called_rate * 100.0,
            if self.called_rate >= 1.0 {
                "PASS"
            } else {
                "FAIL"
            },
            self.implied_rate * 100.0,
            if self.implied_rate >= 0.85 {
                "PASS"
            } else {
                "FAIL"
            },
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelTimingReport {
    pub total: usize,
    pub silent_total: usize,
    pub wrong_interrupts: usize,
    pub wrong_interrupt_rate: f64,
    pub speak_total: usize,
    pub missed: usize,
    pub missed_rate: f64,
    pub goals_met: bool,
}

impl ChannelTimingReport {
    #[must_use]
    pub fn format_table(&self) -> String {
        format!(
            "channel-timing ({} cases)\n\
             metric             value    goal     status\n\
             wrong_interrupts   {:>5.1}%  <=10.0%  {}\n\
             missed             {:>5.1}%  <=25.0%  {}\n",
            self.total,
            self.wrong_interrupt_rate * 100.0,
            if self.wrong_interrupt_rate <= 0.10 {
                "PASS"
            } else {
                "FAIL"
            },
            self.missed_rate * 100.0,
            if self.missed_rate <= 0.25 {
                "PASS"
            } else {
                "FAIL"
            },
        )
    }
}

fn load_jsonl<T: for<'de> Deserialize<'de>>(
    path: &Path,
    split: Option<&str>,
    limit: Option<usize>,
    get_split: impl Fn(&T) -> Option<&str>,
) -> Result<Vec<T>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let item: T = serde_json::from_str(trimmed)
            .map_err(|e| format!("parse error at {}:{}: {e}", path.display(), idx + 1))?;
        if let Some(sp) = split
            && get_split(&item) != Some(sp)
        {
            continue;
        }
        out.push(item);
        if let Some(max) = limit
            && out.len() >= max
        {
            break;
        }
    }
    Ok(out)
}

pub fn load_channel_turns_dataset(
    path: &Path,
    split: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<ChannelTurnCase>, String> {
    load_jsonl(path, split, limit, |c: &ChannelTurnCase| c.split.as_deref())
}

pub fn load_channel_timing_dataset(
    path: &Path,
    split: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<ChannelTimingCase>, String> {
    load_jsonl(path, split, limit, |c: &ChannelTimingCase| {
        c.split.as_deref()
    })
}

fn member_soul_id(name: &str) -> String {
    name.trim().to_lowercase()
}

fn to_routing_members(members: &[DatasetMember]) -> (Vec<RoutingMember>, String) {
    let rm: Vec<RoutingMember> = members
        .iter()
        .map(|m| RoutingMember {
            soul_id: member_soul_id(&m.name),
            display_name: m.name.clone(),
            bio: (!m.about.trim().is_empty()).then(|| m.about.clone()),
            instructions_excerpt: None,
        })
        .collect();
    let main = members
        .iter()
        .find(|m| m.main)
        .or_else(|| members.first())
        .map(|m| member_soul_id(&m.name))
        .unwrap_or_default();
    (rm, main)
}

pub fn run_channel_turns_with_provider(
    cases: &[ChannelTurnCase],
    provider: &dyn ModelProvider,
    model: &str,
) -> ChannelTurnsReport {
    let (mut called_total, mut called_correct) = (0usize, 0usize);
    let (mut implied_total, mut implied_correct) = (0usize, 0usize);
    let mut director_calls = 0usize;

    for c in cases {
        let (members, main) = to_routing_members(&c.members);
        let Some(last) = c.messages.last() else {
            continue;
        };
        let history: Vec<(String, String)> = c.messages[..c.messages.len() - 1]
            .iter()
            .map(|m| (m.from.clone(), m.text.clone()))
            .collect();
        let last_asking = c.messages.len().checked_sub(2).and_then(|idx| {
            let prev = &c.messages[idx];
            let prev_id = member_soul_id(&prev.from);
            let is_member = members.iter().any(|m| m.soul_id == prev_id);
            let asks_sender = prev
                .to
                .as_ref()
                .is_some_and(|ts| ts.iter().any(|t| t.eq_ignore_ascii_case(&last.from)));
            (is_member && asks_sender && prev.text.contains('?')).then_some(prev_id)
        });
        let route =
            match route_deterministic(&last.text, &members, None, None, last_asking.as_deref()) {
                Some(r) => r,
                None => {
                    director_calls += 1;
                    let req = build_director_request(
                        model,
                        &members,
                        &history,
                        &last.text,
                        &[],
                        last_asking.as_deref(),
                    );
                    match provider.invoke(&req) {
                        Ok(ok) => parse_director_output(&ok.raw_text, &members, &main).0,
                        Err(_) => parse_director_output("", &members, &main).0,
                    }
                }
            };
        let mut got = route.to;
        got.sort();
        let mut exp: Vec<String> = match &c.expect.to {
            ExpectedTo::Members(names) => names.iter().map(|n| member_soul_id(n)).collect(),
            ExpectedTo::Everybody(_) => members.iter().map(|m| m.soul_id.clone()).collect(),
            ExpectedTo::Nobody(_) => Vec::new(),
        };
        exp.sort();
        let ok = if c.expect.sure {
            got == exp
        } else {
            !route.sure || got == exp
        };
        if c.kind == "name_without_at" {
            called_total += 1;
            if ok {
                called_correct += 1;
            }
        } else {
            implied_total += 1;
            if ok {
                implied_correct += 1;
            }
        }
    }

    let ratio = |ok: usize, total: usize| {
        if total == 0 {
            1.0
        } else {
            ok as f64 / total as f64
        }
    };
    let called_rate = ratio(called_correct, called_total);
    let implied_rate = ratio(implied_correct, implied_total);
    ChannelTurnsReport {
        total: called_total + implied_total,
        called_total,
        called_correct,
        called_rate,
        implied_total,
        implied_correct,
        implied_rate,
        director_calls,
        goals_met: called_rate >= 1.0 && implied_rate >= 0.85,
    }
}

pub fn run_channel_timing_with_provider(
    cases: &[ChannelTimingCase],
    provider: &dyn ModelProvider,
    model: &str,
    level: ChannelLevel,
) -> ChannelTimingReport {
    let (mut silent_total, mut wrong_interrupts) = (0usize, 0usize);
    let (mut speak_total, mut missed) = (0usize, 0usize);

    for c in cases {
        let will_speak = if level == ChannelLevel::Called {
            false
        } else {
            let (members, main) = to_routing_members(&c.members);
            let assistant = members
                .iter()
                .find(|m| m.soul_id == main)
                .map_or("Mono", |m| m.display_name.as_str());
            let instructions: String = members
                .iter()
                .filter_map(|m| {
                    let bio = m.bio.as_deref().map(str::trim).filter(|b| !b.is_empty())?;
                    Some(format!("- {}: {bio}", m.display_name))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let new: Vec<(usize, String, String)> = c
                .messages
                .iter()
                .enumerate()
                .map(|(i, m)| (i, m.from.clone(), m.text.clone()))
                .collect();
            if let Some(&(last, _, _)) = new.last() {
                let req = build_group_request(
                    model,
                    &GroupQuestion {
                        assistant,
                        group: c.group.as_deref().unwrap_or(""),
                        role: GroupRole::Host,
                        instructions: &instructions,
                        recent: &[],
                        new: &new,
                        lessons: &[],
                    },
                );
                let verdict = provider
                    .invoke(&req)
                    .ok()
                    .and_then(|ok| parse_group_output(&ok.raw_text, last));
                verdict.is_some_and(|v| !v.answers.is_empty())
            } else {
                false
            }
        };
        let expect_speak = c.expect.eq_ignore_ascii_case("speak");
        if expect_speak {
            speak_total += 1;
            if !will_speak {
                missed += 1;
            }
        } else {
            silent_total += 1;
            if will_speak {
                wrong_interrupts += 1;
            }
        }
    }

    let ratio = |n: usize, d: usize| if d == 0 { 0.0 } else { n as f64 / d as f64 };
    let wrong_interrupt_rate = ratio(wrong_interrupts, silent_total);
    let missed_rate = ratio(missed, speak_total);
    ChannelTimingReport {
        total: silent_total + speak_total,
        silent_total,
        wrong_interrupts,
        wrong_interrupt_rate,
        speak_total,
        missed,
        missed_rate,
        goals_met: wrong_interrupt_rate <= 0.10 && missed_rate <= 0.25,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_reason::ParsedModelActs;
    use monoharness_reason::model::{
        CallOutcome, ModelCallFailure, ModelCallRecord, ModelCallSuccess, ModelOutput,
        ModelRequest, TokenUsage,
    };
    use std::sync::Mutex;

    struct ScriptedJsonProvider {
        responses: Mutex<std::collections::VecDeque<String>>,
    }

    impl ScriptedJsonProvider {
        fn new(items: Vec<&str>) -> Self {
            Self {
                responses: Mutex::new(items.into_iter().map(ToOwned::to_owned).collect()),
            }
        }
    }

    impl ModelProvider for ScriptedJsonProvider {
        fn provider_name(&self) -> &str {
            "scripted"
        }

        fn invoke(&self, req: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            let text = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            Ok(ModelCallSuccess {
                record: ModelCallRecord {
                    request_id: req.request_id,
                    purpose: req.purpose,
                    provider: "scripted".to_owned(),
                    model: req.model.clone(),
                    usage: Some(TokenUsage::default()),
                    latency_ms: 1,
                    outcome: CallOutcome::Success,
                    strict_schema: false,
                },
                output: ModelOutput::ThoughtActs(ParsedModelActs {
                    protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                    acts: Vec::new(),
                    rubrics: Vec::new(),
                    fallback_plain_text: true,
                }),
                raw_text: text,
            })
        }
    }

    #[test]
    fn offline_channel_turns_and_timing_runners_match_dataset_schema() {
        let turns = vec![
            ChannelTurnCase {
                id: "t1".into(),
                group: Some("g1".into()),
                split: Some("dev".into()),
                members: vec![
                    DatasetMember {
                        name: "Mono".into(),
                        about: "main".into(),
                        main: true,
                    },
                    DatasetMember {
                        name: "Sari".into(),
                        about: "recipes".into(),
                        main: false,
                    },
                ],
                messages: vec![DatasetMessage {
                    from: "Mama".into(),
                    to: None,
                    text: "Sari, bikinin resep sup iga dong".into(),
                }],
                expect: DatasetTurnExpect {
                    to: ExpectedTo::Members(vec!["Sari".into()]),
                    sure: true,
                },
                kind: "name_without_at".into(),
            },
            ChannelTurnCase {
                id: "t2".into(),
                group: Some("g1".into()),
                split: Some("dev".into()),
                members: vec![
                    DatasetMember {
                        name: "Mono".into(),
                        about: "main".into(),
                        main: true,
                    },
                    DatasetMember {
                        name: "Bayu".into(),
                        about: "budget".into(),
                        main: false,
                    },
                ],
                messages: vec![DatasetMessage {
                    from: "Papa".into(),
                    to: None,
                    text: "tagihan listrik bulan ini berapa ya".into(),
                }],
                expect: DatasetTurnExpect {
                    to: ExpectedTo::Members(vec!["Bayu".into()]),
                    sure: true,
                },
                kind: "topic_match".into(),
            },
        ];
        let p_turns = ScriptedJsonProvider::new(vec![
            r#"{"to":["bayu"],"mode":"parallel","sure":true,"reason":"budget"}"#,
        ]);
        let rt = run_channel_turns_with_provider(&turns, &p_turns, "scripted-model");
        assert_eq!(rt.called_correct, 1);
        assert_eq!(rt.implied_correct, 1);
        assert_eq!(rt.director_calls, 1);
        assert!(rt.goals_met);

        let timing = vec![
            ChannelTimingCase {
                id: "tm1".into(),
                group: Some("g1".into()),
                split: Some("dev".into()),
                members: vec![DatasetMember {
                    name: "Mono".into(),
                    about: "main".into(),
                    main: true,
                }],
                messages: vec![DatasetMessage {
                    from: "Mama".into(),
                    to: None,
                    text: "haha lucu banget".into(),
                }],
                expect: "silent".into(),
                reason: None,
            },
            ChannelTimingCase {
                id: "tm2".into(),
                group: Some("g1".into()),
                split: Some("dev".into()),
                members: vec![DatasetMember {
                    name: "Mono".into(),
                    about: "main".into(),
                    main: true,
                }],
                messages: vec![DatasetMessage {
                    from: "Papa".into(),
                    to: None,
                    text: "besok jam 8 kita berangkat".into(),
                }],
                expect: "speak".into(),
                reason: Some("deadline".into()),
            },
        ];
        let p_timing = ScriptedJsonProvider::new(vec![
            r#"{"heard":"joking","open":false,"message":null,"from":"person","say":null,"urgent":false,"lesson":null}"#,
            r#"{"heard":"departure time","open":true,"message":0,"from":"me","say":"Tomorrow at 8.","urgent":false,"lesson":null}"#,
        ]);
        let rm = run_channel_timing_with_provider(
            &timing,
            &p_timing,
            "scripted-model",
            ChannelLevel::Host,
        );
        assert_eq!(rm.wrong_interrupts, 0);
        assert_eq!(rm.missed, 0);
        assert!(rm.goals_met);

        // Smoke-parse the real checked-in datasets without calling any paid provider.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("datasets");
        let parsed_turns =
            load_channel_turns_dataset(&root.join("channel-turns.jsonl"), None, Some(5)).unwrap();
        let parsed_timing =
            load_channel_timing_dataset(&root.join("channel-timing.jsonl"), None, Some(5)).unwrap();
        assert_eq!(parsed_turns.len(), 5);
        assert_eq!(parsed_timing.len(), 5);
    }
}
