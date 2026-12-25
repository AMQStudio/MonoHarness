//! VS Code-style plugin UI contributions: manifest discovery, confined
//! asset serving under `<plugin_dir>/ui/`, and Valve-governed invocation.
//!
//! Serving canonicalizes both the plugin `ui/` root and the requested file
//! and rejects anything escaping the root. Invocation never executes plugin
//! code directly: it validates the capability is declared/exposed, applies
//! the RBAC decision for the owner actor, surfaces a matching pending
//! approval held by the Valve door, and otherwise routes through the
//! gateway command registry (`GatewayOwner::command_run_soul`) — the same
//! governed path slash commands take.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use monoharness_gateway::BodyTransportConfig;
use monoharness_gateway::app_archive::Archived;
use monoharness_gateway::marketplace::plugin_install_root;
use monoharness_gateway::plugins::{
    PluginIconResolution, PluginManifest, PluginUiContributions, load_plugin_manifest,
    load_plugin_ui_contributions, resolve_plugin_icon_in_dir,
};
use monoharness_protocol::{BodyId, PlaceId, ReceiptOutcome};
use serde_json::{Value, json};

use crate::AppState;
use crate::routes::{admin_err, err_json, ok_json};

/// Restrictive CSP for plugin UI documents: same-origin assets only, no
/// framing by foreign origins, no plugins/objects.
const PLUGIN_UI_CSP: &str =
    "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'self'";

/// Contribution surfaces a user can hide/show independently (hide ≠ disable:
/// the plugin's tools keep running; only its menus disappear).
const UI_SURFACES: [&str; 7] = [
    "sidebar_views",
    "chat_panels",
    "message_parts",
    "composer_actions",
    "status_bar",
    "settings_sections",
    "commands",
];

/// Visibility preference key for one contribution.
fn visibility_key(plugin_id: &str, surface: &str, contribution_id: &str) -> String {
    format!("{plugin_id}:{surface}:{contribution_id}")
}

fn hidden_file(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("web_plugin_ui.json")
}

/// Loads persisted hidden contribution keys (empty when absent/corrupt).
#[must_use]
pub fn load_hidden_keys(data_dir: &std::path::Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(hidden_file(data_dir)) else {
        return Vec::new();
    };
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.get("hidden").and_then(Value::as_array).cloned())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Persists hidden contribution keys atomically (tmp + rename). Blocking
/// fs — call only from `spawn_blocking` or sync construction paths.
fn persist_hidden_keys(data_dir: &std::path::Path, hidden: &[String]) -> std::io::Result<()> {
    let tmp = data_dir.join("web_plugin_ui.json.tmp");
    std::fs::write(&tmp, json!({ "hidden": hidden }).to_string())?;
    std::fs::rename(&tmp, hidden_file(data_dir))
}

fn hidden_set(state: &AppState) -> std::collections::HashSet<String> {
    state
        .plugin_ui_hidden
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// `GET /api/plugins/ui-visibility`: hidden contribution keys.
pub async fn ui_visibility_get_handler(State(state): State<AppState>) -> Response {
    let hidden = state
        .plugin_ui_hidden
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    ok_json(json!({ "hidden": hidden }))
}

/// `PUT /api/plugins/ui-visibility` `{hidden: ["<plugin>:<surface>:<id>"]}`:
/// replaces the hidden set and persists it. Entries are validated to the
/// `plugin:surface:id` shape with a known surface.
pub async fn ui_visibility_put_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(items) = body.get("hidden").and_then(Value::as_array) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_hidden_array");
    };
    if items.len() > 512 {
        return err_json(StatusCode::BAD_REQUEST, "too_many_hidden_entries");
    }
    let mut keys: Vec<String> = Vec::new();
    for item in items {
        let Some(key) = item.as_str() else {
            return err_json(StatusCode::BAD_REQUEST, "invalid_hidden_entry");
        };
        let valid = key.len() <= 256
            && UI_SURFACES.iter().any(|surface| {
                let prefix = format!(":{surface}:");
                key.contains(&prefix)
            });
        if !valid {
            return err_json(
                StatusCode::BAD_REQUEST,
                &format!("invalid_hidden_key:{key}"),
            );
        }
        if !keys.contains(&key.to_owned()) {
            keys.push(key.to_owned());
        }
    }
    *state
        .plugin_ui_hidden
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = keys.clone();
    let data_dir = state.data_dir.clone();
    let persist_keys = keys.clone();
    let persisted =
        tokio::task::spawn_blocking(move || persist_hidden_keys(&data_dir, &persist_keys))
            .await
            .is_ok_and(|r| r.is_ok());
    if !persisted {
        return err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "visibility_persist_failed",
        );
    }
    ok_json(json!({ "hidden": keys, "ok": true }))
}

fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Default plugin roots: the marketplace install root, then the source
/// checkout root (both honor their `MONO_PLUGIN_*_DIR` env overrides).
#[must_use]
pub fn default_plugin_roots() -> Vec<PathBuf> {
    vec![plugin_install_root()]
}

/// Folders that may hold the manifest and views of one plugin.
#[must_use]
pub fn plugin_candidate_dirs(state: &AppState, plugin_id: &str) -> Vec<PathBuf> {
    if !valid_plugin_id(plugin_id) {
        return Vec::new();
    }
    let roots = state
        .plugin_roots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // First where its program is, as for its capabilities: a plugin can run from any folder.
    let program_dir = state.owner.effective_plugins().into_iter().find_map(|p| {
        match (p.id == plugin_id).then_some(p.transport)? {
            BodyTransportConfig::Stdio { command, .. } => Path::new(&command)
                .is_absolute()
                .then(|| Path::new(&command).parent().map(Path::to_path_buf))?,
            BodyTransportConfig::UnixSocket { .. } => None,
        }
    });
    program_dir
        .into_iter()
        .chain(roots.iter().map(|root| root.join(plugin_id)))
        .collect()
}

/// Resolves declared manifest metadata (`display_name`, `icon`, `icon_svg`,
/// `assistant_scope`, `config_schema`) for `plugin_id` across the state's configured plugin roots.
#[must_use]
pub fn resolve_plugin_manifest_in_state(
    state: &AppState,
    plugin_id: &str,
) -> Option<PluginManifest> {
    plugin_candidate_dirs(state, plugin_id)
        .into_iter()
        .find_map(|dir| load_plugin_manifest(&dir))
}

/// Resolves merged [`monoharness_gateway::PluginVisualMetadata`] for `plugin_id`
/// using live `body/discover` `_meta` plus `state.plugin_roots` manifests.
#[must_use]
pub fn resolve_plugin_visual_in_state(
    state: &AppState,
    plugin_id: &str,
) -> monoharness_gateway::PluginVisualMetadata {
    let extra_dirs = plugin_candidate_dirs(state, plugin_id);
    let mut merged = resolve_plugin_manifest_in_state(state, plugin_id)
        .map(|manifest| manifest.visual)
        .unwrap_or_default();
    merged.declare(state.owner.plugin_visual_metadata(plugin_id, &extra_dirs));
    merged
}

/// Resolves the validated canonical icon file for `plugin_id` across the
/// state's configured plugin roots, rejecting any path traversal or symlink escape.
#[must_use]
pub fn resolve_plugin_icon_in_state(state: &AppState, plugin_id: &str) -> PluginIconResolution {
    let dirs = plugin_candidate_dirs(state, plugin_id);
    for dir in &dirs {
        match resolve_plugin_icon_in_dir(dir) {
            PluginIconResolution::Valid(p) => return PluginIconResolution::Valid(p),
            PluginIconResolution::TraversalRejected => {
                return PluginIconResolution::TraversalRejected;
            }
            PluginIconResolution::NotFound => {}
        }
    }
    PluginIconResolution::NotFound
}

/// First candidate dir that either declares `[ui]` contributions or ships a
/// `ui/` asset root.
#[must_use]
pub fn resolve_plugin_dir(state: &AppState, plugin_id: &str) -> Option<PathBuf> {
    plugin_candidate_dirs(state, plugin_id)
        .into_iter()
        .find(|dir| load_plugin_ui_contributions(dir).is_some() || dir.join("ui").is_dir())
}

