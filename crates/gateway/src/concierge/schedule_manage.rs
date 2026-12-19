//! `system.schedule_manage`: timezone-aware persisted schedules.
use super::*;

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
    /// `"active"` | `"paused"` | `"completed"`
    pub status: String,
    pub next_due_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_ms: Option<u64>,
    pub created_at_ms: u64,
}

fn schedules_file(data_dir: &Path) -> PathBuf {
    data_dir.join("schedules.json")
}

fn load_schedules_sync(data_dir: &Path) -> Vec<PersistedSchedule> {
    let path = schedules_file(data_dir);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_schedules_sync(data_dir: &Path, items: &[PersistedSchedule]) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("mkdir failed: {e}"))?;
    let path = schedules_file(data_dir);
    let tmp = data_dir.join("schedules.json.tmp");
    let json = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, json).map_err(|e| format!("write schedules failed: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename schedules failed: {e}"))
}

/// Lists persisted concierge schedules (optionally filtered by `soul_id`).
#[must_use]
pub fn list_persisted_schedules(data_dir: &Path, soul_id: Option<&str>) -> Vec<Value> {
    load_schedules_sync(data_dir)
        .into_iter()
        .filter(|s| soul_id.is_none_or(|sid| s.soul_id == sid))
        .filter_map(|s| serde_json::to_value(s).ok())
        .collect()
}

