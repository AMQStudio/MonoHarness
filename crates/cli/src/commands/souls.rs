use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use monoharness_core::Store;
use monoharness_gateway::user_memory::{USER_MEMORY_CATEGORIES, UserFact, UserMemoryStore};
use monoharness_gateway::{
    AdminClient, Clock, GatewayConfig, SoulRegistry, SystemClock, admin_socket_path,
};
use monoharness_protocol::{ActorId, Time};
use monoharness_store::{SegmentedStore, StoreConfig};
use serde_json::{Map, Value, json};

use crate::common::{load_paths, write_json_pretty};
use crate::{
    DelegationsArgs, DelegationsSubcommand, SoulsArgs, SoulsSubcommand, UserMemoryArgs,
    UserMemorySubcommand,
};

static CLI_IDEM_SEQ: AtomicU64 = AtomicU64::new(1);

fn mint_idem(prefix: &str, now_ms: u64) -> String {
    let n = CLI_IDEM_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("cli-{prefix}-{now_ms}-{n}")
}

fn load_registry_ctx(
    config_opt: Option<&Path>,
) -> Result<(Option<GatewayConfig>, std::path::PathBuf, u64), String> {
    let (cfg, paths) = load_paths(config_opt)?;
    let now_ms = SystemClock::new().now().as_millis();
    Ok((cfg, paths.data_dir, now_ms))
}

fn open_registry(cfg: Option<&GatewayConfig>, data_dir: &Path, now_ms: u64) -> SoulRegistry {
    let default_name = cfg
        .map(|c| c.soul.name.clone())
        .unwrap_or_else(|| "Mono".to_owned());
    let owner = cfg
        .and_then(|c| c.persons.iter().find(|p| p.is_owner))
        .map(|p| p.actor_id.as_str().to_owned())
        .unwrap_or_else(|| "owner".to_owned());
    SoulRegistry::load(data_dir, &default_name, &owner, now_ms)
}

/// Calls the running gateway over `<data_dir>/gateway.sock` when available. Returns `None` if
/// no daemon socket exists or the socket refuses connection (stale file), allowing offline fallback.
fn try_daemon_rpc(data_dir: &Path, method: &str, params: Value) -> Option<Result<Value, String>> {
    let sock = admin_socket_path(data_dir);
    if !sock.exists() {
        return None;
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => return Some(Err(format!("failed to create tokio runtime: {e}"))),
    };
    let data_dir_owned = data_dir.to_path_buf();
    let method_owned = method.to_owned();
    rt.block_on(async move {
        let Ok(mut client) = AdminClient::connect(&data_dir_owned).await else {
            return None;
        };
        Some(
            client
                .call(&method_owned, params)
                .await
                .map_err(|e| format!("{} (code {})", e.message, e.code)),
        )
    })
}

fn build_config_patch(
    model: Option<String>,
    provider: Option<String>,
    language: Option<String>,
    timezone: Option<String>,
    display_name: Option<&str>,
    config_json: Option<String>,
) -> Result<Option<Value>, String> {
    let mut patch = match config_json {
        Some(raw) => {
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid --config-json JSON: {e}"))?;
            match parsed {
                Value::Object(m) => m,
                _ => return Err("--config-json must be a JSON object".to_owned()),
            }
        }
        None => Map::new(),
    };

    if model.is_some() || provider.is_some() {
        let mut model_obj = patch
            .get("model")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(m) = model {
            model_obj.insert("model".to_owned(), Value::String(m));
        }
        if let Some(p) = provider {
            model_obj.insert("provider".to_owned(), Value::String(p));
        }
        patch.insert("model".to_owned(), Value::Object(model_obj));
    }

    if language.is_some() || timezone.is_some() || display_name.is_some() {
        let mut soul_obj = patch
            .get("soul")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(l) = language {
            soul_obj.insert("language".to_owned(), Value::String(l));
        }
        if let Some(tz) = timezone {
            soul_obj.insert("timezone".to_owned(), Value::String(tz));
        }
        if let Some(dn) = display_name {
            soul_obj.insert("name".to_owned(), Value::String(dn.to_owned()));
        }
        patch.insert("soul".to_owned(), Value::Object(soul_obj));
    }

    Ok((!patch.is_empty()).then_some(Value::Object(patch)))
}