/// Enabled configured plugins as `(id, display_name)`, merging the static
/// config snapshot with live supervisor state (supervisor wins on presence).
fn enabled_plugins(state: &AppState) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for plugin in state.owner.effective_plugins() {
        if plugin.enabled {
            let dirs = plugin_candidate_dirs(state, &plugin.id);
            let name = monoharness_gateway::resolve_plugin_display_name(
                &plugin.id,
                None,
                plugin.display_name.as_deref(),
                &dirs,
            );
            out.push((plugin.id, name));
        }
    }
    let all = state.owner.handle().all_supervisors();
    for info in all.iter().flat_map(|supervisor| supervisor.list()) {
        if info.enabled && !out.iter().any(|(id, _)| id == &info.id) {
            let dirs = plugin_candidate_dirs(state, &info.id);
            let name =
                monoharness_gateway::resolve_plugin_display_name(&info.id, None, None, &dirs);
            out.push((info.id.clone(), name));
        }
    }
    out
}

fn plugin_known(state: &AppState, plugin_id: &str) -> Option<String> {
    if let Some((_, name)) = enabled_plugins(state)
        .into_iter()
        .find(|(id, _)| id == plugin_id)
    {
        return Some(name);
    }
    if state
        .owner
        .handle()
        .router()
        .is_body_connected(&BodyId::new(plugin_id))
    {
        return Some(plugin_id.to_owned());
    }
    None
}

/// Drops hidden contributions (visibility preference) from one plugin's
/// grouped row — the single server choke point for the hide/show toggler.
fn filter_hidden(grouped: &mut Value, plugin_id: &str, hidden: &std::collections::HashSet<String>) {
    if hidden.is_empty() {
        return;
    }
    for surface in UI_SURFACES {
        if let Some(items) = grouped.get_mut(surface).and_then(Value::as_array_mut) {
            items.retain(|item| {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                !hidden.contains(&visibility_key(plugin_id, surface, id))
            });
        }
    }
}

/// `GET /api/plugins/contributions`: UI surface declared by every enabled
/// plugin with a valid `[ui]` manifest section, minus the contributions
/// the user hid via the plugin menu toggler. `?visibility=all` returns the
/// unfiltered declarations (used by the hide/show toggler itself, which
/// must be able to list — and un-hide — hidden menus).
pub async fn contributions_handler(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<Value>,
) -> Response {
    let show_all = q.get("visibility").and_then(Value::as_str) == Some("all");
    let hidden = if show_all {
        std::collections::HashSet::new()
    } else {
        hidden_set(&state)
    };
    let mut contributions = Vec::new();
    for (plugin_id, plugin_name) in enabled_plugins(&state) {
        let c = if let Some(ext) = state.owner.supervisor().builtin(&plugin_id) {
            ext.ui_contributions()
        } else if let Some(dir) = resolve_plugin_dir(&state, &plugin_id) {
            load_plugin_ui_contributions(&dir)
        } else {
            None
        };
        let Some(c) = c else {
            continue;
        };
        let mut grouped = json!({
            "plugin_id": plugin_id,
            "plugin_name": plugin_name,
            "sidebar_views": c.sidebar_views,
            "chat_panels": c.chat_panels,
            "message_parts": c.message_parts,
            "composer_actions": c.composer_actions,
            "status_bar": c.status_bar,
            "settings_sections": c.settings_sections,
            "commands": c.commands,
        });
        filter_hidden(&mut grouped, &plugin_id, &hidden);
        contributions.push(grouped);
    }
    ok_json(json!({ "contributions": contributions }))
}

