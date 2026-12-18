//! Built-in in-process Waist-2 configuration concierge body (`builtin-concierge`).
//!
//! Exposes 6 schema-driven Gateway capabilities over Waist-2 NDJSON so Core stays 100% blind to
//! configuration semantics, every action flows through Valve's Action Door (Absolute Line 1,
//! 3-door taint quarantine, mandatory out-of-band `PendingApproval` on security-sensitive
//! mutations), and zero plaintext secret values ever enter prompts, receipts, or logs:
//!
//! - `system.config_inspect` (read-only, default owner-only)
//! - `system.status_diagnose` (read-only, default owner-only)
//! - `system.config_set` (`identity_changing = true`)
//! - `system.plugin_manage` (`identity_changing = true`)
//! - `system.rbac_manage` (`identity_changing = true`)
//! - `system.people_manage` (`identity_changing = true`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use monoharness_protocol::{
    ActionCancelResult, ActionExecuteParams, ActionExecuteResult, ActionId, ActorId,
    BodyDiscoverResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilitySchemaHash, PlaceId, Receipt, ReceiptOutcome,
    StateQueryParams, StateQueryResult, StateQueryStatus, TerminationReason,
};
use monoharness_valve::{ApprovalMode, RoleTier, flatten_config_patch_keys};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use crate::config::{BodyTransportConfig, GatewayConfig, PersonAccountConfig, PersonMappingConfig};
use crate::config_schema::{
    SettingDescriptor, SettingKind, SettingTier, config_schema, find_setting,
};
use crate::governance::links;
use crate::owner::{AdminError, GatewayOwner};
use crate::readiness::env_names_from_args;
use crate::secrets::{SecretPresence, env_secret_presence, secret_presence_map};
use crate::supervisor::PluginState;

/// Canonical Waist-2 `BodyId` for the built-in Gateway config concierge.
pub const CONCIERGE_BODY_ID: &str = "builtin-concierge";

/// Canonical Waist-2 `PlaceId` owned by the built-in Gateway config concierge.
pub const CONCIERGE_PLACE_ID: &str = "system:gateway";

/// Read-only schema-enriched configuration inspection capability.
pub const CAP_CONFIG_INSPECT: &str = "system.config_inspect";

/// Read-only zero-secret runtime/plugin/Valve/budget/RBAC diagnostics capability.
pub const CAP_STATUS_DIAGNOSE: &str = "system.status_diagnose";

/// Schema-validated non-secret configuration mutation capability (`identity_changing = true`).
pub const CAP_CONFIG_SET: &str = "system.config_set";

/// Readiness-aware plugin lifecycle management capability (`identity_changing = true`).
pub const CAP_PLUGIN_MANAGE: &str = "system.plugin_manage";
/// Read-only installable plugin catalog discovery (`official-catalog.json` + online presets).
pub const CAP_PLUGIN_CATALOG: &str = "system.plugin_catalog";
/// Generic per-plugin `plugins/<id>.toml` inspector & editor (owner-only; `set` holds approval).
pub const CAP_PLUGIN_CONFIG: &str = "system.plugin_config";
/// Surface-agnostic interactive prompt (`secret_input`, `form`, `oauth_link`, `live_status`, `qr_or_code`).
pub const CAP_INTERACTION_REQUEST: &str = "system.interaction_request";

/// RBAC roles, fallback role, actor role assignment, place rules, and permission bases (`identity_changing = true`).
pub const CAP_RBAC_MANAGE: &str = "system.rbac_manage";

/// People, platform account mappings, and bilateral identity links (`identity_changing = true`).
pub const CAP_PEOPLE_MANAGE: &str = "system.people_manage";

/// Multi-assistant (soul) lifecycle management (`list`, `create`, `update`, `delete`).
pub const CAP_SOUL_MANAGE: &str = "system.soul_manage";

/// Timezone-aware recurring cron & one-shot schedule management (`list`, `create`, `pause`, `resume`, `delete`).
pub const CAP_SCHEDULE_MANAGE: &str = "system.schedule_manage";

/// Strictly read-only plan, usage, and quota explainer (never mutates billing/subscription).
pub const CAP_SUBSCRIPTION_INFO: &str = "system.subscription_info";

/// Read-only on-demand loader for enabled `SKILL.md` / learned SOP instructions.
pub const CAP_SKILL_READ: &str = "skill.read";

/// Built-in in-process Waist-2 capability body for Gateway configuration and diagnostics.
pub struct ConciergeBody;

impl ConciergeBody {
    /// Returns the deterministic list of 6 Waist-2 [`CapabilityDescriptor`]s advertised by
    /// `builtin-concierge`.
    #[must_use]
    pub fn capabilities() -> Vec<CapabilityDescriptor> {
        concierge_capabilities()
    }
}

fn schema_hash_for(cap_id: &str, description: &str) -> CapabilitySchemaHash {
    let mut preimage = Vec::with_capacity(32 + cap_id.len() + description.len());
    preimage.extend_from_slice(b"monoharness.concierge.cap.v1|");
    preimage.extend_from_slice(cap_id.as_bytes());
    preimage.push(b'|');
    preimage.extend_from_slice(description.as_bytes());
    CapabilitySchemaHash::new(blake3::hash(&preimage).to_hex().to_string())
}

fn make_descriptor(
    id: &str,
    description: &str,
    identity_changing: bool,
    typical_latency_ms: u64,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: description.to_owned(),
        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
        flags: CapabilityFlags {
            communicative: false,
            identity_changing,
            irreversible: false,
            pin_static_core: false,
            gateway_internal: false,
        },
        typical_latency_ms,
        capability_schema_hash: schema_hash_for(id, description),
        sensed_effect: None,
    }
}

/// Returns the 6 built-in Gateway config concierge [`CapabilityDescriptor`]s.
#[must_use]
pub fn concierge_capabilities() -> Vec<CapabilityDescriptor> {
    vec![
        make_descriptor(
            CAP_CONFIG_INSPECT,
            "Inspect current non-secret Gateway settings merged with config.schema labels, descriptions, types, apply modes, and secret configured status (never plaintext secrets). JSON payload: {\"section\"?: \"soul|model|valve|rbac|people|providers|plugins|runtime|embeddings|identity\", \"key\"?: \"dotted.key\", \"include_advanced\"?: bool}.",
            false,
            50,
        ),
        make_descriptor(
            CAP_STATUS_DIAGNOSE,
            "Diagnose zero-secret Gateway runtime status: plugin states and readiness setup guidance, active Valve mode and 8 rule toggles, daily token budget, RBAC guest access summary, and soul basics. JSON payload: {}.",
            false,
            50,
        ),
        make_descriptor(
            CAP_CONFIG_SET,
            "Validate and apply non-secret configuration updates to monoharness.toml with backup, live reload, and honest restart_required reporting (refuses secrets). Supported quiet-hours keys: valve.quiet_hours (bool), valve.quiet_hours_start (\"HH:MM\"), valve.quiet_hours_end (\"HH:MM\"). JSON payload: {\"soul.language\": \"id\"} or nested tables or {\"key\": \"...\", \"value\": ...}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_PLUGIN_CATALOG,
            "Browse available/installable plugins in the official Mono catalog (WhatsApp, Telegram, Workspace, Web Search, MCP Bridge, etc.) with installed/configured/scope status. JSON payload: {\"plugin_id\"?: \"<id>\", \"locale\"?: \"en|id\"}.",
            false,
            50,
        ),
        make_descriptor(
            CAP_PLUGIN_MANAGE,
            "Discover, register/install, unregister/remove/uninstall, run self-described setup steps, enable, disable, start, stop, restart, or pair any plugin (respects managed locks and assistant_scope / soul_id). JSON payload: {\"action\": \"discover|list|status|register|install|unregister|remove|uninstall|setup|pair|enable|disable|start|stop|restart\", \"plugin_id\"?: \"<id>\", \"soul_id\"?: \"<soul_id>\", \"step_id\"?: \"<step>\", \"kind\"?: \"adapter|capability\", \"command\"?: \"<bin>\", \"args\"?: [...], \"params\"?: {...}}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_PLUGIN_CONFIG,
            "Inspect or update any plugin's plugins/<id>.toml configuration file (redacts secrets; never writes secret keys). JSON payload: {\"action\": \"inspect|set\", \"plugin_id\": \"<id>\", \"soul_id\"?: \"<soul_id>\", \"patch\"?: {\"key\": value}}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_INTERACTION_REQUEST,
            "Display a generic interactive card to the owner on the active surface without touching /settings (supports secret_input written directly to secrets.toml without entering LLM context, form, oauth_link, qr_or_code, live_status). JSON payload: {\"title\": \"...\", \"prompt\": \"...\", \"kind\": \"secret_input|form|oauth_link|qr_or_code|live_status\", ...}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_RBAC_MANAGE,
            "Manage RBAC roles, fallback role, actor role assignments, per-place access rules, and permission bases via validated config.apply. JSON payload: {\"action\": \"upsert_role|delete_role|set_fallback_role|assign_roles|set_place_rule|delete_place_rule|set_permission_base\", ...}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_PEOPLE_MANAGE,
            "Manage known people, platform accounts (preserving single-owner invariant), and live bilateral identity links. JSON payload: {\"action\": \"list|upsert_person|delete_person|add_account|remove_account|link_initiate|link_verify|link_unlink\", ...}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_SOUL_MANAGE,
            "List, create, update, or delete assistants/bots (souls) with display_name, instructions, IANA timezone, language, model, and bio. JSON payload: {\"action\": \"list|create|update|delete\", \"soul_id\"?: \"<id>\", \"display_name\"?: \"...\", \"instructions\"?: \"...\", \"timezone\"?: \"Asia/Jakarta\", \"language\"?: \"en|id\", \"model\"?: \"...\"}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_SCHEDULE_MANAGE,
            "List, create, pause, resume, or delete timezone-aware recurring cron or one-shot schedules with target place/channel routing. JSON payload: {\"action\": \"list|create|pause|resume|delete\", \"schedule_id\"?: \"<id>\", \"soul_id\"?: \"<id>\", \"place\"?: \"<place>\", \"cron\"?: \"0 8 * * *\", \"delay_secs\"?: 60, \"run_at\"?: \"2026-12-20T09:00:00Z\", \"timezone\"?: \"Asia/Jakarta\", \"prompt\"?: \"...\"}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_SUBSCRIPTION_INFO,
            "Strictly read-only plan, usage, and quota info. Explains current token usage, daily budget, and active model setup, and directs the user to Account / Usage in App Mono for any subscription or billing changes. JSON payload: {}.",
            false,
            50,
        ),
        make_descriptor(
            CAP_SKILL_READ,
            "Read the full SKILL.md procedure/SOP body for an enabled skill by slug. Call BEFORE executing whenever a task matches a skill in [SKILLS]. JSON payload: {\"slug\": string, \"soul_id\"?: string}.",
            false,
            60,
        ),
    ]
}

/// Spawns the in-process `builtin-concierge` Waist-2 body over a `tokio::io::duplex` stream and
/// registers it onto `owner.handle().router()`.
///
/// The background body task exits cleanly either on `body/shutdown`, stream EOF, or when
/// `shutdown_rx` transitions to `true`.
pub(crate) fn spawn_concierge_body(
    owner: GatewayOwner,
    mut shutdown_rx: watch::Receiver<bool>,
    ready_tx: watch::Sender<bool>,
) {
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);

    let router = owner.handle().router().clone();
    let sched_owner = owner.clone_without_guard();
    let sched_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        run_schedule_pump(sched_owner, sched_shutdown).await;
    });
    let body_owner = owner;

    // 1. In-process Waist-2 NDJSON server loop for `builtin-concierge`.
    tokio::spawn(async move {
        let mut reader = BufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            let read_res = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = reader.read_line(&mut line) => res,
            };

            let Ok(n) = read_res else {
                break;
            };
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let rpc_id = req.get("id").cloned();
            let Some(method) = req.get("method").and_then(Value::as_str) else {
                // Ignore JSON-RPC responses sent back to us.
                continue;
            };
            let params = req.get("params").cloned().unwrap_or(Value::Null);

            let (response_payload, should_stop) = match method {
                "body/discover" => {
                    let mut val = serde_json::to_value(BodyDiscoverResult {
                        body_id: BodyId::new(CONCIERGE_BODY_ID),
                        protocol_version: CURRENT_PROTOCOL_VERSION,
                        capabilities: concierge_capabilities(),
                        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
                    })
                    .expect("BodyDiscoverResult serializes");
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert(
                            "_meta".to_owned(),
                            json!({ "display_name": "System Concierge" }),
                        );
                    }
                    (Ok(val), false)
                }
                "action/execute" => {
                    let res = match serde_json::from_value::<ActionExecuteParams>(params) {
                        Ok(exec_params) => {
                            let (outcome, reason_code, detail_json) = execute_concierge_action(
                                &body_owner,
                                exec_params.capability_id.as_str(),
                                exec_params.payload.as_bytes(),
                            )
                            .await;
                            let receipt = Receipt {
                                action_id: exec_params.action_id,
                                capability_id: exec_params.capability_id,
                                outcome,
                                reason_code,
                                detail: Some(detail_json.to_string()),
                                termination_reason: Some(TerminationReason::Normal),
                                progress: None,
                                delivered_units: None,
                                h_act: exec_params.h_act,
                                timestamp_ms: body_owner.handle().clock().now(),
                            };
                            Ok(serde_json::to_value(ActionExecuteResult {
                                accepted: true,
                                receipt: Some(receipt),
                            })
                            .expect("ActionExecuteResult serializes"))
                        }
                        Err(err) => Err((-32602, format!("invalid action/execute params: {err}"))),
                    };
                    (res, false)
                }
                "action/cancel" => (
                    Ok(serde_json::to_value(ActionCancelResult {
                        cancelled: false,
                        receipt: None,
                    })
                    .expect("ActionCancelResult serializes")),
                    false,
                ),
                "state/query" => {
                    let action_id = serde_json::from_value::<StateQueryParams>(params)
                        .map(|p| p.action_id)
                        .unwrap_or_else(|_| ActionId::new("unknown"));
                    (
                        Ok(serde_json::to_value(StateQueryResult {
                            action_id,
                            status: StateQueryStatus::Unknown,
                        })
                        .expect("StateQueryResult serializes")),
                        false,
                    )
                }
                "body/heartbeat" => (Ok(json!({ "ok": true })), false),
                "body/shutdown" => (
                    Ok(serde_json::to_value(BodyShutdownResult { accepted: true })
                        .expect("BodyShutdownResult serializes")),
                    true,
                ),
                _ => (Err((-32601, format!("method not found: {method}"))), false),
            };

            if let Some(id) = rpc_id {
                let frame = match response_payload {
                    Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                    Err((code, message)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": code, "message": message }
                    }),
                };
                if let Ok(mut encoded) = serde_json::to_string(&frame) {
                    encoded.push('\n');
                    if body_write.write_all(encoded.as_bytes()).await.is_err()
                        || body_write.flush().await.is_err()
                    {
                        break;
                    }
                }
            }

            if should_stop {
                break;
            }
        }
    });

    // 2. Register the Gateway end of the duplex stream synchronously so routing, Tool RAG,
    //    and `Input::BodyState(Ready)` are immediately active before `GatewayOwner::new` returns.
    let discover = BodyDiscoverResult {
        body_id: BodyId::new(CONCIERGE_BODY_ID),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: concierge_capabilities(),
        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
    };
    router.register_inprocess_ndjson_body(
        gw_read,
        gw_write,
        discover,
        Some("System Concierge".to_owned()),
    );
    let _ = ready_tx.send(true);
}

