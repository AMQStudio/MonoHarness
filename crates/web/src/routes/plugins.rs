//! Plugin list, marketplace, install, lifecycle, config and pairing routes.
use super::*;

/// Honest wire status for a plugin: `"running"` only with evidence (a live
/// pid or a connected body), `"error"` for failed/needs-setup states and
/// for a `running` claim without evidence, `"stopped"` otherwise.
pub(super) fn plugin_status(state: &str, pid: Option<u32>, body_connected: bool) -> &'static str {
    match state {
        "running" if pid.is_some() || body_connected => "running",
        "running" => "error",
        "failed" | "needs_setup" => "error",
        "running_elsewhere" => "running",
        _ => "stopped",
    }
}

/// A string field of `obj`, trimmed, when it is present and not blank.
pub(super) fn trimmed_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let value = obj.get(key).and_then(Value::as_str).map(str::trim);
    value.filter(|v| !v.is_empty()).map(ToOwned::to_owned)
}

fn enrich_web_plugin_entry(s: &AppState, obj: &mut serde_json::Map<String, Value>) {
    let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
        return;
    };
    let manifest = crate::plugin_ui::resolve_plugin_manifest_in_state(s, &id);
    let existing_display = trimmed_str(obj, "display_name");
    let fallback_humanized = monoharness_gateway::friendly_plugin_label(&id, None);
    let resolved_display = match (
        existing_display,
        manifest.as_ref().and_then(|m| m.display_name.as_ref()),
    ) {
        (Some(existing), Some(m_name)) if existing == fallback_humanized => m_name.clone(),
        (Some(existing), _) => existing,
        (None, Some(m_name)) => m_name.clone(),
        (None, None) => fallback_humanized,
    };
    obj.insert("display_name".to_owned(), Value::String(resolved_display));

    let visual = crate::plugin_ui::resolve_plugin_visual_in_state(s, &id);
    let has_file_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    let has_icon = has_file_icon || visual.icon_svg.is_some();
    obj.insert("has_icon".to_owned(), Value::Bool(has_icon));
    let icon_url = has_icon.then(|| format!("/api/plugins/{id}/icon"));
    obj.insert("icon_url".to_owned(), json!(icon_url));
    if !obj.contains_key("icon_svg") || obj.get("icon_svg").is_some_and(Value::is_null) {
        obj.insert("icon_svg".to_owned(), json!(visual.icon_svg));
    }
    obj.insert(
        "assistant_scope".to_owned(),
        Value::String(visual.assistant_scope.as_str().to_owned()),
    );
    if !visual.config_schema.is_empty()
        || !obj.contains_key("config_schema")
        || obj
            .get("config_schema")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        obj.insert("config_schema".to_owned(), json!(visual.config_schema));
    }
    if !visual.capability_meta.is_empty()
        || !obj.contains_key("capability_meta")
        || obj
            .get("capability_meta")
            .and_then(Value::as_object)
            .is_some_and(serde_json::Map::is_empty)
    {
        obj.insert("capability_meta".to_owned(), json!(visual.capability_meta));
    }
    let managed = s.owner.is_plugin_managed(&id);
    obj.entry("managed".to_owned())
        .or_insert(Value::Bool(managed));
    obj.entry("runtime_managed_lifecycle".to_owned())
        .or_insert(Value::Bool(false));
    let info = s.owner.supervisor().info(&id);
    let state = obj
        .get("state")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| info.as_ref().map(|i| i.state.as_str().to_owned()))
        .unwrap_or_default();
    let body_connected = info.as_ref().is_some_and(|i| {
        i.body_id.as_ref().is_some_and(|bid| {
            s.owner
                .handle()
                .router()
                .is_body_connected(&monoharness_protocol::BodyId::new(bid))
        })
    });
    let pid = info.as_ref().and_then(|i| i.pid);
    obj.insert(
        "status".to_owned(),
        Value::String(plugin_status(&state, pid, body_connected).to_owned()),
    );
    // Generic pairing capability signal (no product hardcoding): any plugin
    // whose supervisor `needs` includes `pairing` gets the pairing UI.
    let needs: Vec<String> = info.as_ref().map_or_else(Vec::new, |i| i.needs.clone());
    obj.insert("needs".to_owned(), json!(needs));
    obj.insert(
        "needs_pairing".to_owned(),
        Value::Bool(needs.iter().any(|n| n == "pairing")),
    );
}

