//! Token usage records and the daily budget tracker.
use super::*;

/// Persisted record of one model call, stored as JSON on [`monoharness_core::EventKind::ModelCall`]
/// events for every call: finished, failed, or cancelled by the user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PersistedModelUsage {
    pub timestamp_ms: u64,
    pub request_id: u64,
    pub purpose: String,
    pub provider: String,
    /// Model alias the call was made for.
    pub model: String,
    /// Upstream model id of the route that served the call.
    pub upstream_model: String,
    /// `done`, `failed` or `cancelled`.
    pub outcome: String,
    pub latency_ms: u64,
    /// Milliseconds until the first streamed token; absent when no token arrived or the call
    /// was not streamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    /// Reasoning effort value sent on the wire for this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// True when `reasoning_tokens` is an estimate from streamed text (cancelled calls).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tokens_estimated: bool,
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_id: Option<String>,
}

pub(crate) type UsageSink = mpsc::Sender<PersistedModelUsage>;

/// How one model call ended, as persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallEnd {
    Done,
    Failed,
    Cancelled,
}

impl CallEnd {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// What the persisted record says about one call, besides the route and time.
#[derive(Debug, Clone)]
pub(crate) struct CallSummary {
    pub request_id: u64,
    pub end: CallEnd,
    pub latency_ms: u64,
    pub usage: Option<monoharness_reason::TokenUsage>,
    pub first_token_ms: Option<u64>,
    pub effort: Option<String>,
    /// Reasoning tokens estimated from streamed text when the provider reported none.
    pub reasoning_estimate: Option<u64>,
}

impl CallSummary {
    /// Summary of a finished provider call from its audit record.
    pub(crate) fn from_record(record: &ModelCallRecord) -> Self {
        Self {
            request_id: record.request_id.as_u64(),
            end: match record.outcome {
                monoharness_reason::CallOutcome::Success => CallEnd::Done,
                monoharness_reason::CallOutcome::Failed(_) => CallEnd::Failed,
            },
            latency_ms: record.latency_ms,
            usage: record.usage,
            first_token_ms: None,
            effort: None,
            reasoning_estimate: None,
        }
    }