/// Executes one built-in concierge capability against `owner`, returning `(ReceiptOutcome,
/// optional reason_code, structured JSON detail)`.
pub async fn execute_concierge_action(
    owner: &GatewayOwner,
    capability_id: &str,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    match capability_id {
        CAP_CONFIG_INSPECT => handle_config_inspect(owner, payload),
        CAP_STATUS_DIAGNOSE => handle_status_diagnose(owner).await,
        CAP_CONFIG_SET => handle_config_set(owner, payload).await,
        CAP_PLUGIN_CATALOG => handle_plugin_catalog(owner, payload),
        CAP_PLUGIN_MANAGE => handle_plugin_manage(owner, payload).await,
        CAP_PLUGIN_CONFIG => handle_plugin_config(owner, payload).await,
        CAP_INTERACTION_REQUEST => handle_interaction_request(owner, payload),
        CAP_RBAC_MANAGE => handle_rbac_manage(owner, payload).await,
        CAP_PEOPLE_MANAGE => handle_people_manage(owner, payload).await,
        CAP_SOUL_MANAGE => handle_soul_manage(owner, payload),
        CAP_SCHEDULE_MANAGE => handle_schedule_manage(owner, payload).await,
        CAP_SUBSCRIPTION_INFO => handle_subscription_info(owner).await,
        CAP_SKILL_READ => handle_skill_read(owner, payload).await,
        other => refuse(
            "UNKNOWN_CAPABILITY",
            json!({
                "code": "UNKNOWN_CAPABILITY",
                "message": format!("unsupported concierge capability '{other}'"),
            }),
        ),
    }
}

fn done(detail: Value) -> (ReceiptOutcome, Option<String>, Value) {
    (ReceiptOutcome::Done, None, detail)
}

fn refuse(code: &str, detail: Value) -> (ReceiptOutcome, Option<String>, Value) {
    (ReceiptOutcome::Refused, Some(code.to_owned()), detail)
}

fn failed(code: &str, message: impl Into<String>) -> (ReceiptOutcome, Option<String>, Value) {
    let msg = message.into();
    (
        ReceiptOutcome::Failed,
        Some(code.to_owned()),
        json!({ "code": code, "message": msg }),
    )
}

fn parse_optional_json_object(payload: &[u8]) -> Result<Map<String, Value>, String> {
    if payload.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    let val: Value =
        serde_json::from_slice(payload).map_err(|e| format!("invalid JSON payload: {e}"))?;
    match val {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err("payload must be a JSON object".to_owned()),
    }
}

type ConciergeOutcome = (ReceiptOutcome, Option<String>, Value);

fn parse_concierge_args(payload: &[u8]) -> Result<Map<String, Value>, ConciergeOutcome> {
    parse_optional_json_object(payload).map_err(|msg| {
        refuse(
            "INVALID_PARAMS",
            json!({ "code": "INVALID_PARAMS", "message": msg }),
        )
    })
}

fn extract_action_str(args: &Map<String, Value>) -> Option<&str> {
    args.get("action")
        .or_else(|| args.get("op"))
        .and_then(Value::as_str)
        .map(str::trim)
}