/// `GET /api/plugins/{id}/ui/{*path}`: serves one asset confined to the
/// plugin's canonical `ui/` root.
pub async fn ui_asset_handler(
    State(state): State<AppState>,
    AxumPath((plugin_id, path)): AxumPath<(String, String)>,
) -> Response {
    if !valid_plugin_id(&plugin_id) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_plugin_id");
    }
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return err_json(StatusCode::BAD_REQUEST, "invalid_ui_path");
    }
    if let Some(ext) = state.owner.supervisor().builtin(&plugin_id) {
        let Some(body) = ext.ui_asset(&path) else {
            return err_json(StatusCode::NOT_FOUND, "ui_asset_not_found");
        };
        let bytes = body.as_bytes();
        let mime = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header("x-content-type-options", "nosniff")
            .header(header::CONTENT_SECURITY_POLICY, PLUGIN_UI_CSP)
            .header(header::CONTENT_LENGTH, bytes.len().to_string())
            .body(axum::body::Body::from(Bytes::from_static(bytes)))
            .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"));
    }
    if plugin_known(&state, &plugin_id).is_none()
        && resolve_plugin_dir(&state, &plugin_id).is_none()
    {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    }
    let Some(dir) = resolve_plugin_dir(&state, &plugin_id) else {
        return err_json(StatusCode::NOT_FOUND, "plugin_ui_not_found");
    };
    let ui_root = dir.join("ui");
    let canonical_root = match ui_root.canonicalize() {
        Ok(p) => p,
        Err(_) => return err_json(StatusCode::NOT_FOUND, "plugin_ui_not_found"),
    };
    let target = ui_root.join(&path);
    let canonical = match target.canonicalize() {
        Ok(p) => p,
        Err(_) => return err_json(StatusCode::NOT_FOUND, "ui_asset_not_found"),
    };
    if !canonical.starts_with(&canonical_root) {
        return err_json(StatusCode::FORBIDDEN, "ui_path_traversal_rejected");
    }
    if !canonical.is_file() {
        return err_json(StatusCode::NOT_FOUND, "ui_asset_not_found");
    }
    let read_path = canonical.clone();
    let bytes = match tokio::task::spawn_blocking(move || std::fs::read(&read_path)).await {
        Ok(Ok(b)) => b,
        _ => return err_json(StatusCode::NOT_FOUND, "ui_asset_not_found"),
    };
    let mime = mime_guess::from_path(&canonical)
        .first_or_octet_stream()
        .to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header("x-content-type-options", "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, PLUGIN_UI_CSP)
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .body(axum::body::Body::from(Bytes::from(bytes)))
        .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
}

/// `GET /api/plugins/{id}/icon`: serves a plugin's validated logo (`.svg`/`.png`/`.webp`)
/// strictly confined to the plugin directory.
pub async fn plugin_icon_handler(
    State(state): State<AppState>,
    AxumPath(plugin_id): AxumPath<String>,
) -> Response {
    if !valid_plugin_id(&plugin_id) {
        if plugin_id.contains("..") || plugin_id.contains('/') || plugin_id.contains('\\') {
            return err_json(StatusCode::FORBIDDEN, "plugin_icon_traversal_rejected");
        }
        return err_json(StatusCode::BAD_REQUEST, "invalid_plugin_id");
    }
    let canonical = match resolve_plugin_icon_in_state(&state, &plugin_id) {
        PluginIconResolution::Valid(p) => p,
        PluginIconResolution::TraversalRejected => {
            return err_json(StatusCode::FORBIDDEN, "plugin_icon_traversal_rejected");
        }
        PluginIconResolution::NotFound => {
            let visual = resolve_plugin_visual_in_state(&state, &plugin_id);
            if let Some(svg) = visual.icon_svg
                && monoharness_gateway::validate_icon_svg(&svg).is_ok()
            {
                let bytes = svg.into_bytes();
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "image/svg+xml")
                    .header("x-content-type-options", "nosniff")
                    .header(
                        header::CONTENT_SECURITY_POLICY,
                        "default-src 'none'; sandbox",
                    )
                    .header(header::CONTENT_LENGTH, bytes.len().to_string())
                    .body(axum::body::Body::from(Bytes::from(bytes)))
                    .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"));
            }
            return err_json(StatusCode::NOT_FOUND, "plugin_icon_not_found");
        }
    };
    let read_path = canonical.clone();
    let bytes = match tokio::task::spawn_blocking(move || std::fs::read(&read_path)).await {
        Ok(Ok(b)) => b,
        _ => return err_json(StatusCode::NOT_FOUND, "plugin_icon_not_found"),
    };
    let mime = mime_guess::from_path(&canonical)
        .first_or_octet_stream()
        .to_string();
    let is_svg = canonical
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        || mime.starts_with("image/svg");
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header("x-content-type-options", "nosniff")
        .header(header::CONTENT_LENGTH, bytes.len().to_string());
    if is_svg {
        builder = builder.header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        );
    }
    builder
        .body(axum::body::Body::from(Bytes::from(bytes)))
        .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
}

