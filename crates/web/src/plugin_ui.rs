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

use std::path::PathBuf;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use monoharness_gateway::marketplace::{
    official_catalog, official_release_repo, parse_github_repo_spec, plugin_install_root,
    plugin_source_root,
};
use monoharness_gateway::plugins::{
    PluginIconResolution, PluginManifest, PluginUiContributions, load_plugin_manifest,
    load_plugin_ui_contributions, resolve_plugin_icon_in_dir, resolve_plugin_icon_path,
};
use monoharness_protocol::PlaceId;
use serde_json::{Value, json};

use crate::AppState;
use crate::routes::{admin_err, err_json, ok_json};

/// Restrictive CSP for plugin UI documents: same-origin assets only, no
/// framing by foreign origins, no plugins/objects.
const PLUGIN_UI_CSP: &str =
    "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'self'";

fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Default plugin roots: the marketplace install root, then the source
/// checkout root (both honor their `MONO_PLUGIN_*_DIR` env overrides).
#[must_use]
pub fn default_plugin_roots() -> Vec<PathBuf> {
    vec![plugin_install_root(), plugin_source_root()]
}

/// Candidate dirs for one plugin under the state's configured roots.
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
    let mut dirs: Vec<PathBuf> = roots.iter().map(|root| root.join(plugin_id)).collect();
    if let Some(repo_slug) = official_release_repo(plugin_id)
        && let Ok(spec) = parse_github_repo_spec(repo_slug)
    {
        let repo_dir = format!("{}__{}", spec.owner, spec.repo);
        for root in roots {
            dirs.push(root.join(&repo_dir));
        }
    }
    dirs
}

/// Resolves declared manifest metadata (`display_name`, `icon`) for `plugin_id`
/// across the state's configured plugin roots.
#[must_use]
pub fn resolve_plugin_manifest_in_state(
    state: &AppState,
    plugin_id: &str,
) -> Option<PluginManifest> {
    plugin_candidate_dirs(state, plugin_id)
        .into_iter()
        .find_map(|dir| load_plugin_manifest(&dir))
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
    // Fall back to optional catalog `icon` field when a plugin directory exists
    // without a local manifest file.
    if let Ok(catalog) = official_catalog()
        && let Some(entry) = catalog.find_entry(plugin_id)
        && let Some(icon_rel) = entry.icon.as_deref()
    {
        for dir in &dirs {
            if dir.is_dir() {
                match resolve_plugin_icon_path(dir, icon_rel) {
                    PluginIconResolution::Valid(p) => return PluginIconResolution::Valid(p),
                    PluginIconResolution::TraversalRejected => {
                        return PluginIconResolution::TraversalRejected;
                    }
                    PluginIconResolution::NotFound => {}
                }
            }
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
    for plugin in state.owner.config_snapshot().effective_plugins() {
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
    for info in state.owner.supervisor().list() {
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
    enabled_plugins(state)
        .into_iter()
        .find(|(id, _)| id == plugin_id)
        .map(|(_, name)| name)
}

/// `GET /api/plugins/contributions`: UI surface declared by every enabled
/// plugin with a valid `[ui]` manifest section.
pub async fn contributions_handler(State(state): State<AppState>) -> Response {
    let mut contributions = Vec::new();
    for (plugin_id, plugin_name) in enabled_plugins(&state) {
        let Some(dir) = resolve_plugin_dir(&state, &plugin_id) else {
            continue;
        };
        let Some(c) = load_plugin_ui_contributions(&dir) else {
            continue;
        };
        contributions.push(json!({
            "plugin_id": plugin_id,
            "plugin_name": plugin_name,
            "sidebar_views": c.sidebar_views,
            "right_panels": c.right_panels,
            "status_bar": c.status_bar,
            "settings_sections": c.settings_sections,
            "commands": c.commands,
        }));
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
    if plugin_known(&state, &plugin_id).is_none()
        && resolve_plugin_dir(&state, &plugin_id).is_none()
    {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    }
    let Some(dir) = resolve_plugin_dir(&state, &plugin_id) else {
        return err_json(StatusCode::NOT_FOUND, "plugin_ui_not_found");
    };
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return err_json(StatusCode::BAD_REQUEST, "invalid_ui_path");
    }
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
    if plugin_known(&state, &plugin_id).is_none() {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    }
    // The capability must be declared by the plugin's [ui] commands or
    // exposed live for this plugin — arbitrary capabilities refuse.
    let declared = resolve_plugin_dir(&state, &plugin_id)
        .and_then(|dir| load_plugin_ui_contributions(&dir))
        .is_some_and(|c: PluginUiContributions| c.command_ids().contains(&capability));
    if !declared && !live_capability_for_plugin(&state, &plugin_id, capability, soul_id.as_deref())
    {
        return err_json(StatusCode::BAD_REQUEST, "unknown_capability");
    }
    let owner_actor = state.owner.owner_actor().clone();
    let soul_part = soul_id.as_deref().unwrap_or("soul");
    let place = PlaceId::new(format!("web:{soul_part}"));
    let cfg = state.owner.config_snapshot();
    if let Some(rbac) = &cfg.rbac {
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

/// Canonical plugin UI root for `plugin_id` (diagnostic helper).
#[must_use]
pub fn canonical_ui_root(state: &AppState, plugin_id: &str) -> Option<PathBuf> {
    if !valid_plugin_id(plugin_id) {
        return None;
    }
    resolve_plugin_dir(state, plugin_id).and_then(|dir| dir.join("ui").canonicalize().ok())
}