fn extract_plugin_id_arg(args: &Map<String, Value>) -> Option<&str> {
    args.get("plugin_id")
        .or_else(|| args.get("id"))
        .or_else(|| args.get("plugin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

async fn apply_config_patch_result(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
    err_code: &str,
) -> ConciergeOutcome {
    match owner.config_apply(patch).await {
        Ok(report) => done(json!({
            "ok": true,
            "action": action,
            "result": extra,
            "reloaded": {
                "valve": report.valve,
                "provider": report.provider,
                "plugins": report.plugins,
            },
            "restart_required": report.restart_required,
        })),
        Err(err) => refuse(
            err_code,
            json!({
                "code": err_code,
                "action": action,
                "message": err.message,
            }),
        ),
    }
}

fn parse_account_triple(args: &Map<String, Value>) -> Result<(&str, &str, &str), ConciergeOutcome> {
    let Some(actor_id) = req_non_empty_str(args, "actor_id") else {
        return Err(refuse(
            "MISSING_ACTOR_ID",
            json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
        ));
    };
    let Some(body_id) = req_non_empty_str(args, "body_id") else {
        return Err(refuse(
            "MISSING_BODY_ID",
            json!({ "code": "MISSING_BODY_ID", "message": "non-empty 'body_id' is required" }),
        ));
    };
    let Some(account_id) = req_non_empty_str(args, "account_id") else {
        return Err(refuse(
            "MISSING_ACCOUNT_ID",
            json!({ "code": "MISSING_ACCOUNT_ID", "message": "non-empty 'account_id' is required" }),
        ));
    };
    Ok((actor_id, body_id, account_id))
}

fn populate_soul_mutation_params(
    args: &Map<String, Value>,
    params: &mut Map<String, Value>,
    display_name: Option<&str>,
) {
    if let Some(dn) = display_name {
        params.insert("display_name".to_owned(), json!(dn));
    }
    for k in ["bio", "avatar_url"] {
        if let Some(v) = args.get(k) {
            params.insert(k.to_owned(), v.clone());
        }
    }
    let mut cfg_patch = args
        .get("config_patch")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut soul_sec = cfg_patch
        .get("soul")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for k in ["instructions", "timezone", "language"] {
        if let Some(v) = args.get(k) {
            soul_sec.insert(k.to_owned(), v.clone());
        }
    }
    if !soul_sec.is_empty() {
        cfg_patch.insert("soul".to_owned(), Value::Object(soul_sec));
    }
    if let Some(model) = args.get("model") {
        cfg_patch.insert("model".to_owned(), model.clone());
    }
    if !cfg_patch.is_empty() {
        params.insert("config_patch".to_owned(), Value::Object(cfg_patch));
    }
}

// ---------------------------------------------------------------------------
// Task 3.2: system.config_inspect & system.status_diagnose
// ---------------------------------------------------------------------------

fn handle_config_inspect(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };

    let section_filter = args
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let key_filter = args
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_advanced = args
        .get("include_advanced")
        .and_then(Value::as_bool)
        .unwrap_or(key_filter.is_some() || section_filter.is_some());

    let cfg = owner.config_snapshot();
    let schema = config_schema();
    let presence = secret_presence_map(owner.secrets_path());

    if let Some(sec) = section_filter
        && !schema.sections.iter().any(|s| s.id == sec)
    {
        let valid: Vec<&str> = schema.sections.iter().map(|s| s.id.as_str()).collect();
        return refuse(
            "UNKNOWN_SECTION",
            json!({
                "code": "UNKNOWN_SECTION",
                "section": sec,
                "valid_sections": valid,
                "message": format!("unknown config section '{sec}'"),
            }),
        );
    }

    let mut items: Vec<Value> = Vec::new();

    // If caller passed a specific concrete key, resolve it directly (even for template descriptors).
    if let Some(concrete_key) = key_filter {
        if let Some(desc) = find_setting(concrete_key) {
            if section_filter.is_none_or(|s| s == desc.section) {
                items.push(render_inspected_setting(
                    &desc,
                    concrete_key,
                    &cfg,
                    &presence,
                    owner.secrets_path(),
                ));
            }
        } else {
            // Also allow prefix matching (e.g. "valve." or "model.output_limits")
            for desc in &schema.settings {
                if section_filter.is_some_and(|s| s != desc.section) {
                    continue;
                }
                if !include_advanced && desc.tier == SettingTier::Advanced {
                    continue;
                }
                if desc.key == concrete_key
                    || desc.key.starts_with(&format!("{concrete_key}."))
                    || desc.key.starts_with(concrete_key)
                {
                    items.push(render_inspected_setting(
                        desc,
                        &desc.key,
                        &cfg,
                        &presence,
                        owner.secrets_path(),
                    ));
                }
            }
            if items.is_empty() {
                return refuse(
                    "UNKNOWN_CONFIG_KEY",
                    json!({
                        "code": "UNKNOWN_CONFIG_KEY",
                        "key": concrete_key,
                        "message": format!("unknown configuration key '{concrete_key}'"),
                    }),
                );
            }
        }
    } else {
        for desc in &schema.settings {
            if section_filter.is_some_and(|s| s != desc.section) {
                continue;
            }
            if !include_advanced && desc.tier == SettingTier::Advanced {
                continue;
            }
            items.push(render_inspected_setting(
                desc,
                &desc.key,
                &cfg,
                &presence,
                owner.secrets_path(),
            ));
        }
    }

    let sections_meta: Vec<Value> = schema
        .sections
        .iter()
        .filter(|s| section_filter.is_none_or(|f| f == s.id))
        .map(|s| {
            json!({
                "id": s.id,
                "label": s.label,
                "description": s.description,
            })
        })
        .collect();

    done(json!({
        "ok": true,
        "schema_version": schema.version,
        "section": section_filter,
        "key": key_filter,
        "include_advanced": include_advanced,
        "sections": sections_meta,
        "settings": items,
    }))
}

fn render_inspected_setting(
    desc: &SettingDescriptor,
    effective_key: &str,
    cfg: &GatewayConfig,
    presence: &BTreeMap<String, SecretPresence>,
    secrets_path: &Path,
) -> Value {
    let mut obj = Map::new();
    obj.insert("key".to_owned(), json!(effective_key));
    obj.insert("label".to_owned(), json!(desc.label));
    obj.insert("description".to_owned(), json!(desc.description));
    obj.insert("section".to_owned(), json!(desc.section));
    if !desc.subsection.eq_ignore_ascii_case(&desc.section) {
        obj.insert("subsection".to_owned(), json!(desc.subsection));
    }
    obj.insert(
        "kind".to_owned(),
        serde_json::to_value(&desc.kind).unwrap_or(Value::Null),
    );
    obj.insert(
        "tier".to_owned(),
        serde_json::to_value(desc.tier).unwrap_or(Value::Null),
    );
    obj.insert(
        "apply_mode".to_owned(),
        serde_json::to_value(desc.apply_mode).unwrap_or(Value::Null),
    );
    obj.insert("apply_badge".to_owned(), json!(desc.apply_mode.badge()));
    obj.insert(
        "security_sensitive".to_owned(),
        json!(desc.security_sensitive),
    );

    match &desc.kind {
        SettingKind::Secret { .. } => {
            // Strict zero-secret guarantee: NEVER read or return plaintext values, ONLY `configured` + `source`.
            if effective_key.contains('<') {
                let mut entries = Vec::new();
                if effective_key == "providers.<id>.api_key" {
                    let active_key = cfg
                        .model
                        .catalog_provider
                        .as_deref()
                        .map(|id| format!("providers.{id}.api_key"));
                    for (k, p) in presence {
                        if k.starts_with("providers.")
                            && k.ends_with(".api_key")
                            && (p.configured || active_key.as_deref() == Some(k.as_str()))
                        {
                            entries.push(json!({
                                "key": k,
                                "configured": p.configured,
                                "source": p.source,
                            }));
                        }
                    }
                } else if effective_key == "env.<NAME>" {
                    let mut env_names: BTreeSet<String> = presence
                        .keys()
                        .filter_map(|k| k.strip_prefix("env.").map(str::to_owned))
                        .collect();
                    for plugin in cfg.effective_plugins() {
                        if let BodyTransportConfig::Stdio { args, .. } = &plugin.transport {
                            for name in env_names_from_args(args) {
                                env_names.insert(name);
                            }
                        }
                    }
                    for name in env_names {
                        let p = env_secret_presence(secrets_path, &name);
                        entries.push(json!({
                            "key": format!("env.{name}"),
                            "configured": p.configured,
                            "source": p.source,
                        }));
                    }
                }
                let any_configured = entries.iter().any(|e| {
                    e.get("configured")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                });
                obj.insert("configured".to_owned(), json!(any_configured));
                obj.insert("entries".to_owned(), Value::Array(entries));
            } else {
                let p = if let Some(env_name) = effective_key.strip_prefix("env.") {
                    env_secret_presence(secrets_path, env_name)
                } else {
                    presence
                        .get(effective_key)
                        .cloned()
                        .unwrap_or(SecretPresence {
                            configured: false,
                            source: "none".to_owned(),
                        })
                };
                obj.insert("configured".to_owned(), json!(p.configured));
                obj.insert("source".to_owned(), json!(p.source));
            }
        }
        _ => {
            let val = extract_config_value(cfg, effective_key)
                .or_else(|| desc.default_value.clone())
                .unwrap_or(Value::Null);
            obj.insert("value".to_owned(), val);
        }
    }

    Value::Object(obj)
}

fn extract_config_value(cfg: &GatewayConfig, key: &str) -> Option<Value> {
    if let Some(val) = crate::config_schema::json_value_at_key(&cfg.to_json_tree(), key) {
        return Some(val.clone());
    }
    if key.starts_with("model.extra_headers.") {
        return Some(Value::Null);
    }
    if let Some(rest) = key.strip_prefix("plugins.")
        && let Some((pid, field)) = rest.split_once('.')
        && let Some(plugin) = cfg.effective_plugins().into_iter().find(|p| p.id == pid)
    {
        return match field {
            "display_name" => Some(json!(plugin.display_name)),
            "enabled" => Some(json!(plugin.enabled)),
            "kind" => Some(json!(plugin.kind.as_str())),
            "dependencies" => Some(json!(plugin.dependencies)),
            "optional_dependencies" => Some(json!(plugin.optional_dependencies)),
            "transport" => Some(json!(match plugin.transport {
                BodyTransportConfig::Stdio { .. } => "stdio",
                BodyTransportConfig::UnixSocket { .. } => "unix_socket",
            })),
            "command" => match plugin.transport {
                BodyTransportConfig::Stdio { command, .. } => Some(json!(command)),
                BodyTransportConfig::UnixSocket { .. } => Some(Value::Null),
            },
            "args" => match plugin.transport {
                BodyTransportConfig::Stdio { args, .. } => Some(json!(args)),
                BodyTransportConfig::UnixSocket { .. } => Some(Value::Null),
            },
            "socket_path" => match plugin.transport {
                BodyTransportConfig::UnixSocket { path } => Some(json!(path.display().to_string())),
                BodyTransportConfig::Stdio { .. } => Some(Value::Null),
            },
            _ => None,
        };
    }
    if let Some(cap) = key.strip_prefix("permission_bases.")
        && !cap.contains('<')
    {
        let tier = cfg.rbac.as_ref().and_then(|r| {
            r.permission_bases.get(cap).map(|opt| match opt {
                None => "owner-only",
                Some(t) => t.as_str(),
            })
        });
        return Some(json!(tier));
    }
    None
}

async fn handle_status_diagnose(owner: &GatewayOwner) -> (ReceiptOutcome, Option<String>, Value) {
    let cfg = owner.config_snapshot();
    let sup_list = owner.supervisor().list();
    let sup_map: BTreeMap<String, crate::supervisor::PluginInfo> =
        sup_list.into_iter().map(|i| (i.id.clone(), i)).collect();

    let mut plugins_out = Vec::new();
    for plugin in cfg.effective_plugins() {
        let info = sup_map.get(&plugin.id);
        let state = info.map_or(PluginState::Stopped, |i| i.state);
        let mut needs = info.map_or_else(Vec::new, |i| i.needs.clone());
        let mut reason = info.and_then(|i| i.reason.clone());
        let ready = if state == PluginState::Running {
            true
        } else if let Some(r) = owner.supervisor().readiness(&plugin.id).await {
            if !r.ready {
                needs = r.needs.clone();
                if reason.is_none() {
                    reason = Some(r.reason());
                }
            }
            r.ready
        } else {
            needs.is_empty() && state != PluginState::NeedsSetup
        };

        let guidance = if !ready || state == PluginState::NeedsSetup {
            plugin_setup_guidance(&plugin.id, &needs)
        } else if state == PluginState::Failed {
            vec![format!(
                "Inspect logs or open `/settings` -> Plugins -> {} to review plugin configuration.",
                plugin.id
            )]
        } else {
            Vec::new()
        };

        plugins_out.push(json!({
            "id": plugin.id,
            "kind": plugin.kind.as_str(),
            "enabled": plugin.enabled,
            "state": state.as_str(),
            "reason": reason,
            "body_id": info.and_then(|i| i.body_id.as_deref()),
            "readiness": {
                "ready": ready,
                "needs": needs,
                "guidance": guidance,
            },
        }));
    }

    let toggles = cfg.valve.rule_toggles();
    let (used, limit) = owner
        .handle()
        .budget()
        .snapshot(owner.handle().clock().now());

    let synthetic_guest = ActorId::new("__guest_probe__");
    let guest_can_converse = monoharness_valve::agent_converse_permitted(
        cfg.rbac.as_ref(),
        Some(owner.owner_actor()),
        &synthetic_guest,
        None,
        false,
        cfg.valve.guest_access,
    );
    let role_names: Vec<String> = cfg
        .rbac
        .as_ref()
        .map(|r| r.roles.keys().cloned().collect())
        .unwrap_or_default();

    done(json!({
        "ok": true,
        "plugins": plugins_out,
        "valve": {
            "mode": cfg.valve.mode,
            "guest_access": cfg.valve.guest_access,
            "max_chain_wakes": cfg.valve.max_chain_wakes,
            "quiet_hours_enabled": cfg.valve.quiet_hours,
            "quiet_hours_start": cfg.valve.quiet_hours_start,
            "quiet_hours_end": cfg.valve.quiet_hours_end,
            "rule_toggles": {
                "cedar_abac": toggles.cedar_abac,
                "line2_scope": toggles.line2_scope,
                "taint_blocking": toggles.taint_blocking,
                "pending_approval": toggles.pending_approval,
                "budget_guard": toggles.budget_guard,
                "chain_brake": toggles.chain_brake,
                "quiet_hours": toggles.quiet_hours,
                "proactive_cap": toggles.proactive_cap,
            },
        },
        "budget": {
            "daily_tokens_used": used,
            "daily_token_limit": limit,
            "remaining": limit.saturating_sub(used),
        },
        "rbac": {
            "enabled": cfg.rbac.is_some(),
            "fallback_role": cfg.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()),
            "guest_can_converse": guest_can_converse,
            "roles": role_names,
            "person_count": cfg.persons.len(),
        },
        "soul": {
            "name": cfg.soul.name,
            "language": cfg.soul.language,
            "timezone": cfg.soul.timezone,
        },
        "model": {
            "provider": cfg.model.catalog_provider.as_deref().unwrap_or_else(|| cfg.model.provider.as_str()),
            "model": cfg.model.model,
        },
    }))
}

fn plugin_setup_guidance(plugin_id: &str, needs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in needs {
        if item == "pairing" {
            out.push(format!(
                "Complete device pairing with `monoharness pair {plugin_id}` or open `/settings` -> Plugins -> {plugin_id}."
            ));
        } else if let Some(env_name) = item.strip_prefix("secret:") {
            out.push(format!(
                "Configure the required secret with `monoharness secret set --env {env_name}` or open `/settings` -> Providers & Secrets."
            ));
        } else {
            out.push(format!(
                "Resolve `{item}` via `/settings` -> Plugins -> {plugin_id}."
            ));
        }
    }
    if out.is_empty() {
        out.push(format!(
            "Open `/settings` -> Plugins -> {plugin_id} to complete setup."
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Task 3.3: system.config_set
// ---------------------------------------------------------------------------

fn is_secret_key_for_concierge(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower.starts_with("secrets.")
        || lower.starts_with("env.")
        || matches!(
            lower.as_str(),
            "embed_api_key"
                | "attachment_master_key"
                | "attestation_key"
                | "model_api_key"
                | "approval_attestation_key"
        )
        || lower.ends_with(".api_key")
        || lower.ends_with(".secret")
        || lower.ends_with(".token")
        || lower.ends_with(".password")
        || crate::secrets::is_forbidden_secret_key(&lower)
}

fn secret_write_refusal(key: &str) -> (ReceiptOutcome, Option<String>, Value) {
    // STRICT SECRET SAFETY: never echo the supplied secret value anywhere!
    refuse(
        "SECRET_WRITE_FORBIDDEN",
        json!({
            "code": "SECRET_WRITE_FORBIDDEN",
            "key": key,
            "message": format!(
                "Refused to write secret key '{key}' through system.config_set. Secrets are strictly isolated from the agent."
            ),
            "remediation": {
                "tui": ["Run `/login` for provider API keys", "Open `/settings` -> Providers & Secrets"],
                "cli": ["Run `monoharness secret set --provider <id>` or `monoharness secret set --env <NAME>`"],
            },
        }),
    )
}

async fn handle_config_set(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let flattened = match flatten_config_patch_keys(payload) {
        Ok(map) => map,
        Err(reason) => {
            return refuse(
                "INVALID_PATCH",
                json!({
                    "code": "INVALID_PATCH",
                    "message": format!("failed to parse config patch: {reason}"),
                }),
            );
        }
    };

    // Wave 5 (#25): belt-and-braces meta strip + quiet-hours alias normalization.
    // `human_prompt` must never reach validation/persistence, and agents commonly
    // send bare `quiet_hours_start`/`quiet_hours_end`/`quiet_hours` keys — map them
    // onto their canonical valve.* settings so the values actually persist.
    let mut flattened = flattened;
    flattened.retain(|key, _| {
        !key.rsplit('.')
            .next()
            .is_some_and(|last| last.eq_ignore_ascii_case("human_prompt"))
    });
    for (bare, canonical) in [
        ("quiet_hours", "valve.quiet_hours"),
        ("quiet_hours_start", "valve.quiet_hours_start"),
        ("quiet_hours_end", "valve.quiet_hours_end"),
    ] {
        if let Some(v) = flattened.remove(bare) {
            flattened.entry(canonical.to_owned()).or_insert(v);
        }
    }

    if flattened.is_empty() {
        return refuse(
            "EMPTY_PATCH",
            json!({
                "code": "EMPTY_PATCH",
                "message": "configuration patch must specify at least one key",
            }),
        );
    }

    // Fail-closed validation pass BEFORE touching disk.
    for (key, val) in &flattened {
        if is_secret_key_for_concierge(key) {
            return secret_write_refusal(key);
        }

        let Some(desc) = find_setting(key) else {
            return refuse(
                "UNKNOWN_CONFIG_KEY",
                json!({
                    "code": "UNKNOWN_CONFIG_KEY",
                    "key": key,
                    "message": format!("unknown configuration key '{key}'"),
                }),
            );
        };

        if matches!(desc.kind, SettingKind::Secret { .. }) {
            return secret_write_refusal(key);
        }

        if let Err(err_val) = validate_setting_value(&desc, key, val) {
            return refuse("INVALID_CONFIG_VALUE", err_val);
        }
    }

    let nested_patch = unflatten_dotted_patch(&flattened);
    let applied_keys: Vec<String> = flattened.keys().cloned().collect();

    match owner.config_apply(&nested_patch).await {
        Ok(report) => done(json!({
            "ok": true,
            "applied_keys": applied_keys,
            "reloaded": {
                "valve": report.valve,
                "provider": report.provider,
                "plugins": report.plugins,
            },
            "restart_required": report.restart_required,
        })),
        Err(err) => refuse(
            "CONFIG_APPLY_FAILED",
            json!({
                "code": "CONFIG_APPLY_FAILED",
                "applied_keys": [],
                "message": err.message,
            }),
        ),
    }
}

fn validate_setting_value(desc: &SettingDescriptor, key: &str, val: &Value) -> Result<(), Value> {
    // Invariant-locked settings
    if key == "version" {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "config schema version cannot be changed",
        }));
    }
    if key == "identity.heuristic_merge_enabled" && val == &Value::Bool(true) {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "identity.heuristic_merge_enabled is invariant-locked to false",
        }));
    }
    if key == "identity.owner_escalation_guard" && val == &Value::Bool(false) {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "identity.owner_escalation_guard is invariant-locked to true",
        }));
    }

    if val.is_null() {
        if desc.optional || desc.key.contains('<') {
            return Ok(());
        }
        return Err(json!({
            "code": "INVALID_CONFIG_VALUE",
            "key": key,
            "message": format!("key '{key}' is required and cannot be set to null"),
        }));
    }

    match &desc.kind {
        SettingKind::Bool => {
            if !val.is_boolean() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "boolean",
                    "message": format!("key '{key}' expects a boolean"),
                }));
            }
        }
        SettingKind::Enum { options } => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": options.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
                    "message": format!("key '{key}' expects a string enum value"),
                }));
            };
            if !options.iter().any(|o| o.value == s) {
                let allowed: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "allowed": allowed,
                    "message": format!(
                        "invalid value '{s}' for '{key}'; allowed values: [{}]",
                        allowed.join(", ")
                    ),
                }));
            }
        }
        SettingKind::Number { min, max, is_float } => {
            let Some(num) = val.as_f64() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("key '{key}' expects a number in [{min}, {max}]"),
                }));
            };
            if !num.is_finite() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' must be a finite number"),
                }));
            }
            if !is_float && !(val.is_i64() || val.is_u64()) {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("key '{key}' expects an integer in [{min}, {max}]"),
                }));
            }
            if num < *min || num > *max {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("value {num} for '{key}' is out of bounds [{min}, {max}]"),
                }));
            }
        }
        SettingKind::Text => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "string",
                    "message": format!("key '{key}' expects a string"),
                }));
            };
            if !desc.optional && s.trim().is_empty() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' must not be empty"),
                }));
            }
            if matches!(key, "valve.quiet_hours_start" | "valve.quiet_hours_end")
                && !s.trim().is_empty()
                && let Err(reason) = crate::config::parse_quiet_hour_str(s)
            {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": reason,
                }));
            }
        }
        SettingKind::Path { must_exist } => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "path string",
                    "message": format!("key '{key}' expects a filesystem path string"),
                }));
            };
            if !desc.optional && s.trim().is_empty() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' path must not be empty"),
                }));
            }
            if *must_exist && !s.trim().is_empty() && !Path::new(s).exists() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("path '{s}' for '{key}' does not exist"),
                }));
            }
        }
        SettingKind::List => {
            let Some(arr) = val.as_array() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "array",
                    "message": format!("key '{key}' expects a JSON array"),
                }));
            };
            if !arr.iter().all(Value::is_string) {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "array of strings",
                    "message": format!("key '{key}' expects an array of strings"),
                }));
            }
        }
        SettingKind::Map => {
            if !desc.key.contains('<') && !val.is_object() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "object",
                    "message": format!("key '{key}' expects a JSON object"),
                }));
            }
        }
        SettingKind::Secret { .. } => {
            return Err(json!({
                "code": "SECRET_WRITE_FORBIDDEN",
                "key": key,
                "message": "secret keys cannot be written via system.config_set",
            }));
        }
    }

    Ok(())
}

