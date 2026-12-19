//! Token usage records and the daily budget tracker.
use super::*;

/// Persisted token usage payload stored on [`monoharness_core::EventKind::ModelCall`] events.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PersistedModelUsage {
    pub timestamp_ms: u64,
    pub purpose: String,
    pub provider: String,
    /// Model alias the call was made for.
    pub model: String,
    /// Upstream model id of the route that served the call.
    pub upstream_model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_id: Option<String>,
}

pub(crate) type UsageSink = mpsc::Sender<PersistedModelUsage>;

pub(crate) fn emit_persisted_usage(
    sink: Option<&UsageSink>,
    soul_id: Option<&str>,
    now: Time,
    purpose: ModelPurpose,
    used: &UsedRoute,
    usage: Option<monoharness_reason::TokenUsage>,
) {
    let Some(tx) = sink else {
        return;
    };
    let u = usage.unwrap_or_default();
    let _ = try_send_bounded(
        tx,
        PersistedModelUsage {
            timestamp_ms: now.as_millis(),
            purpose: purpose_name(purpose).to_owned(),
            provider: used.provider.clone(),
            model: used.alias.clone(),
            upstream_model: used.upstream_model.clone(),
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cached_tokens: u.cached_tokens,
            total_tokens: u.total_tokens,
            soul_id: soul_id.map(ToOwned::to_owned),
        },
        "gateway.usage",
    );
}

/// UTC-day token budget tracker keyed by `clock.now()`.
#[derive(Debug, Clone)]
pub struct DailyBudgetTracker {
    state: Arc<Mutex<DailyBudgetState>>,
}

#[derive(Debug, Clone)]
struct DailyBudgetState {
    utc_day: u64,
    used_tokens: u64,
    daily_limit: u64,
    usage: BTreeMap<(&'static str, UsedRoute), UsageCounts>,
}

impl DailyBudgetState {
    /// Starts a fresh day's counts when `now` is past the tracked UTC day.
    fn roll_over(&mut self, now: Time) {
        let day = utc_day_of(now);
        if day != self.utc_day {
            self.utc_day = day;
            self.used_tokens = 0;
            self.usage.clear();
        }
    }
}

/// Calls and tokens of one `(purpose, route)` today.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageCounts {
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// The route that actually served a call: registry provider id, model alias and the upstream
/// model id of that route.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsedRoute {
    pub provider: String,
    pub alias: String,
    pub upstream_model: String,
}

/// One row of [`DailyBudgetTracker::usage_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub purpose: &'static str,
    /// Registry provider id of the serving route.
    pub provider: String,
    /// Model alias.
    pub model: String,
    /// Upstream model id of the serving route.
    pub upstream_model: String,
    pub counts: UsageCounts,
}

/// Snake-case name of a [`ModelPurpose`] (the `[model.purposes.<name>]` key).
#[must_use]
pub const fn purpose_name(purpose: ModelPurpose) -> &'static str {
    match purpose {
        ModelPurpose::Reason => "reason",
        ModelPurpose::Classify => "classify",
        ModelPurpose::Consolidate => "consolidate",
    }
}

impl DailyBudgetTracker {
    /// Creates a new tracker for `daily_limit` starting at `now`.
    #[must_use]
    pub fn new(now: Time, daily_limit: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(DailyBudgetState {
                utc_day: utc_day_of(now),
                used_tokens: 0,
                daily_limit: daily_limit.max(1),
                usage: BTreeMap::new(),
            })),
        }
    }

    /// Records `tokens` at `now`, rolling over cleanly at UTC midnight, and returns `(used, limit)`.
    pub fn record_tokens(&self, now: Time, tokens: u64) -> (u64, u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        st.used_tokens = st.used_tokens.saturating_add(tokens);
        (st.used_tokens, st.daily_limit)
    }

    /// Records one completed model call (tokens toward the daily budget plus the per-purpose
    /// counters shown by `/usage`) and returns `(used, limit)`.
    pub fn record_call(
        &self,
        now: Time,
        purpose: ModelPurpose,
        used: &UsedRoute,
        usage: Option<monoharness_reason::TokenUsage>,
    ) -> (u64, u64) {
        let out = self.record_tokens(now, usage.map_or(0, |u| u.total_tokens));
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let c = st
            .usage
            .entry((purpose_name(purpose), used.clone()))
            .or_default();
        c.calls += 1;
        if let Some(u) = usage {
            c.input_tokens = c.input_tokens.saturating_add(u.input_tokens);
            c.output_tokens = c.output_tokens.saturating_add(u.output_tokens);
        }
        out
    }

    /// Updates the UTC daily token limit without discarding today's recorded usage.
    pub fn set_limit(&self, daily_limit: u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.daily_limit = daily_limit.max(1);
    }

    /// Today's usage per `(purpose, provider, alias, upstream model)`.
    #[must_use]
    pub fn usage_snapshot(&self, now: Time) -> Vec<UsageRow> {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        st.usage
            .iter()
            .map(|((purpose, used), counts)| UsageRow {
                purpose,
                provider: used.provider.clone(),
                model: used.alias.clone(),
                upstream_model: used.upstream_model.clone(),
                counts: *counts,
            })
            .collect()
    }

    /// Returns current `(used_tokens, daily_limit)` at `now`.
    #[must_use]
    pub fn snapshot(&self, now: Time) -> (u64, u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        (st.used_tokens, st.daily_limit)
    }
}

const fn utc_day_of(time: Time) -> u64 {
    time.as_millis() / 86_400_000
}
