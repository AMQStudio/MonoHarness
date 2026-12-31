//! Health of each assistant's model (`trouble`) and what each used today and this month, kept on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use monoharness_reason::ProviderFailureClass;
use monoharness_reason::model::http_status_in;
use serde::{Deserialize, Serialize};

use crate::sync_util::UnpoisonedMutexExt;

pub const SOUL_USAGE_FILENAME: &str = "soul_usage.json";

/// Last model-call failure affecting an assistant (`contract.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulTrouble {
    pub code: String,
    pub provider: String,
}

/// What an assistant used in one day or month.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Used {
    /// The day (`20261224`) or month (`202612`) in the time zone of the owner.
    period: u64,
    pub usd: f64,
    pub tokens: u64,
    /// Those of `tokens` whose model has no known price; `usd` says nothing about them.
    pub unpriced_tokens: u64,
}

impl Used {
    fn add(&mut self, period: u64, tokens: u64, cost_usd: Option<f64>) {
        if self.period != period {
            *self = Self {
                period,
                ..Self::default()
            };
        }
        self.tokens += tokens;
        match cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
            Some(cost) => self.usd += cost,
            None => self.unpriced_tokens += tokens,
        }
    }

    fn during(self, period: u64) -> Self {
        if self.period == period {
            self
        } else {
            Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SoulUsage {
    day: Used,
    month: Used,
}

#[derive(Debug, Default)]
struct Inner {
    /// Time zone of the owner; `None` is UTC.
    zone: Option<jiff::tz::TimeZone>,
    trouble: BTreeMap<String, SoulTrouble>,
    place_trouble: BTreeMap<String, SoulTrouble>,
    usage: BTreeMap<String, SoulUsage>,
    /// Dollars per assistant since the start; only grows, so that a difference is a cost.
    since_start: BTreeMap<String, f64>,
    path: Option<PathBuf>,
}

impl Inner {
    fn day_and_month(&self, now_ms: u64) -> (u64, u64) {
        let date = i64::try_from(now_ms)
            .ok()
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
            .unwrap_or_default()
            .to_zoned(self.zone.clone().unwrap_or(jiff::tz::TimeZone::UTC))
            .date();
        let month =
            u64::from(date.year().unsigned_abs()) * 100 + u64::from(date.month().unsigned_abs());
        (month * 100 + u64::from(date.day().unsigned_abs()), month)
    }
}

/// Thread-safe health and usage of every assistant, shared by the executor and Web API.
#[derive(Debug, Clone, Default)]
pub struct SoulHealthTracker {
    inner: Arc<Mutex<Inner>>,
}

impl SoulHealthTracker {
    /// Opens a tracker backed by `{data_dir}/soul_usage.json` when `data_dir` is given.
    #[must_use]
    pub fn open(data_dir: Option<&Path>) -> Self {
        let mut inner = Inner::default();
        if let Some(dir) = data_dir {
            let path = dir.join(SOUL_USAGE_FILENAME);
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(parsed) = serde_json::from_slice(&bytes)
            {
                inner.usage = parsed;
            }
            inner.path = Some(path);
        }
        Self {
            inner: Arc::new(Mutex::new(inner)),
        }
    }

    /// Days and months begin at midnight in `timezone`; an unknown name leaves them as they are.
    pub fn set_timezone(&self, timezone: &str) {
        if let Ok(zone) = jiff::tz::TimeZone::get(timezone.trim()) {
            self.inner.lock_unpoisoned("soul health lock").zone = Some(zone);
        }
    }

    /// Maps a failed model call into the public `trouble.code` enum (`key_refused` | `quota_used` | `other`).
    #[must_use]
    pub fn classify_trouble(class: ProviderFailureClass, detail: &str) -> &'static str {
        let lower = detail.to_ascii_lowercase();
        let status = http_status_in(detail);
        match class {
            ProviderFailureClass::Authentication => "key_refused",
            ProviderFailureClass::RateLimit => "quota_used",
            _ if matches!(status, Some(401 | 403))
                || lower.contains("invalid api key")
                || lower.contains("unauthorized")
                || lower.contains("authentication failed") =>
            {
                "key_refused"
            }
            _ if status == Some(429)
                || lower.contains("quota")
                || lower.contains("insufficient_quota")
                || lower.contains("rate limit")
                || lower.contains("rate_limit") =>
            {
                "quota_used"
            }
            _ => "other",
        }
    }

    /// Clears any recorded trouble and adds what a call used. `cost_usd` is `None` when the
    /// price of the model is not known.
    pub fn record_success(&self, soul_id: &str, now_ms: u64, tokens: u64, cost_usd: Option<f64>) {
        self.record_outcome_usage(soul_id, None, now_ms, tokens, cost_usd, true);
    }

    /// Like [`Self::record_success`], also clearing trouble recorded for `place`.
    pub fn record_success_at(
        &self,
        soul_id: &str,
        place: Option<&str>,
        now_ms: u64,
        tokens: u64,
        cost_usd: Option<f64>,
    ) {
        self.record_outcome_usage(soul_id, place, now_ms, tokens, cost_usd, true);
    }

    /// Adds what a non-answering (background) call used without clearing recorded trouble.
    pub fn record_usage(&self, soul_id: &str, now_ms: u64, tokens: u64, cost_usd: Option<f64>) {
        self.record_outcome_usage(soul_id, None, now_ms, tokens, cost_usd, false);
    }

    fn record_outcome_usage(
        &self,
        soul_id: &str,
        place: Option<&str>,
        now_ms: u64,
        tokens: u64,
        cost_usd: Option<f64>,
        clear_trouble: bool,
    ) {
        let mut inner = self.inner.lock_unpoisoned("soul health lock");
        if clear_trouble {
            inner.trouble.remove(soul_id);
            if let Some(place) = place {
                inner.place_trouble.remove(place);
            }
        }
        if tokens == 0 {
            return;
        }
        if let Some(cost) = cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
            *inner.since_start.entry(soul_id.to_owned()).or_insert(0.0) += cost;
        }
        let (day, month) = inner.day_and_month(now_ms);
        let used = inner.usage.entry(soul_id.to_owned()).or_default();
        used.day.add(day, tokens, cost_usd);
        used.month.add(month, tokens, cost_usd);
        save_locked(&inner);
    }

    /// Records the last model failure for `soul_id`.
    pub fn record_failure(
        &self,
        soul_id: &str,
        provider: &str,
        class: ProviderFailureClass,
        detail: &str,
    ) {
        self.record_failure_at(soul_id, None, provider, class, detail);
    }

    /// Records a model failure at `place`. Account-wide errors (`key_refused`, `quota_used`)
    /// also mark `soul_id`; other errors stay scoped to `place` when known so a failure in a
    /// channel never turns the assistant's private chat row red.
    pub fn record_failure_at(
        &self,
        soul_id: &str,
        place: Option<&str>,
        provider: &str,
        class: ProviderFailureClass,
        detail: &str,
    ) {
        let code = Self::classify_trouble(class, detail).to_owned();
        let entry = SoulTrouble {
            code: code.clone(),
            provider: provider.to_owned(),
        };
        let mut inner = self.inner.lock_unpoisoned("soul health lock");
        if let Some(place) = place {
            inner.place_trouble.insert(place.to_owned(), entry.clone());
        }
        if place.is_none() || matches!(code.as_str(), "key_refused" | "quota_used") {
            inner.trouble.insert(soul_id.to_owned(), entry);
        }
    }

    /// The last model trouble recorded for the conversation at `place`.
    #[must_use]
    pub fn place_trouble(&self, place: &str) -> Option<SoulTrouble> {
        let inner = self.inner.lock_unpoisoned("soul health lock");
        inner.place_trouble.get(place).cloned()
    }

    /// What `soul_id` cost since the gateway started, in dollars.
    #[must_use]
    pub fn since_start(&self, soul_id: &str) -> f64 {
        let inner = self.inner.lock_unpoisoned("soul health lock");
        inner.since_start.get(soul_id).copied().unwrap_or(0.0)
    }

    /// The trouble of `soul_id`, and what it used today and this month.
    #[must_use]
    pub fn snapshot(&self, soul_id: &str, now_ms: u64) -> (Option<SoulTrouble>, Used, Used) {
        let inner = self.inner.lock_unpoisoned("soul health lock");
        let (day, month) = inner.day_and_month(now_ms);
        let used = inner.usage.get(soul_id).cloned().unwrap_or_default();
        (
            inner.trouble.get(soul_id).cloned(),
            used.day.during(day),
            used.month.during(month),
        )
    }

    /// Returns `true` when `limit` is set, non-negative, and `today_usd >= limit`.
    #[must_use]
    pub fn daily_limit_reached(&self, soul_id: &str, now_ms: u64, limit: Option<f64>) -> bool {
        let Some(lim) = limit.filter(|l| l.is_finite() && *l >= 0.0) else {
            return false;
        };
        let (_, today, _) = self.snapshot(soul_id, now_ms);
        today.usd >= lim
    }
}