fn unflatten_dotted_patch(flat: &BTreeMap<String, Value>) -> Value {
    let mut root = Map::new();
    for (key, val) in flat {
        let segments = split_config_key_segments(key);
        insert_nested(&mut root, &segments, val.clone());
    }
    Value::Object(root)
}

/// Splits a canonical dotted config key into TOML table path segments while preserving dots
/// inside keys whose table names legitimately contain dots (e.g. `permission_bases.chat.speak`,
/// `places.tg:123.allow`, `model.prices.openai/gpt-4o.input_per_mtok`).
fn split_config_key_segments(key: &str) -> Vec<String> {
    if let Some(cap) = key.strip_prefix("permission_bases.")
        && !cap.is_empty()
    {
        return vec!["permission_bases".to_owned(), cap.to_owned()];
    }
    if let Some(rest) = key.strip_prefix("places.")
        && let Some((place, field)) = rest.rsplit_once('.')
        && matches!(field, "allow" | "deny")
        && !place.is_empty()
    {
        return vec!["places".to_owned(), place.to_owned(), field.to_owned()];
    }
    if let Some(rest) = key.strip_prefix("model.prices.")
        && let Some((id, field)) = rest.rsplit_once('.')
        && matches!(field, "input_per_mtok" | "output_per_mtok")
        && !id.is_empty()
    {
        return vec![
            "model".to_owned(),
            "prices".to_owned(),
            id.to_owned(),
            field.to_owned(),
        ];
    }
    key.split('.').map(str::to_owned).collect()
}

fn insert_nested(map: &mut Map<String, Value>, segments: &[String], val: Value) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert(first.clone(), val);
        return;
    }
    let child = map
        .entry(first.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    if let Some(child_map) = child.as_object_mut() {
        insert_nested(child_map, rest, val);
    }
}

// ---------------------------------------------------------------------------
// Task 3.4: system.plugin_manage
// ---------------------------------------------------------------------------

/// Auto-registers a built-in preset through the exact register path
/// (preset entry shape, `config_apply`, snapshot re-read) and returns
/// its effective config. `None` for non-presets or apply failures, so
/// callers keep today's UNKNOWN_PLUGIN refusal for custom plugins.
async fn auto_register_preset(
    owner: &GatewayOwner,
    args: &serde_json::Map<String, Value>,
    pid: &str,
) -> Option<crate::config::PluginConfig> {
    let custom_args: Option<Vec<String>> = args.get("args").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    let (kind_str, cmd, final_args, ready_by_default) =
        if let Some(preset) = crate::plugin_presets::find_plugin_preset(pid) {
            let cmd = crate::plugin_presets::resolve_builtin_command(&preset).0;
            let final_args = custom_args.unwrap_or(preset.default_args);
            let ready = !preset.needs_pairing && preset.secret_hints.is_empty();
            (preset.kind.as_str().to_owned(), cmd, final_args, ready)
        } else if let Some((path, kind, default_args)) =
            crate::plugin_presets::discover_plugin_command_on_disk(pid)
        {
            let final_args = custom_args.unwrap_or(default_args);
            (
                kind.as_str().to_owned(),
                path.display().to_string(),
                final_args,
                true,
            )
        } else {
            return None;
        };
    let enabled = args
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(ready_by_default);
    let entry = json!({
        "kind": kind_str,
        "enabled": enabled,
        "transport": "stdio",
        "command": cmd,
        "args": final_args,
    });
    let patch = json!({ "plugins": { pid: entry } });
    owner.config_apply(&patch).await.ok()?;
    owner
        .config_snapshot()
        .effective_plugins()
        .into_iter()
        .find(|p| p.id == pid)
}

