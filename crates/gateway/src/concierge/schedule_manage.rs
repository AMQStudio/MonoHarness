//! `system.schedule_manage`: timezone-aware recurring schedules stored in core `ExpectationBook`.
use super::*;

use monoharness_core::ExpectationLifecycleState;
use monoharness_protocol::{
    CatchupPolicy, EventId, ExpectKind, PlaceId, RecurrenceSchedule, RecurrenceSpec, Time,
};

const SCHEDULE_CONDITION_PREFIX: &str = "schedule:";

/// One concierge schedule projected from a core `ExpectationBook` `Monitor` record.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersistedSchedule {
    pub id: String,
    pub soul_id: String,
    pub place: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    pub timezone: String,
    pub status: String,
    pub next_due_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_ms: Option<u64>,
    pub created_at_ms: u64,
}

fn encode_schedule_condition(sched: &PersistedSchedule) -> String {
    format!(
        "{SCHEDULE_CONDITION_PREFIX}{}",
        serde_json::to_string(sched).unwrap_or_else(|_| "{}".to_owned())
    )
}

fn decode_schedule_condition(condition: &str) -> Option<PersistedSchedule> {
    let sched: PersistedSchedule =
        serde_json::from_str(condition.strip_prefix(SCHEDULE_CONDITION_PREFIX)?).ok()?;
    (sched.status != "deleted").then_some(sched)
}

async fn load_schedules_from_book(
    owner: &GatewayOwner,
    soul_filter: Option<&str>,
) -> Vec<(u64, PersistedSchedule)> {
    let items = owner
        .handle()
        .list_commitments(None, Some(ExpectKind::Monitor), true)
        .await
        .unwrap_or_default();
    items
        .into_iter()
        .filter_map(|item| {
            if item.state == ExpectationLifecycleState::Cancelled {
                return None;
            }
            let mut sched = decode_schedule_condition(&item.condition)?;
            if soul_filter.is_some_and(|sid| sched.soul_id != sid) {
                return None;
            }
            sched.next_due_ms = item.due_ms;
            if sched.status != "completed" && item.state == ExpectationLifecycleState::Released {
                sched.status = "paused".to_owned();
            }
            Some((item.expectation_id, sched))
        })
        .collect()
}

/// Lists concierge schedules stored in the core `ExpectationBook` (optionally filtered by `soul_id`).
pub async fn list_schedules(owner: &GatewayOwner, soul_id: Option<&str>) -> Vec<Value> {
    load_schedules_from_book(owner, soul_id)
        .await
        .into_iter()
        .filter_map(|(_, s)| serde_json::to_value(s).ok())
        .collect()
}

fn next_cron_ms(expr: &str, now: Time, tz: &str) -> Result<u64, String> {
    monoharness_core::validate_cron_expr(expr)?;
    let mapper = Some(monoharness_core::LocalCronMapper(
        crate::runtime::jiff_cron_mapper,
    ));
    monoharness_core::next_cron_due_ms_with_tz(expr, now, tz, mapper).map(Time::as_millis)
}

async fn commit_schedule_update(
    owner: &GatewayOwner,
    exp_id: u64,
    state: Option<ExpectationLifecycleState>,
    sched: &PersistedSchedule,
) -> Result<bool, crate::runtime::GatewayError> {
    owner
        .handle()
        .update_commitment(
            None,
            EventId::new(exp_id),
            state,
            Some(encode_schedule_condition(sched)),
            Some(Time::from_millis(sched.next_due_ms)),
            None,
        )
        .await
}