fn live_capability_for_plugin(
    state: &AppState,
    plugin_id: &str,
    capability: &str,
    soul_id: Option<&str>,
) -> bool {
    let b2p = state.owner.body_to_plugin_map();
    let live_body_declares = state
        .owner
        .handle()
        .router()
        .capabilities_by_body()
        .iter()
        .any(|(body_id, caps)| {
            let belongs = body_id.as_str() == plugin_id
                || b2p.get(body_id.as_str()).is_some_and(|p| p == plugin_id);
            belongs && caps.iter().any(|c| c.id.as_str() == capability)
        });
    if live_body_declares && state.owner.has_live_capability(capability, soul_id) {
        return true;
    }
    let Ok(list) = state.owner.capabilities_list_soul(soul_id) else {
        return false;
    };
    let scan = |rows: Option<&Vec<Value>>| -> bool {
        rows.is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("id").and_then(Value::as_str) == Some(capability)
                    && row.get("plugin_id").and_then(Value::as_str) == Some(plugin_id)
            })
        })
    };
    scan(list.get("capabilities").and_then(Value::as_array))
        || list
            .get("groups")
            .and_then(Value::as_array)
            .is_some_and(|groups| {
                groups.iter().any(|g| {
                    g.get("id").and_then(Value::as_str) == Some(plugin_id)
                        && scan(g.get("capabilities").and_then(Value::as_array))
                })
            })
}

/// Finds the pending Valve approval (if any) already holding this capability
/// for the plugin, so invoke can surface `approval_required` instead of
/// executing around the hold.
pub fn matching_pending_approval<'a>(
    entries: &'a [monoharness_gateway::governance::PendingApprovalEntry],
    plugin_id: &str,
    capability: &str,
) -> Option<&'a monoharness_gateway::governance::PendingApprovalEntry> {
    entries
        .iter()
        .find(|e| e.capability_id == capability || e.origin == plugin_id)
}

