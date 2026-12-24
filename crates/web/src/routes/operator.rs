//! Operator routes: the TUI-parity surface backed by `GatewayOwner` and
//! `monoharness_gateway::governance::governance_call`, the same dispatch the owner admin
//! socket serves to the TUI/CLI.
use super::*;

async fn gov_call(state: &AppState, method: &str, params: Value) -> Response {
    match monoharness_gateway::governance::governance_call(&state.owner, method, &params).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `{soul_id}` params object when the query carries a non-empty soul.
fn soul_params(q: &Value) -> Value {
    match q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        Some(sid) => json!({ "soul_id": sid }),
        None => json!({}),
    }
}

/// Copies typed query params (integers parsed, the rest strings) for governance.
fn typed_query_params(q: &Value, keys: &[&str]) -> Value {
    let mut params = serde_json::Map::new();
    for key in keys {
        let Some(raw) = q.get(*key).and_then(Value::as_str) else {
            continue;
        };
        if let Ok(n) = raw.parse::<u64>() {
            params.insert((*key).to_owned(), json!(n));
        } else {
            params.insert((*key).to_owned(), json!(raw));
        }
    }
    Value::Object(params)
}

pub async fn usage_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match s.owner.usage_get_soul(soul_id) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn people_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    gov_call(&s, "people.list", soul_params(&q)).await
}

pub async fn person_abilities_handler(
    State(s): State<AppState>,
    Path(actor): Path<String>,
) -> Response {
    match s.owner.person_abilities(&actor) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `PATCH /api/people/{actor}/abilities` `{id, allowed}`.
pub async fn person_ability_set_handler(
    State(s): State<AppState>,
    Path(actor): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let (Some(id), Some(allowed)) = (body["id"].as_str(), body["allowed"].as_bool()) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_id_or_allowed");
    };
    match s.owner.set_person_ability(&actor, id, allowed).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn people_link_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    gov_call(&s, "links.initiate", body).await
}

/// `DELETE /api/people/links/{id}` where `id` is `"<body>:<account>"`, or
/// `?body=&account=` query params override the split.
pub async fn people_link_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let body_q = q
        .get("body")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    let account_q = q
        .get("account")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    let (body, account) = match (body_q, account_q) {
        (Some(b), Some(a)) => (b.to_owned(), a.to_owned()),
        _ => match id.split_once(':') {
            Some((b, a)) if !b.is_empty() && !a.is_empty() => (b.to_owned(), a.to_owned()),
            _ => return err_json(StatusCode::BAD_REQUEST, "invalid_link_id"),
        },
    };
    gov_call(
        &s,
        "links.unlink",
        json!({ "body": body, "account": account }),
    )
    .await
}

/// Epoch-ms -> ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`, civil-from-days).
pub(crate) fn iso_from_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let day_secs = secs % 86_400;
    let (hh, mm, ss) = (day_secs / 3600, (day_secs / 60) % 60, day_secs % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub async fn activity_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = typed_query_params(&q, &["limit", "since", "until"]);
    if let Some(sid) = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        params
            .as_object_mut()
            .expect("params object")
            .insert("soul_id".to_owned(), json!(sid));
    }
    match monoharness_gateway::governance::governance_call(&s.owner, "activity.list", &params).await
    {
        Ok(mut v) => {
            // Governance returns `{rows, total}`; the WebUI reads an
            // `activity`/`items` array, so alias the rows (otherwise the
            // Activity log always renders empty) and enrich each row with
            // the id/type/timestamp fields the UI displays.
            if let Some(rows) = v.get("rows").and_then(Value::as_array).cloned() {
                let mut enriched = Vec::with_capacity(rows.len());
                for row in &rows {
                    let mut row = row.clone();
                    if let Some(obj) = row.as_object_mut() {
                        let outcome = obj
                            .get("outcome")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if !obj.contains_key("id")
                            && let Some(trace) = obj.get("trace").cloned()
                        {
                            obj.insert("id".to_owned(), trace);
                        }
                        if let Some(ts) = obj.get("timestamp_ms").and_then(Value::as_u64) {
                            let iso = iso_from_ms(ts);
                            obj.entry("timestamp".to_owned())
                                .or_insert_with(|| json!(iso));
                            obj.entry("created_at".to_owned())
                                .or_insert_with(|| json!(iso));
                        }
                        obj.entry("type".to_owned())
                            .or_insert_with(|| json!(outcome));
                        obj.entry("kind".to_owned())
                            .or_insert_with(|| json!(outcome));
                    }
                    enriched.push(row);
                }
                v["activity"] = json!(enriched);
                v["items"] = v["activity"].clone();
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn events_query_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = typed_query_params(
        &q,
        &[
            "limit", "cursor", "since", "until", "place", "source", "kind", "trace", "soul_id",
        ],
    );
    // `kind`/`place` etc. stay strings; integer keys were parsed above only
    // when numeric, which governance accepts for its u64 params.
    if params.as_object().is_none() {
        params = json!({});
    }
    gov_call(&s, "events.query", params).await
}

pub async fn event_explain_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<u64>() else {
        return err_json(StatusCode::BAD_REQUEST, "invalid_event_id");
    };
    gov_call(&s, "events.explain", json!({ "id": id })).await
}

pub async fn policy_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    gov_call(&s, "policy.get", soul_params(&q)).await
}