pub(super) async fn run_schedule_pump(owner: GatewayOwner, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => { if *shutdown_rx.borrow() { break; } }
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
        }
        if *shutdown_rx.borrow() {
            break;
        }
        let now = owner.handle().clock().now();
        let now_ms = now.as_millis();
        for (exp_id, mut sched) in load_schedules_from_book(&owner, None).await {
            if sched.status != "active" || now_ms < sched.next_due_ms {
                continue;
            }
            let fired = sched.clone();
            sched.last_run_ms = Some(now_ms);
            let next_state = if let Some(expr) = sched.cron.as_deref() {
                sched.next_due_ms = next_cron_ms(expr, now, &sched.timezone)
                    .unwrap_or_else(|_| now_ms.saturating_add(3_600_000));
                None
            } else {
                sched.status = "completed".to_owned();
                Some(ExpectationLifecycleState::Kept)
            };
            let _ = commit_schedule_update(&owner, exp_id, next_state, &sched).await;
            let msg = format!(
                "[Scheduled: {}] {}",
                fired.label.as_deref().unwrap_or(&fired.id),
                fired.prompt
            );
            owner.notify_schedule_fired(json!({ "type": "schedule_fired", "kind": "schedule_fired", "soul_id": fired.soul_id, "place": fired.place, "schedule_id": fired.id, "label": fired.label, "prompt": fired.prompt, "next_due_ms": sched.next_due_ms, "fired_at_ms": now_ms }));
            owner.notify_schedule_fired(json!({ "type": "promise_alert", "soul_id": fired.soul_id, "place": fired.place, "schedule_id": fired.id, "label": fired.label, "fired_at_ms": now_ms }));
            let _ = owner
                .turn_submit_to_soul(&msg, None, Some(&fired.place), None, &fired.soul_id)
                .await;
        }
    }
}