/// `POST /api/plugins/{id}/ui/invoke`: governed plugin UI invocation.
/// Never bypasses RBAC or a pending Valve approval.
pub async fn ui_invoke_handler(
    State(state): State<AppState>,
    AxumPath(plugin_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if !valid_plugin_id(&plugin_id) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_plugin_id");
    }
    let Some(capability) = body
        .get("capability")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty() && c.len() <= 256)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_capability");
    };
    let payload = body.get("payload").cloned().unwrap_or(Value::Null);
    let soul_id = body
        .get("soul_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if let Some(sid) = &soul_id
        && !state.owner.soul_routable_known(sid)
    {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let Some(supervisor) = (state.owner).supervisor_with(&plugin_id, soul_id.as_deref()) else {
        return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
    };
    if let Some(mut info) = supervisor.info(&plugin_id) {
        if info.enabled && matches!(info.state, monoharness_gateway::PluginState::Stopped) {
            supervisor
                .activate_for(&[format!("on_ui:{plugin_id}")])
                .await;
            if let Some(updated) = supervisor.info(&plugin_id) {
                info = updated;
            }
        }
        if !info.enabled || !matches!(info.state, monoharness_gateway::PluginState::Running) {
            return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
        }
    } else if plugin_known(&state, &plugin_id).is_none() {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    }
    // The capability must be declared by the plugin's [ui] commands or
    // exposed live for this plugin — arbitrary capabilities refuse.
    let ui_contribs = if let Some(ext) = state.owner.supervisor().builtin(&plugin_id) {
        ext.ui_contributions()
    } else {
        resolve_plugin_dir(&state, &plugin_id).and_then(|dir| load_plugin_ui_contributions(&dir))
    };
    let declared =
        ui_contribs.is_some_and(|c: PluginUiContributions| c.command_ids().contains(&capability));
    let live_owned = live_capability_for_plugin(&state, &plugin_id, capability, soul_id.as_deref());
    if !declared && !live_owned {
        return err_json(StatusCode::BAD_REQUEST, "unknown_capability");
    }
    let owner_actor = state.owner.owner_actor().clone();
    let soul_part = soul_id.as_deref().unwrap_or("soul");
    let place = PlaceId::new(format!("web:{soul_part}"));
    if let Some(rbac) = state.owner.rbac_config() {
        let decision = rbac.evaluate(&owner_actor, &owner_actor, Some(&place), capability);
        match decision {
            monoharness_valve::RbacDecision::Deny { reason } => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "ok": false, "error": "denied", "reason": reason })),
                )
                    .into_response();
            }
            monoharness_valve::RbacDecision::Hold { .. }
            | monoharness_valve::RbacDecision::Allow => {}
        }
    }
    // A capability already held at the Valve door surfaces its approval
    // instead of executing a second, ungoverned path.
    let entries = match &soul_id {
        Some(sid) => state.owner.approvals_pending_for_soul(sid).await,
        None => state.owner.approvals_pending().await,
    };
    if let Ok(entries) = entries
        && let Some(entry) = matching_pending_approval(&entries, &plugin_id, capability)
    {
        return ok_json(json!({
            "ok": false,
            "approval_required": true,
            "approval_id": entry.action_id,
        }));
    }
    // Route through the gateway command registry: plugin-owned slash
    // commands are RBAC-checked there and forwarded to the owning body.
    let b2p = state.owner.body_to_plugin_map();
    let specs = state
        .owner
        .commands_list()
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let spec = specs.iter().find(|spec| {
        let owner_plugin_body = spec
            .get("owner_plugin")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let belongs = b2p.get(owner_plugin_body).is_some_and(|p| p == &plugin_id)
            || owner_plugin_body == plugin_id;
        let name = spec.get("name").and_then(Value::as_str).unwrap_or("");
        let permission = spec.get("permission").and_then(Value::as_str).unwrap_or("");
        belongs
            && (name == capability
                || permission == capability
                || capability.rsplit('.').next() == Some(name)
                || capability == name)
    });
    let Some(spec) = spec else {
        if live_owned
            && state
                .owner
                .has_live_capability(capability, soul_id.as_deref())
        {
            let cap_payload = if payload.is_null() {
                json!({})
            } else {
                payload
            };
            return match state
                .owner
                .invoke_body_capability(
                    capability,
                    cap_payload,
                    soul_id.as_deref(),
                    body.get("place").and_then(Value::as_str),
                )
                .await
            {
                Ok(receipt) => {
                    let result_val = receipt.detail.as_deref().map_or(Value::Null, |d| {
                        serde_json::from_str::<Value>(d)
                            .unwrap_or_else(|_| Value::String(d.to_owned()))
                    });
                    if receipt.outcome == ReceiptOutcome::Done {
                        ok_json(json!({
                            "ok": true,
                            "result": result_val,
                            "receipt": receipt,
                        }))
                    } else {
                        ok_json(json!({
                            "ok": false,
                            "error": receipt
                                .reason_code
                                .as_deref()
                                .unwrap_or("capability_failed"),
                            "detail": receipt.detail,
                            "receipt": receipt,
                        }))
                    }
                }
                Err(e) => admin_err(&e),
            };
        }
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({
                "ok": false,
                "error": "no_governed_route",
                "reason": "capability is declared but no registered plugin command routes it",
            })),
        )
            .into_response();
    };
    let Some(command_name) = spec
        .get("name")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    else {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "invalid_command_spec");
    };
    let args = match &payload {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let raw = if args.is_empty() {
        format!("/{command_name}")
    } else {
        format!("/{command_name} {args}")
    };
    match state
        .owner
        .command_run_soul(
            &raw,
            Some(owner_actor.as_str()),
            Some(place.as_str()),
            soul_id.as_deref(),
        )
        .await
    {
        Ok(outcome) => match outcome.get("outcome").and_then(Value::as_str) {
            Some("denied") => (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": "denied", "result": outcome })),
            )
                .into_response(),
            Some("unknown") => err_json(StatusCode::BAD_REQUEST, "unknown_capability"),
            _ => ok_json(json!({ "ok": true, "result": outcome })),
        },
        Err(e) => admin_err(&e),
    }
}

