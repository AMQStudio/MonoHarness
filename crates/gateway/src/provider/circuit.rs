//! Per-route circuit breakers for model providers.
use super::*;
use crate::owner::ConnectReason;

/// Circuit-breaker state for one `(provider_id, model_id)` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { opened_at: Time },
    HalfOpen,
}

/// Pre-call evaluation result from [`CircuitBreakerRegistry::before_call`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitCheck {
    Allowed,
    HalfOpenProbe { transitioned: bool },
    OpenBlocked,
}

#[derive(Debug, Clone, Copy)]
struct CircuitEntry {
    state: CircuitState,
    consecutive_failures: u32,
}

/// Thread-safe circuit-breaker registry keyed by `(provider_id, model_id)`.
#[derive(Debug, Clone, Default)]
pub struct CircuitBreakerRegistry {
    last_calls: Arc<Mutex<BTreeMap<String, Option<ConnectReason>>>>,
    entries: Arc<Mutex<BTreeMap<(String, String), CircuitEntry>>>,
    /// Pictures that a model refused: account, model and handle.
    refused_pictures: Arc<Mutex<BTreeSet<(String, String, String)>>>,
}

impl CircuitBreakerRegistry {
    /// Creates an empty [`CircuitBreakerRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The pictures that a model of an account refused before.
    pub(super) fn refused_pictures(&self, provider: &str, model: &str) -> BTreeSet<String> {
        self.refused_pictures
            .lock_unpoisoned("refused pictures lock")
            .iter()
            .filter(|(p, m, _)| p == provider && m == model)
            .map(|(_, _, handle)| handle.clone())
            .collect()
    }

    pub(super) fn note_refused_pictures(&self, provider: &str, model: &str, handles: Vec<String>) {
        self.refused_pictures
            .lock_unpoisoned("refused pictures lock")
            .extend(
                handles
                    .into_iter()
                    .map(|h| (provider.to_owned(), model.to_owned(), h)),
            );
    }

    /// Keeps how the most recent call to an account ended; `None` is an answer.
    pub fn record_call(&self, provider_id: &str, problem: Option<ConnectReason>) {
        self.last_calls
            .lock_unpoisoned("last calls lock")
            .insert(provider_id.to_owned(), problem);
    }

    /// How the most recent call to an account ended, or `None` when it had none since the start.
    #[must_use]
    pub fn last_call(&self, provider_id: &str) -> Option<Option<ConnectReason>> {
        self.last_calls
            .lock_unpoisoned("last calls lock")
            .get(provider_id)
            .copied()
    }

    /// Forgets the last call, because the account changed since.
    pub fn forget_call(&self, provider_id: &str) {
        self.last_calls
            .lock_unpoisoned("last calls lock")
            .remove(provider_id);
    }

    /// Returns `true` when `class` is a transient provider/transport failure eligible for
    /// backoff retry, circuit breaking, and fallback (`RateLimit`, `Timeout`, `Server`).
    /// Non-transient errors (`Authentication`, `InvalidOutput`) fail closed.
    #[must_use]
    pub const fn is_transient_failure(class: ProviderFailureClass) -> bool {
        matches!(
            class,
            ProviderFailureClass::RateLimit
                | ProviderFailureClass::Timeout
                | ProviderFailureClass::Server
        )
    }

    /// Computes bounded exponential backoff with deterministic `blake3` jitter.
    #[must_use]
    pub fn deterministic_backoff_ms(
        backoff_base_ms: u64,
        attempt: u32,
        request_id: EventId,
        target_index: usize,
    ) -> u64 {
        if backoff_base_ms == 0 {
            return 0;
        }
        let mult = 1_u64.checked_shl(attempt.min(10)).unwrap_or(1024);
        let exp = backoff_base_ms.saturating_mul(mult).min(30_000);
        let jitter_bound = (backoff_base_ms / 4).max(1);
        let mut hasher = blake3::Hasher::new();
        hasher.update(&request_id.as_u64().to_le_bytes());
        hasher.update(&attempt.to_le_bytes());
        hasher.update(&(target_index as u64).to_le_bytes());
        let hash = hasher.finalize();
        let raw_jitter = u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"));
        let jitter = raw_jitter % jitter_bound;
        exp.saturating_add(jitter).min(30_000)
    }

    /// Current [`CircuitState`] for `(provider_id, model_id)` (`Closed` when unseen).
    #[must_use]
    pub fn state(&self, provider_id: &str, model_id: &str) -> CircuitState {
        let guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard
            .get(&(provider_id.to_owned(), model_id.to_owned()))
            .map_or(CircuitState::Closed, |e| e.state)
    }

    /// Snapshot of all tracked circuits keyed by `(provider_id, model_id)`.
    #[must_use]
    pub fn snapshot(&self) -> BTreeMap<(String, String), CircuitState> {
        let guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard.iter().map(|(k, v)| (k.clone(), v.state)).collect()
    }

    /// Resets a circuit back to `Closed` with zero failures.
    pub fn reset(&self, provider_id: &str, model_id: &str) {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard.remove(&(provider_id.to_owned(), model_id.to_owned()));
    }

    /// Evaluates whether `(provider_id, model_id)` may be called at `now`, transitioning
    /// `Open -> HalfOpen` once `cooldown_secs` has elapsed.
    pub fn before_call(
        &self,
        provider_id: &str,
        model_id: &str,
        now: Time,
        cooldown_secs: u64,
    ) -> CircuitCheck {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let Some(entry) = guard.get_mut(&key) else {
            return CircuitCheck::Allowed;
        };
        match entry.state {
            CircuitState::Closed => CircuitCheck::Allowed,
            CircuitState::HalfOpen => CircuitCheck::HalfOpenProbe {
                transitioned: false,
            },
            CircuitState::Open { opened_at } => {
                let cooldown_ms = cooldown_secs.saturating_mul(1_000);
                if now.saturating_sub_ms(opened_at) >= cooldown_ms {
                    entry.state = CircuitState::HalfOpen;
                    CircuitCheck::HalfOpenProbe { transitioned: true }
                } else {
                    CircuitCheck::OpenBlocked
                }
            }
        }
    }

    /// Records a successful call, closing the circuit and resetting `consecutive_failures`.
    /// Returns `true` if the circuit recovered from `Open` or `HalfOpen` back to `Closed`.
    pub fn record_success(&self, provider_id: &str, model_id: &str) -> bool {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let Some(entry) = guard.get_mut(&key) else {
            return false;
        };
        let was_degraded = !matches!(entry.state, CircuitState::Closed);
        entry.state = CircuitState::Closed;
        entry.consecutive_failures = 0;
        was_degraded
    }

    /// Records a transient failure (`RateLimit`, `Timeout`, `Server`), opening the circuit
    /// when `HalfOpen` or when `consecutive_failures >= failure_threshold`.
    /// Returns `true` when the call transitioned the circuit into `Open`.
    pub fn record_transient_failure(
        &self,
        provider_id: &str,
        model_id: &str,
        now: Time,
        failure_threshold: u32,
    ) -> bool {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let entry = guard.entry(key).or_insert(CircuitEntry {
            state: CircuitState::Closed,
            consecutive_failures: 0,
        });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        let threshold = failure_threshold.max(1);
        let should_open = matches!(entry.state, CircuitState::HalfOpen)
            || entry.consecutive_failures >= threshold;
        if should_open {
            let newly_opened = !matches!(entry.state, CircuitState::Open { .. });
            entry.state = CircuitState::Open { opened_at: now };
            newly_opened
        } else {
            false
        }
    }
}