fn soul_default_timezone(owner: &GatewayOwner, soul_id: &str) -> String {
    if soul_id != crate::souls::DEFAULT_SOUL_ID
        && let Ok(v) = owner.config_get_soul(&json!({ "soul_id": soul_id }))
        && let Some(tz) = v
            .pointer("/soul_config/soul/timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && jiff::tz::TimeZone::get(s).is_ok())
    {
        return tz.to_owned();
    }
    let tz = owner.soul_settings().timezone;
    if jiff::tz::TimeZone::get(&tz).is_ok() {
        tz
    } else {
        "UTC".to_owned()
    }
}

pub(super) async fn handle_schedule_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let action = req_non_empty_str(&args, "action").unwrap_or("list");
    match action {
        "list" => {
            let soul_filter = req_non_empty_str(&args, "soul_id").map(ToOwned::to_owned);
            let schedules: Vec<PersistedSchedule> =
                load_schedules_from_book(owner, soul_filter.as_deref())
                    .await
                    .into_iter()
                    .map(|(_, s)| s)
                    .collect();
            done(json!({ "ok": true, "action": "list", "schedules": schedules }))
        }
        "create" => {
            let soul_id = req_non_empty_str(&args, "soul_id")
                .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
                .to_owned();
            if let Err(e) = owner.require_soul_known(Some(&soul_id)) {
                return refuse(
                    "SOUL_NOT_FOUND",
                    json!({ "code": "SOUL_NOT_FOUND", "message": e.message }),
                );
            }
            let Some(prompt) = req_non_empty_str(&args, "prompt")
                .or_else(|| req_non_empty_str(&args, "message"))
                .map(ToOwned::to_owned)
            else {
                return refuse(
                    "MISSING_PROMPT",
                    json!({ "code": "MISSING_PROMPT", "message": "create requires 'prompt' or 'message'" }),
                );
            };
            let tz = match req_non_empty_str(&args, "timezone") {
                Some(raw) if jiff::tz::TimeZone::get(raw).is_err() => {
                    return refuse(
                        "INVALID_TIMEZONE",
                        json!({ "code": "INVALID_TIMEZONE", "timezone": raw, "message": format!("invalid IANA timezone '{raw}'") }),
                    );
                }
                Some(raw) => raw.to_owned(),
                None => soul_default_timezone(owner, &soul_id),
            };
            let place = req_non_empty_str(&args, "place")
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("web:{soul_id}:schedule"));
            let now = owner.handle().clock().now();
            let now_ms = now.as_millis();
            let cron = req_non_empty_str(&args, "cron").map(ToOwned::to_owned);
            let next_due_ms = if let Some(ref expr) = cron {
                match next_cron_ms(expr, now, &tz) {
                    Ok(ms) => ms,
                    Err(msg) => {
                        return refuse(
                            "INVALID_CRON",
                            json!({ "code": "INVALID_CRON", "cron": expr, "message": msg }),
                        );
                    }
                }
            } else if let Some(ms) = args.get("run_at_ms").and_then(Value::as_u64) {
                ms
            } else if let Some(iso) = req_non_empty_str(&args, "run_at") {
                match parse_schedule_run_at_ms(iso, &tz) {
                    Ok(ms) => ms,
                    Err(msg) => {
                        return refuse(
                            "INVALID_RUN_AT",
                            json!({ "code": "INVALID_RUN_AT", "message": msg }),
                        );
                    }
                }
            } else if let Some(s) = args.get("delay_secs").and_then(Value::as_u64) {
                now_ms.saturating_add(s.saturating_mul(1_000))
            } else {
                return refuse(
                    "MISSING_SCHEDULE_TIME",
                    json!({ "code": "MISSING_SCHEDULE_TIME", "message": "provide 'cron', 'delay_secs', 'run_at', or 'run_at_ms'" }),
                );
            };
            let existing = load_schedules_from_book(owner, Some(&soul_id)).await;
            let id = req_non_empty_str(&args, "schedule_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("sched-{now_ms}-{}", existing.len() + 1));
            if existing.iter().any(|(_, s)| s.id == id) {
                return refuse(
                    "DUPLICATE_SCHEDULE_ID",
                    json!({ "code": "DUPLICATE_SCHEDULE_ID", "schedule_id": id }),
                );
            }
            let sched = PersistedSchedule {
                id,
                soul_id: soul_id.clone(),
                place: place.clone(),
                prompt,
                label: req_non_empty_str(&args, "label").map(ToOwned::to_owned),
                cron: cron.clone(),
                timezone: tz,
                status: "active".to_owned(),
                next_due_ms,
                last_run_ms: None,
                created_at_ms: now_ms,
            };
            let recurrence = cron.map(|e| RecurrenceSpec {
                schedule: RecurrenceSchedule::Cron(e),
                catchup: CatchupPolicy::CoalesceOne,
            });
            let expiry_ms = Time::from_millis(if recurrence.is_some() {
                u64::MAX / 2
            } else {
                next_due_ms.saturating_add(86_400_000)
            });
            match owner
                .handle()
                .open_commitment(
                    None,
                    PlaceId::new(&place),
                    ExpectKind::Monitor,
                    Time::from_millis(next_due_ms),
                    expiry_ms,
                    encode_schedule_condition(&sched),
                    recurrence,
                )
                .await
            {
                Ok(_) => done(json!({ "ok": true, "action": "create", "schedule": sched })),
                Err(e) => failed("STORE_ERROR", e.to_string()),
            }
        }
        "pause" | "resume" | "delete" => {
            let Some(id) = req_non_empty_str(&args, "schedule_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
            else {
                return refuse(
                    "MISSING_SCHEDULE_ID",
                    json!({ "code": "MISSING_SCHEDULE_ID", "message": format!("{action} requires 'schedule_id'") }),
                );
            };
            let Some((exp_id, mut sched)) = load_schedules_from_book(owner, None)
                .await
                .into_iter()
                .find(|(_, s)| s.id == id)
            else {
                return refuse(
                    "SCHEDULE_NOT_FOUND",
                    json!({ "code": "SCHEDULE_NOT_FOUND", "schedule_id": id }),
                );
            };
            let next_state = match action {
                "delete" => {
                    sched.status = "deleted".to_owned();
                    ExpectationLifecycleState::Cancelled
                }
                "pause" => {
                    sched.status = "paused".to_owned();
                    ExpectationLifecycleState::Released
                }
                _ => {
                    sched.status = "active".to_owned();
                    if let Some(expr) = sched.cron.as_deref()
                        && let Ok(ms) =
                            next_cron_ms(expr, owner.handle().clock().now(), &sched.timezone)
                    {
                        sched.next_due_ms = ms;
                    }
                    ExpectationLifecycleState::Open
                }
            };
            match commit_schedule_update(owner, exp_id, Some(next_state), &sched).await {
                Ok(true) => done(json!({ "ok": true, "action": action, "schedule": sched })),
                Ok(false) => refuse(
                    "SCHEDULE_NOT_FOUND",
                    json!({ "code": "SCHEDULE_NOT_FOUND", "schedule_id": id }),
                ),
                Err(e) => failed("STORE_ERROR", e.to_string()),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({ "code": "INVALID_ACTION", "action": other, "allowed": ["list", "create", "pause", "resume", "delete"], "message": format!("unknown schedule_manage action '{other}'") }),
        ),
    }
}
