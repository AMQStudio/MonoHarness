//! Honest `R-47` in-flight lifecycle cues (`working_cue` at `1 s`, `progress_note` at `10 s`).
//!
//! Fast paths emit zero cues and incur zero artificial delay (`d_art = 0 ms`).
//! Only genuine waits that cross `working_cue_ms` or `progress_note_ms` emit cues.

use crate::sync_util::{
    BoundedSendOutcome, DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt, try_send_bounded,
};
use std::sync::{Arc, Mutex};

use monoharness_protocol::{PlaceId, Time};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};

use crate::clock::Clock;

/// Default threshold (`1_000 ms`) for emitting `working_cue` (`R-47`).
pub const DEFAULT_WORKING_CUE_MS: u64 = 1_000;

/// Default threshold (`10_000 ms`) for emitting `progress_note` (`R-47`).
pub const DEFAULT_PROGRESS_NOTE_MS: u64 = 10_000;

/// Honest in-flight lifecycle cue kind (`R-47`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleCueKind {
    WorkingCue,
    ProgressNote,
}

impl LifecycleCueKind {
    /// Canonical snake_case cue name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkingCue => "working_cue",
            Self::ProgressNote => "progress_note",
        }
    }
}

/// Honest lifecycle cue emitted for a genuine in-flight wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleCueEvent {
    pub kind: LifecycleCueKind,
    pub wait_id: String,
    /// The assistant somebody waits for; `None` is the main one.
    pub soul: Option<String>,
    pub place: Option<PlaceId>,
    pub elapsed_ms: u64,
    pub emitted_at_ms: Time,
    pub detail: String,
}

/// Sink receiving honest lifecycle cues for observation by CLI/bodies/tests.
#[derive(Clone, Default)]
pub struct CueRecorder {
    events: Arc<Mutex<Vec<LifecycleCueEvent>>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<LifecycleCueEvent>>>>,
}

impl std::fmt::Debug for CueRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CueRecorder")
            .field(
                "event_count",
                &self.events.lock().map(|e| e.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl CueRecorder {
    /// Creates an empty [`CueRecorder`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribes to live [`LifecycleCueEvent`] notifications.
    #[must_use]
    pub fn subscribe(&self) -> mpsc::Receiver<LifecycleCueEvent> {
        let (tx, rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        self.subscribers
            .lock_unpoisoned("cue subscribers lock")
            .push(tx);
        rx
    }

    /// Emits a cue event to the recorder and any active subscribers.
    pub fn emit(&self, event: LifecycleCueEvent) {
        self.events
            .lock_unpoisoned("cue events lock")
            .push(event.clone());
        let mut subs = self.subscribers.lock_unpoisoned("cue subscribers lock");
        subs.retain(|tx| {
            !matches!(
                try_send_bounded(tx, event.clone(), "gateway.cues"),
                BoundedSendOutcome::Closed
            )
        });
    }

    /// Returns all recorded cues in emission order.
    #[must_use]
    pub fn events(&self) -> Vec<LifecycleCueEvent> {
        self.events.lock_unpoisoned("cue events lock").clone()
    }
}

/// Cancellation handle for an in-flight honest wait monitor.
#[derive(Debug, Clone)]
pub struct WaitCueGuard {
    done: Arc<std::sync::atomic::AtomicBool>,
    notify: Arc<Notify>,
}

impl WaitCueGuard {
    /// Marks the wait as completed, cancelling any pending `working_cue`/`progress_note`.
    pub fn finish(&self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

impl Drop for WaitCueGuard {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Spawns an async cue monitor over `clock` that emits `working_cue` at `working_cue_ms`
/// and `progress_note` at `progress_note_ms` unless [`WaitCueGuard::finish`] is called first.
pub fn spawn_wait_cue_monitor(
    clock: Arc<dyn Clock>,
    recorder: CueRecorder,
    wait_id: impl Into<String>,
    soul: Option<String>,
    place: Option<PlaceId>,
    working_cue_ms: u64,
    progress_note_ms: u64,
) -> WaitCueGuard {
    let wait_id = wait_id.into();
    let started_at = clock.now();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let notify = Arc::new(Notify::new());

    let guard = WaitCueGuard {
        done: Arc::clone(&done),
        notify: Arc::clone(&notify),
    };

    tokio::spawn(async move {
        let working_deadline = started_at.saturating_add_ms(working_cue_ms);
        if !wait_until_or_cancelled(clock.as_ref(), working_deadline, &done, &notify).await {
            return;
        }
        let now = clock.now();
        recorder.emit(LifecycleCueEvent {
            kind: LifecycleCueKind::WorkingCue,
            wait_id: wait_id.clone(),
            soul: soul.clone(),
            place: place.clone(),
            elapsed_ms: now.saturating_sub_ms(started_at),
            emitted_at_ms: now,
            detail: "working on request".to_owned(),
        });

        let progress_deadline = started_at.saturating_add_ms(progress_note_ms);
        if !wait_until_or_cancelled(clock.as_ref(), progress_deadline, &done, &notify).await {
            return;
        }
        let now = clock.now();
        recorder.emit(LifecycleCueEvent {
            kind: LifecycleCueKind::ProgressNote,
            wait_id,
            soul,
            place,
            elapsed_ms: now.saturating_sub_ms(started_at),
            emitted_at_ms: now,
            detail: "still working; waiting for completion".to_owned(),
        });
    });

    guard
}

async fn wait_until_or_cancelled(
    clock: &dyn Clock,
    deadline: Time,
    done: &std::sync::atomic::AtomicBool,
    notify: &Notify,
) -> bool {
    loop {
        // Register before checking `done` (same lost-wakeup pattern as
        // VirtualClock::sleep_until): a notify between check and poll of a
        // fresh `notified()` future would otherwise be lost forever.
        let notified = notify.notified();
        tokio::pin!(notified);
        let _ = notified.as_mut().enable();
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        tokio::select! {
            biased;
            _ = notified => {
                if done.load(std::sync::atomic::Ordering::SeqCst) {
                    return false;
                }
            }
            _ = clock.sleep_until(deadline) => {
                return !done.load(std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::VirtualClock;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// Regression: same check-then-register lost-wakeup pattern as
    /// `VirtualClock::sleep_until` — `done` set + notify racing the check
    /// must always be observed promptly, never park until the deadline.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_until_or_cancelled_concurrent_notify_never_lost() {
        for _ in 0..200 {
            let clock = Arc::new(VirtualClock::new(Time::from_millis(0)));
            let done = Arc::new(AtomicBool::new(false));
            let notify = Arc::new(Notify::new());
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let (done2, notify2, clock2, b2) = (
                Arc::clone(&done),
                Arc::clone(&notify),
                Arc::clone(&clock) as Arc<dyn Clock>,
                Arc::clone(&barrier),
            );
            let waiter = tokio::spawn(async move {
                b2.wait();
                wait_until_or_cancelled(&*clock2, Time::from_millis(3_600_000), &done2, &notify2)
                    .await
            });
            barrier.wait();
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            notify.notify_waiters();
            let cancelled = tokio::time::timeout(Duration::from_secs(2), waiter)
                .await
                .expect("wait_until_or_cancelled lost wakeup")
                .expect("waiter panicked");
            assert!(!cancelled, "done-set waiter must report cancelled");
        }
    }
}