async fn handle_plugin_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };

    let action = extract_action_str(&args).unwrap_or("list");
    let plugin_id = extract_plugin_id_arg(&args);

    let cfg = owner.config_snapshot();
    let configured = cfg.effective_plugins();

    match action {
        "discover" => {
            let env_ctx = owner.plugin_env_context();
            let mut rows = Vec::new();
            let mut seen = std::collections::BTreeSet::new();
            for p in &configured {
                seen.insert(p.id.clone());
                let r = crate::readiness::probe_plugin_setup(p, &env_ctx).await;
                let steps = r.effective_setup_steps(&p.id);
                let mut status_row =
                    build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await;
                if let Some(obj) = status_row.as_object_mut() {
                    obj.insert("installed".to_owned(), json!(true));
                    obj.insert("setup_steps".to_owned(), json!(steps));
                    if let Some(schema) = r.config_schema {
                        obj.insert("config_schema".to_owned(), schema);
                    }
                }
                rows.push(status_row);
            }
            for preset in crate::plugin_presets::all_plugin_presets() {
                if seen.contains(&preset.id) {
                    continue;
                }
                let binary_found = crate::plugin_presets::discover_builtin_binary(&preset)
                    .map(|p| p.display().to_string());
                rows.push(json!({
                    "id": preset.id,
                    "display_name": preset.display_name,
                    "description": preset.description,
                    "kind": preset.kind.as_str(),
                    "tier": preset.tier,
                    "installed": false,
                    "enabled": false,
                    "binary_found": binary_found,
                    "secret_hints": preset.secret_hints,
                    "needs_pairing": preset.needs_pairing,
                }));
            }
            done(json!({ "ok": true, "action": "discover", "plugins": rows }))
        }
        "register" | "install" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required to register/install a plugin",
                    }),
                );
            };
            if !is_valid_plugin_slug(pid) {
                return refuse(
                    "INVALID_PLUGIN_ID",
                    json!({
                        "code": "INVALID_PLUGIN_ID",
                        "plugin_id": pid,
                        "message": "plugin_id may only contain ASCII letters, digits, '-' or '_'",
                    }),
                );
            }
            let plugin_entry = if let Some(preset) = crate::plugin_presets::find_plugin_preset(pid)
            {
                let cmd = crate::plugin_presets::resolve_builtin_command(&preset).0;
                let custom_args: Option<Vec<String>> =
                    args.get("args").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    });
                let final_args = custom_args.unwrap_or(preset.default_args);
                let ready_by_default = !preset.needs_pairing && preset.secret_hints.is_empty();
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(ready_by_default);
                json!({
                    "kind": preset.kind.as_str(),
                    "enabled": enabled,
                    "transport": "stdio",
                    "command": cmd,
                    "args": final_args,
                })
            } else {
                let kind_str = args
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("capability")
                    .to_owned();
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(socket_path) = args.get("socket_path").and_then(Value::as_str) {
                    json!({
                        "kind": kind_str,
                        "enabled": enabled,
                        "transport": "unix_socket",
                        "socket_path": socket_path,
                    })
                } else if let Some(command) = args.get("command").and_then(Value::as_str) {
                    let cmd_args: Vec<String> = args
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "kind": kind_str,
                        "enabled": enabled,
                        "transport": "stdio",
                        "command": command,
                        "args": cmd_args,
                    })
                } else if let Some((path, kind, default_args)) =
                    crate::plugin_presets::discover_plugin_command_on_disk(pid)
                {
                    let cmd_args: Vec<String> = args
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or(default_args);
                    json!({
                        "kind": args.get("kind").and_then(Value::as_str).unwrap_or(kind.as_str()),
                        "enabled": args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                        "transport": "stdio",
                        "command": path.display().to_string(),
                        "args": cmd_args,
                    })
                } else {
                    return refuse(
                        "MISSING_TRANSPORT",
                        json!({
                            "code": "MISSING_TRANSPORT",
                            "plugin_id": pid,
                            "message": format!("plugin '{pid}' is not a built-in preset; provide 'command' (and optional 'args') or 'socket_path'"),
                        }),
                    );
                }
            };
            let patch = json!({
                "plugins": {
                    pid: plugin_entry
                }
            });
            match owner.config_apply(&patch).await {
                Ok(report) => {
                    let updated_cfg = owner.config_snapshot();
                    let env_ctx = owner.plugin_env_context();
                    let (ready, setup_steps) = if let Some(pcfg) = updated_cfg
                        .effective_plugins()
                        .into_iter()
                        .find(|p| p.id == pid)
                    {
                        let r = crate::readiness::probe_plugin_setup(&pcfg, &env_ctx).await;
                        let steps = r.effective_setup_steps(pid);
                        (r.ready, steps)
                    } else {
                        (true, Vec::new())
                    };
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "ready": ready,
                        "setup_steps": setup_steps,
                        "reloaded": report,
                    }))
                }
                Err(err) => refuse(
                    "PLUGIN_REGISTER_FAILED",
                    json!({
                        "code": "PLUGIN_REGISTER_FAILED",
                        "plugin_id": pid,
                        "message": err.message,
                    }),
                ),
            }
        }
        "unregister" | "remove" | "uninstall" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required to unregister/remove a plugin",
                    }),
                );
            };
            if owner.is_plugin_managed(pid) {
                return refuse(
                    "PLUGIN_MANAGED",
                    json!({
                        "code": "PLUGIN_MANAGED",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is managed and cannot be removed or uninstalled"),
                    }),
                );
            }
            let _ = owner.plugins_stop(pid).await;
            let patch = json!({ "plugins": { pid: Value::Null } });
            match owner.config_apply(&patch).await {
                Ok(report) => done(json!({
                    "ok": true,
                    "action": action,
                    "plugin_id": pid,
                    "reloaded": report,
                })),
                Err(err) => refuse(
                    "PLUGIN_REMOVE_FAILED",
                    json!({
                        "code": "PLUGIN_REMOVE_FAILED",
                        "plugin_id": pid,
                        "message": err.message,
                    }),
                ),
            }
        }
        "setup" | "pair" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required for setup",
                    }),
                );
            };
            let mut owned_registered: Option<crate::config::PluginConfig> = None;
            if !configured.iter().any(|p| p.id == pid) {
                owned_registered = auto_register_preset(owner, &args, pid).await;
                if owned_registered.is_none() {
                    return refuse(
                        "UNKNOWN_PLUGIN",
                        json!({
                            "code": "UNKNOWN_PLUGIN",
                            "plugin_id": pid,
                            "message": format!("plugin '{pid}' is not registered yet; call system.plugin_manage action='register' first"),
                        }),
                    );
                }
            }
            let p = configured
                .iter()
                .find(|p| p.id == pid)
                .or(owned_registered.as_ref())
                .expect("registered or refused above");
            let env_ctx = owner.plugin_env_context();
            let readiness = crate::readiness::probe_plugin_setup(p, &env_ctx).await;
            let steps = readiness.effective_setup_steps(pid);
            let requested_step = args
                .get("step_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let step = if let Some(sid) = requested_step {
                steps.iter().find(|s| s.id == sid).cloned()
            } else {
                steps.first().cloned()
            };
            let Some(step) = step else {
                return done(json!({
                    "ok": true,
                    "action": action,
                    "plugin_id": pid,
                    "ready": readiness.ready,
                    "message": if readiness.ready {
                        format!("plugin '{pid}' is already ready and requires no setup steps")
                    } else {
                        format!("plugin '{pid}' reported no declarative setup steps: {}", readiness.detail)
                    },
                }));
            };
            let now_ms = owner.handle().clock().now().as_millis();
            let auto_start = args
                .get("auto_start")
                .and_then(Value::as_bool)
                .unwrap_or(p.enabled)
                .then(|| pid.to_owned());

            match step.kind.as_str() {
                "secret_input" => {
                    let key = step
                        .secret_env
                        .clone()
                        .unwrap_or_else(|| format!("{}_TOKEN", pid.to_ascii_uppercase()));
                    let session = owner.interactions().create(
                        step.title,
                        if step.description.is_empty() {
                            format!("Enter secret '{key}' for plugin '{pid}'")
                        } else {
                            step.description
                        },
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::SecretInput {
                            section: "env".to_owned(),
                            key,
                            help_url: None,
                        },
                        auto_start,
                        now_ms,
                    );
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "awaiting_user_interaction",
                    }))
                }
                "subprocess_stream" => {
                    let crate::config::BodyTransportConfig::Stdio { command, .. } = &p.transport
                    else {
                        return refuse(
                            "UNSUPPORTED_SETUP_TRANSPORT",
                            json!({
                                "code": "UNSUPPORTED_SETUP_TRANSPORT",
                                "plugin_id": pid,
                                "message": "subprocess_stream setup requires a stdio plugin binary",
                            }),
                        );
                    };
                    let mut cmd_args = step.command_args.clone();
                    if let Some(Value::Object(param_map)) = args.get("params") {
                        for (k, v) in param_map {
                            if !is_valid_plugin_slug(k) {
                                continue;
                            }
                            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                cmd_args.push(format!("--{k}"));
                                cmd_args.push(s.to_owned());
                            }
                        }
                    }
                    let session = owner.interactions().create(
                        step.title,
                        if step.description.is_empty() {
                            format!("Running interactive setup for '{pid}'")
                        } else {
                            step.description
                        },
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::LiveStatus {
                            message: format!("Starting setup for '{pid}'…"),
                            progress_pct: None,
                            can_confirm: false,
                        },
                        auto_start.clone(),
                        now_ms,
                    );
                    let envs = crate::plugins::build_plugin_env(pid, &env_ctx);
                    let mgr = owner.interactions().clone();
                    let ix_id = session.id.clone();
                    let supervisor = owner.supervisor().clone();
                    let start_pid = auto_start;
                    crate::interactions::spawn_setup_subprocess(
                        mgr,
                        ix_id,
                        command.clone(),
                        cmd_args,
                        envs,
                        move || async move {
                            if let Some(pid_to_start) = start_pid {
                                let _ = supervisor.start(&pid_to_start).await;
                            }
                        },
                    );
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "streaming",
                    }))
                }
                other => {
                    let session = owner.interactions().create(
                        step.title,
                        step.description,
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::LiveStatus {
                            message: format!("Setup step '{other}' requested for '{pid}'"),
                            progress_pct: None,
                            can_confirm: true,
                        },
                        auto_start,
                        now_ms,
                    );
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "awaiting_user_interaction",
                    }))
                }
            }
        }
        "list" => {
            let mut rows = Vec::new();
            for p in &configured {
                rows.push(build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await);
            }
            done(json!({ "ok": true, "action": "list", "plugins": rows }))
        }
        "status" => {
            if let Some(pid) = plugin_id {
                let Some(p) = configured.iter().find(|p| p.id == pid) else {
                    return refuse(
                        "UNKNOWN_PLUGIN",
                        json!({
                            "code": "UNKNOWN_PLUGIN",
                            "plugin_id": pid,
                            "message": format!("plugin '{pid}' is not configured"),
                        }),
                    );
                };
                let row = build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await;
                done(json!({ "ok": true, "action": "status", "plugin": row }))
            } else {
                let mut rows = Vec::new();
                for p in &configured {
                    rows.push(
                        build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await,
                    );
                }
                done(json!({ "ok": true, "action": "status", "plugins": rows }))
            }
        }
        "enable" | "disable" | "start" | "stop" | "restart" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": format!("plugin_id is required for action '{action}'"),
                    }),
                );
            };
            let mut owned_registered: Option<crate::config::PluginConfig> = None;
            if !configured.iter().any(|p| p.id == pid) && matches!(action, "enable" | "start") {
                owned_registered = auto_register_preset(owner, &args, pid).await;
            }
            let Some(p) = configured
                .iter()
                .find(|p| p.id == pid)
                .or(owned_registered.as_ref())
            else {
                return refuse(
                    "UNKNOWN_PLUGIN",
                    json!({
                        "code": "UNKNOWN_PLUGIN",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is not configured"),
                    }),
                );
            };

            if matches!(action, "disable" | "stop" | "restart") && owner.is_plugin_managed(pid) {
                return refuse(
                    "PLUGIN_MANAGED",
                    json!({
                        "code": "PLUGIN_MANAGED",
                        "plugin_id": pid,
                        "action": action,
                        "message": format!("plugin '{pid}' is managed and cannot be {action}ped/disabled"),
                    }),
                );
            }

            let soul_id = args
                .get("soul_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if action == "enable"
                && soul_id.is_none()
                && owner.plugin_assistant_scope(pid, &[])
                    == crate::plugins::AssistantScope::PerAssistant
            {
                return refuse(
                    "PLUGIN_SCOPE_PER_ASSISTANT_ONLY",
                    json!({
                        "code": "PLUGIN_SCOPE_PER_ASSISTANT_ONLY",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is per_assistant only; specify 'soul_id' to enable it for a specific assistant"),
                    }),
                );
            }

            // Enforce adapter-readiness before enabling, starting, or restarting.
            if matches!(action, "enable" | "start" | "restart")
                && let Some(r) = owner.supervisor().readiness(pid).await
                && !r.ready
            {
                let guidance = plugin_setup_guidance(pid, &r.needs);
                return refuse(
                    "NEEDS_SETUP",
                    json!({
                        "code": "NEEDS_SETUP",
                        "status": "NeedsSetup",
                        "plugin_id": pid,
                        "action": action,
                        "ready": false,
                        "needs": r.needs,
                        "reason": r.reason(),
                        "guidance": guidance,
                        "message": format!(
                            "Cannot {action} plugin '{pid}': {}. {}",
                            r.reason(),
                            guidance.join(" ")
                        ),
                    }),
                );
            }

            match action {
                "enable" => {
                    if let Some(sid) = soul_id {
                        match owner.plugin_set_enabled_soul(pid, true, Some(sid)).await {
                            Ok(()) => done(json!({
                                "ok": true,
                                "action": "enable",
                                "plugin_id": pid,
                                "soul_id": sid,
                            })),
                            Err(err) => refuse(
                                "PLUGIN_ENABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_ENABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    } else {
                        let patch = json!({ "plugins": { pid: { "enabled": true } } });
                        match owner.config_apply(&patch).await {
                            Ok(report) => {
                                let row =
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), true)
                                        .await;
                                done(json!({
                                    "ok": true,
                                    "action": "enable",
                                    "plugin_id": pid,
                                    "plugin": row,
                                    "reloaded": report,
                                }))
                            }
                            Err(err) => refuse(
                                "PLUGIN_ENABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_ENABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    }
                }
                "disable" => {
                    if let Some(sid) = soul_id {
                        match owner.plugin_set_enabled_soul(pid, false, Some(sid)).await {
                            Ok(()) => done(json!({
                                "ok": true,
                                "action": "disable",
                                "plugin_id": pid,
                                "soul_id": sid,
                            })),
                            Err(err) => refuse(
                                "PLUGIN_DISABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_DISABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    } else {
                        let patch = json!({ "plugins": { pid: { "enabled": false } } });
                        match owner.config_apply(&patch).await {
                            Ok(report) => {
                                let _ = owner.plugins_stop(pid).await;
                                let row =
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), false)
                                        .await;
                                done(json!({
                                    "ok": true,
                                    "action": "disable",
                                    "plugin_id": pid,
                                    "plugin": row,
                                    "reloaded": report,
                                }))
                            }
                            Err(err) => refuse(
                                "PLUGIN_DISABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_DISABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    }
                }
                "start" => match owner.plugins_start(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "start",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => plugin_lifecycle_error(owner, pid, "start", err),
                },
                "stop" => match owner.plugins_stop(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "stop",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => failed("PLUGIN_STOP_FAILED", err.message),
                },
                "restart" => match owner.plugins_restart(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "restart",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => plugin_lifecycle_error(owner, pid, "restart", err),
                },
                _ => unreachable!(),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "discover", "list", "status", "register", "install",
                    "unregister", "remove", "setup", "enable", "disable",
                    "start", "stop", "restart"
                ],
                "message": format!("unknown plugin_manage action '{other}'"),
            }),
        ),
    }
}

fn is_valid_plugin_slug(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_secret_like_plugin_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("private_key")
        || lower.ends_with("_key")
}

// ---------------------------------------------------------------------------
// Generic per-plugin TOML config (`system.plugin_config`)
// ---------------------------------------------------------------------------

async fn handle_plugin_config(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let action = extract_action_str(&args).unwrap_or("inspect");
    let Some(pid) = extract_plugin_id_arg(&args) else {
        return refuse(
            "MISSING_PLUGIN_ID",
            json!({ "code": "MISSING_PLUGIN_ID", "message": "plugin_id is required" }),
        );
    };
    if !is_valid_plugin_slug(pid) {
        return refuse(
            "INVALID_PLUGIN_ID",
            json!({ "code": "INVALID_PLUGIN_ID", "plugin_id": pid, "message": "invalid plugin_id" }),
        );
    }

    let env_ctx = owner.plugin_env_context();
    let cfg_dir = env_ctx
        .config_dir
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let cfg_file = cfg_dir.join("plugins").join(format!("{pid}.toml"));

    match action {
        "inspect" => {
            let mut values = serde_json::Map::new();
            let cfg_file_read = cfg_file.clone();
            let (exists, raw_opt) = tokio::task::spawn_blocking(move || {
                let exists = cfg_file_read.exists();
                let raw = if exists {
                    std::fs::read_to_string(&cfg_file_read).ok()
                } else {
                    None
                };
                (exists, raw)
            })
            .await
            .unwrap_or((false, None));
            if let Some(raw) = raw_opt
                && let Ok(doc) = raw.parse::<toml_edit::DocumentMut>()
            {
                for (k, item) in doc.iter() {
                    if is_secret_like_plugin_key(k) {
                        values.insert(k.to_owned(), json!("[REDACTED]"));
                    } else {
                        values.insert(k.to_owned(), toml_item_to_json(item));
                    }
                }
            }
            let config_schema = if let Some(pcfg) = owner
                .config_snapshot()
                .effective_plugins()
                .into_iter()
                .find(|p| p.id == pid)
            {
                crate::readiness::probe_plugin_setup(&pcfg, &env_ctx)
                    .await
                    .config_schema
            } else {
                None
            };
            done(json!({
                "ok": true,
                "action": "inspect",
                "plugin_id": pid,
                "exists": exists,
                "path": cfg_file.display().to_string(),
                "config": Value::Object(values),
                "config_schema": config_schema,
            }))
        }
        "set" => {
            let patch_obj = match args.get("patch").and_then(Value::as_object) {
                Some(m) if !m.is_empty() => m.clone(),
                _ => {
                    let mut m = serde_json::Map::new();
                    if let (Some(k), Some(v)) =
                        (args.get("key").and_then(Value::as_str), args.get("value"))
                    {
                        m.insert(k.to_owned(), v.clone());
                    }
                    m
                }
            };
            if patch_obj.is_empty() {
                return refuse(
                    "EMPTY_PATCH",
                    json!({
                        "code": "EMPTY_PATCH",
                        "plugin_id": pid,
                        "message": "provide non-empty 'patch' object or 'key'/'value'",
                    }),
                );
            }
            for k in patch_obj.keys() {
                if is_secret_like_plugin_key(k) {
                    return refuse(
                        "SECRET_KEY_FORBIDDEN",
                        json!({
                            "code": "SECRET_KEY_FORBIDDEN",
                            "plugin_id": pid,
                            "key": k,
                            "message": format!("refusing to write secret-like key '{k}' to plaintext plugins/{pid}.toml; use system.interaction_request with kind='secret_input' instead"),
                        }),
                    );
                }
            }
            let cfg_file_write = cfg_file.clone();
            let patch_for_write = patch_obj.clone();
            let write_res = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
                if let Some(parent) = cfg_file_write.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create plugins dir: {e}"))?;
                }
                let existing = std::fs::read_to_string(&cfg_file_write).unwrap_or_default();
                let mut doc = existing
                    .parse::<toml_edit::DocumentMut>()
                    .unwrap_or_else(|_| toml_edit::DocumentMut::new());
                let mut applied_keys = Vec::new();
                for (k, v) in &patch_for_write {
                    match json_to_toml_item(v) {
                        Some(item) => {
                            doc[k.as_str()] = item;
                            applied_keys.push(k.clone());
                        }
                        None => {
                            doc.remove(k.as_str());
                            applied_keys.push(k.clone());
                        }
                    }
                }
                if cfg_file_write.exists() {
                    let bak = cfg_file_write.with_extension("toml.bak");
                    let _ = std::fs::copy(&cfg_file_write, bak);
                }
                std::fs::write(&cfg_file_write, doc.to_string())
                    .map_err(|e| format!("failed to write plugin config: {e}"))?;
                Ok(applied_keys)
            })
            .await
            .map_err(|e| format!("plugin config task failed: {e}"))
            .and_then(|r| r);
            let applied_keys = match write_res {
                Ok(keys) => keys,
                Err(msg) => return failed("IO_ERROR", msg),
            };
            let restarted = if args
                .get("restart")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                owner.plugins_restart(pid).await.is_ok()
            } else {
                false
            };
            done(json!({
                "ok": true,
                "action": "set",
                "plugin_id": pid,
                "applied_keys": applied_keys,
                "restarted": restarted,
            }))
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["inspect", "set"],
                "message": format!("unknown plugin_config action '{other}'"),
            }),
        ),
    }
}

fn toml_item_to_json(item: &toml_edit::Item) -> Value {
    match item {
        toml_edit::Item::Value(v) => toml_value_to_json(v),
        toml_edit::Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_item_to_json(v));
                }
            }
            Value::Object(map)
        }
        toml_edit::Item::ArrayOfTables(arr) => Value::Array(
            arr.iter()
                .map(|t| toml_item_to_json(&toml_edit::Item::Table(t.clone())))
                .collect(),
        ),
        toml_edit::Item::None => Value::Null,
    }
}

fn toml_value_to_json(v: &toml_edit::Value) -> Value {
    match v {
        toml_edit::Value::String(s) => Value::String(s.value().clone()),
        toml_edit::Value::Integer(i) => json!(*i.value()),
        toml_edit::Value::Float(f) => json!(*f.value()),
        toml_edit::Value::Boolean(b) => Value::Bool(*b.value()),
        toml_edit::Value::Datetime(d) => Value::String(d.value().to_string()),
        toml_edit::Value::Array(arr) => Value::Array(arr.iter().map(toml_value_to_json).collect()),
        toml_edit::Value::InlineTable(t) => {
            let mut map = serde_json::Map::new();
            for (k, val) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_value_to_json(val));
                }
            }
            Value::Object(map)
        }
    }
}

fn json_to_toml_item(v: &Value) -> Option<toml_edit::Item> {
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(toml_edit::value(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml_edit::value(i))
            } else {
                n.as_f64().map(toml_edit::value)
            }
        }
        Value::String(s) => Some(toml_edit::value(s.as_str())),
        Value::Array(arr) => {
            let mut out = toml_edit::Array::new();
            for elem in arr {
                match elem {
                    Value::Bool(b) => out.push(*b),
                    Value::Number(n) => {
                        if let Some(i) = n.as_i64() {
                            out.push(i);
                        } else if let Some(f) = n.as_f64() {
                            out.push(f);
                        }
                    }
                    Value::String(s) => out.push(s.as_str()),
                    _ => {}
                }
            }
            Some(toml_edit::value(out))
        }
        Value::Object(map) => {
            let mut tbl = toml_edit::Table::new();
            for (k, val) in map {
                if let Some(item) = json_to_toml_item(val) {
                    tbl.insert(k, item);
                }
            }
            Some(toml_edit::Item::Table(tbl))
        }
    }
}

// ---------------------------------------------------------------------------
// Universal interactive card request (`system.interaction_request`)
// ---------------------------------------------------------------------------

async fn handle_skill_read(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };
    let Some(slug) = args
        .get("slug")
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return refuse(
            "INVALID_PARAMS",
            json!({ "code": "INVALID_PARAMS", "message": "missing string param 'slug'" }),
        );
    };
    let soul_id = args.get("soul_id").and_then(Value::as_str);
    match owner.skills_read(slug, soul_id).await {
        Ok(skill) => done(json!({
            "ok": true,
            "skill": skill,
        })),
        Err(err) => refuse(
            "SKILL_NOT_FOUND",
            json!({
                "code": err.code,
                "message": err.message,
                "slug": slug,
            }),
        ),
    }
}

