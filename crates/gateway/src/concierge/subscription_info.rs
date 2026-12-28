//! `system.subscription_info`: read-only subscription and quota info.
use super::*;

pub(super) async fn handle_subscription_info(
    owner: &GatewayOwner,
) -> (ReceiptOutcome, Option<String>, Value) {
    let model = owner.model_settings();
    let usage = owner.usage_get();
    let listed = owner.providers_list().ok();
    let active_provider = listed
        .as_ref()
        .and_then(|v| v.pointer("/current/provider").cloned())
        .unwrap_or(Value::Null);
    let providers_summary = listed
        .and_then(|v| v.get("providers").cloned())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| Some(json!({ "id": p.get("id")?.clone() })))
        .collect::<Vec<_>>();
    done(json!({
        "ok": true,
        "read_only": true,
        "subscription_mutations_allowed": false,
        "active_provider": active_provider,
        "active_model": model.model,
        "daily_token_budget": model.daily_token_budget,
        "providers": providers_summary,
        "usage": usage,
        "guidance": "Plan and billing settings are read-only in MonoHarness. View token usage under Settings -> Advanced -> Usage. To change the daily token limit, use system.config_set with model.daily_token_budget.",
    }))
}

/// Parses either a zoned/UTC RFC-3339 `Timestamp` (`2026-12-17T09:18:00+07:00` /
/// `...Z`) or a naive local ISO-8601 `DateTime` (`2026-12-17T09:18:00`) in `tz`.
pub(super) fn parse_schedule_run_at_ms(iso: &str, tz: &str) -> Result<u64, String> {
    let trimmed = iso.trim();
    if let Ok(ts) = trimmed.parse::<jiff::Timestamp>() {
        return u64::try_from(ts.as_millisecond())
            .map_err(|_| format!("run_at timestamp before epoch: {trimmed}"));
    }
    let civil = trimmed
        .parse::<jiff::civil::DateTime>()
        .map_err(|e| format!("invalid run_at ISO timestamp: {e}"))?;
    let zone = jiff::tz::TimeZone::get(tz)
        .map_err(|e| format!("invalid timezone '{tz}' for run_at: {e}"))?;
    let zoned = civil
        .to_zoned(zone)
        .map_err(|e| format!("failed to resolve local run_at '{trimmed}' in '{tz}': {e}"))?;
    u64::try_from(zoned.timestamp().as_millisecond())
        .map_err(|_| format!("run_at timestamp before epoch: {trimmed}"))
}
