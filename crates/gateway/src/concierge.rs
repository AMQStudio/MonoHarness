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
use std::path::Path;

use monoagens_protocol::{
    ActionCancelResult, ActionExecuteParams, ActionExecuteResult, ActionId, ActorId,
    BodyDiscoverResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION,
    CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, PlaceId, Receipt,
    ReceiptOutcome, StateQueryParams, StateQueryResult, StateQueryStatus, TerminationReason,
};
use monoagens_valve::{ApprovalMode, RoleTier, flatten_config_patch_keys};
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

/// RBAC roles, fallback role, actor role assignment, place rules, and permission bases (`identity_changing = true`).
pub const CAP_RBAC_MANAGE: &str = "system.rbac_manage";

/// People, platform account mappings, and bilateral identity links (`identity_changing = true`).
pub const CAP_PEOPLE_MANAGE: &str = "system.people_manage";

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
    preimage.extend_from_slice(b"monoagens.concierge.cap.v1|");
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
            "Validate and apply non-secret configuration updates to monoagens.toml with backup, live reload, and honest restart_required reporting (refuses secrets). JSON payload: {\"soul.language\": \"id\"} or nested tables or {\"key\": \"...\", \"value\": ...}.",
            true,
            150,
        ),
        make_descriptor(
            CAP_PLUGIN_MANAGE,
            "Manage configured plugins while enforcing adapter readiness checks (refuses starting/enabling unready plugins with setup guidance). JSON payload: {\"action\": \"list|status|enable|disable|start|stop|restart\", \"plugin_id\"?: \"<id>\"}.",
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
        CAP_PLUGIN_MANAGE => handle_plugin_manage(owner, payload).await,
        CAP_RBAC_MANAGE => handle_rbac_manage(owner, payload).await,
        CAP_PEOPLE_MANAGE => handle_people_manage(owner, payload).await,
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
    obj.insert("subsection".to_owned(), json!(desc.subsection));
    obj.insert("kind".to_owned(), serde_json::to_value(&desc.kind).unwrap_or(Value::Null));
    obj.insert("tier".to_owned(), serde_json::to_value(desc.tier).unwrap_or(Value::Null));
    obj.insert(
        "apply_mode".to_owned(),
        serde_json::to_value(desc.apply_mode).unwrap_or(Value::Null),
    );
    obj.insert("apply_badge".to_owned(), json!(desc.apply_mode.badge()));
    obj.insert("security_sensitive".to_owned(), json!(desc.security_sensitive));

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
                let any_configured = entries
                    .iter()
                    .any(|e| e.get("configured").and_then(Value::as_bool).unwrap_or(false));
                obj.insert("configured".to_owned(), json!(any_configured));
                obj.insert("entries".to_owned(), Value::Array(entries));
            } else {
                let p = if let Some(env_name) = effective_key.strip_prefix("env.") {
                    env_secret_presence(secrets_path, env_name)
                } else {
                    presence.get(effective_key).cloned().unwrap_or(SecretPresence {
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
    match key {
        "version" => Some(json!(cfg.version)),
        "data_dir" => Some(json!(cfg.data_dir.as_ref().map(|p| p.display().to_string()))),
        "soul.name" => Some(json!(cfg.soul.name)),
        "soul.language" => Some(json!(cfg.soul.language)),
        "soul.timezone" => Some(json!(cfg.soul.timezone)),
        "soul.seed" => Some(json!(cfg.soul.seed)),
        "soul.core_config" => Some(json!(cfg.soul.core_config.as_ref().map(|p| p.display().to_string()))),
        "soul.model_path" => Some(json!(cfg.soul.model_path.as_ref().map(|p| p.display().to_string()))),
        "soul.expected_blake3" => Some(json!(cfg.soul.expected_blake3)),
        "soul.online_adaptation" => Some(json!(cfg.soul.online_adaptation)),
        "runtime.hook_timeout_ms" => Some(json!(cfg.runtime.hook_timeout_ms)),
        "runtime.action_timeout_ms" => Some(json!(cfg.runtime.action_timeout_ms)),
        "runtime.model_timeout_ms" => Some(json!(cfg.runtime.model_timeout_ms)),
        "runtime.model_max_retries" => Some(json!(cfg.runtime.model_max_retries)),
        "runtime.working_cue_ms" => Some(json!(cfg.runtime.working_cue_ms)),
        "runtime.progress_note_ms" => Some(json!(cfg.runtime.progress_note_ms)),
        "runtime.body_shutdown_grace_ms" => Some(json!(cfg.runtime.body_shutdown_grace_ms)),
        "runtime.burst_debounce_ms" => Some(json!(cfg.runtime.burst_debounce_ms)),
        "runtime.burst_max_wait_ms" => Some(json!(cfg.runtime.burst_max_wait_ms)),
        "model.provider" => Some(json!(
            cfg.model
                .catalog_provider
                .as_deref()
                .unwrap_or_else(|| cfg.model.provider.as_str())
        )),
        "model.model" => Some(json!(cfg.model.model)),
        "model.daily_token_budget" => Some(json!(cfg.model.daily_token_budget)),
        "model.max_output_tokens" => Some(json!(cfg.model.max_output_tokens)),
        "model.temperature" => Some(json!(cfg.model.temperature)),
        "model.output_limit_param" => Some(json!(cfg.model.output_limit_param)),
        "model.output_limits.reason" => Some(json!(cfg.model.output_limits.reason)),
        "model.output_limits.classify" => Some(json!(cfg.model.output_limits.classify)),
        "model.output_limits.consolidate" => Some(json!(cfg.model.output_limits.consolidate)),
        "model.provider_options.base_url" => Some(json!(cfg.model.provider_base_url)),
        "model.usage_paths.input_tokens" => Some(json!(cfg.model.usage_paths.input_tokens)),
        "model.usage_paths.output_tokens" => Some(json!(cfg.model.usage_paths.output_tokens)),
        "model.usage_paths.cached_tokens" => Some(json!(cfg.model.usage_paths.cached_tokens)),
        "model.usage_paths.reasoning_tokens" => Some(json!(cfg.model.usage_paths.reasoning_tokens)),
        "model.usage_paths.total_tokens" => Some(json!(cfg.model.usage_paths.total_tokens)),
        "model.usage_paths.cost" => Some(json!(cfg.model.usage_paths.cost)),
        "providers.enabled" => Some(json!(cfg.enabled_providers)),
        "valve.mode" => Some(json!(cfg.valve.mode)),
        "valve.max_chain_wakes" => Some(json!(cfg.valve.max_chain_wakes)),
        "valve.guest_access" => Some(json!(cfg.valve.guest_access)),
        "valve.cedar_abac" => Some(json!(cfg.valve.cedar_abac)),
        "valve.line2_scope" => Some(json!(cfg.valve.line2_scope)),
        "valve.taint_blocking" => Some(json!(cfg.valve.taint_blocking)),
        "valve.pending_approval" => Some(json!(cfg.valve.pending_approval)),
        "valve.budget_guard" => Some(json!(cfg.valve.budget_guard)),
        "valve.chain_brake" => Some(json!(cfg.valve.chain_brake)),
        "valve.quiet_hours" => Some(json!(cfg.valve.quiet_hours)),
        "valve.proactive_cap" => Some(json!(cfg.valve.proactive_cap)),
        "embed.backend" => Some(json!(cfg.embed.backend.as_str())),
        "embed.model_ver" => Some(json!(cfg.embed.model_ver)),
        "embed.dim_d" => Some(json!(cfg.embed.dim_d)),
        "embed.timeout_ms" => Some(json!(cfg.embed.timeout_ms)),
        "embed.model_path" => Some(json!(cfg.embed.model_path.as_ref().map(|p| p.display().to_string()))),
        "embed.endpoint_url" => Some(json!(cfg.embed.endpoint_url)),
        "embed.program" => Some(json!(cfg.embed.program)),
        "embed.args" => Some(json!(cfg.embed.args)),
        "embed.remote_model" => Some(json!(cfg.embed.remote_model)),
        "identity.heuristic_merge_enabled" => Some(json!(cfg.identity.heuristic_merge_enabled)),
        "identity.link_challenge_ttl_s" => Some(json!(cfg.identity.link_challenge_ttl_s)),
        "identity.link_max_attempts" => Some(json!(cfg.identity.link_max_attempts)),
        "identity.retroactive_merge" => Some(json!(cfg.identity.retroactive_merge)),
        "identity.owner_escalation_guard" => Some(json!(cfg.identity.owner_escalation_guard)),
        "roles.fallback" => Some(json!(cfg.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()))),
        other => {
            if let Some(rest) = other.strip_prefix("model.purposes.")
                && let Some((purpose, field)) = rest.rsplit_once('.')
            {
                let p = cfg.model.purposes.get(purpose);
                return match field {
                    "model" => Some(json!(p.map(|x| x.model.as_str()))),
                    "provider" => Some(json!(p.and_then(|x| x.catalog_provider.as_deref()))),
                    _ => None,
                };
            }
            if let Some(rest) = other.strip_prefix("model.prices.")
                && let Some((id, field)) = rest.rsplit_once('.')
            {
                let p = cfg.model.prices.get(id);
                return match field {
                    "input_per_mtok" => Some(json!(p.map(|x| x.input_per_mtok))),
                    "output_per_mtok" => Some(json!(p.map(|x| x.output_per_mtok))),
                    _ => None,
                };
            }
            if let Some(header) = other.strip_prefix("model.extra_headers.") {
                let v = cfg
                    .model
                    .extra_headers
                    .iter()
                    .find(|(k, _)| k == header)
                    .map(|(_, v)| v.as_str());
                return Some(json!(v));
            }
            if let Some(rest) = other.strip_prefix("plugins.")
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
                        BodyTransportConfig::UnixSocket { path } => {
                            Some(json!(path.display().to_string()))
                        }
                        BodyTransportConfig::Stdio { .. } => Some(Value::Null),
                    },
                    _ => None,
                };
            }
            if let Some(cap) = other.strip_prefix("permission_bases.")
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
    }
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
    let (used, limit) = owner.handle().budget().snapshot(owner.handle().clock().now());

    let synthetic_guest = ActorId::new("__guest_probe__");
    let guest_can_converse = monoagens_valve::agent_converse_permitted(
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
                "Complete device pairing with `monoagens pair {plugin_id}` or open `/settings` -> Plugins -> {plugin_id}."
            ));
        } else if let Some(env_name) = item.strip_prefix("secret:") {
            out.push(format!(
                "Configure the required secret with `monoagens secret set --env {env_name}` or open `/settings` -> Providers & Secrets."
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
                "cli": ["Run `monoagens secret set --provider <id>` or `monoagens secret set --env <NAME>`"],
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

fn validate_setting_value(
    desc: &SettingDescriptor,
    key: &str,
    val: &Value,
) -> Result<(), Value> {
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
        SettingKind::Number {
            min,
            max,
            is_float,
        } => {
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

async fn handle_plugin_manage(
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

    let action = args
        .get("action")
        .or_else(|| args.get("op"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("list");

    let plugin_id = args
        .get("plugin_id")
        .or_else(|| args.get("id"))
        .or_else(|| args.get("plugin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let cfg = owner.config_snapshot();
    let configured = cfg.effective_plugins();

    match action {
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
                    let patch = json!({ "plugins": { pid: { "enabled": true } } });
                    match owner.config_apply(&patch).await {
                        Ok(report) => {
                            let row =
                                build_plugin_status_row(owner, pid, p.kind.as_str(), true).await;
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
                "disable" => {
                    let patch = json!({ "plugins": { pid: { "enabled": false } } });
                    match owner.config_apply(&patch).await {
                        Ok(report) => {
                            let _ = owner.plugins_stop(pid).await;
                            let row =
                                build_plugin_status_row(owner, pid, p.kind.as_str(), false).await;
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
                "allowed": ["list", "status", "enable", "disable", "start", "stop", "restart"],
                "message": format!("unknown plugin_manage action '{other}'"),
            }),
        ),
    }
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
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => {
            return refuse(
                "INVALID_PARAMS",
                json!({ "code": "INVALID_PARAMS", "message": msg }),
            );
        }
    };

    let Some(action) = args
        .get("action")
        .or_else(|| args.get("op"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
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
                                "allowed": ["yolo", "default", "strict", "inherit"],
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
            if cfg
                .rbac
                .as_ref()
                .and_then(|r| r.fallback_role.as_deref())
                == Some(role)
            {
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
) -> (ReceiptOutcome, Option<String>, Value) {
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
            "RBAC_APPLY_FAILED",
            json!({
                "code": "RBAC_APPLY_FAILED",
                "action": action,
                "message": err.message,
            }),
        ),
    }
}

// ---------------------------------------------------------------------------
// Task 3.4: system.people_manage
// ---------------------------------------------------------------------------

async fn handle_people_manage(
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

    let Some(action) = args
        .get("action")
        .or_else(|| args.get("op"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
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
            apply_people_patch(owner, action, &patch, json!({ "deleted_actor_id": actor_id })).await
        }
        "add_account" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let Some(body_id) = req_non_empty_str(&args, "body_id") else {
                return refuse(
                    "MISSING_BODY_ID",
                    json!({ "code": "MISSING_BODY_ID", "message": "non-empty 'body_id' is required" }),
                );
            };
            let Some(account_id) = req_non_empty_str(&args, "account_id") else {
                return refuse(
                    "MISSING_ACCOUNT_ID",
                    json!({ "code": "MISSING_ACCOUNT_ID", "message": "non-empty 'account_id' is required" }),
                );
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
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let Some(body_id) = req_non_empty_str(&args, "body_id") else {
                return refuse(
                    "MISSING_BODY_ID",
                    json!({ "code": "MISSING_BODY_ID", "message": "non-empty 'body_id' is required" }),
                );
            };
            let Some(account_id) = req_non_empty_str(&args, "account_id") else {
                return refuse(
                    "MISSING_ACCOUNT_ID",
                    json!({ "code": "MISSING_ACCOUNT_ID", "message": "non-empty 'account_id' is required" }),
                );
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
            let body = req_non_empty_str(&args, "body_id")
                .or_else(|| req_non_empty_str(&args, "body"));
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
) -> (ReceiptOutcome, Option<String>, Value) {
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
            "PEOPLE_APPLY_FAILED",
            json!({
                "code": "PEOPLE_APPLY_FAILED",
                "action": action,
                "message": err.message,
            }),
        ),
    }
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
            return Err(format!("accounts[{idx}].body_id must be a non-empty string"));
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