/// Blocking writability probe for the doctor handler: always run via
/// `spawn_blocking` so the executor threads are never stalled on disk I/O.
fn probe_data_dir_writable(probe: &std::path::Path) -> bool {
    let writable = std::fs::write(probe, b"ok").is_ok();
    let _ = std::fs::remove_file(probe);
    writable
}

fn doctor_row(name: &str, status: &str, detail: String, hint: &str) -> Value {
    json!({ "name": name, "status": status, "detail": detail, "hint": hint })
}

/// `GET /api/doctor`: structured, model-call-free health checks mirroring
/// the TUI `/doctor` surface (gateway, provider, plugins, data dir, souls).
pub async fn doctor_handler(State(s): State<AppState>) -> Response {
    let mut checks = Vec::new();
    checks.push(doctor_row(
        "gateway",
        "pass",
        format!("gateway online (web {})", env!("CARGO_PKG_VERSION")),
        "",
    ));
    match s.owner.providers_list() {
        Ok(list) => {
            let current = list
                .get("current")
                .and_then(|c| c.get("provider"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let configured = !needs_setup_from_providers_list(&list);
            if configured {
                let detail = if current.is_empty() {
                    "provider credentials configured (env/secrets)".to_owned()
                } else {
                    format!("provider '{current}' configured")
                };
                checks.push(doctor_row("providers", "pass", detail, ""));
            } else {
                checks.push(doctor_row(
                    "providers",
                    "fail",
                    "no selected model can answer".to_owned(),
                    "connect an account and select a model in Settings",
                ));
            }
        }
        Err(e) => checks.push(doctor_row(
            "providers",
            "fail",
            e.message,
            "check gateway config",
        )),
    }
    let plugins = s.owner.plugins_list();
    let rows = plugins
        .get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let running = rows
        .iter()
        .filter(|p| p.get("state").and_then(Value::as_str) == Some("running"))
        .count();
    let degraded = rows
        .iter()
        .filter(|p| {
            matches!(
                p.get("state").and_then(Value::as_str),
                Some("failed" | "needs_setup" | "backing_off")
            )
        })
        .count();
    checks.push(doctor_row(
        "plugins",
        if degraded == 0 { "pass" } else { "fail" },
        format!("{running}/{} plugins running", rows.len()),
        if degraded == 0 {
            ""
        } else {
            "open Plugins and restart the degraded plugin"
        },
    ));
    let probe = s.data_dir.join(format!(
        ".doctor-probe-{}",
        &crate::auth::random_hex_32()[..8]
    ));
    let writable = tokio::task::spawn_blocking(move || probe_data_dir_writable(&probe))
        .await
        .unwrap_or(false);
    checks.push(if writable {
        doctor_row(
            "data_dir",
            "pass",
            format!("{} writable", s.data_dir.display()),
            "",
        )
    } else {
        doctor_row(
            "data_dir",
            "fail",
            format!("{} not writable", s.data_dir.display()),
            "check the data directory permissions",
        )
    });
    match s.owner.souls_list() {
        Ok(list) => {
            let n = list
                .get("souls")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            checks.push(doctor_row(
                "souls",
                "pass",
                format!("{n} soul(s) registered"),
                "",
            ));
        }
        Err(e) => checks.push(doctor_row(
            "souls",
            "fail",
            e.message,
            "check the soul registry",
        )),
    }
    let ok = checks
        .iter()
        .all(|c| c.get("status").and_then(Value::as_str) != Some("fail"));
    ok_json(json!({ "ok": ok, "checks": checks }))
}

pub async fn rbac_get_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let params = soul_params(&q);
    match monoharness_gateway::governance::governance_call(&s.owner, "rbac.get", &params).await {
        Ok(mut v) => {
            let rbac = v.get("rbac").cloned().unwrap_or(Value::Null);
            let keys = |key: &str| -> Vec<String> {
                rbac.get(key)
                    .and_then(Value::as_object)
                    .map_or_else(Vec::new, |m| m.keys().cloned().collect())
            };
            let plugin_ids: Vec<String> = s
                .owner
                .effective_plugins()
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect();
            let permission_bases = keys("permission_bases");
            v["roles"] = json!(keys("roles"));
            v["actors"] = json!(keys("actor_roles"));
            v["places"] = json!(keys("places"));
            v["permission_bases"] = json!(permission_bases);
            v["domains"] = json!({
                "core": permission_bases,
                "plugins": plugin_ids,
                "custom": permission_bases,
            });
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

/// Translates an `RbacConfig`-shaped JSON object (as returned by
/// `GET /api/rbac`) into the gateway TOML config sections the parser
/// actually reads: `[roles]` (+`fallback`), `[places]`,
/// `[permission_bases]`, and `[[persons]]` roles for `actor_roles`.
/// Returns a `config.apply` patch, or an error message.
fn rbac_config_patch(state: &AppState, rbac: &Value) -> Result<Value, String> {
    let mut patch = serde_json::Map::new();
    let mut roles_tbl = serde_json::Map::new();
    if let Some(fallback) = rbac.get("fallback_role") {
        roles_tbl.insert("fallback".to_owned(), fallback.clone());
    }
    if let Some(roles) = rbac.get("roles").and_then(Value::as_object) {
        for (name, def) in roles {
            if name == "fallback" {
                roles_tbl
                    .entry("fallback".to_owned())
                    .or_insert_with(|| def.clone());
                continue;
            }
            let Some(def) = def.as_object() else {
                return Err(format!("role '{name}' must be an object"));
            };
            let mut out = serde_json::Map::new();
            for field in [
                "base", "allow", "deny", "approval", "label", "context", "settings",
            ] {
                if let Some(v) = def.get(field) {
                    out.insert(field.to_owned(), v.clone());
                }
            }
            roles_tbl.insert(name.clone(), Value::Object(out));
        }
    }
    if !roles_tbl.is_empty() {
        patch.insert("roles".to_owned(), Value::Object(roles_tbl));
    }
    for section in ["places", "permission_bases"] {
        if let Some(v) = rbac.get(section) {
            if !v.is_object() && !v.is_null() {
                return Err(format!("rbac.{section} must be an object"));
            }
            patch.insert(section.to_owned(), v.clone());
        }
    }
    if let Some(actor_roles) = rbac.get("actor_roles").and_then(Value::as_object) {
        let known_persons = state.owner.persons();
        // PersonMappingConfig is Deserialize-only; project the fields the
        // `[[person]]` parser reads.
        let mut persons: Vec<Value> = known_persons
            .iter()
            .map(|p| {
                json!({
                    "actor_id": p.actor_id.as_str(),
                    "name": p.name,
                    "owner": p.is_owner,
                    "accounts": p
                        .accounts
                        .iter()
                        .map(|a| json!({ "body_id": a.body_id.as_str(), "account_id": a.account_id }))
                        .collect::<Vec<_>>(),
                    "roles": p.roles,
                })
            })
            .collect();
        for (actor, roles) in actor_roles {
            let Some(row) = persons
                .iter_mut()
                .find(|p| p.get("actor_id").and_then(Value::as_str) == Some(actor.as_str()))
            else {
                return Err(format!("unknown actor '{actor}' in actor_roles"));
            };
            row.as_object_mut()
                .expect("person object")
                .insert("roles".to_owned(), roles.clone());
        }
        patch.insert("person".to_owned(), Value::Array(persons));
    }
    Ok(Value::Object(patch))
}

/// `PATCH /api/rbac`: body is the RBAC object (or `{rbac: {...}}`). Default
/// soul applies through the live gateway config sections; other souls
/// through their registry config patch (epoch-checked in the gateway).
pub async fn rbac_patch_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    let rbac = body.get("rbac").cloned().unwrap_or_else(|| body.clone());
    if !rbac.is_object() {
        return err_json(StatusCode::BAD_REQUEST, "rbac_must_be_object");
    }
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match soul_id {
        None | Some(DEFAULT_SOUL_ID) => match rbac_config_patch(&s, &rbac) {
            Ok(patch) => match s.owner.config_apply(&patch).await {
                Ok(report) => ok_json(json!({ "ok": true, "reload": report })),
                Err(e) => admin_err(&e),
            },
            Err(msg) => err_json(StatusCode::BAD_REQUEST, &msg),
        },
        Some(sid) => {
            let current = match s.owner.souls_get(&json!({ "soul_id": sid })) {
                Ok(v) => v,
                Err(e) => return admin_err(&e),
            };
            let epoch = current.get("epoch").and_then(Value::as_u64).unwrap_or(0);
            let params = json!({
                "soul_id": sid,
                "expected_epoch": epoch,
                "config_patch": { "rbac": rbac },
            });
            match s.owner.souls_update(&params).await {
                Ok(v) => ok_json(json!({ "ok": true, "soul": v })),
                Err(e) => admin_err(&e),
            }
        }
    }
}

/// `POST /api/souls/{id}/reset`: typed-confirmation memory reset through the
/// gateway `memory.forget` primitive (the same erasure the TUI `/reset`
/// runs): `soft` erases only owner-linked actors (`scope=yours`), `hard`
/// erases every stored actor (`scope=all`). The soul id scopes/validates
/// the request; the underlying store scrub is gateway-wide by design.
pub async fn soul_reset_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if body.get("confirm").and_then(Value::as_bool) != Some(true) {
        return err_json(StatusCode::BAD_REQUEST, "confirm_required");
    }
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
    if mode != "soft" && mode != "hard" {
        return err_json(StatusCode::BAD_REQUEST, "invalid_mode");
    }
    if s.owner.souls_get(&json!({ "soul_id": id })).is_err() {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let (scope, confirmation) = if mode == "hard" {
        ("all", "RESET")
    } else {
        ("yours", "YOUR DATA")
    };
    let params = json!({ "scope": scope, "confirmation": confirmation, "soul_id": id });
    match monoharness_gateway::governance::governance_call(&s.owner, "memory.forget", &params).await
    {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("soul_id".to_owned(), json!(id));
                obj.insert("mode".to_owned(), json!(mode));
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

/// `GET /api/update/check`: current version plus update-availability info.
/// The web layer never fetches the network on a GET; availability reports
/// `unchecked` honestly until an explicit updater runs.
pub async fn update_check_handler(State(_s): State<AppState>) -> Response {
    ok_json(json!({
        "current_version": env!("CARGO_PKG_VERSION"),
        "latest_version": Value::Null,
        "update_available": false,
        "checked": false,
        "repository": "AMQStudio/MonoHarness",
        "releases_url": "https://github.com/AMQStudio/MonoHarness/releases",
    }))
}