pub fn cmd_souls(
    config_opt: Option<&Path>,
    json_mode: bool,
    args: SoulsArgs,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let (cfg, data_dir, now_ms) = load_registry_ctx(config_opt)?;
    let val = match args.action {
        SoulsSubcommand::List => {
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.list", json!({})) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .list_value()
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Get { soul_id } => {
            let params = json!({ "soul_id": soul_id });
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.get", params) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .get_value(&soul_id)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Create {
            soul_id,
            display_name,
            model,
            provider,
            language,
            timezone,
            config_json,
            idempotency_key,
            grant_id,
            approval_id,
        } => {
            let config_patch = build_config_patch(
                model,
                provider,
                language,
                timezone,
                display_name.as_deref(),
                config_json,
            )?;
            let mut params = Map::new();
            params.insert(
                "idempotency_key".to_owned(),
                Value::String(idempotency_key.unwrap_or_else(|| mint_idem("soul-create", now_ms))),
            );
            if let Some(sid) = soul_id {
                params.insert("soul_id".to_owned(), Value::String(sid));
            }
            if let Some(dn) = display_name {
                params.insert("display_name".to_owned(), Value::String(dn));
            }
            if let Some(cp) = config_patch {
                params.insert("config_patch".to_owned(), cp);
            }
            if let Some(g) = grant_id {
                params.insert("grant_id".to_owned(), Value::String(g));
            }
            if let Some(a) = approval_id {
                params.insert("approval_id".to_owned(), Value::String(a));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.create", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .create_soul(&pv, "owner", true, now_ms)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Update {
            soul_id,
            expected_epoch,
            display_name,
            model,
            provider,
            language,
            timezone,
            config_json,
            idempotency_key,
            grant_id,
            approval_id,
        } => {
            let config_patch = build_config_patch(
                model,
                provider,
                language,
                timezone,
                display_name.as_deref(),
                config_json,
            )?;
            let resolved_epoch = match expected_epoch {
                Some(e) => e,
                None => {
                    let cur = if let Some(res) =
                        try_daemon_rpc(&data_dir, "souls.get", json!({ "soul_id": soul_id }))
                    {
                        res?
                    } else {
                        open_registry(cfg.as_ref(), &data_dir, now_ms)
                            .get_value(&soul_id)
                            .map_err(|e| e.message)?
                    };
                    cur.get("epoch")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| format!("missing epoch for soul '{soul_id}'"))?
                }
            };
            let mut params = Map::new();
            params.insert("soul_id".to_owned(), Value::String(soul_id));
            params.insert("expected_epoch".to_owned(), json!(resolved_epoch));
            params.insert(
                "idempotency_key".to_owned(),
                Value::String(idempotency_key.unwrap_or_else(|| mint_idem("soul-update", now_ms))),
            );
            if let Some(dn) = display_name {
                params.insert("display_name".to_owned(), Value::String(dn));
            }
            if let Some(cp) = config_patch {
                params.insert("config_patch".to_owned(), cp);
            }
            if let Some(g) = grant_id {
                params.insert("grant_id".to_owned(), Value::String(g));
            }
            if let Some(a) = approval_id {
                params.insert("approval_id".to_owned(), Value::String(a));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.update", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .update_soul(&pv, "owner", true, now_ms)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Delete {
            soul_id,
            expected_epoch,
            grant_id,
            approval_id,
        } => {
            let resolved_epoch = match expected_epoch {
                Some(e) => e,
                None => {
                    let cur = if let Some(res) =
                        try_daemon_rpc(&data_dir, "souls.get", json!({ "soul_id": soul_id }))
                    {
                        res?
                    } else {
                        open_registry(cfg.as_ref(), &data_dir, now_ms)
                            .get_value(&soul_id)
                            .map_err(|e| e.message)?
                    };
                    cur.get("epoch")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| format!("missing epoch for soul '{soul_id}'"))?
                }
            };
            let mut params = Map::new();
            params.insert("soul_id".to_owned(), Value::String(soul_id));
            params.insert("expected_epoch".to_owned(), json!(resolved_epoch));
            if let Some(g) = grant_id {
                params.insert("grant_id".to_owned(), Value::String(g));
            }
            if let Some(a) = approval_id {
                params.insert("approval_id".to_owned(), Value::String(a));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.delete", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .delete_soul(&pv, "owner", true, now_ms)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Grant {
            bot_soul_id,
            ops,
            max_creates,
            rate_per_hour,
            expires_hours,
        } => {
            let operations: Vec<String> = ops
                .into_iter()
                .flat_map(|s| {
                    s.split(',')
                        .map(str::trim)
                        .map(ToOwned::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|s| !s.is_empty())
                .collect();
            if operations.is_empty() {
                return Err(
                    "at least one --ops capability (e.g. souls.create) is required".to_owned(),
                );
            }
            let expires_at_ms =
                now_ms.saturating_add(expires_hours.max(1).saturating_mul(3_600_000));
            let pv = json!({
                "bot_soul_id": bot_soul_id,
                "operations": operations,
                "max_creates": max_creates,
                "rate_per_hour": rate_per_hour,
                "expires_at_ms": expires_at_ms,
            });
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.grant", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .issue_grant(&pv, "owner", now_ms)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Revoke { grant_id } => {
            let pv = json!({ "grant_id": grant_id });
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.grant_revoke", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .revoke_grant(&pv, "owner", now_ms)
                    .map_err(|e| e.message)?
            }
        }
        SoulsSubcommand::Grants => {
            if let Some(res) = try_daemon_rpc(&data_dir, "souls.grant_list", json!({})) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .grant_list_value()
                    .map_err(|e| e.message)?
            }
        }
    };

    if json_mode {
        write_json_pretty(out, &val)?;
    } else if let Some(arr) = val.get("souls").and_then(Value::as_array) {
        for s in arr {
            let sid = s.get("soul_id").and_then(Value::as_str).unwrap_or("");
            let dn = s.get("display_name").and_then(Value::as_str).unwrap_or("");
            let st = s.get("state").and_then(Value::as_str).unwrap_or("");
            let ep = s.get("epoch").and_then(Value::as_u64).unwrap_or(0);
            writeln!(out, "{sid:<16} {dn:<20} state={st} epoch={ep}").map_err(|e| e.to_string())?;
        }
    } else if let Some(arr) = val.get("grants").and_then(Value::as_array) {
        if arr.is_empty() {
            writeln!(out, "No grants.").map_err(|e| e.to_string())?;
        }
        for g in arr {
            let gid = g.get("grant_id").and_then(Value::as_str).unwrap_or("");
            let bot = g.get("bot_soul_id").and_then(Value::as_str).unwrap_or("");
            let rev = g.get("revoked").and_then(Value::as_bool).unwrap_or(false);
            writeln!(out, "{gid:<18} bot={bot:<16} revoked={rev}").map_err(|e| e.to_string())?;
        }
    } else {
        write_json_pretty(out, &val)?;
    }
    Ok(0)
}

pub fn cmd_delegations(
    config_opt: Option<&Path>,
    json_mode: bool,
    args: DelegationsArgs,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let (cfg, data_dir, now_ms) = load_registry_ctx(config_opt)?;
    let val = match args.action {
        DelegationsSubcommand::List { soul_id, limit } => {
            let mut pv = json!({ "limit": limit });
            if let Some(sid) = soul_id {
                pv["soul_id"] = Value::String(sid);
            }
            if let Some(res) = try_daemon_rpc(&data_dir, "delegations.list", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .list_tasks(&pv, "owner")
                    .map_err(|e| e.message)?
            }
        }
        DelegationsSubcommand::Get { task_id } => {
            let pv = json!({ "task_id": task_id });
            if let Some(res) = try_daemon_rpc(&data_dir, "delegations.get", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .get_task(&pv, "owner")
                    .map_err(|e| e.message)?
            }
        }
        DelegationsSubcommand::Submit {
            sender,
            target,
            text,
            idempotency_key,
            grant_id,
            approval_id,
            reply_to,
        } => {
            let mut params = Map::new();
            params.insert("sender_soul_id".to_owned(), Value::String(sender));
            params.insert("target_soul_id".to_owned(), Value::String(target));
            params.insert("text".to_owned(), Value::String(text));
            params.insert(
                "idempotency_key".to_owned(),
                Value::String(idempotency_key.unwrap_or_else(|| mint_idem("del-submit", now_ms))),
            );
            if let Some(g) = grant_id {
                params.insert("grant_id".to_owned(), Value::String(g));
            }
            if let Some(a) = approval_id {
                params.insert("approval_id".to_owned(), Value::String(a));
            }
            if let Some(r) = reply_to {
                params.insert("reply_to_task_id".to_owned(), Value::String(r));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "delegations.submit", pv.clone()) {
                res?
            } else {
                let (task, _) = open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .submit_delegation(&pv, "owner", now_ms)
                    .map_err(|e| e.message)?;
                serde_json::to_value(task).map_err(|e| e.to_string())?
            }
        }
        DelegationsSubcommand::Cancel { task_id } => {
            let pv = json!({ "task_id": task_id });
            if let Some(res) = try_daemon_rpc(&data_dir, "delegations.cancel", pv.clone()) {
                res?
            } else {
                open_registry(cfg.as_ref(), &data_dir, now_ms)
                    .cancel_task(&pv, "owner", now_ms)
                    .map_err(|e| e.message)?
            }
        }
    };

    if json_mode {
        write_json_pretty(out, &val)?;
    } else if let Some(arr) = val.get("tasks").and_then(Value::as_array) {
        if arr.is_empty() {
            writeln!(out, "No delegation tasks.").map_err(|e| e.to_string())?;
        }
        for t in arr {
            let tid = t.get("task_id").and_then(Value::as_str).unwrap_or("");
            let s = t
                .get("sender_soul_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let r = t
                .get("receiver_soul_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let st = t.get("state").and_then(Value::as_str).unwrap_or("");
            writeln!(out, "{tid:<16} {s} -> {r} [{st}]").map_err(|e| e.to_string())?;
        }
    } else {
        write_json_pretty(out, &val)?;
    }
    Ok(0)
}

pub fn cmd_user_memory(
    config_opt: Option<&Path>,
    json_mode: bool,
    args: UserMemoryArgs,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let (cfg, data_dir, now_ms) = load_registry_ctx(config_opt)?;
    let val = match args.action {
        UserMemorySubcommand::List {
            person_id,
            categories,
        } => {
            let mut params = Map::new();
            if let Some(ref pid) = person_id {
                params.insert("person_id".to_owned(), Value::String(pid.clone()));
            }
            if !categories.is_empty() {
                params.insert("categories".to_owned(), json!(categories));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "user_memory.list", pv) {
                res?
            } else {
                let um = UserMemoryStore::open(&data_dir)?;
                let cats_opt = (!categories.is_empty()).then_some(categories.as_slice());
                let facts = um.all_facts(person_id.as_deref(), cats_opt);
                json!({ "facts": facts })
            }
        }
        UserMemorySubcommand::Record {
            person_id,
            category,
            key,
            text,
            origin_soul_id,
        } => {
            if !USER_MEMORY_CATEGORIES.contains(&category.as_str()) {
                return Err(format!(
                    "unknown user memory category '{category}' (expected one of: {})",
                    USER_MEMORY_CATEGORIES.join(", ")
                ));
            }
            let mut params = Map::new();
            params.insert("person_id".to_owned(), Value::String(person_id.clone()));
            params.insert("category".to_owned(), Value::String(category.clone()));
            params.insert("text".to_owned(), Value::String(text.clone()));
            params.insert(
                "origin_soul_id".to_owned(),
                Value::String(origin_soul_id.clone()),
            );
            if let Some(ref k) = key {
                params.insert("key".to_owned(), Value::String(k.clone()));
            }
            let pv = Value::Object(params);
            if let Some(res) = try_daemon_rpc(&data_dir, "user_memory.record", pv) {
                res?
            } else {
                if origin_soul_id != monoharness_gateway::souls::DEFAULT_SOUL_ID {
                    let reg = SoulRegistry::load_readonly(&data_dir);
                    let valid = reg
                        .soul_record(&origin_soul_id)
                        .is_some_and(|r| r.state == "registered" || r.state == "active");
                    if !valid {
                        return Err(format!("soul not found: {origin_soul_id}"));
                    }
                }
                let um = UserMemoryStore::open(&data_dir)?;
                um.record(&UserFact {
                    person_id,
                    category,
                    key,
                    text,
                    origin_soul_id,
                    source_event_id: None,
                    created_ms: now_ms,
                })?;
                json!({ "ok": true })
            }
        }
        UserMemorySubcommand::Forget { person_id, reason } => {
            if let Some(res) = try_daemon_rpc(&data_dir, "people.list", json!({})) {
                let people = res?;
                let confirmation = people
                    .get("configured_persons")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|p| {
                            p.get("actor_id").and_then(Value::as_str) == Some(person_id.as_str())
                        })
                    })
                    .and_then(|p| {
                        p.get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| p.get("actor_id").and_then(Value::as_str))
                    })
                    .map(ToOwned::to_owned);
                // Unconfigured/ad-hoc actors (e.g. the synthetic web owner
                // `per_owner` on a default install with no [[person]]) are
                // valid live forget targets; the gateway resolves their scope
                // ad-hoc with the actor id itself as confirmation, matching
                // the offline path below.
                let confirmation = confirmation.unwrap_or_else(|| person_id.clone());
                try_daemon_rpc(
                    &data_dir,
                    "memory.forget",
                    json!({
                        "scope": "person",
                        "person_id": person_id,
                        "confirmation": confirmation,
                    }),
                )
                .ok_or_else(|| "gateway socket disconnected before memory.forget".to_owned())??
            } else {
                let mut actors = vec![ActorId::new(&person_id)];
                if let Some(ref c) = cfg
                    && let Some(p) = c.persons.iter().find(|p| p.actor_id.as_str() == person_id)
                {
                    for acc in &p.accounts {
                        let a = ActorId::new(&acc.account_id);
                        if !actors.contains(&a) {
                            actors.push(a);
                        }
                    }
                }
                let now = Time::from_millis(now_ms);
                let mut erased = 0usize;
                let mut byte_scan_clean = true;

                if data_dir.join("hot.db").is_file() {
                    let mut store = SegmentedStore::open(StoreConfig::new(data_dir.clone()))
                        .map_err(|e| format!("failed to open default store: {e}"))?;
                    let report = store
                        .hard_forget_actors(&actors, &reason, now)
                        .map_err(|e| format!("default store hard_forget failed: {e}"))?;
                    erased += report.erased_event_ids.len();
                    byte_scan_clean &= report.byte_scan_clean;
                }

                let souls_dir = data_dir.join("souls");
                if let Ok(entries) = std::fs::read_dir(&souls_dir) {
                    for entry in entries.flatten() {
                        let dir = entry.path();
                        if !dir.is_dir() || !dir.join("hot.db").is_file() {
                            continue;
                        }
                        let mut store = SegmentedStore::open(StoreConfig::new(dir.clone()))
                            .map_err(|e| {
                                format!("failed to open soul store '{}': {e}", dir.display())
                            })?;
                        let report = store
                            .hard_forget_actors(&actors, &reason, now)
                            .map_err(|e| format!("soul store hard_forget failed: {e}"))?;
                        erased += report.erased_event_ids.len();
                        byte_scan_clean &= report.byte_scan_clean;
                    }
                }

                let um = UserMemoryStore::open(&data_dir)?;
                let um_report = um.hard_forget_actors(&actors, &reason, now)?;
                erased += um_report.erased_event_ids.len();
                byte_scan_clean &= um_report.byte_scan_clean;

                json!({
                    "ok": true,
                    "person_id": person_id,
                    "erased_events": erased,
                    "byte_scan_clean": byte_scan_clean,
                })
            }
        }
    };

    if json_mode {
        write_json_pretty(out, &val)?;
    } else if let Some(arr) = val.get("facts").and_then(Value::as_array) {
        if arr.is_empty() {
            writeln!(out, "No shared user memory facts.").map_err(|e| e.to_string())?;
        }
        for f in arr {
            let pid = f.get("person_id").and_then(Value::as_str).unwrap_or("");
            let cat = f.get("category").and_then(Value::as_str).unwrap_or("");
            let orig = f
                .get("origin_soul_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = f.get("text").and_then(Value::as_str).unwrap_or("");
            writeln!(out, "[{pid} · {cat} · via {orig}] {text}").map_err(|e| e.to_string())?;
        }
    } else {
        write_json_pretty(out, &val)?;
    }
    Ok(0)
}