    /// Adds the streaming progress and wire effort known to the executor.
    pub(super) fn with_progress(mut self, call: &InFlightCall, effort: Option<String>) -> Self {
        self.first_token_ms = call.first_token_ms();
        self.reasoning_estimate = call.reasoning_tokens_estimate();
        self.effort = effort;
        self
    }
}

pub(crate) fn emit_persisted_usage(
    sink: Option<&UsageSink>,
    soul_id: Option<&str>,
    now: Time,
    purpose: ModelPurpose,
    used: &UsedRoute,
    call: &CallSummary,
) {
    let Some(tx) = sink else {
        return;
    };
    let u = call.usage.unwrap_or_default();
    let estimated = u.reasoning_tokens.is_none() && call.reasoning_estimate.is_some();
    let _ = try_send_bounded(
        tx,
        PersistedModelUsage {
            timestamp_ms: now.as_millis(),
            request_id: call.request_id,
            purpose: purpose_name(purpose).to_owned(),
            provider: used.provider.clone(),
            model: used.alias.clone(),
            upstream_model: used.upstream_model.clone(),
            outcome: call.end.as_str().to_owned(),
            latency_ms: call.latency_ms,
            first_token_ms: call.first_token_ms,
            effort: call.effort.clone(),
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cached_tokens: u.cached_tokens,
            reasoning_tokens: u.reasoning_tokens.or(call.reasoning_estimate),
            tokens_estimated: estimated,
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

/// A task may use one part in this many of what is left of the day.
const TASK_SHARE: u64 = 4;

/// Threshold crossing detected after recording usage against a daily token limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetThreshold {
    Warning80 { used: u64, limit: u64 },
    Exhausted { used: u64, limit: u64 },
}

#[derive(Debug, Clone)]
struct DailyBudgetState {
    utc_day: u64,
    used_tokens: u64,
    daily_limit: Option<u64>,
    warned_80_limit: Option<u64>,
    warned_100_limit: Option<u64>,
    usage: BTreeMap<(&'static str, UsedRoute), UsageCounts>,
    /// Tokens that each task of today has left.
    tasks: BTreeMap<ActionId, u64>,
}

impl DailyBudgetState {
    /// Starts a fresh day's counts when `now` is past the tracked UTC day.
    fn roll_over(&mut self, now: Time) {
        let day = utc_day_of(now);
        if day != self.utc_day {
            self.utc_day = day;
            self.used_tokens = 0;
            self.warned_80_limit = None;
            self.warned_100_limit = None;
            self.usage.clear();
            self.tasks.clear();
        }
    }
}

/// Calls and tokens of one `(purpose, route)` today.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageCounts {
    pub calls: u64,
    pub input_tokens: u64,
    /// Those of `input_tokens` that the provider had in its cache.
    pub cached_tokens: u64,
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
    /// Creates a new tracker for optional `daily_limit` starting at `now`.
    #[must_use]
    pub fn new(now: Time, daily_limit: Option<u64>) -> Self {
        Self {
            state: Arc::new(Mutex::new(DailyBudgetState {
                utc_day: utc_day_of(now),
                used_tokens: 0,
                daily_limit: daily_limit.map(|l| l.max(1)),
                warned_80_limit: None,
                warned_100_limit: None,
                usage: BTreeMap::new(),
                tasks: BTreeMap::new(),
            })),
        }
    }

    /// Records `tokens` at `now`, rolling over cleanly at UTC midnight, and returns `(used, limit)`.
    pub fn record_tokens(&self, now: Time, tokens: u64) -> (u64, Option<u64>) {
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
    ) -> (u64, Option<u64>) {
        let out = self.record_tokens(now, usage.map_or(0, |u| u.total_tokens));
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let c = st
            .usage
            .entry((purpose_name(purpose), used.clone()))
            .or_default();
        c.calls += 1;
        if let Some(u) = usage {
            c.input_tokens = c.input_tokens.saturating_add(u.input_tokens);
            c.cached_tokens = c.cached_tokens.saturating_add(u.cached_tokens.unwrap_or(0));
            c.output_tokens = c.output_tokens.saturating_add(u.output_tokens);
        }
        out
    }

    /// Counts `tokens`, already part of today's use, against the share of `task`: a quarter of
    /// what was left of the day when the task made its first call. Returns whether it is used up.
    /// Without a daily limit a task has no share and never runs out.
    pub fn charge_task(&self, now: Time, task: &ActionId, tokens: u64) -> bool {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        let Some(daily_limit) = st.daily_limit else {
            return false;
        };
        let before = st.used_tokens.saturating_sub(tokens);
        let share = daily_limit.saturating_sub(before) / TASK_SHARE;
        let left = st.tasks.entry(task.clone()).or_insert(share);
        *left = left.saturating_sub(tokens);
        *left == 0
    }

    /// Updates the UTC daily token limit without discarding today's recorded usage.
    pub fn set_limit(&self, daily_limit: Option<u64>) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let next = daily_limit.map(|l| l.max(1));
        st.daily_limit = next;
        match next {
            None => {
                st.warned_80_limit = None;
                st.warned_100_limit = None;
            }
            Some(limit) => {
                if st.used_tokens < limit {
                    st.warned_100_limit = None;
                }
                if (st.used_tokens as u128) * 5 < (limit as u128) * 4 {
                    st.warned_80_limit = None;
                }
            }
        }
    }

    /// Returns a once-per-`(utc_day, limit)` notice when usage crosses 80% or 100%.
    pub fn take_threshold_notice(&self, now: Time) -> Option<BudgetThreshold> {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        let limit = st.daily_limit?;
        if st.used_tokens >= limit {
            if st.warned_100_limit != Some(limit) {
                st.warned_100_limit = Some(limit);
                return Some(BudgetThreshold::Exhausted {
                    used: st.used_tokens,
                    limit,
                });
            }
            return None;
        }
        if (st.used_tokens as u128) * 5 >= (limit as u128) * 4 && st.warned_80_limit != Some(limit)
        {
            st.warned_80_limit = Some(limit);
            return Some(BudgetThreshold::Warning80 {
                used: st.used_tokens,
                limit,
            });
        }
        None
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
    pub fn snapshot(&self, now: Time) -> (u64, Option<u64>) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.roll_over(now);
        (st.used_tokens, st.daily_limit)
    }
}

const fn utc_day_of(time: Time) -> u64 {
    time.as_millis() / 86_400_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_notices_fire_once_per_limit_and_reset_on_raise_or_rollover() {
        let now = Time::from_millis(1_000);
        let tracker = DailyBudgetTracker::new(now, Some(1_000));
        assert_eq!(tracker.take_threshold_notice(now), None);

        tracker.record_tokens(now, 800);
        assert_eq!(
            tracker.take_threshold_notice(now),
            Some(BudgetThreshold::Warning80 {
                used: 800,
                limit: 1_000
            })
        );
        assert_eq!(tracker.take_threshold_notice(now), None);

        tracker.record_tokens(now, 200);
        assert_eq!(
            tracker.take_threshold_notice(now),
            Some(BudgetThreshold::Exhausted {
                used: 1_000,
                limit: 1_000
            })
        );
        assert_eq!(tracker.take_threshold_notice(now), None);

        // Raising the limit clears exhaustion and allows warning again at the new limit.
        tracker.set_limit(Some(2_000));
        assert_eq!(tracker.take_threshold_notice(now), None);
        tracker.record_tokens(now, 600);
        assert_eq!(
            tracker.take_threshold_notice(now),
            Some(BudgetThreshold::Warning80 {
                used: 1_600,
                limit: 2_000
            })
        );

        // UTC midnight rollover clears usage and threshold latches.
        let next_day = Time::from_millis(86_400_000 + 1_000);
        assert_eq!(tracker.take_threshold_notice(next_day), None);
        assert_eq!(tracker.snapshot(next_day), (0, Some(2_000)));
    }
}
