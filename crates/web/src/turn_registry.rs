//! Backend-owned active turn registry for HTTP/SSE-disconnect resilience,
//! reload re-attachment, and cross-chat activity tracking.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::response::sse::Event;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::sse::sse_event;

/// Retention duration for completed/failed turn tombstones so reloads and
/// late re-attach requests still observe the terminal snapshot.
pub const TOMBSTONE_TTL: Duration = Duration::from_secs(60);

const TURN_CHANNEL_CAPACITY: usize = 1024;
const GLOBAL_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnPhase {
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TurnEvent {
    SessionTitle {
        place: String,
        title: String,
    },
    Phase {
        phase: String,
        tool_name: Option<String>,
        attempt: Option<u64>,
        detail: Option<String>,
    },
    Thinking {
        text: String,
    },
    Delta {
        text: String,
    },
    ApprovalRequested {
        action_id: Option<String>,
        soul_id: String,
        place: String,
        verdict: Option<String>,
    },
    Error {
        payload: Value,
    },
    Done {
        ok: bool,
    },
}

impl TurnEvent {
    pub fn to_sse_event(&self) -> Event {
        match self {
            Self::SessionTitle { place, title } => sse_event(
                "session_title",
                &json!({ "type": "session_title", "place": place, "title": title }),
            ),
            Self::Phase {
                phase,
                tool_name,
                attempt,
                detail,
            } => {
                let mut obj = json!({ "type": "phase", "phase": phase });
                if let Some(t) = tool_name {
                    obj["tool_name"] = json!(t);
                }
                if let Some(a) = attempt {
                    obj["attempt"] = json!(a);
                }
                if let Some(d) = detail {
                    obj["detail"] = json!(d);
                }
                sse_event("phase", &obj)
            }
            Self::Thinking { text } => {
                sse_event("reasoning", &json!({ "type": "reasoning", "text": text }))
            }
            Self::Delta { text } => sse_event("delta", &json!({ "type": "delta", "text": text })),
            Self::ApprovalRequested {
                action_id,
                soul_id,
                place,
                verdict,
            } => {
                let mut obj = json!({
                    "type": "approval_requested",
                    "soul_id": soul_id,
                    "place": place,
                });
                if let Some(id) = action_id {
                    obj["action_id"] = json!(id);
                }
                if let Some(v) = verdict {
                    obj["verdict"] = json!(v);
                }
                sse_event("approval_requested", &obj)
            }
            Self::Error { payload } => sse_event("error", payload),
            Self::Done { ok } => sse_event("done", &json!({ "type": "done", "ok": ok })),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnSnapshot {
    pub turn_id: String,
    pub soul_id: String,
    pub place: String,
    pub started_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<TurnPhase>,
    pub thinking_chunks: Vec<String>,
    pub draft_text: String,
    pub status: TurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    pub is_tombstone: bool,
}

struct TurnRecord {
    turn_id: String,
    soul_id: String,
    place: String,
    started_at_ms: u64,
    phase: Option<TurnPhase>,
    thinking_chunks: Vec<String>,
    draft_text: String,
    session_title: Option<String>,
    error: Option<Value>,
    status: TurnStatus,
    finished_at: Option<Instant>,
    finished_at_ms: Option<u64>,
    tx: broadcast::Sender<TurnEvent>,
}

impl TurnRecord {
    fn snapshot(&self) -> TurnSnapshot {
        TurnSnapshot {
            turn_id: self.turn_id.clone(),
            soul_id: self.soul_id.clone(),
            place: self.place.clone(),
            started_at_ms: self.started_at_ms,
            phase: self.phase.clone(),
            thinking_chunks: self.thinking_chunks.clone(),
            draft_text: self.draft_text.clone(),
            status: self.status,
            finished_at_ms: self.finished_at_ms,
            is_tombstone: self.status != TurnStatus::Running,
        }
    }
}

struct RegistryInner {
    turns: HashMap<(String, String), TurnRecord>,
    by_id: HashMap<String, (String, String)>,
    next_seq: u64,
}

/// In-memory registry of active (and recently finished tombstone) chat turns
/// keyed by `(soul_id, place)`.
pub struct ActiveTurnRegistry {
    inner: Mutex<RegistryInner>,
    global_tx: broadcast::Sender<Value>,
    tombstone_ttl: Duration,
}

impl Default for ActiveTurnRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ActiveTurnRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::with_tombstone_ttl(TOMBSTONE_TTL)
    }

    #[must_use]
    pub fn with_tombstone_ttl(tombstone_ttl: Duration) -> Self {
        let (global_tx, _) = broadcast::channel(GLOBAL_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RegistryInner {
                turns: HashMap::new(),
                by_id: HashMap::new(),
                next_seq: 0,
            }),
            global_tx,
            tombstone_ttl,
        }
    }

    fn prune_expired(inner: &mut RegistryInner, ttl: Duration) {
        let expired_keys: Vec<(String, String)> = inner
            .turns
            .iter()
            .filter_map(|(k, rec)| {
                rec.finished_at
                    .filter(|t| t.elapsed() >= ttl)
                    .map(|_| k.clone())
            })
            .collect();
        for key in expired_keys {
            if let Some(removed) = inner.turns.remove(&key) {
                inner.by_id.remove(&removed.turn_id);
            }
        }
    }

    /// Registers a new running turn for `(soul_id, place)`, returning its
    /// unique `turn_id` and a pre-subscribed live receiver.
    pub fn start_turn(
        &self,
        soul_id: String,
        place: String,
        started_at_ms: u64,
        auto_title: Option<String>,
    ) -> (String, broadcast::Receiver<TurnEvent>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);

        inner.next_seq = inner.next_seq.saturating_add(1);
        let turn_id = format!("turn-{started_at_ms}-{}", inner.next_seq);
        let key = (soul_id.clone(), place.clone());

        if let Some(prev) = inner.turns.remove(&key) {
            inner.by_id.remove(&prev.turn_id);
        }

        let (tx, rx) = broadcast::channel(TURN_CHANNEL_CAPACITY);
        if let Some(ref title) = auto_title {
            let _ = tx.send(TurnEvent::SessionTitle {
                place: place.clone(),
                title: title.clone(),
            });
        }

        let record = TurnRecord {
            turn_id: turn_id.clone(),
            soul_id: soul_id.clone(),
            place: place.clone(),
            started_at_ms,
            phase: Some(TurnPhase {
                phase: "waiting_model".to_owned(),
                tool_name: None,
                attempt: None,
                detail: None,
            }),
            thinking_chunks: Vec::new(),
            draft_text: String::new(),
            session_title: auto_title,
            error: None,
            status: TurnStatus::Running,
            finished_at: None,
            finished_at_ms: None,
            tx,
        };
        inner.by_id.insert(turn_id.clone(), key.clone());
        inner.turns.insert(key, record);
        drop(inner);

        let _ = self.global_tx.send(json!({
            "type": "turn.started",
            "turn_id": turn_id,
            "soul_id": soul_id,
            "place": place,
            "started_at_ms": started_at_ms,
        }));

        (turn_id, rx)
    }

    /// Publishes one turn lifecycle event to both the snapshot state and any
    /// attached SSE subscribers.
    pub fn publish(&self, turn_id: &str, event: TurnEvent, now_ms: u64) {
        let mut global_ev: Option<Value> = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(key) = inner.by_id.get(turn_id).cloned() else {
                return;
            };
            let Some(rec) = inner.turns.get_mut(&key) else {
                return;
            };
            match &event {
                TurnEvent::SessionTitle { title, .. } => {
                    rec.session_title = Some(title.clone());
                }
                TurnEvent::Phase {
                    phase,
                    tool_name,
                    attempt,
                    detail,
                } => {
                    rec.phase = Some(TurnPhase {
                        phase: phase.clone(),
                        tool_name: tool_name.clone(),
                        attempt: *attempt,
                        detail: detail.clone(),
                    });
                }
                TurnEvent::Thinking { text } => {
                    rec.thinking_chunks.push(text.clone());
                }
                TurnEvent::Delta { text } => {
                    rec.draft_text.push_str(text);
                }
                TurnEvent::ApprovalRequested {
                    action_id,
                    soul_id,
                    place,
                    verdict,
                } => {
                    let mut payload = json!({
                        "type": "approval.created",
                        "turn_id": turn_id,
                        "soul_id": soul_id,
                        "place": place,
                    });
                    if let Some(id) = action_id {
                        payload["action_id"] = json!(id);
                    }
                    if let Some(v) = verdict {
                        payload["verdict"] = json!(v);
                    }
                    global_ev = Some(payload);
                }
                TurnEvent::Error { payload } => {
                    rec.error = Some(payload.clone());
                }
                TurnEvent::Done { ok } => {
                    rec.status = if *ok {
                        TurnStatus::Completed
                    } else {
                        TurnStatus::Failed
                    };
                    rec.finished_at = Some(Instant::now());
                    rec.finished_at_ms = Some(now_ms);
                    global_ev = Some(json!({
                        "type": "turn.completed",
                        "turn_id": turn_id,
                        "soul_id": rec.soul_id,
                        "place": rec.place,
                        "ok": ok,
                        "finished_at_ms": now_ms,
                    }));
                }
            }
            let _ = rec.tx.send(event);
        }
        if let Some(ev) = global_ev {
            let _ = self.global_tx.send(ev);
        }
    }

    /// Notifies any running turn on `(soul_id, place)` of an event (used when
    /// an out-of-band store event such as a `DoorVerdict` hold is observed).
    pub fn notify_place_approval(&self, soul_id: &str, place: &str, verdict: Option<&str>) {
        let turn_id = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .turns
                .get(&(soul_id.to_owned(), place.to_owned()))
                .filter(|r| r.status == TurnStatus::Running)
                .map(|r| r.turn_id.clone())
        };
        if let Some(tid) = turn_id {
            self.publish(
                &tid,
                TurnEvent::ApprovalRequested {
                    action_id: None,
                    soul_id: soul_id.to_owned(),
                    place: place.to_owned(),
                    verdict: verdict.map(ToOwned::to_owned),
                },
                0,
            );
        }
    }

    /// Broadcasts a global lifecycle event onto `/api/events/stream`.
    pub fn emit_global(&self, event: Value) {
        let _ = self.global_tx.send(event);
    }

    /// Subscribes to global lifecycle events (`turn.started`, `turn.completed`,
    /// `approval.created`, `approval.resolved`).
    #[must_use]
    pub fn subscribe_global(&self) -> broadcast::Receiver<Value> {
        self.global_tx.subscribe()
    }

    /// Lists all active turns plus non-expired tombstones.
    #[must_use]
    pub fn list_active(&self) -> Vec<TurnSnapshot> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let mut out: Vec<TurnSnapshot> = inner.turns.values().map(TurnRecord::snapshot).collect();
        out.sort_by_key(|t| t.started_at_ms);
        out
    }

    /// Re-attaches to `turn_id`: returns replay snapshot events plus a live
    /// receiver if the turn is still running (or `None` receiver if already
    /// finished as a tombstone). Returns `None` if unknown or expired.
    #[must_use]
    pub fn reattach(
        &self,
        turn_id: &str,
    ) -> Option<(Vec<TurnEvent>, Option<broadcast::Receiver<TurnEvent>>)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_expired(&mut inner, self.tombstone_ttl);
        let key = inner.by_id.get(turn_id)?.clone();
        let rec = inner.turns.get(&key)?;

        let mut replay = Vec::new();
        if let Some(ref title) = rec.session_title {
            replay.push(TurnEvent::SessionTitle {
                place: rec.place.clone(),
                title: title.clone(),
            });
        }
        if let Some(ref p) = rec.phase {
            replay.push(TurnEvent::Phase {
                phase: p.phase.clone(),
                tool_name: p.tool_name.clone(),
                attempt: p.attempt,
                detail: p.detail.clone(),
            });
        }
        if !rec.thinking_chunks.is_empty() {
            replay.push(TurnEvent::Thinking {
                text: rec.thinking_chunks.concat(),
            });
        }
        if !rec.draft_text.is_empty() {
            replay.push(TurnEvent::Delta {
                text: rec.draft_text.clone(),
            });
        }

        let live_rx = if rec.status == TurnStatus::Running {
            Some(rec.tx.subscribe())
        } else {
            if let Some(ref payload) = rec.error {
                replay.push(TurnEvent::Error {
                    payload: payload.clone(),
                });
            }
            replay.push(TurnEvent::Done {
                ok: rec.status == TurnStatus::Completed,
            });
            None
        };

        Some((replay, live_rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_registry_replays_snapshot_and_expires_tombstone() {
        let reg = ActiveTurnRegistry::with_tombstone_ttl(Duration::from_millis(30));
        let (tid, _rx) = reg.start_turn(
            "soul".to_owned(),
            "web:soul:1".to_owned(),
            1000,
            Some("My chat".to_owned()),
        );
        reg.publish(
            &tid,
            TurnEvent::Phase {
                phase: "reasoning".to_owned(),
                tool_name: None,
                attempt: None,
                detail: None,
            },
            1010,
        );
        reg.publish(
            &tid,
            TurnEvent::Thinking {
                text: "plan".to_owned(),
            },
            1020,
        );
        reg.publish(
            &tid,
            TurnEvent::Delta {
                text: "Hello".to_owned(),
            },
            1030,
        );

        let active = reg.list_active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].status, TurnStatus::Running);
        assert!(!active[0].is_tombstone);
        assert_eq!(active[0].draft_text, "Hello");

        let (replay, live_rx) = reg.reattach(&tid).expect("running turn reattaches");
        assert!(live_rx.is_some());
        assert_eq!(replay.len(), 4);

        reg.publish(&tid, TurnEvent::Done { ok: true }, 1050);
        let (replay_done, live_done) = reg.reattach(&tid).expect("tombstone reattaches");
        assert!(live_done.is_none());
        assert!(matches!(
            replay_done.last(),
            Some(TurnEvent::Done { ok: true })
        ));

        std::thread::sleep(Duration::from_millis(45));
        assert!(reg.list_active().is_empty());
        assert!(reg.reattach(&tid).is_none());
    }
}