fn enrich_web_marketplace_entry(s: &AppState, obj: &mut serde_json::Map<String, Value>) {
    let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
        return;
    };
    let manifest = crate::plugin_ui::resolve_plugin_manifest_in_state(s, &id);
    let existing_display = trimmed_str(obj, "display_name");
    let resolved_display = existing_display
        .or_else(|| manifest.and_then(|m| m.display_name))
        .unwrap_or_else(|| monoharness_gateway::friendly_plugin_label(&id, None));
    obj.insert("display_name".to_owned(), Value::String(resolved_display));

    let existing_icon_svg = trimmed_str(obj, "icon_svg");
    let visual = crate::plugin_ui::resolve_plugin_visual_in_state(s, &id);
    let resolved_icon_svg = visual
        .icon_svg
        .clone()
        .or(existing_icon_svg)
        .or_else(|| monoharness_gateway::official_plugin_icon_svg(&id).map(ToOwned::to_owned));
    let has_file_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    let has_icon = has_file_icon || resolved_icon_svg.is_some();
    let icon_url = has_icon.then(|| format!("/api/plugins/{id}/icon"));
    obj.insert("icon_url".to_owned(), json!(icon_url));
    obj.insert("icon_svg".to_owned(), json!(resolved_icon_svg));
    obj.insert(
        "assistant_scope".to_owned(),
        Value::String(visual.assistant_scope.as_str().to_owned()),
    );
    obj.insert("config_schema".to_owned(), json!(visual.config_schema));
}