fn interaction_option_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| match item {
                    Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
                    Value::Object(obj) => obj
                        .get("label")
                        .or_else(|| obj.get("value"))
                        .or_else(|| obj.get("title"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parses form fields tolerantly: accepts `fields` with aliases (`key`/`id`/`name`,
/// `label`/`title`/`question`, `options`/`choices`/`enum`) and falls back to a single
/// question field built from top-level `options`/`choices`.
fn parse_interaction_fields(
    args: &serde_json::Map<String, Value>,
) -> Vec<crate::interactions::InteractionField> {
    let mut fields = Vec::new();
    if let Some(arr) = args.get("fields").and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                if let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    fields.push(crate::interactions::InteractionField {
                        key: format!("field_{}", idx + 1),
                        label: text.to_owned(),
                        description: String::new(),
                        options: Vec::new(),
                        default_value: None,
                        required: false,
                    });
                }
                continue;
            };
            let key = obj
                .get("key")
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("field_{}", idx + 1));
            let label = obj
                .get("label")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("question"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| key.clone());
            let description = obj
                .get("description")
                .or_else(|| obj.get("help"))
                .or_else(|| obj.get("hint"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let options = interaction_option_strings(
                obj.get("options")
                    .or_else(|| obj.get("choices"))
                    .or_else(|| obj.get("enum")),
            );
            let default_value = obj
                .get("default_value")
                .or_else(|| obj.get("default"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let required = obj
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            fields.push(crate::interactions::InteractionField {
                key,
                label,
                description,
                options,
                default_value,
                required,
            });
        }
    }
    if fields.is_empty() {
        let options = interaction_option_strings(
            args.get("options")
                .or_else(|| args.get("choices"))
                .or_else(|| args.get("enum")),
        );
        if !options.is_empty() {
            let label = args
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Answer")
                .to_owned();
            fields.push(crate::interactions::InteractionField {
                key: "answer".to_owned(),
                label,
                description: String::new(),
                options,
                default_value: None,
                required: true,
            });
        }
    }
    fields
}

fn handle_interaction_request(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };
    let raw_kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    // `question`/`choice`/`select` are accepted aliases for `form`; a missing kind with
    // fields/options present is also treated as a form question card.
    let kind_str = match raw_kind {
        "" if args.contains_key("fields")
            || args.contains_key("options")
            || args.contains_key("choices") =>
        {
            "form"
        }
        "question" | "choice" | "select" | "clarification" => "form",
        other => other,
    };
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Interactive Input")
        .to_owned();
    let prompt = args
        .get("prompt")
        .or_else(|| args.get("question"))
        .or_else(|| args.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let plugin_id = args
        .get("plugin_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let auto_start_plugin = args
        .get("auto_start_plugin")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let kind = match kind_str {
        "secret_input" => {
            let section = args
                .get("section")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| matches!(*s, "env" | "top" | "provider"))
                .unwrap_or("env")
                .to_owned();
            let Some(key) = args
                .get("key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return refuse(
                    "MISSING_SECRET_KEY",
                    json!({ "code": "MISSING_SECRET_KEY", "message": "secret_input requires 'key'" }),
                );
            };
            crate::interactions::InteractionKind::SecretInput {
                section,
                key: key.to_owned(),
                help_url: args
                    .get("help_url")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        }
        "qr_or_code" => crate::interactions::InteractionKind::QrOrCode {
            qr_data: args
                .get("qr_data")
                .and_then(Value::as_str)
                .map(str::to_owned),
            code: args.get("code").and_then(Value::as_str).map(str::to_owned),
            expires_in_secs: args.get("expires_in_secs").and_then(Value::as_u64),
        },
        "oauth_link" => {
            let Some(url) = args
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            else {
                return refuse(
                    "INVALID_URL",
                    json!({ "code": "INVALID_URL", "message": "oauth_link requires an http(s) 'url'" }),
                );
            };
            crate::interactions::InteractionKind::OAuthLink {
                url: url.to_owned(),
                code: args.get("code").and_then(Value::as_str).map(str::to_owned),
            }
        }
        "form" => {
            let fields = parse_interaction_fields(&args);
            if fields.is_empty() {
                return refuse(
                    "INVALID_FORM_FIELDS",
                    json!({
                        "code": "INVALID_FORM_FIELDS",
                        "message": "form requires a non-empty 'fields' array (or top-level 'options'/'choices'). Example: {\"kind\":\"form\",\"title\":\"Pilih format\",\"prompt\":\"Mau dibuatkan apa?\",\"fields\":[{\"key\":\"format\",\"label\":\"Format\",\"options\":[\"laporan\",\"ringkasan\",\"ide\"],\"required\":true}]}",
                        "example": {
                            "kind": "form",
                            "title": "Pilih format",
                            "prompt": "Mau dibuatkan apa?",
                            "fields": [{
                                "key": "format",
                                "label": "Format",
                                "options": ["laporan", "ringkasan", "ide"],
                                "required": true
                            }]
                        },
                        "hint": "Pass fields as an array of objects with key, label, and optional options/choices. For a single choice question you may also pass top-level options: [\"a\",\"b\"]."
                    }),
                );
            }
            crate::interactions::InteractionKind::Form { fields }
        }
        "live_status" => crate::interactions::InteractionKind::LiveStatus {
            message: args
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or(&prompt)
                .to_owned(),
            progress_pct: args
                .get("progress_pct")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n.min(100)).ok()),
            can_confirm: args
                .get("can_confirm")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        other => {
            return refuse(
                "INVALID_INTERACTION_KIND",
                json!({
                    "code": "INVALID_INTERACTION_KIND",
                    "kind": other,
                    "allowed": ["form", "secret_input", "qr_or_code", "oauth_link", "live_status"],
                    "aliases": { "question": "form", "choice": "form", "select": "form" },
                    "message": if other.is_empty() {
                        "missing 'kind' (use kind='form' with a non-empty 'fields' array for a question card)".to_owned()
                    } else {
                        format!("unsupported interaction kind '{other}'; use kind='form' (or alias 'question') with a non-empty 'fields' array")
                    },
                    "example": {
                        "kind": "form",
                        "title": "Pilih format",
                        "prompt": "Mau dibuatkan apa?",
                        "fields": [{
                            "key": "format",
                            "label": "Format",
                            "options": ["laporan", "ringkasan", "ide"],
                            "required": true
                        }]
                    }
                }),
            );
        }
    };

    let now_ms = owner.handle().clock().now().as_millis();
    let session =
        owner
            .interactions()
            .create(title, prompt, plugin_id, kind, auto_start_plugin, now_ms);
    done(json!({
        "ok": true,
        "interaction_id": session.id,
        "interaction": session,
        "status": "awaiting_user_interaction",
    }))
}

fn plugin_lifecycle_error(
    owner: &GatewayOwner,
    pid: &str,
    action: &str,
    err: AdminError,
) -> (ReceiptOutcome, Option<String>, Value) {
    if let Some(info) = owner.supervisor().info(pid)
        && info.state == PluginState::NeedsSetup
    {
        let guidance = plugin_setup_guidance(pid, &info.needs);
        return refuse(
            "NEEDS_SETUP",
            json!({
                "code": "NEEDS_SETUP",
                "status": "NeedsSetup",
                "plugin_id": pid,
                "action": action,
                "ready": false,
                "needs": info.needs,
                "reason": info.reason,
                "guidance": guidance,
                "message": err.message,
            }),
        );
    }
    failed("PLUGIN_ACTION_FAILED", err.message)
}

async fn build_plugin_status_row(
    owner: &GatewayOwner,
    plugin_id: &str,
    kind: &str,
    enabled: bool,
) -> Value {
    let info = owner.supervisor().info(plugin_id);
    let state = info.as_ref().map_or(PluginState::Stopped, |i| i.state);
    let mut needs = info.as_ref().map_or_else(Vec::new, |i| i.needs.clone());
    let mut reason = info.as_ref().and_then(|i| i.reason.clone());
    let ready = if state == PluginState::Running {
        true
    } else if let Some(r) = owner.supervisor().readiness(plugin_id).await {
        if !r.ready {
            needs = r.needs.clone();
            if reason.is_none() {
                reason = Some(r.reason());
            }
        }
        r.ready
    } else {
        needs.is_empty() && state != PluginState::NeedsSetup
    };
    let guidance = if !ready || state == PluginState::NeedsSetup {
        plugin_setup_guidance(plugin_id, &needs)
    } else {
        Vec::new()
    };
    json!({
        "id": plugin_id,
        "kind": kind,
        "enabled": enabled,
        "state": state.as_str(),
        "reason": reason,
        "body_id": info.as_ref().and_then(|i| i.body_id.as_deref()),
        "ready": ready,
        "needs": needs,
        "guidance": guidance,
    })
}

// ---------------------------------------------------------------------------
// Task 3.4: system.rbac_manage
// ---------------------------------------------------------------------------

async fn handle_rbac_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };

    let Some(action) = extract_action_str(&args).filter(|s| !s.is_empty()) else {
        return refuse(
            "MISSING_ACTION",
            json!({
                "code": "MISSING_ACTION",
                "message": "system.rbac_manage requires 'action' (upsert_role|delete_role|set_fallback_role|assign_roles|set_place_rule|delete_place_rule|set_permission_base)",
            }),
        );
    };

    let cfg = owner.config_snapshot();

    match action {
        "upsert_role" | "create_role" | "update_role" => {
            let Some(role) = req_non_empty_str(&args, "role") else {
                return refuse(
                    "MISSING_ROLE",
                    json!({ "code": "MISSING_ROLE", "message": "non-empty 'role' name is required" }),
                );
            };
            if role == "fallback" {
                return refuse(
                    "INVALID_ROLE_NAME",
                    json!({ "code": "INVALID_ROLE_NAME", "message": "role name 'fallback' is reserved for roles.fallback" }),
                );
            }

            let mut role_patch = Map::new();
            if let Some(base_raw) = args.get("base").and_then(Value::as_str) {
                let Some(tier) = RoleTier::parse_str(base_raw) else {
                    return refuse(
                        "INVALID_ROLE_TIER",
                        json!({
                            "code": "INVALID_ROLE_TIER",
                            "value": base_raw,
                            "allowed": ["guest", "member", "trusted", "admin", "owner"],
                            "message": format!("invalid role base tier '{base_raw}'"),
                        }),
                    );
                };
                role_patch.insert("base".to_owned(), json!(tier.as_str()));
            }
            if let Some(allow) = args.get("allow") {
                match parse_string_array(allow) {
                    Ok(v) => {
                        role_patch.insert("allow".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "allow", "message": msg }),
                        );
                    }
                }
            }
            if let Some(deny) = args.get("deny") {
                match parse_string_array(deny) {
                    Ok(v) => {
                        role_patch.insert("deny".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "deny", "message": msg }),
                        );
                    }
                }
            }
            if let Some(app_val) = args.get("approval") {
                if app_val.is_null() {
                    role_patch.insert("approval".to_owned(), Value::Null);
                } else if let Some(s) = app_val.as_str() {
                    let norm = s.trim();
                    if norm.eq_ignore_ascii_case("inherit") || norm.is_empty() {
                        role_patch.insert("approval".to_owned(), Value::Null);
                    } else if let Some(mode) = ApprovalMode::parse_str(norm) {
                        role_patch.insert("approval".to_owned(), json!(mode.as_str()));
                    } else {
                        return refuse(
                            "INVALID_APPROVAL_MODE",
                            json!({
                                "code": "INVALID_APPROVAL_MODE",
                                "value": norm,
                                "allowed": ["yolo", "auto", "default", "request", "strict", "inherit"],
                                "message": format!("invalid approval mode '{norm}'"),
                            }),
                        );
                    }
                } else {
                    return refuse(
                        "INVALID_APPROVAL_MODE",
                        json!({ "code": "INVALID_APPROVAL_MODE", "message": "approval must be a string or null" }),
                    );
                }
            }
            if let Some(lbl) = args.get("label") {
                if lbl.is_null() || lbl.is_string() {
                    role_patch.insert("label".to_owned(), lbl.clone());
                } else {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "label", "message": "label must be a string or null" }),
                    );
                }
            }
            if let Some(ctx) = args.get("context") {
                if ctx.is_null() || ctx.is_string() {
                    role_patch.insert("context".to_owned(), ctx.clone());
                } else {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "context", "message": "context must be a string or null" }),
                    );
                }
            }

            // Ensure new role always writes at least a `base` key so `[roles.<name>]` is created.
            if role_patch.is_empty() {
                let default_tier = RoleTier::parse_str(role).unwrap_or(RoleTier::Guest);
                role_patch.insert("base".to_owned(), json!(default_tier.as_str()));
            }

            let patch = json!({ "roles": { role: Value::Object(role_patch) } });
            apply_rbac_patch(owner, action, &patch, json!({ "role": role })).await
        }
        "delete_role" | "remove_role" => {
            let Some(role) = req_non_empty_str(&args, "role") else {
                return refuse(
                    "MISSING_ROLE",
                    json!({ "code": "MISSING_ROLE", "message": "non-empty 'role' name is required" }),
                );
            };
            let role_exists = cfg
                .rbac
                .as_ref()
                .is_some_and(|r| r.roles.contains_key(role));
            if !role_exists {
                return refuse(
                    "UNKNOWN_ROLE",
                    json!({ "code": "UNKNOWN_ROLE", "role": role, "message": format!("role '{role}' does not exist") }),
                );
            }
            if cfg.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()) == Some(role) {
                return refuse(
                    "ROLE_REFERENCED",
                    json!({
                        "code": "ROLE_REFERENCED",
                        "role": role,
                        "referenced_by": "roles.fallback",
                        "message": format!("cannot delete role '{role}' while it is configured as roles.fallback"),
                    }),
                );
            }
            let referencing_actors: Vec<String> = cfg
                .persons
                .iter()
                .filter(|p| p.roles.iter().any(|r| r == role))
                .map(|p| p.actor_id.as_str().to_owned())
                .collect();
            if !referencing_actors.is_empty() {
                return refuse(
                    "ROLE_REFERENCED",
                    json!({
                        "code": "ROLE_REFERENCED",
                        "role": role,
                        "referenced_by": referencing_actors,
                        "message": format!("cannot delete role '{role}' while assigned to person(s): [{}]", referencing_actors.join(", ")),
                    }),
                );
            }
            let patch = json!({ "roles": { role: Value::Null } });
            apply_rbac_patch(owner, action, &patch, json!({ "deleted_role": role })).await
        }
        "set_fallback_role" => {
            let fb_val = args.get("fallback_role").or_else(|| args.get("role"));
            let patch_val = match fb_val {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        Value::Null
                    } else {
                        let exists = cfg
                            .rbac
                            .as_ref()
                            .is_some_and(|r| r.roles.contains_key(trimmed));
                        if !exists {
                            return refuse(
                                "UNKNOWN_ROLE",
                                json!({
                                    "code": "UNKNOWN_ROLE",
                                    "role": trimmed,
                                    "message": format!("fallback role '{trimmed}' is not defined in [roles]"),
                                }),
                            );
                        }
                        json!(trimmed)
                    }
                }
                _ => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "message": "fallback_role must be a string or null" }),
                    );
                }
            };
            let patch = json!({ "roles": { "fallback": patch_val } });
            apply_rbac_patch(owner, action, &patch, json!({ "fallback_role": patch_val })).await
        }
        "assign_roles" | "set_actor_roles" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let roles_val = args.get("roles").cloned().unwrap_or_else(|| json!([]));
            let roles = match parse_string_array(&roles_val) {
                Ok(v) => v,
                Err(msg) => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "roles", "message": msg }),
                    );
                }
            };
            for r in &roles {
                if !cfg
                    .rbac
                    .as_ref()
                    .is_some_and(|rbac| rbac.roles.contains_key(r))
                {
                    return refuse(
                        "UNKNOWN_ROLE",
                        json!({
                            "code": "UNKNOWN_ROLE",
                            "role": r,
                            "message": format!("cannot assign undefined role '{r}'"),
                        }),
                    );
                }
            }
            let mut persons = cfg.persons.clone();
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({
                        "code": "UNKNOWN_PERSON",
                        "actor_id": actor_id,
                        "message": format!("person '{actor_id}' is not configured in [[person]]"),
                    }),
                );
            };
            person.roles = roles.clone();
            let patch = persons_patch_json(&persons);
            apply_rbac_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "roles": roles }),
            )
            .await
        }
        "set_place_rule" | "upsert_place" => {
            let Some(place) = req_non_empty_str(&args, "place") else {
                return refuse(
                    "MISSING_PLACE",
                    json!({ "code": "MISSING_PLACE", "message": "non-empty 'place' is required" }),
                );
            };
            let mut place_patch = Map::new();
            if let Some(allow) = args.get("allow") {
                match parse_string_array(allow) {
                    Ok(v) => {
                        place_patch.insert("allow".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "allow", "message": msg }),
                        );
                    }
                }
            }
            if let Some(deny) = args.get("deny") {
                match parse_string_array(deny) {
                    Ok(v) => {
                        place_patch.insert("deny".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "deny", "message": msg }),
                        );
                    }
                }
            }
            if place_patch.is_empty() {
                place_patch.insert("allow".to_owned(), json!([]));
            }
            let patch = json!({ "places": { place: Value::Object(place_patch) } });
            apply_rbac_patch(owner, action, &patch, json!({ "place": place })).await
        }
        "delete_place_rule" | "remove_place" => {
            let Some(place) = req_non_empty_str(&args, "place") else {
                return refuse(
                    "MISSING_PLACE",
                    json!({ "code": "MISSING_PLACE", "message": "non-empty 'place' is required" }),
                );
            };
            let patch = json!({ "places": { place: Value::Null } });
            apply_rbac_patch(owner, action, &patch, json!({ "deleted_place": place })).await
        }
        "set_permission_base" => {
            let Some(cap) = req_non_empty_str(&args, "capability") else {
                return refuse(
                    "MISSING_CAPABILITY",
                    json!({ "code": "MISSING_CAPABILITY", "message": "non-empty 'capability' is required" }),
                );
            };
            let tier_val = match args.get("tier") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(raw)) => {
                    let norm = raw.trim();
                    if norm.eq_ignore_ascii_case("owner-only") {
                        json!("owner-only")
                    } else if let Some(tier) = RoleTier::parse_str(norm) {
                        json!(tier.as_str())
                    } else {
                        return refuse(
                            "INVALID_ROLE_TIER",
                            json!({
                                "code": "INVALID_ROLE_TIER",
                                "value": norm,
                                "allowed": ["owner-only", "guest", "member", "trusted", "admin", "owner"],
                                "message": format!("invalid permission_bases tier '{norm}'"),
                            }),
                        );
                    }
                }
                _ => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "message": "tier must be a string or null" }),
                    );
                }
            };
            let patch = json!({ "permission_bases": { cap: tier_val } });
            apply_rbac_patch(
                owner,
                action,
                &patch,
                json!({ "capability": cap, "tier": tier_val }),
            )
            .await
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "upsert_role",
                    "delete_role",
                    "set_fallback_role",
                    "assign_roles",
                    "set_place_rule",
                    "delete_place_rule",
                    "set_permission_base"
                ],
                "message": format!("unknown rbac_manage action '{other}'"),
            }),
        ),
    }
}

