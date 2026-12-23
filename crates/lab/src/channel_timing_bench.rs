//! Offline evaluation runner for `channel-turns.jsonl` and `channel-timing.jsonl`.
//! Uses caller-supplied routing/timing decisions so no paid model is called automatically.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelTurnCase {
    pub id: String,
    pub split: Option<String>,
    pub text: String,
    pub expected_to: Vec<String>,
    #[serde(default)]
    pub implied: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelTimingCase {
    pub id: String,
    pub split: Option<String>,
    pub expected_speak: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelEvalSummary {
    pub called_correct_rate: f64,
    pub implied_correct_rate: f64,
    pub wrong_interruption_rate: f64,
    pub missed_rate: f64,
}

pub fn evaluate_channel_turns<F>(cases: &[ChannelTurnCase], mut route: F) -> (f64, f64)
where
    F: FnMut(&ChannelTurnCase) -> Vec<String>,
{
    let (mut called_total, mut called_ok) = (0usize, 0usize);
    let (mut imp_total, mut imp_ok) = (0usize, 0usize);
    for c in cases {
        let mut got = route(c);
        got.sort();
        let mut exp = c.expected_to.clone();
        exp.sort();
        let ok = got == exp;
        if c.implied {
            imp_total += 1;
            if ok {
                imp_ok += 1;
            }
        } else {
            called_total += 1;
            if ok {
                called_ok += 1;
            }
        }
    }
    let ratio = |ok: usize, total: usize| if total == 0 { 1.0 } else { ok as f64 / total as f64 };
    (ratio(called_ok, called_total), ratio(imp_ok, imp_total))
}

pub fn evaluate_channel_timing<F>(cases: &[ChannelTimingCase], mut should_speak: F) -> (f64, f64)
where
    F: FnMut(&ChannelTimingCase) -> bool,
{
    let (mut silent_total, mut wrong_interrupts) = (0usize, 0usize);
    let (mut speak_total, mut missed) = (0usize, 0usize);
    for c in cases {
        let got = should_speak(c);
        if c.expected_speak {
            speak_total += 1;
            if !got {
                missed += 1;
            }
        } else {
            silent_total += 1;
            if got {
                wrong_interrupts += 1;
            }
        }
    }
    let ratio = |n: usize, d: usize| if d == 0 { 0.0 } else { n as f64 / d as f64 };
    (ratio(wrong_interrupts, silent_total), ratio(missed, speak_total))
}