fn opt_soul_id(q: &Value) -> Option<&str> {
    q.get("soul_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn reject_if_plugin_managed(s: &AppState, id: &str) -> Option<Response> {
    if s.owner.is_plugin_managed(id) {
        Some(err_code_json(
            StatusCode::FORBIDDEN,
            "plugin_managed",
            &format!(
                "plugin '{id}' is managed and cannot be stopped, restarted, disabled, or removed"
            ),
        ))
    } else {
        None
    }
}

pub async fn plugins_list_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = opt_soul_id(&q);
    match s.owner.plugins_list_soul(soul_id) {
        Ok(mut v) => {
            if let Some(arr) = v.get_mut("plugins").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(obj) = item.as_object_mut() {
                        enrich_web_plugin_entry(&s, obj);
                    }
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn marketplace_handler(State(s): State<AppState>) -> Response {
    match s.owner.marketplace_catalog() {
        Ok(mut v) => {
            for key in ["entries", "online_plugins"] {
                if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
                    for item in arr {
                        if let Some(obj) = item.as_object_mut() {
                            enrich_web_marketplace_entry(&s, obj);
                        }
                    }
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn plugins_install_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(target) = body
        .get("id")
        .or_else(|| body.get("plugin_id"))
        .or_else(|| body.get("repo"))
        .and_then(Value::as_str)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_plugin_id");
    };
    let version = body.get("version").and_then(Value::as_str);
    let explicit_from_source = body.get("from_source").and_then(Value::as_bool);
    let from_source = explicit_from_source.unwrap_or(false);
    if version.is_none()
        && explicit_from_source != Some(true)
        && !monoharness_gateway::looks_like_github_target(target)
        && let Some((bin_path, _, _)) = monoharness_gateway::discover_plugin_command_on_disk(target)
    {
        let enable_override = body.get("enabled").and_then(Value::as_bool);
        match s
            .owner
            .register_local_plugin_install(target, &bin_path, enable_override)
            .await
        {
            Ok(v) => return ok_json(v),
            Err(e) => return admin_err(&e),
        }
    }
    match s
        .owner
        .marketplace_install(target, version, from_source, false)
        .await
    {
        Ok(v) => ok_json(v),
        // No silent build from source: that clones the repo and runs its build scripts, so it
        // needs the owner's explicit `from_source: true` (the 404 hint says so).
        Err(e) => plugin_install_err(&e),
    }
}

fn is_install_404_error(e: &AdminError) -> bool {
    let msg = e.message.as_str();
    let lower = msg.to_ascii_lowercase();
    e.code == -32601
        || msg.contains("HTTP 404")
        || msg.contains("no release asset")
        || lower.contains("no prebuilt release")
        || lower.contains("not found")
}

pub(super) fn plugin_install_err(e: &AdminError) -> Response {
    if e.code == -32602 {
        return admin_err(e);
    }
    let msg = e.message.as_str();
    let status = if is_install_404_error(e) {
        StatusCode::NOT_FOUND
    } else if msg.contains("download failed for")
        || msg.contains("failed to read response body")
        || msg.contains("invalid GitHub release JSON")
        || msg.contains("git clone")
        || msg.contains("HTTP 4")
        || msg.contains("HTTP 5")
    {
        StatusCode::BAD_GATEWAY
    } else {
        return admin_err(e);
    };
    let hint = if status == StatusCode::NOT_FOUND {
        "No matching prebuilt GitHub release asset was found; try installing with from_source: true or verify the plugin repository/version."
    } else {
        "Check network connectivity and GitHub/source accessibility, then retry plugin installation."
    };
    (
        status,
        Json(json!({
            "error": e.message,
            "error_code": "plugin_install_failed",
            "code": e.code,
            "reason": e.message,
            "hint": hint,
        })),
    )
        .into_response()
}

async fn plugin_action(s: &AppState, id: &str, action: &str, soul_id: Option<&str>) -> Response {
    match s.owner.plugins_action_soul(action, id, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "action": action })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_start_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    plugin_action(&s, &id, "start", opt_soul_id(&q)).await
}
pub async fn plugin_stop_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    plugin_action(&s, &id, "stop", opt_soul_id(&q)).await
}
pub async fn plugin_restart_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    plugin_action(&s, &id, "restart", opt_soul_id(&q)).await
}

pub async fn plugin_enable_true_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let soul_id = opt_soul_id(&q);
    if soul_id.is_none()
        && crate::plugin_ui::resolve_plugin_visual_in_state(&s, &id).assistant_scope
            == AssistantScope::PerAssistant
    {
        return err_code_json(
            StatusCode::BAD_REQUEST,
            "plugin_scope_per_assistant_only",
            &format!(
                "plugin '{id}' has per_assistant scope and cannot be enabled globally without ?soul_id=<id>"
            ),
        );
    }
    match s.owner.plugin_set_enabled_soul(&id, true, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "enabled": true, "soul_id": soul_id })),
        Err(e) => admin_err(&e),
    }
}
pub async fn plugin_enable_false_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    let soul_id = opt_soul_id(&q);
    match s.owner.plugin_set_enabled_soul(&id, false, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "enabled": false, "soul_id": soul_id })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_remove_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    match s.owner.plugin_remove(&id).await {
        Ok(report) => ok_json(json!({ "ok": true, "id": id, "removed": true, "reload": report })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_config_get_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    match s.owner.plugin_config_get(&id, opt_soul_id(&q)) {
        Ok(mut v) => {
            let visual = crate::plugin_ui::resolve_plugin_visual_in_state(&s, &id);
            if !visual.config_schema.is_empty()
                && let Some(obj) = v.as_object_mut()
            {
                obj.insert("config_schema".to_owned(), json!(visual.config_schema));
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_config_put_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    let mut patch = match body.get("config").and_then(Value::as_object) {
        Some(obj) => obj.clone(),
        None => match body.as_object() {
            Some(obj) => obj.clone(),
            None => return err_json(StatusCode::BAD_REQUEST, "plugin_config_must_be_object"),
        },
    };
    patch.remove("soul_id");
    match s
        .owner
        .plugin_config_set(&id, &patch, opt_soul_id(&q))
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

struct PairStream {
    owner: Arc<GatewayOwner>,
    plugin_id: String,
    ticks: u32,
    last_state: String,
}

pub async fn plugin_pair_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let stream = futures_util::stream::unfold(
        PairStream {
            owner: Arc::clone(&s.owner),
            plugin_id: id,
            ticks: 0,
            last_state: String::new(),
        },
        |mut st| async move {
            if st.ticks == u32::MAX {
                return None;
            }
            if st.ticks >= 120 {
                st.ticks = u32::MAX;
                let ev = sse_event(
                    "done",
                    &json!({ "ok": false, "error": "pairing_timed_out", "plugin_id": st.plugin_id }),
                );
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            st.ticks += 1;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let info = st.owner.supervisor().info(&st.plugin_id);
            let state = info
                .as_ref()
                .map(|i| {
                    serde_json::to_value(i.state)
                        .ok()
                        .and_then(|v| v.as_str().map(ToOwned::to_owned))
                        .unwrap_or_else(|| format!("{:?}", i.state))
                })
                .unwrap_or_else(|| "unknown".to_owned());
            // Generic pairing surface for ANY plugin that declares a pairing
            // need (supervisor `needs` carries `pairing`): the stream emits
            // readiness state only; a plugin that wants an interactive
            // QR/code exchange renders it in its own UI section fed by
            // `system.interaction_request`. No product name appears here.
            let needs: Vec<String> = info.as_ref().map(|i| i.needs.clone()).unwrap_or_default();
            let needs_pairing = needs.iter().any(|n| n == "pairing");
            if state == "running" {
                let ev = sse_event(
                    "done",
                    &json!({
                        "ok": true, "plugin_id": st.plugin_id, "state": state,
                        "phase": "ready", "action": "pair", "needs": needs,
                    }),
                );
                st.last_state = state;
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            if state == st.last_state && st.ticks > 1 {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({
                            "plugin_id": st.plugin_id, "state": state,
                            "phase": "pairing", "action": "pair", "needs": needs,
                        }),
                    )),
                    st,
                ));
            }
            st.last_state = state.clone();
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "pairing",
                    &json!({
                        "plugin_id": st.plugin_id, "state": state,
                        "phase": if needs_pairing { "pairing" } else { "waiting" },
                        "action": "pair", "needs": needs,
                    }),
                )),
                st,
            ))
        },
    );
    let mut resp = Sse::new(stream.boxed())
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
}

/// `GET /api/mcp-servers`: lists direct MCP servers declared under `[mcp_servers.*]`,
/// enriched with live connection status and discovered tools. Only env/header key names are projected.
pub async fn mcp_servers_list_handler(State(s): State<AppState>) -> Response {
    let statuses = s.owner.mcp_server_statuses();
    let servers: Vec<Value> = s
        .owner
        .config_snapshot()
        .mcp_servers
        .iter()
        .map(|srv| {
            let st = statuses.iter().find(|x| x.id == srv.id);
            let env_keys: Vec<&String> = srv.env.keys().collect();
            let header_keys: Vec<&String> = srv.headers.keys().collect();
            json!({
                "id": srv.id,
                "enabled": srv.enabled,
                "connected": st.is_some_and(|x| x.connected),
                "error": st.and_then(|x| x.error.as_deref()),
                "tools": st.map_or(&[][..], |x| x.tools.as_slice()),
                "transport": srv.transport.as_str(),
                "command": srv.command,
                "args": srv.args,
                "url": srv.url,
                "env_keys": env_keys,
                "header_keys": header_keys,
                "assistant_scope": srv.assistant_scope,
            })
        })
        .collect();
    Json(json!({ "mcp_servers": servers })).into_response()
}