async fn apply_rbac_patch(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
) -> ConciergeOutcome {
    apply_config_patch_result(owner, action, patch, extra, "RBAC_APPLY_FAILED").await
}

// ---------------------------------------------------------------------------
// Task 3.4: system.people_manage
// ---------------------------------------------------------------------------

async fn handle_people_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };

    let Some(action) = extract_action_str(&args).filter(|s| !s.is_empty()) else {
        return refuse(
            "MISSING_ACTION",
            json!({
                "code": "MISSING_ACTION",
                "message": "system.people_manage requires 'action' (list|upsert_person|delete_person|add_account|remove_account|link_initiate|link_verify|link_unlink)",
            }),
        );
    };

    let cfg = owner.config_snapshot();

    match action {
        "list" => match with_live_resolver(owner, &cfg, |resolver| {
            Ok(links::link_list_json(&cfg, resolver))
        }) {
            Ok(list) => done(json!({ "ok": true, "action": "list", "people": list })),
            Err(err) => failed("PEOPLE_LIST_FAILED", err.message),
        },
        "upsert_person" | "create_person" | "update_person" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let mut persons = cfg.persons.clone();
            let existing_idx = persons.iter().position(|p| p.actor_id.as_str() == actor_id);
            let current_owner_count = persons.iter().filter(|p| p.is_owner).count();

            let requested_owner = args
                .get("owner")
                .or_else(|| args.get("is_owner"))
                .and_then(Value::as_bool);

            // Preserve single-owner invariant.
            if let Some(new_owner) = requested_owner {
                let was_owner = existing_idx.is_some_and(|i| persons[i].is_owner);
                if was_owner && !new_owner && current_owner_count <= 1 {
                    return refuse(
                        "SOLE_OWNER_PROTECTED",
                        json!({
                            "code": "SOLE_OWNER_PROTECTED",
                            "actor_id": actor_id,
                            "message": format!("cannot demote sole owner '{actor_id}'"),
                        }),
                    );
                }
                if !was_owner && new_owner && current_owner_count >= 1 {
                    return refuse(
                        "SINGLE_OWNER_INVARIANT",
                        json!({
                            "code": "SINGLE_OWNER_INVARIANT",
                            "actor_id": actor_id,
                            "message": "cannot create a second owner; exactly one owner is permitted",
                        }),
                    );
                }
            }

            let parsed_roles = if let Some(rv) = args.get("roles") {
                match parse_string_array(rv) {
                    Ok(v) => {
                        if let Some(rbac) = &cfg.rbac {
                            for r in &v {
                                if !rbac.roles.contains_key(r) {
                                    return refuse(
                                        "UNKNOWN_ROLE",
                                        json!({
                                            "code": "UNKNOWN_ROLE",
                                            "role": r,
                                            "message": format!("role '{r}' is not defined in [roles]"),
                                        }),
                                    );
                                }
                            }
                        }
                        Some(v)
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "roles", "message": msg }),
                        );
                    }
                }
            } else {
                None
            };

            let parsed_accounts = if let Some(av) = args.get("accounts") {
                match parse_person_accounts(av) {
                    Ok(accts) => Some(accts),
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "accounts", "message": msg }),
                        );
                    }
                }
            } else {
                None
            };

            let requested_name = args.get("name").map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });

            if let Some(idx) = existing_idx {
                let p = &mut persons[idx];
                if let Some(name_opt) = requested_name {
                    p.name = name_opt;
                }
                if let Some(is_owner) = requested_owner {
                    p.is_owner = is_owner;
                }
                if let Some(roles) = parsed_roles {
                    p.roles = roles;
                }
                if let Some(accounts) = parsed_accounts {
                    p.accounts = accounts;
                }
            } else {
                persons.push(PersonMappingConfig {
                    actor_id: ActorId::new(actor_id),
                    name: requested_name.flatten(),
                    is_owner: requested_owner.unwrap_or(false),
                    accounts: parsed_accounts.unwrap_or_default(),
                    roles: parsed_roles.unwrap_or_default(),
                });
            }

            let patch = persons_patch_json(&persons);
            apply_people_patch(owner, action, &patch, json!({ "actor_id": actor_id })).await
        }
        "delete_person" | "remove_person" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let mut persons = cfg.persons.clone();
            let Some(idx) = persons.iter().position(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            let owner_count = persons.iter().filter(|p| p.is_owner).count();
            if (persons[idx].is_owner && owner_count <= 1)
                || actor_id == owner.owner_actor().as_str()
            {
                return refuse(
                    "SOLE_OWNER_PROTECTED",
                    json!({
                        "code": "SOLE_OWNER_PROTECTED",
                        "actor_id": actor_id,
                        "message": format!("cannot delete the sole owner '{actor_id}'"),
                    }),
                );
            }
            persons.remove(idx);
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "deleted_actor_id": actor_id }),
            )
            .await
        }
        "add_account" => {
            let (actor_id, body_id, account_id) = match parse_account_triple(&args) {
                Ok(t) => t,
                Err(r) => return r,
            };
            let mut persons = cfg.persons.clone();
            if let Some(conflict) = persons.iter().find(|p| {
                p.actor_id.as_str() != actor_id
                    && p.accounts
                        .iter()
                        .any(|a| a.body_id.as_str() == body_id && a.account_id == account_id)
            }) {
                return refuse(
                    "ACCOUNT_ALREADY_ASSIGNED",
                    json!({
                        "code": "ACCOUNT_ALREADY_ASSIGNED",
                        "body_id": body_id,
                        "account_id": account_id,
                        "assigned_to": conflict.actor_id.as_str(),
                        "message": format!(
                            "account ({body_id}, {account_id}) is already assigned to '{}'",
                            conflict.actor_id.as_str()
                        ),
                    }),
                );
            }
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            if !person
                .accounts
                .iter()
                .any(|a| a.body_id.as_str() == body_id && a.account_id == account_id)
            {
                person.accounts.push(PersonAccountConfig {
                    body_id: BodyId::new(body_id),
                    account_id: account_id.to_owned(),
                });
            }
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "body_id": body_id, "account_id": account_id }),
            )
            .await
        }
        "remove_account" => {
            let (actor_id, body_id, account_id) = match parse_account_triple(&args) {
                Ok(t) => t,
                Err(r) => return r,
            };
            let mut persons = cfg.persons.clone();
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            let before = person.accounts.len();
            person
                .accounts
                .retain(|a| !(a.body_id.as_str() == body_id && a.account_id == account_id));
            if person.accounts.len() == before {
                return refuse(
                    "ACCOUNT_NOT_FOUND",
                    json!({
                        "code": "ACCOUNT_NOT_FOUND",
                        "actor_id": actor_id,
                        "body_id": body_id,
                        "account_id": account_id,
                        "message": format!("account ({body_id}, {account_id}) not found on '{actor_id}'"),
                    }),
                );
            }
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "removed_body_id": body_id, "removed_account_id": account_id }),
            )
            .await
        }
        "link_initiate" => {
            let (Some(pb), Some(pa), Some(sb), Some(sa)) = (
                req_non_empty_str(&args, "primary_body"),
                req_non_empty_str(&args, "primary_account"),
                req_non_empty_str(&args, "secondary_body"),
                req_non_empty_str(&args, "secondary_account"),
            ) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_initiate requires primary_body, primary_account, secondary_body, secondary_account",
                    }),
                );
            };
            let emit_nonces = args
                .get("emit_nonces")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match with_live_resolver(owner, &cfg, |resolver| {
                links::link_initiate_json(
                    resolver,
                    (pb, pa),
                    (sb, sa),
                    emit_nonces,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_initiate", "result": res })),
                Err(err) => refuse(
                    "LINK_INITIATE_FAILED",
                    json!({ "code": "LINK_INITIATE_FAILED", "message": err.message }),
                ),
            }
        }
        "link_verify" => {
            let (Some(challenge), Some(nonce1), Some(nonce2)) = (
                req_non_empty_str(&args, "challenge"),
                req_non_empty_str(&args, "nonce1"),
                req_non_empty_str(&args, "nonce2"),
            ) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_verify requires challenge, nonce1, nonce2",
                    }),
                );
            };
            let owner_confirmed = args
                .get("owner_confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match with_live_resolver(owner, &cfg, |resolver| {
                links::link_verify_json(
                    resolver,
                    challenge,
                    nonce1,
                    nonce2,
                    owner_confirmed,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_verify", "result": res })),
                Err(err) => refuse(
                    "LINK_VERIFY_FAILED",
                    json!({ "code": "LINK_VERIFY_FAILED", "message": err.message }),
                ),
            }
        }
        "link_unlink" => {
            let body =
                req_non_empty_str(&args, "body_id").or_else(|| req_non_empty_str(&args, "body"));
            let account = req_non_empty_str(&args, "account_id")
                .or_else(|| req_non_empty_str(&args, "account"));
            let (Some(body), Some(account)) = (body, account) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_unlink requires body_id (or body) and account_id (or account)",
                    }),
                );
            };
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unlinked via system.people_manage");
            match with_live_resolver(owner, &cfg, |resolver| {
                links::link_unlink_json(
                    resolver,
                    body,
                    account,
                    reason,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_unlink", "result": res })),
                Err(err) => refuse(
                    "LINK_UNLINK_FAILED",
                    json!({ "code": "LINK_UNLINK_FAILED", "message": err.message }),
                ),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "list",
                    "upsert_person",
                    "delete_person",
                    "add_account",
                    "remove_account",
                    "link_initiate",
                    "link_verify",
                    "link_unlink"
                ],
                "message": format!("unknown people_manage action '{other}'"),
            }),
        ),
    }
}