/// Parses an HTTP `Range: bytes=start-end` header into an inclusive `(start, end)` pair.
#[must_use]
pub fn parse_byte_range(header_val: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let (start_s, end_s) = (start_s.trim(), end_s.trim());
    if start_s.is_empty() {
        let suffix: usize = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((total.saturating_sub(suffix), total - 1));
    }
    let start: usize = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<usize>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

/// Validates a decoded plugin blob handle per Contract 3: non-empty, <= 512
/// bytes, no NUL/control characters, no `\`, and no `..` path segment.
#[must_use]
pub fn validate_blob_handle(handle: &str) -> bool {
    !handle.is_empty()
        && handle.len() <= 512
        && !handle.chars().any(char::is_control)
        && !handle.contains('\\')
        && !handle.split('/').any(|seg| seg == "..")
}

/// `GET /api/plugins/{id}/blob/{handle}`: serves a blob belonging to plugin `id`
/// via Waist-2 `blob/get` with HTTP Range (`206 Partial Content`) support. Fails
/// closed with `503` (`plugin_unavailable`) when the plugin is not running.
pub async fn plugin_blob_handler(
    State(state): State<AppState>,
    AxumPath((plugin_id, handle)): AxumPath<(String, String)>,
    axum::extract::Query(asked): axum::extract::Query<BTreeMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !valid_plugin_id(&plugin_id) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_plugin_id");
    }
    if !validate_blob_handle(&handle) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_blob_handle");
    }
    // An assistant with a plugin of its own has its files there.
    let soul = asked.get("soul_id").map(String::as_str);
    let Some(supervisor) = state.owner.supervisor_with(&plugin_id, soul) else {
        return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
    };
    let Some(mut info) = supervisor.info(&plugin_id) else {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    };
    if info.enabled && matches!(info.state, monoharness_gateway::PluginState::Stopped) {
        supervisor
            .activate_for(&[format!("on_ui:{plugin_id}")])
            .await;
        if let Some(updated) = supervisor.info(&plugin_id) {
            info = updated;
        }
    }
    if !info.enabled || !matches!(info.state, monoharness_gateway::PluginState::Running) {
        return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
    }
    let body_id = info
        .body_id
        .as_deref()
        .map(BodyId::new)
        .unwrap_or_else(|| BodyId::new(&plugin_id));
    blob_response(&state, &body_id, &handle, &headers).await
}

/// `GET /api/chats/file?soul_id=…&place=…&message_id=…`: the photo, voice message or document of a message
/// from before its app was connected. The app fetches it when somebody opens it.
pub async fn chat_file_handler(
    State(state): State<AppState>,
    axum::extract::Query(asked): axum::extract::Query<BTreeMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let named = |key: &str| asked.get(key).map(String::as_str).unwrap_or_default();
    let (place, id) = (named("place"), named("message_id"));
    let router = state.owner.handle().router();
    let soul = named("soul_id");
    let Some(message) = router
        .archive()
        .and_then(|old| old.message(soul, place, id))
    else {
        return err_json(StatusCode::NOT_FOUND, "message_not_found");
    };
    let holder = Some(soul).filter(|soul| !soul.is_empty());
    // Only the account that got the message can fetch what belongs to it.
    let at = PlaceId::new(place);
    let body = router.body_at(holder, &at);
    let Some(body) = body.filter(|_| router.has_app_at(holder, &at)) else {
        return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
    };
    let read = |old: &Archived| -> Value { serde_json::from_str(&old.payload).unwrap_or_default() };
    let next = (router.archive()).and_then(|old| old.next(&message));
    let next = next.map(|next| {
        let said = read(&next);
        json!({ "id": said["message_id"], "from_me": said["from_me"] == true, "at_ms": next.at_ms })
    });
    let said = read(&message);
    let file = json!({ "place": place, "id": id, "from_me": said["from_me"] == true, "phone": said["sender_phone"], "next": next });
    let file = format!("message:{file}");
    let mut answer = blob_response(&state, &body, &file, &headers).await;
    if answer.status().is_success() {
        // It never changes, and the phone should not be asked for it again.
        let keep = axum::http::HeaderValue::from_static("private, max-age=31536000, immutable");
        (answer.headers_mut()).insert(axum::http::header::CACHE_CONTROL, keep);
    }
    answer
}