pub(super) async fn run_schedule_pump(owner: GatewayOwner, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
        }
        if *shutdown_rx.borrow() {
            break;
        }
        let now = owner.handle().clock().now();
        let now_ms = now.as_millis();
        let data_dir = owner.data_dir().to_path_buf();
        let mut items = tokio::task::spawn_blocking({
            let dir = data_dir.clone();
            move || load_schedules_sync(&dir)
        })
        .await
        .unwrap_or_default();
        let mut due_list: Vec<PersistedSchedule> = Vec::new();
        let mut changed = false;
        for item in &mut items {
            if item.status != "active" || now_ms < item.next_due_ms {
                continue;
            }
            due_list.push(item.clone());
            item.last_run_ms = Some(now_ms);
            if let Some(expr) = item.cron.as_deref() {
                if let Ok(next) = monoharness_core::next_cron_due_ms_with_tz(
                    expr,
                    now,
                    &item.timezone,
                    Some(monoharness_core::LocalCronMapper(
                        crate::runtime::jiff_cron_mapper,
                    )),
                ) {
                    item.next_due_ms = next.as_millis();
                } else {
                    item.next_due_ms = now_ms.saturating_add(3_600_000);
                }
            } else {
                item.status = "completed".to_owned();
            }
            changed = true;
        }
        if changed {
            let dir = data_dir.clone();
            let _ = tokio::task::spawn_blocking(move || save_schedules_sync(&dir, &items)).await;
        }
        for sched in due_list {
            let msg = format!(
                "[Scheduled: {}] {}",
                sched.label.as_deref().unwrap_or(&sched.id),
                sched.prompt
            );
            // Live bell (BUG-06): notify the web SSE bridge immediately so the
            // session bell lights up in every open chat without reload.
            owner.notify_schedule_fired(json!({
                "type": "schedule_fired",
                "kind": "schedule_fired",
                "soul_id": sched.soul_id,
                "place": sched.place,
                "schedule_id": sched.id,
                "label": sched.label,
                "prompt": sched.prompt,
                "next_due_ms": sched.next_due_ms,
                "fired_at_ms": now_ms,
            }));
            owner.notify_schedule_fired(json!({
                "type": "promise_alert",
                "soul_id": sched.soul_id,
                "place": sched.place,
                "schedule_id": sched.id,
                "label": sched.label,
                "fired_at_ms": now_ms,
            }));
            let _ = owner
                .turn_submit_to_soul(&msg, None, Some(&sched.place), None, &sched.soul_id)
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
    let tz = owner.config_snapshot().soul.timezone;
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
    let data_dir = owner.data_dir().to_path_buf();

    match action {
        "list" => {
            let soul_filter = req_non_empty_str(&args, "soul_id").map(ToOwned::to_owned);
            let dir = data_dir.clone();
            let items = tokio::task::spawn_blocking(move || load_schedules_sync(&dir))
                .await
                .unwrap_or_default();
            let filtered: Vec<PersistedSchedule> = items
                .into_iter()
                .filter(|s| soul_filter.as_deref().is_none_or(|sid| s.soul_id == sid))
                .collect();
            done(json!({ "ok": true, "action": "list", "schedules": filtered }))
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
                Some(raw_tz) => {
                    if jiff::tz::TimeZone::get(raw_tz).is_err() {
                        return refuse(
                            "INVALID_TIMEZONE",
                            json!({ "code": "INVALID_TIMEZONE", "timezone": raw_tz, "message": format!("invalid IANA timezone '{raw_tz}'") }),
                        );
                    }
                    raw_tz.to_owned()
                }
                None => soul_default_timezone(owner, &soul_id),
            };
            let place = req_non_empty_str(&args, "place")
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("web:{soul_id}:schedule"));
            let now = owner.handle().clock().now();
            let now_ms = now.as_millis();
            let cron = req_non_empty_str(&args, "cron").map(ToOwned::to_owned);
            let next_due_ms = if let Some(ref expr) = cron {
                match monoharness_core::validate_cron_expr(expr).and_then(|()| {
                    monoharness_core::next_cron_due_ms_with_tz(
                        expr,
                        now,
                        &tz,
                        Some(monoharness_core::LocalCronMapper(
                            crate::runtime::jiff_cron_mapper,
                        )),
                    )
                }) {
                    Ok(t) => t.as_millis(),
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
            } else if let Some(delay_s) = args.get("delay_secs").and_then(Value::as_u64) {
                now_ms.saturating_add(delay_s.saturating_mul(1_000))
            } else {
                return refuse(
                    "MISSING_SCHEDULE_TIME",
                    json!({ "code": "MISSING_SCHEDULE_TIME", "message": "provide 'cron', 'delay_secs', 'run_at', or 'run_at_ms'" }),
                );
            };
            let label = req_non_empty_str(&args, "label").map(ToOwned::to_owned);
            let mut items = tokio::task::spawn_blocking({
                let dir = data_dir.clone();
                move || load_schedules_sync(&dir)
            })
            .await
            .unwrap_or_default();
            let id = req_non_empty_str(&args, "schedule_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("sched-{}-{}", now_ms, items.len() + 1));
            if items.iter().any(|s| s.id == id) {
                return refuse(
                    "DUPLICATE_SCHEDULE_ID",
                    json!({ "code": "DUPLICATE_SCHEDULE_ID", "schedule_id": id }),
                );
            }
            let sched = PersistedSchedule {
                id,
                soul_id,
                place,
                prompt,
                label,
                cron,
                timezone: tz,
                status: "active".to_owned(),
                next_due_ms,
                last_run_ms: None,
                created_at_ms: now_ms,
            };
            items.push(sched.clone());
            let dir = data_dir.clone();
            match tokio::task::spawn_blocking(move || save_schedules_sync(&dir, &items)).await {
                Ok(Ok(())) => done(json!({ "ok": true, "action": "create", "schedule": sched })),
                Ok(Err(e)) => failed("IO_ERROR", e),
                Err(e) => failed("IO_ERROR", e.to_string()),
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
            let now = owner.handle().clock().now();
            let dir = data_dir.clone();
            let mut items = tokio::task::spawn_blocking(move || load_schedules_sync(&dir))
                .await
                .unwrap_or_default();
            let Some(pos) = items.iter().position(|s| s.id == id) else {
                return refuse(
                    "SCHEDULE_NOT_FOUND",
                    json!({ "code": "SCHEDULE_NOT_FOUND", "schedule_id": id }),
                );
            };
            let result_sched = if action == "delete" {
                items.remove(pos)
            } else {
                let s = &mut items[pos];
                if action == "pause" {
                    s.status = "paused".to_owned();
                } else {
                    s.status = "active".to_owned();
                    if let Some(expr) = s.cron.as_deref()
                        && let Ok(next) = monoharness_core::next_cron_due_ms_with_tz(
                            expr,
                            now,
                            &s.timezone,
                            Some(monoharness_core::LocalCronMapper(
                                crate::runtime::jiff_cron_mapper,
                            )),
                        )
                    {
                        s.next_due_ms = next.as_millis();
                    }
                }
                s.clone()
            };
            let dir = data_dir.clone();
            match tokio::task::spawn_blocking(move || save_schedules_sync(&dir, &items)).await {
                Ok(Ok(())) => done(json!({
                    "ok": true,
                    "action": action,
                    "schedule": result_sched,
                })),
                Ok(Err(e)) => failed("IO_ERROR", e),
                Err(e) => failed("IO_ERROR", e.to_string()),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["list", "create", "pause", "resume", "delete"],
                "message": format!("unknown schedule_manage action '{other}'"),
            }),
        ),
    }
}