async fn apply_people_patch(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
) -> ConciergeOutcome {
    apply_config_patch_result(owner, action, patch, extra, "PEOPLE_APPLY_FAILED").await
}

fn with_live_resolver<T>(
    owner: &GatewayOwner,
    cfg: &GatewayConfig,
    f: impl FnOnce(&crate::identity::IdentityResolver) -> Result<T, AdminError>,
) -> Result<T, AdminError> {
    if let Some(live) = owner
        .handle()
        .seams()
        .identity
        .as_deref()
        .and_then(crate::seams::IdentitySeam::as_resolver)
    {
        return f(live);
    }
    let fallback = links::open_resolver(cfg, owner.data_dir()).map_err(AdminError::server)?;
    f(&fallback)
}

fn persons_patch_json(persons: &[PersonMappingConfig]) -> Value {
    if persons.is_empty() {
        return json!({ "person": Value::Null });
    }
    let items: Vec<Value> = persons
        .iter()
        .map(|p| {
            let mut m = Map::new();
            m.insert("actor_id".to_owned(), json!(p.actor_id.as_str()));
            if let Some(name) = &p.name {
                m.insert("name".to_owned(), json!(name));
            }
            if p.is_owner {
                m.insert("owner".to_owned(), json!(true));
            }
            if !p.accounts.is_empty() {
                m.insert(
                    "accounts".to_owned(),
                    Value::Array(
                        p.accounts
                            .iter()
                            .map(|a| {
                                json!({
                                    "body_id": a.body_id.as_str(),
                                    "account_id": a.account_id,
                                })
                            })
                            .collect(),
                    ),
                );
            }
            if !p.roles.is_empty() {
                m.insert("roles".to_owned(), json!(p.roles));
            }
            Value::Object(m)
        })
        .collect();
    json!({ "person": items })
}

fn parse_person_accounts(v: &Value) -> Result<Vec<PersonAccountConfig>, String> {
    let Some(arr) = v.as_array() else {
        return Err("accounts must be an array of { body_id, account_id }".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("accounts[{idx}] must be an object"));
        };
        let Some(body_id) = obj
            .get("body_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(format!(
                "accounts[{idx}].body_id must be a non-empty string"
            ));
        };
        let Some(account_id) = obj
            .get("account_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(format!(
                "accounts[{idx}].account_id must be a non-empty string"
            ));
        };
        out.push(PersonAccountConfig {
            body_id: BodyId::new(body_id),
            account_id: account_id.to_owned(),
        });
    }
    Ok(out)
}

fn parse_string_array(v: &Value) -> Result<Vec<String>, String> {
    let Some(arr) = v.as_array() else {
        return Err("expected a JSON array of strings".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(s) = item.as_str() else {
            return Err(format!("element at index {idx} must be a string"));
        };
        out.push(s.to_owned());
    }
    Ok(out)
}

fn req_non_empty_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// Plugin Catalog (`system.plugin_catalog`)
// ---------------------------------------------------------------------------

fn handle_plugin_catalog(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };
    let locale = req_non_empty_str(&args, "locale");
    if let Some(pid) =
        req_non_empty_str(&args, "plugin_id").or_else(|| req_non_empty_str(&args, "id"))
    {
        return match owner.marketplace_info(pid, locale) {
            Ok(mut v) => {
                let visual = owner.plugin_visual_metadata(pid, &[]);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "assistant_scope".to_owned(),
                        json!(visual.assistant_scope.as_str()),
                    );
                    obj.insert("managed".to_owned(), json!(owner.is_plugin_managed(pid)));
                }
                done(v)
            }
            Err(e) => refuse(
                "PLUGIN_CATALOG_FAILED",
                json!({ "code": "PLUGIN_CATALOG_FAILED", "message": e.message }),
            ),
        };
    }
    match owner.marketplace_catalog() {
        Ok(mut v) => {
            for key in ["entries", "online_plugins"] {
                if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
                    for row in arr {
                        if let Some(obj) = row.as_object_mut()
                            && let Some(id) =
                                obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned)
                        {
                            // Keep catalog list inline under receipt size limit; full details via `plugin_id` / REST icon endpoints.
                            obj.remove("localized_copy");
                            obj.remove("icon_svg");
                            obj.remove("artifact");
                            obj.remove("waist2_compatibility");
                            let visual = owner.plugin_visual_metadata(&id, &[]);
                            obj.insert(
                                "assistant_scope".to_owned(),
                                json!(visual.assistant_scope.as_str()),
                            );
                            obj.insert("managed".to_owned(), json!(owner.is_plugin_managed(&id)));
                        }
                    }
                }
            }
            done(v)
        }
        Err(e) => refuse(
            "PLUGIN_CATALOG_FAILED",
            json!({ "code": "PLUGIN_CATALOG_FAILED", "message": e.message }),
        ),
    }
}

// ---------------------------------------------------------------------------
// Multi-Assistant Lifecycle (`system.soul_manage`)
// ---------------------------------------------------------------------------

fn resolve_soul_epoch(owner: &GatewayOwner, soul_id: &str) -> Result<u64, String> {
    let listed = owner.souls_list().map_err(|e| e.message)?;
    listed
        .get("souls")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("soul_id").and_then(Value::as_str) == Some(soul_id))
                .and_then(|s| s.get("epoch").and_then(Value::as_u64))
        })
        .ok_or_else(|| format!("soul '{soul_id}' not found"))
}

fn handle_soul_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };
    let action = req_non_empty_str(&args, "action").unwrap_or("list");
    match action {
        "list" => match owner.souls_list() {
            Ok(v) => done(
                json!({ "ok": true, "action": "list", "souls": v.get("souls").cloned().unwrap_or(json!([])), "default_soul_id": v.get("default_soul_id").cloned().unwrap_or(json!("soul")) }),
            ),
            Err(e) => refuse(
                "SOUL_LIST_FAILED",
                json!({ "code": "SOUL_LIST_FAILED", "message": e.message }),
            ),
        },
        "create" => {
            let display_name = req_non_empty_str(&args, "display_name")
                .or_else(|| req_non_empty_str(&args, "name"));
            let soul_id = req_non_empty_str(&args, "soul_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
                .or_else(|| {
                    display_name.map(|n| {
                        let slug: String = n
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() {
                                    c.to_ascii_lowercase()
                                } else {
                                    '-'
                                }
                            })
                            .collect();
                        slug.trim_matches('-').to_owned()
                    })
                })
                .filter(|s| !s.is_empty());
            let Some(sid) = soul_id else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "create requires 'soul_id' or 'display_name'" }),
                );
            };
            let mut create_params = Map::new();
            create_params.insert("soul_id".to_owned(), json!(sid));
            let idem_key = req_non_empty_str(&args, "idempotency_key")
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "concierge-{sid}-{}",
                        owner.handle().clock().now().as_millis()
                    )
                });
            create_params.insert("idempotency_key".to_owned(), json!(idem_key));
            populate_soul_mutation_params(&args, &mut create_params, display_name);
            match owner.souls_create(&Value::Object(create_params)) {
                Ok(soul) => {
                    let activated = soul
                        .get("soul_id")
                        .and_then(Value::as_str)
                        .and_then(|id| owner.souls_activate(id).ok())
                        .unwrap_or(soul);
                    done(json!({ "ok": true, "action": "create", "soul": activated }))
                }
                Err(e) => refuse(
                    "SOUL_CREATE_FAILED",
                    json!({ "code": "SOUL_CREATE_FAILED", "message": e.message }),
                ),
            }
        }
        "update" => {
            let Some(sid) =
                req_non_empty_str(&args, "soul_id").or_else(|| req_non_empty_str(&args, "id"))
            else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "update requires 'soul_id'" }),
                );
            };
            let epoch = match args.get("expected_epoch").and_then(Value::as_u64) {
                Some(e) => e,
                None => match resolve_soul_epoch(owner, sid) {
                    Ok(e) => e,
                    Err(msg) => {
                        return refuse(
                            "SOUL_NOT_FOUND",
                            json!({ "code": "SOUL_NOT_FOUND", "message": msg }),
                        );
                    }
                },
            };
            let mut update_params = Map::new();
            update_params.insert("soul_id".to_owned(), json!(sid));
            update_params.insert("expected_epoch".to_owned(), json!(epoch));
            let display_name = req_non_empty_str(&args, "display_name")
                .or_else(|| req_non_empty_str(&args, "name"));
            populate_soul_mutation_params(&args, &mut update_params, display_name);
            match owner.souls_update(&Value::Object(update_params)) {
                Ok(soul) => done(json!({ "ok": true, "action": "update", "soul": soul })),
                Err(e) => refuse(
                    "SOUL_UPDATE_FAILED",
                    json!({ "code": "SOUL_UPDATE_FAILED", "message": e.message }),
                ),
            }
        }
        "delete" => {
            let Some(sid) =
                req_non_empty_str(&args, "soul_id").or_else(|| req_non_empty_str(&args, "id"))
            else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "delete requires 'soul_id'" }),
                );
            };
            let epoch = match args.get("expected_epoch").and_then(Value::as_u64) {
                Some(e) => e,
                None => match resolve_soul_epoch(owner, sid) {
                    Ok(e) => e,
                    Err(msg) => {
                        return refuse(
                            "SOUL_NOT_FOUND",
                            json!({ "code": "SOUL_NOT_FOUND", "message": msg }),
                        );
                    }
                },
            };
            match owner.souls_delete(&json!({ "soul_id": sid, "expected_epoch": epoch })) {
                Ok(v) => done(json!({ "ok": true, "action": "delete", "result": v })),
                Err(e) => refuse(
                    "SOUL_DELETE_FAILED",
                    json!({ "code": "SOUL_DELETE_FAILED", "message": e.message }),
                ),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["list", "create", "update", "delete"],
                "message": format!("unknown soul_manage action '{other}'"),
            }),
        ),
    }
}

// ---------------------------------------------------------------------------
// Timezone-Aware Schedules (`system.schedule_manage`)
// ---------------------------------------------------------------------------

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

async fn run_schedule_pump(owner: GatewayOwner, mut shutdown_rx: watch::Receiver<bool>) {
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

async fn handle_schedule_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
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
                if let Err(msg) = monoharness_core::validate_cron_expr(expr) {
                    return refuse(
                        "INVALID_CRON",
                        json!({ "code": "INVALID_CRON", "cron": expr, "message": msg }),
                    );
                }
                match monoharness_core::next_cron_due_ms_with_tz(
                    expr,
                    now,
                    &tz,
                    Some(monoharness_core::LocalCronMapper(
                        crate::runtime::jiff_cron_mapper,
                    )),
                ) {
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

// ---------------------------------------------------------------------------
// Read-Only Subscription & Quota Info (`system.subscription_info`)
// ---------------------------------------------------------------------------

async fn handle_subscription_info(owner: &GatewayOwner) -> (ReceiptOutcome, Option<String>, Value) {
    let cfg = owner.config_snapshot();
    let usage = owner.usage_get();
    let active_provider = cfg
        .model
        .catalog_provider
        .clone()
        .unwrap_or_else(|| cfg.model.provider.as_str().to_owned());
    let providers_summary = owner
        .providers_list()
        .ok()
        .and_then(|v| v.get("providers").cloned())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.get("enabled").and_then(Value::as_bool) == Some(true))
        .filter_map(|p| {
            Some(json!({
                "id": p.get("id")?.clone(),
                "display_name": p.get("display_name").cloned().unwrap_or(Value::Null),
                "managed": p.get("managed").and_then(Value::as_bool).unwrap_or(false),
            }))
        })
        .collect::<Vec<_>>();
    done(json!({
        "ok": true,
        "read_only": true,
        "subscription_mutations_allowed": false,
        "active_provider": active_provider,
        "active_model": cfg.model.model,
        "daily_token_budget": cfg.model.daily_token_budget,
        "enabled_providers": providers_summary,
        "usage": usage,
        "guidance": "Subscription, plan, quota, and billing settings are strictly read-only here. Please open Account / Usage in App Mono to view billing details, change plans, or manage top-ups.",
    }))
}

/// Parses either a zoned/UTC RFC-3339 `Timestamp` (`2026-12-17T09:18:00+07:00` /
/// `...Z`) or a naive local ISO-8601 `DateTime` (`2026-12-17T09:18:00`) in `tz`.
fn parse_schedule_run_at_ms(iso: &str, tz: &str) -> Result<u64, String> {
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

#[cfg(test)]
mod tests {
    use super::parse_schedule_run_at_ms;

    #[test]
    fn parse_schedule_run_at_ms_interprets_naive_local_datetime_in_soul_timezone() {
        let with_offset =
            parse_schedule_run_at_ms("2026-12-17T09:18:00+07:00", "Asia/Jakarta").expect("offset");
        let naive_local =
            parse_schedule_run_at_ms("2026-12-17T09:18:00", "Asia/Jakarta").expect("naive local");
        let utc_equiv = parse_schedule_run_at_ms("2026-12-17T02:18:00Z", "UTC").expect("utc equiv");
        assert_eq!(with_offset, utc_equiv);
        assert_eq!(naive_local, utc_equiv);
    }
}