fn save_locked(inner: &Inner) {
    let Some(path) = inner.path.as_deref() else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&inner.usage) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_without_a_price_are_counted_beside_dollars_and_survive_a_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let day = 86_400_000;
        let tracker = SoulHealthTracker::open(Some(dir.path()));
        tracker.record_success("a", 40 * day, 1_000, Some(0.5));
        tracker.record_success("a", 40 * day, 300, None);
        let (_, today, month) = SoulHealthTracker::open(Some(dir.path())).snapshot("a", 40 * day);
        assert_eq!(
            (today.usd, today.tokens, today.unpriced_tokens),
            (0.5, 1_300, 300)
        );
        assert_eq!(month.tokens, 1_300);
        let (_, next_day, same_month) = tracker.snapshot("a", 41 * day);
        assert_eq!((next_day.tokens, same_month.tokens), (0, 1_300));
    }

    #[test]
    fn a_day_begins_at_midnight_of_the_owner() {
        let tracker = SoulHealthTracker::default();
        tracker.set_timezone("Asia/Jakarta");
        // 2026-12-24 23:30 and 2026-12-25 00:30 in Jakarta, one day in UTC.
        let evening = 1_798_129_800_000;
        tracker.record_success("a", evening, 100, None);
        assert_eq!(tracker.snapshot("a", evening).1.tokens, 100);
        assert_eq!(tracker.snapshot("a", evening + 3_600_000).1.tokens, 0);
    }
}