/// Asks a running plugin for a blob and serves it, or the part of it that is wanted.
async fn blob_response(
    state: &AppState,
    body_id: &BodyId,
    handle: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    let val = match state
        .owner
        .handle()
        .router()
        .get_body_blob(body_id, handle)
        .await
    {
        Ok(v) => v,
        Err(monoharness_gateway::BodyRpcError::Disconnected) => {
            return err_json(StatusCode::SERVICE_UNAVAILABLE, "plugin_unavailable");
        }
        Err(monoharness_gateway::BodyRpcError::Protocol(err)) => {
            let lower = err.message.to_ascii_lowercase();
            if lower.contains("only_in_app") {
                return err_json(StatusCode::GONE, "only_in_app");
            }
            if err.code == -32001 || lower.contains("not found") || lower.contains("blob_not_found")
            {
                return err_json(StatusCode::NOT_FOUND, "blob_not_found");
            }
            if lower.contains("invalid") && lower.contains("handle") {
                return err_json(StatusCode::BAD_REQUEST, "invalid_blob_handle");
            }
            return err_json(StatusCode::BAD_GATEWAY, "blob_fetch_failed");
        }
        Err(_) => return err_json(StatusCode::BAD_GATEWAY, "blob_fetch_failed"),
    };
    let blob_res: monoharness_protocol::BlobGetResult = match serde_json::from_value(val.clone()) {
        Ok(r) => r,
        Err(_) => return err_json(StatusCode::BAD_GATEWAY, "blob_fetch_failed"),
    };
    let data = blob_res.bytes.map(|p| p.0).unwrap_or_default();
    let mime = val
        .get("mime")
        .or_else(|| val.get("content_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let total = data.len();
    let range_hdr = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    let (status, slice, content_range) = if let Some(rh) = range_hdr {
        match parse_byte_range(rh, total) {
            Some((start, end)) => (
                StatusCode::PARTIAL_CONTENT,
                &data[start..=end],
                Some(format!("bytes {start}-{end}/{total}")),
            ),
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(
                        axum::http::header::CONTENT_RANGE,
                        format!("bytes */{total}"),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
            }
        }
    } else {
        (StatusCode::OK, data.as_slice(), None)
    };
    let mut builder = Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, &mime)
        .header(axum::http::header::ACCEPT_RANGES, "bytes")
        .header(axum::http::header::CONTENT_LENGTH, slice.len().to_string())
        .header("x-content-type-options", "nosniff");
    if let Some(cr) = content_range {
        builder = builder.header(axum::http::header::CONTENT_RANGE, cr);
    }
    if !mime.eq_ignore_ascii_case("application/pdf") {
        builder = builder.header(axum::http::header::CONTENT_SECURITY_POLICY, "sandbox");
    }
    builder
        .body(axum::body::Body::from(slice.to_vec()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_hidden_drops_only_named_contribution() {
        let mut grouped = json!({
            "plugin_id": "plugin-workspace",
            "sidebar_views": [{"id": "ws-explorer"}, {"id": "ws-other"}],
            "chat_panels": [{"id": "ws-preview"}],
            "status_bar": [],
            "settings_sections": [],
            "commands": [{"id": "ws-search"}],
        });
        let hidden: std::collections::HashSet<String> = [
            visibility_key("plugin-workspace", "sidebar_views", "ws-explorer"),
            visibility_key("plugin-workspace", "commands", "ws-search"),
            // A different plugin's key must not affect this plugin's rows.
            visibility_key("other", "chat_panels", "ws-preview"),
        ]
        .into_iter()
        .collect();
        filter_hidden(&mut grouped, "plugin-workspace", &hidden);
        assert_eq!(
            grouped["sidebar_views"],
            json!([{"id": "ws-other"}]),
            "{grouped}"
        );
        assert_eq!(
            grouped["chat_panels"],
            json!([{"id": "ws-preview"}]),
            "{grouped}"
        );
        assert_eq!(grouped["commands"], json!([]), "{grouped}");
    }

    #[test]
    fn parse_byte_range_handles_standard_suffix_and_invalid() {
        assert_eq!(parse_byte_range("bytes=0-1023", 2048), Some((0, 1023)));
        assert_eq!(parse_byte_range("bytes=100-", 200), Some((100, 199)));
        assert_eq!(parse_byte_range("bytes=-50", 200), Some((150, 199)));
        assert_eq!(parse_byte_range("bytes=0-9999", 500), Some((0, 499)));
        assert_eq!(parse_byte_range("bytes=500-600", 500), None);
        assert_eq!(parse_byte_range("bytes=0-10", 0), None);
    }
}
