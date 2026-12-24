//! Health of each assistant's model (`trouble`) and what each used today and this month, kept on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use monoharness_reason::ProviderFailureClass;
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
    /// Number of the day or month (UTC).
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
    trouble: BTreeMap<String, SoulTrouble>,
    usage: BTreeMap<String, SoulUsage>,
    /// Dollars per assistant since the start; only grows, so that a difference is a cost.
    since_start: BTreeMap<String, f64>,
    path: Option<PathBuf>,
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

    /// Maps a failed model call into the public `trouble.code` enum (`key_refused` | `quota_used` | `other`).
    #[must_use]
    pub fn classify_trouble(class: ProviderFailureClass, detail: &str) -> &'static str {
        let lower = detail.to_ascii_lowercase();
        match class {
            ProviderFailureClass::Authentication => "key_refused",
            ProviderFailureClass::RateLimit => "quota_used",
            _ if lower.contains("401")
                || lower.contains("403")
                || lower.contains("invalid api key")
                || lower.contains("unauthorized")
                || lower.contains("authentication failed") =>
            {
                "key_refused"
            }
            _ if lower.contains("429")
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
        let mut inner = self.inner.lock_unpoisoned("soul health lock");
        inner.trouble.remove(soul_id);
        if tokens == 0 {
            return;
        }
        if let Some(cost) = cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
            *inner.since_start.entry(soul_id.to_owned()).or_insert(0.0) += cost;
        }
        let used = inner.usage.entry(soul_id.to_owned()).or_default();
        used.day.add(utc_day(now_ms), tokens, cost_usd);
        used.month.add(utc_month_key(now_ms), tokens, cost_usd);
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
        let code = Self::classify_trouble(class, detail).to_owned();
        let mut inner = self.inner.lock_unpoisoned("soul health lock");
        inner.trouble.insert(
            soul_id.to_owned(),
            SoulTrouble {
                code,
                provider: provider.to_owned(),
            },
        );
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
        let used = inner.usage.get(soul_id).cloned().unwrap_or_default();
        (
            inner.trouble.get(soul_id).cloned(),
            used.day.during(utc_day(now_ms)),
            used.month.during(utc_month_key(now_ms)),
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

fn utc_day(now_ms: u64) -> u64 {
    now_ms / 86_400_000
}

fn utc_month_key(now_ms: u64) -> u64 {
    let days = (now_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as u64) * 12 + m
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
}
