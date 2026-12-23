//! Offline benchmark harness comparing tasks executed alone vs with `assistant.ask` reuse.
//! Does not call any paid model; takes a caller-supplied runner closure.

use serde::{Deserialize, Serialize};

/// One evaluation task with expected substring answer and optional reusable prior answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerAskTask {
    pub id: String,
    pub prompt: String,
    pub expected_contains: String,
    pub reusable_answer: Option<String>,
}

/// Measured outcome of running one mode (`alone` or `with_ask`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerAskMetrics {
    pub mode: String,
    pub tasks_total: usize,
    pub tasks_correct: usize,
    pub total_tokens: u64,
    pub reused_hits: usize,
}

impl PeerAskMetrics {
    #[must_use]
    pub fn accuracy(&self) -> f64 {
        if self.tasks_total == 0 {
            0.0
        } else {
            self.tasks_correct as f64 / self.tasks_total as f64
        }
    }
}

/// Runs `tasks` in both modes using the supplied callback `(task, allow_ask) -> (answer, tokens, reused)`.
pub fn evaluate_peer_ask<F>(tasks: &[PeerAskTask], mut run: F) -> (PeerAskMetrics, PeerAskMetrics)
where
    F: FnMut(&PeerAskTask, bool) -> (String, u64, bool),
{
    let mut alone = PeerAskMetrics {
        mode: "alone".to_owned(),
        tasks_total: tasks.len(),
        tasks_correct: 0,
        total_tokens: 0,
        reused_hits: 0,
    };
    let mut with_ask = PeerAskMetrics {
        mode: "with_ask".to_owned(),
        tasks_total: tasks.len(),
        tasks_correct: 0,
        total_tokens: 0,
        reused_hits: 0,
    };
    for task in tasks {
        let needle = task.expected_contains.to_lowercase();
        let (ans_a, tok_a, _) = run(task, false);
        alone.total_tokens += tok_a;
        if ans_a.to_lowercase().contains(&needle) {
            alone.tasks_correct += 1;
        }
        let (ans_b, tok_b, reused) = run(task, true);
        with_ask.total_tokens += tok_b;
        if reused {
            with_ask.reused_hits += 1;
        }
        if ans_b.to_lowercase().contains(&needle) {
            with_ask.tasks_correct += 1;
        }
    }
    (alone, with_ask)
}
