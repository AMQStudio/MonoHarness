//! Multi-soul registry and delegation ledger (slice 1 of multi-soul-per-process).
//!
//! Software-boundary scoping only: soul ids, routing, and ACL checks here do NOT
//! provide confidentiality against same-UID plugin code (see OpenSpec design
//! Decision 7). Slice 1 runs on the owner admin socket (peer-authenticated),
//! so the trusted requester for souls/delegations calls is the human owner;
//! bot-envelope authentication arrives with the dispatcher slice. Delegations
//! to the default soul are delivered through the existing turn path; tasks to
//! other registered souls stay queued with routable=false until then (never
//! reported as delivered).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::owner::AdminError;

pub const ERR_SOUL_NOT_FOUND: i32 = -32010;
pub const ERR_SOUL_FORBIDDEN: i32 = -32011;
pub const ERR_SOUL_BOUND: i32 = -32012;
pub const ERR_TENANT_MISMATCH: i32 = -32013;
pub const ERR_DEFAULT_UNDELETABLE: i32 = -32014;
pub const ERR_GRANT_STALE: i32 = -32015;
pub const ERR_TASK_NOT_FOUND: i32 = -32020;

pub const MAX_SOULS_PER_TENANT: usize = 8;
pub const CREATE_RATE_PER_HOUR: u64 = 6;
pub const MAX_DELEGATION_DEPTH: u64 = 3;
pub const DEFAULT_SOUL_ID: &str = "soul";
const MAX_MESSAGE_BYTES: usize = 1_000_000;

/// Maximum byte length of a soul's free-text `soul.instructions`.
pub const MAX_INSTRUCTIONS_BYTES: usize = 16_384;
/// Maximum byte length of a persisted delegation `result_summary`.
pub const MAX_RESULT_SUMMARY_BYTES: usize = 8_192;

/// Free-text instructions are bounded UTF-8: newlines and tabs are allowed,
/// NUL and every other control character are rejected.
fn valid_instructions(s: &str) -> bool {
    if s.len() > MAX_INSTRUCTIONS_BYTES {
        return false;
    }
    s.chars().all(|c| c == '\n' || c == '\t' || !c.is_control())
}

/// Recursively rejects secret-like keys inside a plugin `config` object,
/// bounded in depth and node count so journaled configs stay small.
fn plugin_config_ok(v: &Value) -> bool {
    fn walk(v: &Value, depth: usize, nodes: &mut usize) -> bool {
        *nodes += 1;
        if depth > 8 || *nodes > 256 {
            return false;
        }
        match v {
            Value::Object(map) => map
                .iter()
                .all(|(k, val)| !is_secret_key(k) && walk(val, depth + 1, nodes)),
            Value::Array(items) => items.iter().all(|i| walk(i, depth + 1, nodes)),
            _ => true,
        }
    }
    walk(v, 0, &mut 0)
}

/// Bounds a delegation result summary to MAX_RESULT_SUMMARY_BYTES on a char boundary.
pub fn bounded_result_summary(text: &str) -> String {
    if text.len() <= MAX_RESULT_SUMMARY_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_RESULT_SUMMARY_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Capability pattern for per-soul RBAC narrowing lists (`*`, prefixes, exact ids).
fn valid_capability_pattern(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/-:*".contains(c))
}

fn err(code: i32, msg: String) -> AdminError {
    AdminError::new(code, msg)
}

fn canonical_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), canonical_json(&map[&k]));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

fn merge_json_patch(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t_map), Value::Object(p_map)) => {
            for (k, v) in p_map {
                if v.is_null() {
                    t_map.remove(k);
                } else {
                    match t_map.get_mut(k) {
                        Some(existing) if existing.is_object() && v.is_object() => {
                            merge_json_patch(existing, v);
                        }
                        Some(existing) => {
                            *existing = v.clone();
                        }
                        None => {
                            let mut slot = Value::Object(serde_json::Map::new());
                            if v.is_object() {
                                merge_json_patch(&mut slot, v);
                                t_map.insert(k.clone(), slot);
                            } else {
                                t_map.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
            }
        }
        (dst, src) => {
            if src.is_object() {
                let mut obj = Value::Object(serde_json::Map::new());
                merge_json_patch(&mut obj, src);
                *dst = obj;
            } else {
                *dst = src.clone();
            }
        }
    }
}

fn is_secret_key(k: &str) -> bool {
    let lk = k.to_ascii_lowercase();
    if matches!(
        lk.as_str(),
        "daily_token_budget"
            | "max_output_tokens"
            | "input_tokens"
            | "output_tokens"
            | "cached_tokens"
            | "reasoning_tokens"
            | "total_tokens"
    ) {
        return false;
    }
    lk.contains("secret")
        || lk.contains("password")
        || lk.contains("token")
        || lk.contains("api_key")
        || lk.contains("credential")
}

/// Bot profile `bio`: at most 280 chars, no control characters except `\n`
/// (empty clears the displayed bio; `null` removes the field entirely).
fn bio_ok(s: &str) -> bool {
    s.chars().count() <= 280 && s.chars().all(|c| c == '\n' || !c.is_control())
}

/// Bot profile `avatar_url`: only same-origin attachment handles
/// (`/api/attachments/<handle>`) or inline `data:image/(png|jpeg|webp|gif);base64,`
/// payloads. External `http(s):` tracking URLs, `javascript:`, and control
/// characters always reject.
fn avatar_url_ok(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 350_000 || s.chars().any(char::is_control) {
        return false;
    }
    if let Some(handle) = s.strip_prefix("/api/attachments/") {
        return !handle.is_empty()
            && !handle.contains('/')
            && !handle.contains("..")
            && handle
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    }
    if let Some(rest) = s.strip_prefix("data:image/") {
        for mime in ["png", "jpeg", "webp", "gif"] {
            if let Some(payload) = rest
                .strip_prefix(mime)
                .and_then(|r| r.strip_prefix(";base64,"))
            {
                return !payload.is_empty()
                    && payload
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='));
            }
        }
    }
    false
}

/// Merges top-level `bio` / `avatar_url` params (validated by [`bio_ok`] /
/// [`avatar_url_ok`]) into a `config_patch`'s `soul` section so create/update
/// accept profile fields both nested and flat. `null` clears the field.
fn with_profile_patch(params: &Value, patch: Option<Value>) -> Result<Option<Value>, AdminError> {
    let mut soul = serde_json::Map::new();
    let mut any = false;
    if let Some(v) = params.get("bio") {
        match v {
            Value::Null => {
                soul.insert("bio".to_owned(), Value::Null);
            }
            Value::String(s) if bio_ok(s) => {
                soul.insert("bio".to_owned(), Value::String(s.clone()));
            }
            _ => return Err(AdminError::invalid_params("invalid bio")),
        }
        any = true;
    }
    if let Some(v) = params.get("avatar_url") {
        match v {
            Value::Null => {
                soul.insert("avatar_url".to_owned(), Value::Null);
            }
            Value::String(s) if avatar_url_ok(s) => {
                soul.insert("avatar_url".to_owned(), Value::String(s.clone()));
            }
            _ => return Err(AdminError::invalid_params("invalid avatar_url")),
        }
        any = true;
    }
    if !any {
        return Ok(patch);
    }
    let mut obj = match patch {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let mut existing = match obj.get("soul") {
        Some(Value::Object(m)) => m.clone(),
        _ => serde_json::Map::new(),
    };
    existing.extend(soul);
    obj.insert("soul".to_owned(), Value::Object(existing));
    Ok(Some(Value::Object(obj)))
}

fn allowlist_patch(v: &Value) -> (Value, Vec<String>) {
    let mut kept = serde_json::Map::new();
    let mut dropped: Vec<String> = Vec::new();
    let wellformed = |s: &str, max: usize, extra: &str| {
        !s.is_empty()
            && s.len() <= max
            && s.chars()
                .all(|c| !c.is_control() && (c.is_ascii_alphanumeric() || extra.contains(c)))
    };
    let no_ctrl_or_traversal = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && !s.contains("..") && !s.chars().any(char::is_control)
    };
    let model_ok = |s: &str| {
        if !wellformed(s, 128, "._/-:") || s.matches(':').count() > 1 {
            return false;
        }
        let mut parts = s.split('/');
        let (Some(org), Some(rest), None) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        if org.is_empty()
            || org == "."
            || org == ".."
            || rest.is_empty()
            || rest == "."
            || rest == ".."
        {
            return false;
        }
        let model_part = rest.split(':').next().unwrap_or("");
        !model_part.is_empty() && model_part != "." && model_part != ".."
    };
    let tz_ok = |s: &str| wellformed(s, 64, "/_+-") && jiff::tz::TimeZone::get(s.trim()).is_ok();
    let soul_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("name", Value::Null) => true,
            ("name", Value::String(s)) => no_ctrl_or_traversal(s, 64),
            ("language", Value::Null) => true,
            ("language", Value::String(s)) => s == "en" || s == "id",
            ("timezone", Value::Null) => true,
            ("timezone", Value::String(s)) => tz_ok(s),
            ("seed", Value::Null) => true,
            ("seed", Value::Number(n)) => n.as_u64().is_some(),
            ("instructions", Value::Null) => true,
            ("instructions", Value::String(s)) => valid_instructions(s),
            ("bio", Value::Null) => true,
            ("bio", Value::String(s)) => bio_ok(s),
            ("avatar_url", Value::Null) => true,
            ("avatar_url", Value::String(s)) => avatar_url_ok(s),
            _ => false,
        })
    };
    let model_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("provider", Value::Null) => true,
            ("provider", Value::String(s)) => wellformed(s, 64, "._/-"),
            ("model", Value::Null) => true,
            ("model", Value::String(s)) => {
                no_ctrl_or_traversal(s, 128) && wellformed(s, 128, "._/-:")
            }
            ("provider_options", Value::Null) => true,
            ("provider_options", Value::Object(po)) => {
                po.iter().all(|(pk, pv)| match (pk.as_str(), pv) {
                    ("base_url", Value::Null) => true,
                    ("base_url", Value::String(s)) => {
                        no_ctrl_or_traversal(s, 512)
                            && (s.starts_with("https://") || s.starts_with("http://"))
                    }
                    ("dialect", Value::Null) => true,
                    ("dialect", Value::String(s)) => s == "openai_chat" || s == "messages_api",
                    _ => false,
                })
            }
            ("daily_token_budget", Value::Null) => true,
            ("daily_token_budget", Value::Number(n)) => n.as_u64().is_some(),
            ("max_output_tokens", Value::Null) => true,
            ("max_output_tokens", Value::Number(n)) => n.as_u64().is_some_and(|v| v > 0),
            ("temperature", Value::Null) => true,
            ("temperature", Value::Number(n)) => n
                .as_f64()
                .is_some_and(|f| f.is_finite() && (0.0..=2.0).contains(&f)),
            ("reasoning_effort", Value::Null) => true,
            ("reasoning_effort", Value::String(s)) => matches!(
                s.as_str(),
                "auto" | "none" | "minimal" | "low" | "medium" | "high" | "max" | "xhigh"
            ),
            ("output_limit_param", Value::Null) => true,
            ("output_limit_param", Value::String(s)) => wellformed(s, 64, "_-"),
            ("output_limits", Value::Null) => true,
            ("output_limits", Value::Object(ol)) => ol.iter().all(|(ok, ov)| {
                matches!(ok.as_str(), "classify" | "reason" | "consolidate")
                    && (ov.is_null() || ov.as_u64().is_some_and(|n| n > 0))
            }),
            ("extra_headers", Value::Null) => true,
            ("extra_headers", Value::Object(eh)) => eh.iter().all(|(hk, hv)| {
                !is_secret_key(hk)
                    && wellformed(hk, 128, "_-")
                    && (hv.is_null() || hv.as_str().is_some_and(|s| no_ctrl_or_traversal(s, 512)))
            }),
            ("usage_paths", Value::Null) => true,
            ("usage_paths", Value::Object(up)) => up.iter().all(|(uk, uv)| {
                matches!(
                    uk.as_str(),
                    "input_tokens"
                        | "output_tokens"
                        | "cached_tokens"
                        | "reasoning_tokens"
                        | "total_tokens"
                        | "cost"
                ) && (uv.is_null() || uv.as_str().is_some_and(|s| wellformed(s, 128, "._[]")))
            }),
            ("prices", Value::Null) => true,
            ("prices", Value::Object(pr)) => pr.iter().all(|(pk, pv)| {
                wellformed(pk, 128, "._/-:")
                    && (pv.is_null()
                        || pv.as_object().is_some_and(|po| {
                            po.keys()
                                .all(|k| k == "input_per_mtok" || k == "output_per_mtok")
                                && po.values().all(|v| v.as_f64().is_some_and(|f| f >= 0.0))
                        }))
            }),
            ("purposes", Value::Null) => true,
            ("purposes", Value::Object(pm)) => pm.iter().all(|(pk, pv)| {
                matches!(pk.as_str(), "reason" | "classify" | "consolidate")
                    && (pv.is_null()
                        || pv.as_object().is_some_and(|po| {
                            po.iter().all(|(ok, ov)| match (ok.as_str(), ov) {
                                ("provider", Value::Null) => true,
                                ("provider", Value::String(s)) => wellformed(s, 64, "._/-"),
                                ("model", Value::Null) => true,
                                ("model", Value::String(s)) => {
                                    no_ctrl_or_traversal(s, 128) && wellformed(s, 128, "._/-:")
                                }
                                _ => false,
                            })
                        }))
            }),
            _ => false,
        })
    };
    let providers_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("enabled", Value::Null) => true,
            ("enabled", Value::Array(items)) => {
                items.len() <= 32
                    && items
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| wellformed(s, 64, "._-")))
            }
            ("custom", Value::Null) => true,
            ("custom", Value::Object(cm)) => cm.iter().all(|(cid, cv)| {
                wellformed(cid, 64, "._-")
                    && (cv.is_null()
                        || cv.as_object().is_some_and(|co| {
                            co.iter().all(|(ck, cval)| match (ck.as_str(), cval) {
                                ("base_url", Value::String(s)) => no_ctrl_or_traversal(s, 512),
                                ("dialect", Value::String(s)) => {
                                    s == "openai_chat" || s == "messages_api"
                                }
                                ("keyless", Value::Bool(_)) => true,
                                _ => false,
                            })
                        }))
            }),
            _ => false,
        })
    };
    let valve_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("mode", Value::String(s)) => matches!(s.as_str(), "enforcing" | "partial" | "off"),
            ("max_chain_wakes", Value::Number(n)) => {
                n.as_u64().is_some_and(|v| (1..=1_000).contains(&v))
            }
            (
                "guest_access" | "cedar_abac" | "line2_scope" | "taint_blocking"
                | "pending_approval" | "budget_guard" | "chain_brake" | "quiet_hours"
                | "proactive_cap",
                Value::Bool(_),
            ) => true,
            ("quiet_hours_start" | "quiet_hours_end", Value::Null | Value::String(_)) => true,
            ("proactive_max_per_hour", Value::Null) => true,
            ("proactive_max_per_hour", Value::Number(n)) => n.as_u64().is_some(),
            _ => false,
        })
    };
    let rbac_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("fallback_role", Value::Null) => true,
            ("fallback_role", Value::String(s)) => wellformed(s, 64, "_-"),
            ("roles" | "actor_roles" | "places" | "permission_bases", Value::Null) => true,
            ("roles" | "actor_roles" | "places" | "permission_bases", Value::Object(_)) => true,
            ("allow" | "deny", Value::Null) => true,
            ("allow" | "deny", Value::Array(items)) => {
                items.len() <= 64
                    && items
                        .iter()
                        .all(|v| v.as_str().is_some_and(valid_capability_pattern))
            }
            _ => false,
        })
    };
    let limits_section_ok = |map: &serde_json::Map<String, Value>| {
        map.iter().all(|(k, val)| match (k.as_str(), val) {
            ("daily_token_budget", Value::Null) => true,
            ("daily_token_budget", Value::Number(n)) => n.as_u64().is_some_and(|v| v > 0),
            ("max_output_tokens", Value::Null) => true,
            ("max_output_tokens", Value::Number(n)) => n.as_u64().is_some_and(|v| v > 0),
            ("max_concurrent_turns", Value::Null) => true,
            ("max_concurrent_turns", Value::Number(n)) => {
                n.as_u64().is_some_and(|v| (1..=1024).contains(&v))
            }
            _ => false,
        })
    };
    let plugins_obj_ok = |map: &serde_json::Map<String, Value>| {
        map.len() <= 32
            && map.iter().all(|(pid, pv)| {
                wellformed(pid, 64, "_-")
                    && (pv.is_null()
                        || pv.as_object().is_some_and(|po| {
                            po.iter().all(|(pk, pval)| match (pk.as_str(), pval) {
                                ("enabled" | "sandbox", Value::Bool(_)) => true,
                                ("kind", Value::String(s)) => s == "adapter" || s == "capability",
                                ("display_name", Value::Null) => true,
                                ("display_name", Value::String(s)) => no_ctrl_or_traversal(s, 64),
                                ("transport", Value::String(s)) => {
                                    s == "stdio" || s == "unix_socket"
                                }
                                ("command" | "socket_path", Value::Null) => true,
                                ("command" | "socket_path", Value::String(s)) => {
                                    !s.is_empty()
                                        && s.len() <= 512
                                        && !s.chars().any(char::is_control)
                                }
                                (
                                    "args"
                                    | "dependencies"
                                    | "optional_dependencies"
                                    | "env_allowlist",
                                    Value::Array(items),
                                ) => {
                                    items.len() <= 64
                                        && items.iter().all(|i| {
                                            i.as_str()
                                                .is_some_and(|s| !s.chars().any(char::is_control))
                                        })
                                }
                                ("config", Value::Null) => true,
                                ("config", Value::Object(_)) => plugin_config_ok(pval),
                                ("permissions" | "settings", Value::Null | Value::Object(_)) => {
                                    true
                                }
                                _ => false,
                            })
                        }))
            })
    };

    match v {
        Value::Object(map) => {
            for (k, val) in map {
                let ok = match (k.as_str(), val) {
                    ("display_name", Value::String(s)) => wellformed(s, 64, " -_'"),
                    ("language", Value::String(s)) => s == "en" || s == "id",
                    ("timezone", Value::String(s)) => tz_ok(s),
                    ("model", Value::String(s)) => model_ok(s),
                    ("model", Value::Object(m)) => model_section_ok(m),
                    ("provider", Value::String(s)) => wellformed(s, 64, "._/-"),
                    ("seed", Value::Number(n)) => n.as_u64().is_some(),
                    ("soul", Value::Object(m)) => soul_section_ok(m),
                    ("instructions", Value::Null) => true,
                    ("instructions", Value::String(s)) => valid_instructions(s),
                    ("limits", Value::Null) => true,
                    ("limits", Value::Object(m)) => limits_section_ok(m),
                    ("providers", Value::Object(m)) => providers_section_ok(m),
                    ("valve", Value::Object(m)) => valve_section_ok(m),
                    ("rbac", Value::Object(m)) => rbac_section_ok(m),
                    ("plugins", Value::Array(items)) => {
                        items.len() <= 16
                            && items
                                .iter()
                                .all(|v| v.as_str().is_some_and(|s| wellformed(s, 64, "_-")))
                    }
                    ("plugins", Value::Object(m)) => plugins_obj_ok(m),
                    ("user_memory", Value::Object(map)) => {
                        map.keys().all(|k| k == "read" || k == "write")
                            && map.get("read").is_none_or(|v| {
                                v.as_array().is_some_and(|a| {
                                    a.iter().all(|c| {
                                        c.as_str().is_some_and(|s| {
                                            crate::user_memory::USER_MEMORY_CATEGORIES.contains(&s)
                                        })
                                    })
                                })
                            })
                            && map.get("write").is_none_or(|v| v.as_bool().is_some())
                    }
                    ("places", Value::Array(items)) => {
                        items.len() <= 16
                            && items
                                .iter()
                                .all(|v| v.as_str().is_some_and(|s| wellformed(s, 64, ":_-/")))
                    }
                    ("plugin_secrets", Value::Array(items)) => {
                        items.len() <= 32
                            && items
                                .iter()
                                .all(|v| v.as_str().is_some_and(|s| wellformed(s, 128, "_-")))
                    }
                    _ => false,
                };
                if ok {
                    kept.insert(k.clone(), redact_value(val));
                } else {
                    dropped.push(k.clone());
                }
            }
        }
        _ => dropped.push("<non-object>".to_owned()),
    }
    (Value::Object(kept), dropped)
}

fn action_hash(
    operation: &str,
    target: &str,
    display_name: Option<&str>,
    config: &Value,
    epoch: u64,
    requester: &str,
    tenant: &str,
) -> String {
    let allowed = canonical_json(config);
    let canon = json!({
        "op": operation,
        "target": target,
        "display_name": display_name,
        "config": allowed,
        "epoch": epoch,
        "requester": requester,
        "tenant": tenant,
    });
    let s = serde_json::to_string(&canon).unwrap_or_default();
    blake3::hash(s.as_bytes()).to_hex().to_string()
}

fn redact_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                if is_secret_key(k) {
                    out.insert(k.clone(), Value::String("<redacted>".to_owned()));
                } else {
                    out.insert(k.clone(), redact_value(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoulRecord {
    pub soul_id: String,
    pub display_name: String,
    pub is_default: bool,
    pub state: String,
    pub epoch: u64,
    pub created_by: String,
    pub created_at_ms: u64,
    pub grant_id: Option<String>,
    pub config_redacted: Value,
    #[serde(default)]
    pub create_idempotency_key: Option<String>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub create_request_hash: Option<String>,
}

/// Per-soul execution limits (`limits` config section); `None` inherits global config.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoulLimits {
    pub daily_token_budget: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_concurrent_turns: Option<u32>,
}

impl SoulRecord {
    /// Bot profile `bio` from the persisted `soul` config section (`null` when unset).
    fn bio(&self) -> Value {
        self.config_redacted
            .pointer("/soul/bio")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Bot profile `avatar_url` from the persisted `soul` config section (`null` when unset).
    fn avatar_url(&self) -> Value {
        self.config_redacted
            .pointer("/soul/avatar_url")
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn summary_config(&self) -> Value {
        let mut out = serde_json::Map::new();
        for section in ["soul", "model"] {
            if let Some(val) = self.config_redacted.get(section) {
                out.insert(section.to_owned(), val.clone());
            }
        }
        if !out.contains_key("soul")
            && let Some(instr) = self.instructions()
        {
            out.insert("soul".to_owned(), json!({ "instructions": instr }));
        }
        Value::Object(out)
    }

    pub fn summary(&self) -> Value {
        json!({
            "soul_id": self.soul_id,
            "display_name": self.display_name,
            "bio": self.bio(),
            "avatar_url": self.avatar_url(),
            "is_default": self.is_default,
            "state": self.state,
            "routable": self.state == "active",
            "epoch": self.epoch,
            "created_by": self.created_by,
            "has_instructions": self.instructions().is_some_and(|s| !s.is_empty()),
            "config": self.summary_config(),
        })
    }
    /// Free-text `soul.instructions` (nested wins over top-level alias); `None` when unset.
    #[must_use]
    pub fn instructions(&self) -> Option<String> {
        self.config_redacted
            .pointer("/soul/instructions")
            .or_else(|| self.config_redacted.get("instructions"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }
    /// Per-soul `limits` caps parsed from config; absent fields inherit global config.
    #[must_use]
    pub fn soul_limits(&self) -> SoulLimits {
        let get = |k: &str| {
            self.config_redacted
                .pointer("/limits")
                .and_then(|l| l.get(k))
                .and_then(Value::as_u64)
        };
        SoulLimits {
            daily_token_budget: get("daily_token_budget"),
            max_output_tokens: get("max_output_tokens"),
            max_concurrent_turns: get("max_concurrent_turns").and_then(|v| u32::try_from(v).ok()),
        }
    }
    /// Per-soul RBAC narrowing patterns `(allow, deny)`; allow `None` means no allow narrowing.
    #[must_use]
    pub fn rbac_narrowing(&self) -> (Option<Vec<String>>, Vec<String>) {
        let list = |k: &str| {
            self.config_redacted
                .pointer("/rbac")
                .and_then(|r| r.get(k))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
        };
        (list("allow"), list("deny").unwrap_or_default())
    }
    /// Operator-authored `plugins.<id>.config` object (secret-like keys rejected at patch time).
    #[must_use]
    pub fn plugin_config(&self, plugin_id: &str) -> Option<Value> {
        self.config_redacted
            .pointer("/plugins")
            .and_then(|pl| pl.get(plugin_id))
            .and_then(|e| e.get("config"))
            .cloned()
    }
    pub fn view(&self) -> Value {
        json!({
            "soul_id": self.soul_id,
            "display_name": self.display_name,
            "bio": self.bio(),
            "avatar_url": self.avatar_url(),
            "is_default": self.is_default,
            "state": self.state,
            "routable": self.state == "active",
            "epoch": self.epoch,
            "created_by": self.created_by,
            "created_at_ms": self.created_at_ms,
            "grant_id": self.grant_id,
            "config": self.config_redacted,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantRecord {
    pub grant_id: String,
    pub bot_soul_id: String,
    pub operations: Vec<String>,
    pub max_creates: u64,
    pub rate_per_hour: u64,
    pub expires_at_ms: u64,
    pub revoked: bool,
    pub issued_by: String,
    #[serde(default)]
    pub diff_hash: Option<String>,
    #[serde(default)]
    pub target_soul_id: Option<String>,
    #[serde(default)]
    pub creates_used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegationTask {
    pub task_id: String,
    pub tenant_id: String,
    pub sender_soul_id: String,
    pub receiver_soul_id: String,
    pub requester: String,
    pub grant_id: Option<String>,
    pub approval_id: Option<String>,
    pub hop_count: u64,
    pub visited_souls: Vec<String>,
    pub state: String,
    pub message_text: Option<String>,
    pub result_summary: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub idempotency_key: String,
    pub reply_to_task_id: Option<String>,
    pub cancel_requested: bool,
    pub routable: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl DelegationTask {
    pub fn view(&self, include_text: bool) -> Value {
        json!({
            "task_id": self.task_id,
            "tenant_id": self.tenant_id,
            "sender_soul_id": self.sender_soul_id,
            "receiver_soul_id": self.receiver_soul_id,
            "requester": self.requester,
            "grant_id": self.grant_id,
            "approval_id": self.approval_id,
            "hop_count": self.hop_count,
            "visited_souls": self.visited_souls,
            "state": self.state,
            "message": if include_text { self.message_text.clone().map(Value::from) } else { None },
            "result": if include_text { self.result_summary.as_ref().map(|s| json!({ "summary": s })) } else { None },
            "error": self.error_code.as_ref().map(|c| json!({ "code": c, "message": self.error_message })),
            "reply_to_task_id": self.reply_to_task_id,
            "cancel_requested": self.cancel_requested,
            "routable": self.routable,
            "created_at_ms": self.created_at_ms,
            "updated_at_ms": self.updated_at_ms,
        })
    }
    /// List projection: includes `result` (deterministic completion) but omits message text.
    pub fn view_list(&self) -> Value {
        let mut v = self.view(false);
        if let Some(summary) = &self.result_summary
            && let Some(obj) = v.as_object_mut()
        {
            obj.insert("result".to_owned(), json!({ "summary": summary }));
        }
        v
    }
    fn visible_to(&self, principal: &str) -> bool {
        principal == "owner"
            || principal == self.sender_soul_id
            || principal == self.receiver_soul_id
            || principal == self.requester
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JournalRecord {
    SoulCreated {
        soul: SoulRecord,
    },
    SoulActivated {
        soul_id: String,
    },
    /// Pre-activation intent: replayed without a following activation the
    /// soul stays quarantined (never routable), owner-visible for cleanup.
    SoulCreateIntent {
        soul: SoulRecord,
    },
    SoulUpdated {
        soul_id: String,
        #[serde(default)]
        approval_id: Option<String>,
        #[serde(default)]
        requester: String,
        display_name: Option<String>,
        config_redacted: Option<Value>,
        epoch: u64,
    },
    SoulTombstoned {
        soul_id: String,
        epoch: u64,
        #[serde(default)]
        approval_id: Option<String>,
        #[serde(default)]
        requester: String,
    },
    GrantIssued {
        grant: GrantRecord,
    },
    GrantRevoked {
        grant_id: String,
        #[serde(default)]
        requester: String,
        #[serde(default)]
        revoked_at_ms: u64,
    },
    TaskSubmitted {
        task: DelegationTask,
    },
    TaskState {
        task_id: String,
        state: String,
        updated_at_ms: u64,
        result_summary: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
        cancel_requested: bool,
    },
    Audit {
        at_ms: u64,
        requester: String,
        action: String,
        outcome: String,
        detail: Value,
    },
    ApprovalBound {
        approval: BoundApproval,
    },
    ApprovalConsumed {
        approval_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundApproval {
    pub approval_id: String,
    pub tenant_id: String,
    pub requester: String,
    pub operation: String,
    pub target_soul_id: String,
    pub diff_hash: String,
    pub epoch: u64,
    pub expires_at_ms: u64,
    pub consumed: bool,
}

pub struct SoulRegistry {
    tenant_id: String,
    journal_path: PathBuf,
    souls: BTreeMap<String, SoulRecord>,
    grants: BTreeMap<String, GrantRecord>,
    tasks: BTreeMap<String, DelegationTask>,
    create_idempotency: BTreeMap<String, String>,
    task_idempotency: BTreeMap<String, String>,
    create_times: BTreeMap<String, Vec<u64>>,
    task_counter: u64,
    grant_create_times: BTreeMap<String, Vec<u64>>,
    grant_counter: u64,
    approvals: BTreeMap<String, BoundApproval>,
    approval_counter: u64,
    corrupt: Option<String>,
}

fn valid_soul_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ':' || c == '_' || c == '-')
}

fn param_str(p: &Value, key: &str) -> Option<String> {
    p.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

impl SoulRegistry {
    pub fn load_readonly(data_dir: &std::path::Path) -> Self {
        Self::load_inner(data_dir, "Mono", "soul", 0, false)
    }

    pub fn load(
        data_dir: &std::path::Path,
        default_display: &str,
        owner_actor: &str,
        now_ms: u64,
    ) -> Self {
        Self::load_inner(data_dir, default_display, owner_actor, now_ms, true)
    }

    fn load_inner(
        data_dir: &std::path::Path,
        default_display: &str,
        owner_actor: &str,
        now_ms: u64,
        writable: bool,
    ) -> Self {
        let journal_path = data_dir.join("souls.jsonl");
        let mut reg = Self {
            tenant_id: "tenant-local".to_owned(),
            journal_path: journal_path.clone(),
            souls: BTreeMap::new(),
            grants: BTreeMap::new(),
            tasks: BTreeMap::new(),
            create_idempotency: BTreeMap::new(),
            task_idempotency: BTreeMap::new(),
            create_times: BTreeMap::new(),
            grant_create_times: BTreeMap::new(),
            task_counter: 0,
            grant_counter: 0,
            approvals: BTreeMap::new(),
            approval_counter: 0,
            corrupt: None,
        };
        match std::fs::read_to_string(&journal_path) {
            Ok(text) => {
                for (idx, line) in text.lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<JournalRecord>(line) {
                        Ok(rec) => reg.apply(rec),
                        Err(e) => {
                            reg.corrupt = Some(format!("journal line {}: {e}", idx + 1));
                            break;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                reg.corrupt = Some(format!("journal read failed: {e}"));
            }
        }
        if writable && reg.corrupt.is_none() && !reg.souls.contains_key(DEFAULT_SOUL_ID) {
            let soul = SoulRecord {
                soul_id: DEFAULT_SOUL_ID.to_owned(),
                display_name: if default_display.is_empty() {
                    "Mono".to_owned()
                } else {
                    default_display.to_owned()
                },
                is_default: true,
                state: "active".to_owned(),
                epoch: 1,
                created_by: owner_actor.to_owned(),
                created_at_ms: now_ms,
                grant_id: None,
                config_redacted: json!({}),
                create_idempotency_key: None,
                approval_id: None,
                create_request_hash: None,
            };
            if let Err(e) = reg.append(&JournalRecord::SoulCreated { soul: soul.clone() }) {
                reg.corrupt = Some(format!("bootstrap append failed: {e}"));
            }
            reg.souls.insert(soul.soul_id.clone(), soul);
        }
        // Restart reconciliation: in-flight tasks become unknown (never auto-resubmitted).
        let stale: Vec<String> = reg
            .tasks
            .values()
            .filter(|t| t.state == "dispatched" || t.state == "running")
            .map(|t| t.task_id.clone())
            .collect();
        if reg.corrupt.is_some() {
            return reg;
        }
        for task_id in stale {
            let rec = JournalRecord::TaskState {
                task_id: task_id.clone(),
                state: "unknown".to_owned(),
                updated_at_ms: now_ms,
                result_summary: None,
                error_code: Some("restart_unknown".to_owned()),
                error_message: Some(
                    "gateway restarted while task in flight; outcome unknown".to_owned(),
                ),
                cancel_requested: false,
            };
            if writable && let Err(e) = reg.append(&rec) {
                reg.corrupt = Some(format!("restart reconcile append failed: {e}"));
            }
            reg.apply(rec);
        }
        reg
    }

    fn apply(&mut self, rec: JournalRecord) {
        match rec {
            JournalRecord::SoulCreateIntent { soul } => {
                self.souls
                    .entry(soul.soul_id.clone())
                    .or_insert(SoulRecord {
                        state: "quarantined".to_owned(),
                        ..soul
                    });
            }
            JournalRecord::SoulCreated { soul } => {
                if let Some(key) = soul.create_idempotency_key.clone() {
                    self.create_idempotency
                        .insert(format!("{}|{key}", soul.created_by), soul.soul_id.clone());
                }
                self.create_times
                    .entry(soul.created_by.clone())
                    .or_default()
                    .push(soul.created_at_ms);
                if let Some(gid2) = soul.grant_id.clone() {
                    self.grant_create_times
                        .entry(gid2)
                        .or_default()
                        .push(soul.created_at_ms);
                }
                if let Some(gid) = soul.grant_id.clone()
                    && let Some(g) = self.grants.get_mut(&gid)
                {
                    g.creates_used += 1;
                }
                if let Some(aid) = soul.approval_id.clone()
                    && let Some(a) = self.approvals.get_mut(&aid)
                {
                    a.consumed = true;
                }
                self.souls.insert(soul.soul_id.clone(), soul);
            }
            JournalRecord::SoulActivated { soul_id } => {
                if let Some(s) = self.souls.get_mut(&soul_id)
                    && s.state != "tombstoned"
                {
                    s.state = "active".to_owned();
                }
            }
            JournalRecord::SoulUpdated {
                soul_id,
                display_name,
                config_redacted,
                epoch,
                approval_id,
                requester: _,
            } => {
                if let Some(s) = self.souls.get_mut(&soul_id) {
                    if let Some(d) = display_name {
                        s.display_name = d;
                    } else if let Some(c) = &config_redacted
                        && let Some(name) = c.pointer("/soul/name").and_then(Value::as_str)
                    {
                        s.display_name = name.to_owned();
                    }
                    if let Some(c) = config_redacted {
                        merge_json_patch(&mut s.config_redacted, &redact_value(&c));
                    }
                    s.epoch = epoch;
                }
                if let Some(aid) = approval_id
                    && let Some(a) = self.approvals.get_mut(&aid)
                {
                    a.consumed = true;
                }
            }
            JournalRecord::SoulTombstoned {
                soul_id,
                epoch,
                approval_id,
                requester: _,
            } => {
                if let Some(s) = self.souls.get_mut(&soul_id) {
                    s.state = "tombstoned".to_owned();
                    s.epoch = epoch;
                }
                if let Some(aid) = approval_id
                    && let Some(a) = self.approvals.get_mut(&aid)
                {
                    a.consumed = true;
                }
            }
            JournalRecord::GrantIssued { grant } => {
                self.grant_counter = self.grant_counter.max(
                    grant
                        .grant_id
                        .trim_start_matches("grant-")
                        .parse()
                        .unwrap_or(0),
                );
                self.grants.insert(grant.grant_id.clone(), grant);
            }
            JournalRecord::GrantRevoked {
                grant_id,
                requester: _,
                revoked_at_ms: _,
            } => {
                if let Some(g) = self.grants.get_mut(&grant_id) {
                    g.revoked = true;
                }
            }
            JournalRecord::TaskSubmitted { task } => {
                self.task_counter = self.task_counter.max(
                    task.task_id
                        .trim_start_matches("task-")
                        .parse()
                        .unwrap_or(0),
                );
                if let Some(aid) = task.approval_id.clone()
                    && let Some(a) = self.approvals.get_mut(&aid)
                {
                    a.consumed = true;
                }
                self.task_idempotency.insert(
                    format!("{}|{}", task.requester, task.idempotency_key),
                    task.task_id.clone(),
                );
                self.tasks.insert(task.task_id.clone(), task);
            }
            JournalRecord::TaskState {
                task_id,
                state,
                updated_at_ms,
                result_summary,
                error_code,
                error_message,
                cancel_requested,
            } => {
                if let Some(t) = self.tasks.get_mut(&task_id) {
                    t.state = state;
                    t.updated_at_ms = updated_at_ms;
                    if result_summary.is_some() {
                        t.result_summary = result_summary;
                    }
                    if error_code.is_some() {
                        t.error_code = error_code;
                        t.error_message = error_message;
                    }
                    t.cancel_requested = cancel_requested;
                }
            }
            JournalRecord::ApprovalBound { approval } => {
                self.approval_counter = self.approval_counter.max(
                    approval
                        .approval_id
                        .trim_start_matches("appr-")
                        .parse()
                        .unwrap_or(0),
                );
                self.approvals
                    .insert(approval.approval_id.clone(), approval);
            }
            JournalRecord::ApprovalConsumed { approval_id } => {
                if let Some(a) = self.approvals.get_mut(&approval_id) {
                    a.consumed = true;
                }
            }
            JournalRecord::Audit { .. } => {}
        }
    }

    fn append(&self, rec: &JournalRecord) -> Result<(), AdminError> {
        if let Some(parent) = self.journal_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| AdminError::server(format!("soul journal dir create failed: {e}")))?;
        }
        let line = serde_json::to_string(rec)
            .map_err(|e| AdminError::server(format!("soul journal serialize failed: {e}")))?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal_path)
            .map_err(|e| AdminError::server(format!("soul journal open failed: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &self.journal_path,
                std::fs::Permissions::from_mode(0o600),
            );
        }
        writeln!(f, "{line}")
            .map_err(|e| AdminError::server(format!("soul journal write failed: {e}")))?;
        f.flush()
            .map_err(|e| AdminError::server(format!("soul journal flush failed: {e}")))?;
        f.sync_all()
            .map_err(|e| AdminError::server(format!("soul journal sync failed: {e}")))?;
        Ok(())
    }

    pub fn ensure_healthy(&self) -> Result<(), AdminError> {
        match &self.corrupt {
            Some(c) => Err(AdminError::server(format!(
                "soul registry corrupted ({c}); refusing souls operations until journal is repaired"
            ))),
            None => Ok(()),
        }
    }

    pub fn is_corrupt(&self) -> bool {
        self.corrupt.is_some()
    }

    fn audit(
        &self,
        now_ms: u64,
        requester: &str,
        action: &str,
        outcome: &str,
        detail: Value,
    ) -> Result<(), AdminError> {
        self.append(&JournalRecord::Audit {
            at_ms: now_ms,
            requester: requester.to_owned(),
            action: action.to_owned(),
            outcome: outcome.to_owned(),
            detail: redact_value(&detail),
        })
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    pub fn list_value_unchecked(&self) -> Value {
        let souls: Vec<Value> = self.souls.values().map(|s| s.summary()).collect();
        json!({ "default_soul_id": DEFAULT_SOUL_ID, "tenant_id": self.tenant_id, "souls": souls, "registry_corrupt": self.corrupt.is_some() })
    }

    pub fn list_value(&self) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let souls: Vec<Value> = self.souls.values().map(|s| s.summary()).collect();
        Ok(
            json!({ "default_soul_id": DEFAULT_SOUL_ID, "tenant_id": self.tenant_id, "souls": souls }),
        )
    }

    pub fn get_value(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        match self.souls.get(soul_id) {
            Some(s) => Ok(s.view()),
            None => Err(err(
                ERR_SOUL_NOT_FOUND,
                format!("soul not found: {soul_id}"),
            )),
        }
    }

    fn known_soul(&self, soul_id: &str) -> Option<&SoulRecord> {
        self.souls
            .get(soul_id)
            .filter(|s| s.state == "registered" || s.state == "active")
    }

    #[allow(dead_code)]
    fn check_grant(
        &self,
        grant_id: Option<&str>,
        bot: &str,
        operation: &str,
        now_ms: u64,
    ) -> Result<Option<String>, AdminError> {
        match grant_id {
            None => Err(err(
                ERR_SOUL_FORBIDDEN,
                "grant required for bot soul management".to_owned(),
            )),
            Some(gid) => {
                let g = self
                    .grants
                    .get(gid)
                    .ok_or_else(|| err(ERR_GRANT_STALE, format!("unknown grant {gid}")))?;
                if g.revoked
                    || g.issued_by != "owner"
                    || now_ms >= g.expires_at_ms
                    || g.bot_soul_id != bot
                    || !g.operations.iter().any(|o| o == operation)
                {
                    return Err(err(
                        ERR_GRANT_STALE,
                        format!("grant {gid} does not cover {operation} for {bot}"),
                    ));
                }
                if operation == "create" && g.max_creates > 0 && g.creates_used >= g.max_creates {
                    return Err(err(
                        ERR_SOUL_BOUND,
                        format!("grant {gid} create cap reached"),
                    ));
                }
                if operation == "create" && g.rate_per_hour > 0 {
                    let recent = self
                        .grant_create_times
                        .get(gid)
                        .map(|ts| {
                            ts.iter()
                                .filter(|t| now_ms.saturating_sub(**t) < 3_600_000)
                                .count()
                        })
                        .unwrap_or(0);
                    if recent as u64 >= g.rate_per_hour {
                        return Err(err(
                            ERR_SOUL_BOUND,
                            format!("grant {gid} create rate bound reached"),
                        ));
                    }
                }
                Ok(Some(gid.to_owned()))
            }
        }
    }

    pub fn create_soul(
        &mut self,
        p: &Value,
        requester: &str,
        is_owner_caller: bool,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let idem = param_str(p, "idempotency_key")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'idempotency_key'"))?;
        let idem_key = format!("{requester}|{idem}");
        if let Some(existing_id) = self.create_idempotency.get(&idem_key).cloned()
            && let Some(s) = self.souls.get(&existing_id)
        {
            let dup_hash = action_hash(
                "create",
                &existing_id,
                param_str(p, "display_name").as_deref(),
                &p.get("config_patch").cloned().unwrap_or_else(|| json!({})),
                0,
                requester,
                &self.tenant_id,
            );
            if s.create_request_hash.is_some()
                && s.create_request_hash.as_deref() != Some(dup_hash.as_str())
            {
                return Err(err(
                    ERR_SOUL_BOUND,
                    "idempotency key reused with different payload".to_owned(),
                ));
            }
            return Ok(s.view());
        }
        let active_count = self
            .souls
            .values()
            .filter(|s| s.state != "tombstoned")
            .count();
        if active_count >= MAX_SOULS_PER_TENANT {
            self.audit(
                now_ms,
                requester,
                "souls.create",
                "refused_bound",
                json!({ "reason": "max_souls" }),
            )?;
            return Err(err(
                ERR_SOUL_BOUND,
                "max souls per tenant reached".to_owned(),
            ));
        }
        let times = self.create_times.entry(requester.to_owned()).or_default();
        times.retain(|t| now_ms.saturating_sub(*t) < 3_600_000);
        if times.len() as u64 >= CREATE_RATE_PER_HOUR {
            self.audit(
                now_ms,
                requester,
                "souls.create",
                "refused_bound",
                json!({ "reason": "create_rate" }),
            )?;
            return Err(err(ERR_SOUL_BOUND, "create rate bound reached".to_owned()));
        }
        let soul_id = match param_str(p, "soul_id") {
            Some(id) => id,
            None => {
                let mut n = self.souls.len() + 1;
                loop {
                    let cand = format!("bot-{n}");
                    if !self.souls.contains_key(&cand) {
                        break cand;
                    }
                    n += 1;
                }
            }
        };
        let patch_for_hash =
            with_profile_patch(p, p.get("config_patch").cloned())?.unwrap_or_else(|| json!({}));
        {
            let (_allowed, dropped) = allowlist_patch(&patch_for_hash);
            if !dropped.is_empty() {
                return Err(AdminError::invalid_params(format!(
                    "unsupported or invalid config fields: {}",
                    dropped.join(",")
                )));
            }
            if let Some(dn) = param_str(p, "display_name")
                && (dn.is_empty() || dn.len() > 64 || dn.chars().any(|c| c.is_control()))
            {
                return Err(AdminError::invalid_params("invalid display_name"));
            }
        }
        let hash = action_hash(
            "create",
            &soul_id,
            param_str(p, "display_name").as_deref(),
            &patch_for_hash,
            0,
            requester,
            &self.tenant_id,
        );
        let grant_id = param_str(p, "grant_id");
        if !is_owner_caller && param_str(p, "approval_id").is_none() {
            self.check_grant_bound(
                grant_id.as_deref(),
                requester,
                "create",
                &soul_id,
                &hash,
                now_ms,
                true,
            )?;
        } else if let Some(gid) = grant_id.as_deref() {
            self.check_grant_bound(
                Some(gid),
                requester,
                "create",
                &soul_id,
                &hash,
                now_ms,
                false,
            )?;
        }
        if let Some(aid) = param_str(p, "approval_id") {
            self.validate_approval(&aid, requester, "create", &soul_id, &hash, 0, now_ms)?;
        }
        if !valid_soul_id(&soul_id) {
            return Err(AdminError::invalid_params(format!(
                "invalid soul_id '{soul_id}'"
            )));
        }
        if self.souls.contains_key(&soul_id) {
            // Idempotent retry after a crash between intent and activation:
            // same requester + key completes activation instead of refusing.
            let retry_activation = matches!(
                self.souls.get(&soul_id),
                Some(s) if s.state == "quarantined"
                    && s.create_idempotency_key.as_deref() == Some(idem.as_str())
                    && s.created_by == requester
            );
            if !retry_activation {
                return Err(err(
                    ERR_SOUL_BOUND,
                    format!("soul_id already exists: {soul_id}"),
                ));
            }
        }
        let patch = patch_for_hash.clone();
        let soul = SoulRecord {
            soul_id: soul_id.clone(),
            display_name: param_str(p, "display_name").unwrap_or_else(|| soul_id.clone()),
            is_default: false,
            state: "registered".to_owned(),
            epoch: 1,
            created_by: requester.to_owned(),
            created_at_ms: now_ms,
            grant_id: grant_id.clone(),
            config_redacted: allowlist_patch(&patch).0,
            create_idempotency_key: Some(idem.clone()),
            approval_id: param_str(p, "approval_id"),
            create_request_hash: Some(hash.clone()),
        };
        let intent = JournalRecord::SoulCreateIntent { soul: soul.clone() };
        self.append(&intent)?;
        self.apply(intent);
        let rec = JournalRecord::SoulCreated { soul: soul.clone() };
        self.append(&rec)?;
        self.apply(rec);
        Ok(soul.view())
    }

    pub fn activate_soul(&mut self, soul_id: &str) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let current_state = self
            .known_soul(soul_id)
            .ok_or_else(|| err(ERR_SOUL_NOT_FOUND, format!("soul not found: {soul_id}")))?
            .state
            .clone();
        if current_state != "active" {
            let rec = JournalRecord::SoulActivated {
                soul_id: soul_id.to_owned(),
            };
            self.append(&rec)?;
            self.apply(rec);
        }
        Ok(self
            .souls
            .get(soul_id)
            .ok_or_else(|| err(ERR_SOUL_NOT_FOUND, format!("soul not found: {soul_id}")))?
            .view())
    }

    pub fn update_soul(
        &mut self,
        p: &Value,
        requester: &str,
        is_owner_caller: bool,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let soul_id = param_str(p, "soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'soul_id'"))?;
        let expected = p
            .get("expected_epoch")
            .and_then(Value::as_u64)
            .ok_or_else(|| AdminError::invalid_params("missing integer param 'expected_epoch'"))?;
        let soul = self
            .known_soul(&soul_id)
            .ok_or_else(|| err(ERR_SOUL_NOT_FOUND, format!("soul not found: {soul_id}")))?
            .clone();
        if soul.epoch != expected {
            return Err(err(
                ERR_GRANT_STALE,
                format!(
                    "epoch mismatch: current {}, expected {expected}",
                    soul.epoch
                ),
            ));
        }
        let hash = action_hash(
            "configure",
            &soul_id,
            param_str(p, "display_name").as_deref(),
            &p.get("config_patch").cloned().unwrap_or_else(|| json!({})),
            expected,
            requester,
            &self.tenant_id,
        );
        if !is_owner_caller && param_str(p, "approval_id").is_none() {
            let gid = param_str(p, "grant_id");
            self.check_grant_bound(
                gid.as_deref(),
                requester,
                "configure",
                &soul_id,
                &hash,
                now_ms,
                true,
            )?;
        } else if let Some(gid) = param_str(p, "grant_id") {
            self.check_grant_bound(
                Some(&gid),
                requester,
                "configure",
                &soul_id,
                &hash,
                now_ms,
                false,
            )?;
        }
        if let Some(aid) = param_str(p, "approval_id") {
            self.validate_approval(
                &aid,
                requester,
                "configure",
                &soul_id,
                &hash,
                expected,
                now_ms,
            )?;
        }
        if let Some(pv) = p.get("config_patch") {
            let (_a, dropped) = allowlist_patch(pv);
            if !dropped.is_empty() {
                return Err(AdminError::invalid_params(format!(
                    "unsupported or invalid config fields: {}",
                    dropped.join(",")
                )));
            }
        }
        if let Some(dn) = param_str(p, "display_name")
            && (dn.is_empty() || dn.len() > 64 || dn.chars().any(|c| c.is_control()))
        {
            return Err(AdminError::invalid_params("invalid display_name"));
        }
        let patch = with_profile_patch(p, p.get("config_patch").cloned())?;
        let new_epoch = soul.epoch + 1;
        let rec = JournalRecord::SoulUpdated {
            soul_id: soul_id.clone(),
            approval_id: param_str(p, "approval_id"),
            requester: requester.to_owned(),
            display_name: param_str(p, "display_name"),
            config_redacted: patch.as_ref().map(|v| allowlist_patch(v).0),
            epoch: new_epoch,
        };
        self.append(&rec)?;
        self.apply(rec);
        Ok(self.souls.get(&soul_id).expect("updated soul").view())
    }

    pub fn delete_soul(
        &mut self,
        p: &Value,
        requester: &str,
        is_owner_caller: bool,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let soul_id = param_str(p, "soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'soul_id'"))?;
        if soul_id == DEFAULT_SOUL_ID {
            self.audit(
                now_ms,
                requester,
                "souls.delete",
                "refused_default",
                json!({ "soul_id": soul_id }),
            )?;
            return Err(err(
                ERR_DEFAULT_UNDELETABLE,
                "default soul Mono cannot be deleted".to_owned(),
            ));
        }
        let expected = p
            .get("expected_epoch")
            .and_then(Value::as_u64)
            .ok_or_else(|| AdminError::invalid_params("missing integer param 'expected_epoch'"))?;
        let soul = self
            .known_soul(&soul_id)
            .or_else(|| {
                // Owner cleanup of a crash-quarantined intent-only soul.
                self.souls
                    .get(&soul_id)
                    .filter(|s| s.state == "quarantined")
            })
            .ok_or_else(|| err(ERR_SOUL_NOT_FOUND, format!("soul not found: {soul_id}")))?
            .clone();
        if soul.epoch != expected {
            return Err(err(
                ERR_GRANT_STALE,
                format!(
                    "epoch mismatch: current {}, expected {expected}",
                    soul.epoch
                ),
            ));
        }
        let hash = action_hash(
            "delete",
            &soul_id,
            None,
            &json!({}),
            expected,
            requester,
            &self.tenant_id,
        );
        if !is_owner_caller && param_str(p, "approval_id").is_none() {
            let gid = param_str(p, "grant_id");
            self.check_grant_bound(
                gid.as_deref(),
                requester,
                "delete",
                &soul_id,
                &hash,
                now_ms,
                true,
            )?;
        } else if let Some(gid) = param_str(p, "grant_id") {
            self.check_grant_bound(
                Some(&gid),
                requester,
                "delete",
                &soul_id,
                &hash,
                now_ms,
                false,
            )?;
        }
        if let Some(aid) = param_str(p, "approval_id") {
            self.validate_approval(&aid, requester, "delete", &soul_id, &hash, expected, now_ms)?;
        }
        let new_epoch = soul.epoch + 1;
        let rec = JournalRecord::SoulTombstoned {
            soul_id: soul_id.clone(),
            epoch: new_epoch,
            approval_id: param_str(p, "approval_id"),
            requester: requester.to_owned(),
        };
        self.append(&rec)?;
        self.apply(rec);
        Ok(self.souls.get(&soul_id).expect("tombstoned soul").view())
    }

    pub fn issue_grant(
        &mut self,
        p: &Value,
        requester: &str,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let bot = param_str(p, "bot_soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'bot_soul_id'"))?;
        if self.known_soul(&bot).is_none() {
            return Err(err(ERR_SOUL_NOT_FOUND, format!("soul not found: {bot}")));
        }
        let operations: Vec<String> = p
            .get("operations")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if operations.is_empty() {
            return Err(AdminError::invalid_params(
                "missing non-empty array param 'operations'",
            ));
        }
        self.grant_counter += 1;
        let grant = GrantRecord {
            grant_id: format!("grant-{}", self.grant_counter),
            bot_soul_id: bot.clone(),
            operations,
            max_creates: p.get("max_creates").and_then(Value::as_u64).unwrap_or(0),
            rate_per_hour: p
                .get("rate_per_hour")
                .and_then(Value::as_u64)
                .unwrap_or(CREATE_RATE_PER_HOUR),
            expires_at_ms: p
                .get("expires_at_ms")
                .and_then(Value::as_u64)
                .unwrap_or(now_ms.saturating_add(3_600_000)),
            revoked: false,
            issued_by: requester.to_owned(),
            diff_hash: param_str(p, "diff_hash"),
            target_soul_id: param_str(p, "target_soul_id"),
            creates_used: 0,
        };
        self.append(&JournalRecord::GrantIssued {
            grant: grant.clone(),
        })?;
        self.grants.insert(grant.grant_id.clone(), grant.clone());
        Ok(
            json!({ "grant_id": grant.grant_id, "bot_soul_id": bot, "expires_at_ms": grant.expires_at_ms, "revoked": false }),
        )
    }

    pub fn revoke_grant(
        &mut self,
        p: &Value,
        requester: &str,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let gid = param_str(p, "grant_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'grant_id'"))?;
        if !self.grants.contains_key(&gid) {
            return Err(err(ERR_GRANT_STALE, format!("unknown grant {gid}")));
        }
        let rec = JournalRecord::GrantRevoked {
            grant_id: gid.clone(),
            requester: requester.to_owned(),
            revoked_at_ms: now_ms,
        };
        self.append(&rec)?;
        if let Some(g) = self.grants.get_mut(&gid) {
            g.revoked = true;
        }
        Ok(json!({ "grant_id": gid, "revoked": true }))
    }

    #[allow(clippy::too_many_arguments)]
    fn check_grant_bound(
        &self,
        grant_id: Option<&str>,
        bot: &str,
        operation: &str,
        target: &str,
        diff: &str,
        now_ms: u64,
        required: bool,
    ) -> Result<Option<String>, AdminError> {
        match grant_id {
            None if required => Err(err(
                ERR_SOUL_FORBIDDEN,
                "grant required for bot soul management".to_owned(),
            )),
            None => Ok(None),
            Some(gid) => {
                let g = self
                    .grants
                    .get(gid)
                    .ok_or_else(|| err(ERR_GRANT_STALE, format!("unknown grant {gid}")))?;
                if g.revoked
                    || g.issued_by != "owner"
                    || now_ms >= g.expires_at_ms
                    || g.bot_soul_id != bot
                    || !g.operations.iter().any(|o| o == operation)
                {
                    return Err(err(
                        ERR_GRANT_STALE,
                        format!("grant {gid} does not cover {operation} for {bot}"),
                    ));
                }
                if let Some(t) = g.target_soul_id.as_deref()
                    && !target.is_empty()
                    && t != target
                {
                    return Err(err(ERR_GRANT_STALE, format!("grant {gid} target mismatch")));
                }
                if let Some(dh) = g.diff_hash.as_deref()
                    && dh != diff
                {
                    return Err(err(ERR_GRANT_STALE, format!("grant {gid} diff mismatch")));
                }
                if operation == "create" && g.max_creates > 0 && g.creates_used >= g.max_creates {
                    return Err(err(
                        ERR_SOUL_BOUND,
                        format!("grant {gid} create cap reached"),
                    ));
                }
                if operation == "create" && g.rate_per_hour > 0 {
                    let recent = self
                        .grant_create_times
                        .get(gid)
                        .map(|ts| {
                            ts.iter()
                                .filter(|t| now_ms.saturating_sub(**t) < 3_600_000)
                                .count()
                        })
                        .unwrap_or(0);
                    if recent as u64 >= g.rate_per_hour {
                        return Err(err(
                            ERR_SOUL_BOUND,
                            format!("grant {gid} create rate bound reached"),
                        ));
                    }
                }
                Ok(Some(gid.to_owned()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_approval(
        &self,
        approval_id: &str,
        requester: &str,
        operation: &str,
        target: &str,
        diff: &str,
        epoch: u64,
        now_ms: u64,
    ) -> Result<(), AdminError> {
        let a = self
            .approvals
            .get(approval_id)
            .ok_or_else(|| err(ERR_GRANT_STALE, format!("unknown approval {approval_id}")))?;
        if a.consumed
            || now_ms >= a.expires_at_ms
            || a.tenant_id != self.tenant_id
            || a.requester != requester
            || a.operation != operation
            || a.target_soul_id != target
            || a.diff_hash != diff
            || a.epoch != epoch
        {
            return Err(err(
                ERR_GRANT_STALE,
                format!("approval {approval_id} does not bind this operation"),
            ));
        }
        Ok(())
    }

    pub fn bind_approval(
        &mut self,
        p: &Value,
        requester: &str,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let operation = param_str(p, "operation")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'operation'"))?;
        let target = param_str(p, "target_soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'target_soul_id'"))?;
        let bound_requester = param_str(p, "requester").unwrap_or_else(|| requester.to_owned());
        if self.known_soul(&bound_requester).is_none() && bound_requester != "owner" {
            return Err(err(
                ERR_SOUL_NOT_FOUND,
                format!("requester soul not found: {bound_requester}"),
            ));
        }
        let epoch = p.get("epoch").and_then(Value::as_u64).unwrap_or(0);
        let diff = match param_str(p, "diff_hash") {
            Some(d) => d,
            None => action_hash(
                &operation,
                &target,
                param_str(p, "display_name").as_deref(),
                &p.get("config_patch").cloned().unwrap_or_else(|| json!({})),
                epoch,
                &bound_requester,
                &self.tenant_id.clone(),
            ),
        };
        let expires = p
            .get("expires_at_ms")
            .and_then(Value::as_u64)
            .unwrap_or(now_ms.saturating_add(3_600_000));
        self.approval_counter += 1;
        let approval = BoundApproval {
            approval_id: format!("appr-{}", self.approval_counter),
            tenant_id: self.tenant_id.clone(),
            requester: bound_requester,
            operation,
            target_soul_id: target,
            diff_hash: diff,
            epoch,
            expires_at_ms: expires,
            consumed: false,
        };
        self.append(&JournalRecord::ApprovalBound {
            approval: approval.clone(),
        })?;
        self.approvals
            .insert(approval.approval_id.clone(), approval.clone());
        Ok(
            json!({ "approval_id": approval.approval_id, "tenant_id": approval.tenant_id, "requester": approval.requester, "operation": approval.operation, "target_soul_id": approval.target_soul_id, "diff_hash": approval.diff_hash, "epoch": approval.epoch, "expires_at_ms": approval.expires_at_ms, "consumed": false }),
        )
    }

    pub fn grant_list_value(&self) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let grants: Vec<Value> = self.grants.values().map(|g| json!({ "grant_id": g.grant_id, "bot_soul_id": g.bot_soul_id, "operations": g.operations, "max_creates": g.max_creates, "creates_used": g.creates_used, "rate_per_hour": g.rate_per_hour, "expires_at_ms": g.expires_at_ms, "revoked": g.revoked, "issued_by": g.issued_by, "target_soul_id": g.target_soul_id, "diff_hash": g.diff_hash })).collect();
        Ok(json!({ "grants": grants }))
    }

    /// Ids of all registered non-tombstoned souls (including default).
    pub fn soul_ids(&self) -> Vec<String> {
        self.souls
            .values()
            .filter(|r| r.state != "tombstoned")
            .map(|r| r.soul_id.clone())
            .collect()
    }

    /// `(read_categories, write)` for shared user memory. Absent config defaults to all
    /// standard categories + write enabled so cross-soul user facts work out of the box;
    /// explicit `config.user_memory` entries override with strict least-privilege filters.
    pub fn user_memory_access(&self, soul_id: &str) -> (Vec<String>, bool) {
        match self
            .souls
            .get(soul_id)
            .and_then(|r| r.config_redacted.get("user_memory"))
        {
            Some(Value::Object(map)) => {
                let read = map
                    .get("read")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let write = map.get("write").and_then(Value::as_bool).unwrap_or(false);
                (read, write)
            }
            _ => (
                vec![
                    "profile".to_owned(),
                    "preference".to_owned(),
                    "fact".to_owned(),
                    "context".to_owned(),
                ],
                true,
            ),
        }
    }

    pub fn soul_record(&self, soul_id: &str) -> Option<SoulRecord> {
        self.souls.get(soul_id).cloned()
    }

    /// Environment secret names a soul's plugin instances may receive.
    /// Names only — values live in the secrets file, never in registry config.
    /// Absent config means no secrets (fail-closed) for per-soul instances.
    #[must_use]
    pub fn plugin_secret_names(&self, soul_id: &str) -> Vec<String> {
        self.souls
            .get(soul_id)
            .and_then(|r| r.config_redacted.get("plugin_secrets"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Static place→soul bindings from each live soul's `places` config.
    /// A place claimed by two souls is ambiguous and omitted (fail-closed:
    /// routing falls back to explicit tags/default only, never guesses).
    pub fn place_bindings(&self) -> std::collections::BTreeMap<String, String> {
        let mut out: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        let mut ambiguous: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for rec in self.souls.values() {
            if rec.state == "tombstoned" {
                continue;
            }
            if let Some(places) = rec.config_redacted.get("places").and_then(Value::as_array) {
                for p in places.iter().filter_map(Value::as_str) {
                    match out.get(p) {
                        Some(existing) if *existing != rec.soul_id => {
                            ambiguous.insert(p.to_owned());
                        }
                        _ => {
                            out.insert(p.to_owned(), rec.soul_id.clone());
                        }
                    }
                }
            }
        }
        for p in &ambiguous {
            out.remove(p);
        }
        out
    }

    pub fn submit_delegation(
        &mut self,
        p: &Value,
        requester: &str,
        now_ms: u64,
    ) -> Result<(DelegationTask, bool), AdminError> {
        self.ensure_healthy()?;
        let idem = param_str(p, "idempotency_key")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'idempotency_key'"))?;
        let idem_key = format!("{requester}|{idem}");
        if let Some(existing_id) = self.task_idempotency.get(&idem_key).cloned()
            && let Some(t) = self.tasks.get(&existing_id)
        {
            let in_sender = param_str(p, "sender_soul_id").unwrap_or_default();
            let in_receiver = param_str(p, "target_soul_id").unwrap_or_default();
            let in_msg = p
                .get("message")
                .and_then(|m| m.get("text"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| param_str(p, "text"));
            let in_reply = param_str(p, "reply_to_task_id");
            if t.sender_soul_id != in_sender
                || t.receiver_soul_id != in_receiver
                || t.message_text != in_msg
                || t.reply_to_task_id != in_reply
            {
                return Err(err(
                    ERR_SOUL_BOUND,
                    "idempotency key reused with different payload".to_owned(),
                ));
            }
            return Ok((t.clone(), false));
        }
        if let Some(claimed) = param_str(p, "requester")
            && claimed != requester
        {
            self.audit(
                now_ms,
                requester,
                "delegations.submit",
                "refused_spoof",
                json!({ "claimed": claimed }),
            )?;
            return Err(err(
                ERR_SOUL_FORBIDDEN,
                "claimed requester does not match authenticated principal".to_owned(),
            ));
        }
        let sender = param_str(p, "sender_soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'sender_soul_id'"))?;
        let receiver = param_str(p, "target_soul_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'target_soul_id'"))?;
        if param_str(p, "tenant_id").is_some_and(|t| t != self.tenant_id) {
            return Err(err(ERR_TENANT_MISMATCH, "tenant mismatch".to_owned()));
        }
        if self.known_soul(&sender).is_none() {
            return Err(err(
                ERR_SOUL_NOT_FOUND,
                format!("sender soul not found: {sender}"),
            ));
        }
        if self.known_soul(&receiver).is_none() {
            return Err(err(
                ERR_SOUL_NOT_FOUND,
                format!("target soul not found: {receiver}"),
            ));
        }
        // Bot-envelope sender authentication: a non-owner principal may only
        // send as itself; the owner principal may submit on behalf of any soul.
        if requester != "owner" && sender != requester {
            self.audit(
                now_ms,
                requester,
                "delegations.submit",
                "refused_spoof",
                json!({ "sender": sender, "claimed_sender": sender }),
            )?;
            return Err(err(
                ERR_SOUL_FORBIDDEN,
                "bot principal may only send delegations as itself".to_owned(),
            ));
        }
        let grant_id = param_str(p, "grant_id");
        let recv_epoch_early = self.known_soul(&receiver).map(|s| s.epoch).unwrap_or(0);
        let dhash = action_hash(
            "delegate",
            &receiver,
            None,
            &json!({ "message": p.get("message").and_then(|m| m.get("text")).and_then(Value::as_str), "reply_to": param_str(p, "reply_to_task_id") }),
            recv_epoch_early,
            requester,
            &self.tenant_id,
        );
        self.check_grant_bound(
            grant_id.as_deref(),
            &sender,
            "delegate",
            &receiver,
            &dhash,
            now_ms,
            false,
        )?;
        if let Some(aid) = param_str(p, "approval_id") {
            let recv_epoch = self.known_soul(&receiver).map(|s| s.epoch).unwrap_or(0);
            self.validate_approval(
                &aid, requester, "delegate", &receiver, &dhash, recv_epoch, now_ms,
            )?;
        }
        let (mut hop, mut visited) = (1u64, vec![sender.clone()]);
        if let Some(parent_id) = param_str(p, "reply_to_task_id") {
            let parent = self
                .tasks
                .get(&parent_id)
                .cloned()
                .ok_or_else(|| err(ERR_TASK_NOT_FOUND, "task not found".to_owned()))?;
            hop = parent.hop_count + 1;
            visited = parent.visited_souls.clone();
            if !visited.contains(&sender) {
                visited.push(sender.clone());
            }
            if visited.contains(&receiver) {
                self.audit(
                    now_ms,
                    requester,
                    "delegations.submit",
                    "refused_cycle",
                    json!({ "receiver": receiver, "visited": visited }),
                )?;
                return Err(err(
                    ERR_SOUL_BOUND,
                    "delegation cycle: receiver already visited".to_owned(),
                ));
            }
        }
        if hop > MAX_DELEGATION_DEPTH {
            self.audit(
                now_ms,
                requester,
                "delegations.submit",
                "refused_depth",
                json!({ "hop_count": hop }),
            )?;
            return Err(err(
                ERR_SOUL_BOUND,
                "delegation depth bound reached".to_owned(),
            ));
        }
        let message = p
            .get("message")
            .and_then(|m| m.get("text"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| param_str(p, "text"));
        if let Some(m) = message.as_deref()
            && m.len() > MAX_MESSAGE_BYTES
        {
            return Err(AdminError::invalid_params("message exceeds maximum size"));
        }
        self.task_counter += 1;
        let task = DelegationTask {
            task_id: format!("task-{}", self.task_counter),
            tenant_id: self.tenant_id.clone(),
            sender_soul_id: sender.clone(),
            receiver_soul_id: receiver.clone(),
            requester: requester.to_owned(),
            grant_id: grant_id.clone(),
            approval_id: param_str(p, "approval_id"),
            hop_count: hop,
            visited_souls: visited,
            state: "queued".to_owned(),
            message_text: message.clone(),
            result_summary: None,
            error_code: None,
            error_message: None,
            idempotency_key: idem.clone(),
            reply_to_task_id: param_str(p, "reply_to_task_id"),
            cancel_requested: false,
            routable: message.as_deref().is_some_and(|m| !m.trim().is_empty()),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let rec = JournalRecord::TaskSubmitted { task: task.clone() };
        self.append(&rec)?;
        self.apply(rec);
        Ok((task, true))
    }

    pub fn set_task_state(
        &mut self,
        task_id: &str,
        state: &str,
        now_ms: u64,
        result_summary: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
    ) -> Result<(), AdminError> {
        let cancel_requested = self
            .tasks
            .get(task_id)
            .map(|t| t.cancel_requested)
            .unwrap_or(false);
        let rec = JournalRecord::TaskState {
            task_id: task_id.to_owned(),
            state: state.to_owned(),
            updated_at_ms: now_ms,
            result_summary,
            error_code,
            error_message,
            cancel_requested,
        };
        self.append(&rec)?;
        self.apply(rec);
        Ok(())
    }

    fn visible_task(&self, task_id: &str, principal: &str) -> Result<DelegationTask, AdminError> {
        match self.tasks.get(task_id) {
            Some(t) if t.visible_to(principal) => Ok(t.clone()),
            _ => Err(err(ERR_TASK_NOT_FOUND, "task not found".to_owned())),
        }
    }

    pub fn get_task(&self, p: &Value, principal: &str) -> Result<Value, AdminError> {
        let task_id = param_str(p, "task_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'task_id'"))?;
        self.ensure_healthy()?;
        let task = self.visible_task(&task_id, principal)?;
        Ok(task.view(true))
    }

    pub fn list_tasks(&self, p: &Value, principal: &str) -> Result<Value, AdminError> {
        self.ensure_healthy()?;
        let limit = p
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .min(200) as usize;
        let state_f = param_str(p, "state");
        let soul_f = param_str(p, "soul_id");
        let mut out: Vec<Value> = Vec::new();
        for t in self.tasks.values() {
            if !t.visible_to(principal) {
                continue;
            }
            if let Some(s) = state_f.as_deref()
                && t.state != s
            {
                continue;
            }
            if let Some(sid) = soul_f.as_deref()
                && t.sender_soul_id != sid
                && t.receiver_soul_id != sid
            {
                continue;
            }
            out.push(t.view_list());
            if out.len() >= limit {
                break;
            }
        }
        Ok(json!({ "tasks": out }))
    }

    pub fn cancel_task(
        &mut self,
        p: &Value,
        principal: &str,
        now_ms: u64,
    ) -> Result<Value, AdminError> {
        let task_id = param_str(p, "task_id")
            .ok_or_else(|| AdminError::invalid_params("missing string param 'task_id'"))?;
        self.ensure_healthy()?;
        let task = self.visible_task(&task_id, principal)?;
        match task.state.as_str() {
            "queued" => {
                self.set_task_state(&task_id, "cancelled", now_ms, None, None, None)?;
            }
            "dispatched" | "running" => {
                let rec = JournalRecord::TaskState {
                    task_id: task_id.clone(),
                    state: task.state.clone(),
                    updated_at_ms: now_ms,
                    result_summary: None,
                    error_code: None,
                    error_message: None,
                    cancel_requested: true,
                };
                self.append(&rec)?;
                self.apply(rec);
            }
            _ => {}
        }
        let current = self.visible_task(&task_id, principal)?;
        Ok(current.view(false))
    }

    /// Lists routable tasks still in `queued` state (submitted offline while no
    /// gateway was running), oldest first. Drained on gateway boot.
    pub fn queued_routable_tasks(&self) -> Vec<DelegationTask> {
        let mut tasks: Vec<DelegationTask> = self
            .tasks
            .values()
            .filter(|t| t.state == "queued" && t.routable && !t.cancel_requested)
            .cloned()
            .collect();
        tasks.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        tasks
    }

    /// Atomically claims a queued task for dispatch by journaling the
    /// `queued -> dispatched` transition. Returns `None` when the task no
    /// longer exists, is not queued/routable, or was already claimed, so a
    /// boot-time drain can never double-dispatch a live submission.
    pub fn claim_queued_task(
        &mut self,
        task_id: &str,
        now_ms: u64,
    ) -> Result<Option<DelegationTask>, AdminError> {
        let claimable = self
            .tasks
            .get(task_id)
            .is_some_and(|t| t.state == "queued" && t.routable && !t.cancel_requested);
        if !claimable {
            return Ok(None);
        }
        self.set_task_state(task_id, "dispatched", now_ms, None, None, None)?;
        Ok(self.tasks.get(task_id).cloned())
    }

    pub fn task_routable(&self, task_id: &str) -> Option<DelegationTask> {
        self.tasks.get(task_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_registry(name: &str) -> (SoulRegistry, PathBuf) {
        let dir = std::env::temp_dir().join(format!("souls-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        (SoulRegistry::load(&dir, "Mono", "owner:alice", 1000), dir)
    }

    #[test]
    fn registry_bootstraps_default_and_refuses_delete() {
        let (mut reg, dir) = temp_registry("boot");
        let list = reg.list_value().expect("list");
        assert_eq!(list["default_soul_id"], "soul");
        let denied = reg
            .delete_soul(
                &json!({"soul_id": "soul", "expected_epoch": 1}),
                "owner",
                true,
                2000,
            )
            .expect_err("default delete must fail");
        assert_eq!(denied.code, ERR_DEFAULT_UNDELETABLE);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_create_requires_grant_and_idempotency_holds() {
        let (mut reg, dir) = temp_registry("grant");
        let denied = reg
            .create_soul(
                &json!({"soul_id": "bot-a", "idempotency_key": "k1"}),
                "bot-x",
                false,
                2000,
            )
            .expect_err("grantless bot create must fail");
        assert_eq!(denied.code, ERR_SOUL_FORBIDDEN);
        reg.create_soul(
            &json!({"soul_id": "bot-x", "idempotency_key": "kx"}),
            "owner",
            true,
            2000,
        )
        .expect("owner creates bot-x");
        let grant = reg
            .issue_grant(
                &json!({"bot_soul_id": "bot-x", "operations": ["create"]}),
                "owner",
                3000,
            )
            .expect("issue grant");
        let gid = grant["grant_id"].as_str().expect("grant id").to_owned();
        let created = reg
            .create_soul(
                &json!({"soul_id": "bot-a", "idempotency_key": "k1", "grant_id": gid.clone()}),
                "bot-x",
                false,
                4000,
            )
            .expect("granted create");
        assert_eq!(created["soul_id"], "bot-a");
        assert_eq!(created["state"], "registered");
        let dup = reg
            .create_soul(
                &json!({"soul_id": "bot-a", "idempotency_key": "k1", "grant_id": gid}),
                "bot-x",
                false,
                5000,
            )
            .expect("idempotent replay");
        assert_eq!(dup["soul_id"], "bot-a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_principal_sender_authentication() {
        let (mut reg, dir) = temp_registry("auth");
        reg.create_soul(
            &json!({"soul_id": "bot-a", "idempotency_key": "a1"}),
            "owner",
            true,
            1000,
        )
        .expect("create bot-a");
        reg.create_soul(
            &json!({"soul_id": "bot-b", "idempotency_key": "b1"}),
            "owner",
            true,
            1001,
        )
        .expect("create bot-b");
        // Bot principal claiming another soul as sender: refused + audited.
        let spoof = reg
            .submit_delegation(
                &json!({"sender_soul_id": "bot-b", "target_soul_id": "bot-a", "idempotency_key": "s1", "message": {"text": "hi"}}),
                "bot-a",
                2000,
            )
            .expect_err("bot spoofing sender must be refused");
        assert_eq!(spoof.code, ERR_SOUL_FORBIDDEN);
        // Bot principal sending as itself: accepted.
        let own = reg
            .submit_delegation(
                &json!({"sender_soul_id": "bot-a", "target_soul_id": "bot-b", "idempotency_key": "s2", "message": {"text": "hi"}}),
                "bot-a",
                2001,
            )
            .expect("bot self-send");
        assert!(own.1);
        // Owner principal may submit on behalf of any soul.
        let on_behalf = reg
            .submit_delegation(
                &json!({"sender_soul_id": "bot-b", "target_soul_id": "bot-a", "idempotency_key": "s3", "message": {"text": "hi"}}),
                "owner",
                2002,
            )
            .expect("owner on behalf");
        assert!(on_behalf.1);
        // Claimed-requester mismatch remains refused for bot principals.
        let claimed = reg
            .submit_delegation(
                &json!({"sender_soul_id": "bot-a", "target_soul_id": "bot-b", "idempotency_key": "s4", "requester": "bot-b", "message": {"text": "hi"}}),
                "bot-a",
                2003,
            )
            .expect_err("claimed requester mismatch");
        assert_eq!(claimed.code, ERR_SOUL_FORBIDDEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_intent_without_activation_quarantines_on_replay() {
        let (mut reg, dir) = temp_registry("intent");
        reg.create_soul(
            &json!({"soul_id": "bot-a", "idempotency_key": "i1"}),
            "owner",
            true,
            1000,
        )
        .expect("create bot-a");
        // Simulate a crash after the intent appends but before activation:
        // drop the SoulCreated (activation) journal line for bot-a.
        let path = dir.join("souls.jsonl");
        let content = std::fs::read_to_string(&path).expect("journal");
        let mut lines: Vec<&str> = content.lines().collect();
        let pos = lines
            .iter()
            .rposition(|l| l.contains("\"soul_created\"") && l.contains("bot-a"))
            .expect("activation line present");
        lines.remove(pos);
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("rewrite journal");

        let mut reg2 = SoulRegistry::load(&dir, "Mono", "owner:alice", 2000);
        let rec = reg2
            .soul_record("bot-a")
            .expect("quarantined soul remains owner-visible");
        assert_eq!(rec.state, "quarantined");
        assert_eq!(rec.view()["routable"], false);
        let refused = reg2
            .submit_delegation(
                &json!({"sender_soul_id": "bot-a", "target_soul_id": "soul", "idempotency_key": "q1", "message": {"text": "hi"}}),
                "owner",
                3000,
            )
            .expect_err("quarantined sender must refuse");
        assert_eq!(refused.code, ERR_SOUL_NOT_FOUND);
        // Idempotent retry with the same key completes activation.
        let created = reg2
            .create_soul(
                &json!({"soul_id": "bot-a", "idempotency_key": "i1"}),
                "owner",
                true,
                4000,
            )
            .expect("retry activates");
        assert_eq!(created["state"], "registered");
        assert_eq!(
            reg2.soul_record("bot-a").expect("registered").state,
            "registered"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_append_failure_surfaces_honestly() {
        // §6.2: no harness quota logic — a raw filesystem write failure must
        // surface as an honest I/O error, never converted to quota refusal.
        let (mut reg, dir) = temp_registry("fulldisk");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                dir.join("souls.jsonl"),
                std::fs::Permissions::from_mode(0o400),
            )
            .expect("readonly journal file");
        }
        let err = reg
            .create_soul(
                &json!({"soul_id": "bot-a", "idempotency_key": "fd1"}),
                "owner",
                true,
                1000,
            )
            .expect_err("journal append must surface the IO error");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                dir.join("souls.jsonl"),
                std::fs::Permissions::from_mode(0o600),
            );
        }
        assert_ne!(
            err.code, ERR_SOUL_BOUND,
            "IO failure is not a bound refusal"
        );
        assert!(
            err.message.contains("soul journal"),
            "honest IO error expected, got: {}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delegations_duplicate_cancel_and_corrupt_journal() {
        let (mut reg, dir) = temp_registry("del");
        let (task, created) = reg.submit_delegation(&json!({"sender_soul_id": "soul", "target_soul_id": "soul", "idempotency_key": "d1", "message": {"text": "hello"}}), "owner", 2000).expect("submit");
        assert!(created && task.state == "queued" && task.routable);
        let (dup, created2) = reg.submit_delegation(&json!({"sender_soul_id": "soul", "target_soul_id": "soul", "idempotency_key": "d1", "message": {"text": "hello"}}), "owner", 3000).expect("duplicate");
        assert!(!created2 && dup.task_id == task.task_id);
        let cancelled = reg
            .cancel_task(&json!({"task_id": task.task_id}), "owner", 4000)
            .expect("cancel");
        assert_eq!(cancelled["state"], "cancelled");
        let foreign = reg
            .get_task(&json!({"task_id": task.task_id}), "someone-else")
            .expect_err("foreign get must fail");
        assert_eq!(foreign.code, ERR_TASK_NOT_FOUND);
        let _ = std::fs::remove_dir_all(&dir);
        let dir2 = std::env::temp_dir().join(format!("souls-test-{}-corrupt", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::create_dir_all(&dir2).expect("corrupt dir");
        std::fs::write(dir2.join("souls.jsonl"), "not json\n").expect("write corrupt");
        let mut bad = SoulRegistry::load(&dir2, "Mono", "owner:alice", 1000);
        assert!(bad.is_corrupt());
        assert!(
            bad.create_soul(
                &json!({"soul_id": "bot-z", "idempotency_key": "kz"}),
                "owner",
                true,
                2000
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn delegations_approval_reuse_restart_and_tenant_refusal() {
        let (mut reg, dir) = temp_registry("appr");
        reg.create_soul(
            &json!({"soul_id": "bot-x", "idempotency_key": "kx"}),
            "owner",
            true,
            2000,
        )
        .expect("bot-x");
        let hash = action_hash(
            "create",
            "bot-a",
            None,
            &json!({}),
            0,
            "bot-x",
            "tenant-local",
        );
        let bound = reg.bind_approval(&json!({"operation": "create", "target_soul_id": "bot-a", "requester": "bot-x", "diff_hash": hash, "epoch": 0, "expires_at_ms": 999999}), "owner", 3000).expect("bind");
        let aid = bound["approval_id"]
            .as_str()
            .expect("approval id")
            .to_owned();
        reg.create_soul(
            &json!({"soul_id": "bot-a", "idempotency_key": "ka", "approval_id": aid.clone()}),
            "bot-x",
            false,
            4000,
        )
        .expect("approved create");
        let reuse = reg
            .create_soul(
                &json!({"soul_id": "bot-b", "idempotency_key": "kb", "approval_id": aid.clone()}),
                "bot-x",
                false,
                5000,
            )
            .expect_err("approval reuse must fail");
        assert_eq!(reuse.code, ERR_GRANT_STALE);
        let mismatch = reg.submit_delegation(&json!({"sender_soul_id": "soul", "target_soul_id": "bot-a", "idempotency_key": "d9", "tenant_id": "other-tenant", "message": {"text": "hi"}}), "owner", 6000).expect_err("tenant mismatch must fail");
        assert_eq!(mismatch.code, ERR_TENANT_MISMATCH);
        drop(reg);
        let mut reg2 = SoulRegistry::load(&dir, "Mono", "owner:alice", 7000);
        let reuse2 = reg2
            .create_soul(
                &json!({"soul_id": "bot-c", "idempotency_key": "kc", "approval_id": aid}),
                "bot-x",
                false,
                8000,
            )
            .expect_err("consumed approval stays consumed after restart");
        assert_eq!(reuse2.code, ERR_GRANT_STALE);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn souls_config_validation_rejects_unsupported_and_accepts_plugins() {
        let (mut reg, dir) = temp_registry("cfg");
        let bad = reg.create_soul(&json!({"soul_id": "bot-a", "idempotency_key": "k1", "config_patch": {"evil_secret": "x"}}), "owner", true, 2000).expect_err("unsupported key must reject");
        assert_eq!(bad.code, -32602);
        let bad2 = reg.create_soul(&json!({"soul_id": "bot-a", "idempotency_key": "k2", "config_patch": {"plugins": "chat"}}), "owner", true, 3000).expect_err("non-array plugins must reject");
        assert_eq!(bad2.code, -32602);
        let ok = reg.create_soul(&json!({"soul_id": "bot-a", "idempotency_key": "k3", "config_patch": {"plugins": ["chat-speak"], "model": "meta/muse-ember-1.1:free"}}), "owner", true, 4000).expect("valid plugins config");
        assert_eq!(ok["config"]["plugins"], json!(["chat-speak"]));
        let alt = reg.create_soul(&json!({"soul_id": "bot-b", "idempotency_key": "k4", "config_patch": {"model": "openai/gpt-4o"}}), "owner", true, 5000).expect("explicit authorized alternate model");
        assert_eq!(alt["config"]["model"], "openai/gpt-4o");
        let bad_model = reg.create_soul(&json!({"soul_id": "bot-c", "idempotency_key": "k5", "config_patch": {"model": "../etc/passwd"}}), "owner", true, 6000).expect_err("path-like model must reject");
        assert_eq!(bad_model.code, -32602);
        let bad_model2 = reg.create_soul(&json!({"soul_id": "bot-c", "idempotency_key": "k6", "config_patch": {"model": "noslash"}}), "owner", true, 7000).expect_err("slashless model must reject");
        assert_eq!(bad_model2.code, -32602);

        // Nested TUI Settings & Model Picker merge-patches succeed, merge cleanly, and redact secrets.
        let model_patch_ok = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-a",
                    "expected_epoch": 1,
                    "idempotency_key": "upd-1",
                    "config_patch": {
                        "model": {
                            "provider": "openai",
                            "model": "gpt-4o",
                            "provider_options": { "base_url": null }
                        }
                    }
                }),
                "owner",
                true,
                8000,
            )
            .expect("nested model picker patch succeeds");
        assert_eq!(model_patch_ok["epoch"], 2);
        assert_eq!(model_patch_ok["config"]["model"]["provider"], "openai");
        assert_eq!(model_patch_ok["config"]["model"]["model"], "gpt-4o");
        assert_eq!(
            model_patch_ok["config"]["plugins"],
            json!(["chat-speak"]),
            "merge patch must preserve prior plugins"
        );

        let settings_patch_ok = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-a",
                    "expected_epoch": 2,
                    "idempotency_key": "upd-2",
                    "config_patch": {
                        "soul": { "name": "Alpha", "language": "id", "timezone": "Asia/Jakarta" },
                        "valve": { "mode": "partial", "quiet_hours": true },
                        "plugins": {
                            "workspace": {
                                "enabled": true,
                                "settings": { "api_key": "sk-must-redact" }
                            }
                        }
                    }
                }),
                "owner",
                true,
                9000,
            )
            .expect("nested settings patch succeeds");
        assert_eq!(settings_patch_ok["epoch"], 3);
        assert_eq!(settings_patch_ok["display_name"], "Alpha");
        assert_eq!(settings_patch_ok["config"]["soul"]["language"], "id");
        assert_eq!(settings_patch_ok["config"]["valve"]["mode"], "partial");
        assert_eq!(
            settings_patch_ok["config"]["plugins"]["workspace"]["settings"]["api_key"],
            "<redacted>"
        );
        assert_eq!(
            settings_patch_ok["config"]["model"]["model"], "gpt-4o",
            "merge patch must preserve model when updating soul/valve/plugins"
        );

        // Invalid timezone in nested soul patch must reject.
        let bad_tz = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-a",
                    "expected_epoch": 3,
                    "idempotency_key": "upd-3",
                    "config_patch": { "soul": { "timezone": "Mars/Olympus" } }
                }),
                "owner",
                true,
                9500,
            )
            .expect_err("invalid timezone must reject");
        assert_eq!(bad_tz.code, -32602);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn webui_first_config_fields_validate_persist_and_clear() {
        let (mut reg, dir) = temp_registry("webui-cfg");
        let created = reg
            .create_soul(
                &json!({
                    "soul_id": "bot-ui",
                    "idempotency_key": "w1",
                    "config_patch": {
                        "soul": { "instructions": "Be concise.\nPrefer short answers." },
                        "limits": { "daily_token_budget": 5000, "max_output_tokens": 800, "max_concurrent_turns": 2 },
                        "rbac": { "allow": ["chat.*"], "deny": ["tool.shell"] },
                        "plugins": { "docs": { "enabled": true, "config": { "locale": "en", "depth": 2 } } }
                    }
                }),
                "owner",
                true,
                2000,
            )
            .expect("full webui-first config accepted");
        assert_eq!(
            created["config"]["soul"]["instructions"],
            "Be concise.\nPrefer short answers."
        );
        let rec = reg.soul_record("bot-ui").expect("record");
        assert_eq!(
            rec.instructions().as_deref(),
            Some("Be concise.\nPrefer short answers.")
        );
        let limits = rec.soul_limits();
        assert_eq!(limits.daily_token_budget, Some(5000));
        assert_eq!(limits.max_output_tokens, Some(800));
        assert_eq!(limits.max_concurrent_turns, Some(2));
        let (allow, deny) = rec.rbac_narrowing();
        assert_eq!(allow, Some(vec!["chat.*".to_owned()]));
        assert_eq!(deny, vec!["tool.shell".to_owned()]);
        assert_eq!(
            rec.plugin_config("docs"),
            Some(json!({"locale": "en", "depth": 2}))
        );

        // Oversize/control-char instructions and secret-bearing plugin config reject.
        let epoch = created["epoch"].as_u64().expect("epoch");
        let bad_nul = reg
            .update_soul(
                &json!({"soul_id": "bot-ui", "expected_epoch": epoch, "config_patch": {"soul": {"instructions": "bad\u{0}nul"}}}),
                "owner",
                true,
                3000,
            )
            .expect_err("NUL in instructions must reject");
        assert_eq!(bad_nul.code, -32602);
        let bad_secret = reg
            .update_soul(
                &json!({"soul_id": "bot-ui", "expected_epoch": epoch, "config_patch": {"plugins": {"docs": {"config": {"nested": {"api_key": "x"}}}}}}),
                "owner",
                true,
                3001,
            )
            .expect_err("secret-like plugin config key must reject");
        assert_eq!(bad_secret.code, -32602);
        let bad_limit = reg
            .update_soul(
                &json!({"soul_id": "bot-ui", "expected_epoch": epoch, "config_patch": {"limits": {"max_concurrent_turns": 0}}}),
                "owner",
                true,
                3002,
            )
            .expect_err("zero concurrency limit must reject");
        assert_eq!(bad_limit.code, -32602);

        // Clearing instructions via null merge-patch; other fields preserved.
        let cleared = reg
            .update_soul(
                &json!({"soul_id": "bot-ui", "expected_epoch": epoch, "config_patch": {"soul": {"instructions": null}}}),
                "owner",
                true,
                3003,
            )
            .expect("clear instructions");
        assert_eq!(
            reg.soul_record("bot-ui").expect("record").instructions(),
            None,
        );
        assert_eq!(cleared["config"]["limits"]["daily_token_budget"], 5000);

        // Restart: fields survive journal replay.
        drop(reg);
        let reg2 = SoulRegistry::load(&dir, "Mono", "owner:alice", 4000);
        let reloaded = reg2.soul_record("bot-ui").expect("reloaded");
        assert_eq!(reloaded.soul_limits().max_concurrent_turns, Some(2));
        assert_eq!(
            reloaded.plugin_config("docs"),
            Some(json!({"locale": "en", "depth": 2}))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_result_summary_truncates_on_char_boundary() {
        let big = "a".repeat(9000);
        let bounded = bounded_result_summary(&big);
        assert_eq!(bounded.len(), MAX_RESULT_SUMMARY_BYTES);
        assert_eq!(bounded_result_summary("short"), "short");
        let emoji_tail = format!("{}tail", "b".repeat(MAX_RESULT_SUMMARY_BYTES - 2));
        let bounded2 = bounded_result_summary(&emoji_tail);
        assert!(bounded2.is_char_boundary(bounded2.len()));
        assert!(bounded2.len() <= MAX_RESULT_SUMMARY_BYTES);
    }

    #[test]
    fn bot_profile_bio_and_avatar_roundtrip_and_rejects_external_urls() {
        let (mut reg, dir) = temp_registry("profile");
        let created = reg
            .create_soul(
                &json!({
                    "soul_id": "bot-p",
                    "idempotency_key": "kp",
                    "display_name": "Profile Bot",
                    "bio": "Line one\nLine two",
                    "avatar_url": "data:image/png;base64,iVBORw0KGgo=",
                }),
                "owner",
                true,
                2000,
            )
            .expect("create with flat profile fields");
        assert_eq!(created["bio"], json!("Line one\nLine two"));
        assert_eq!(
            created["avatar_url"],
            json!("data:image/png;base64,iVBORw0KGgo=")
        );

        // Nested updates, attachment-handle avatar, then `null` clears bio.
        let updated = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-p",
                    "expected_epoch": 1,
                    "config_patch": { "soul": { "avatar_url": "/api/attachments/att-1" } }
                }),
                "owner",
                true,
                3000,
            )
            .expect("nested avatar update");
        assert_eq!(updated["avatar_url"], json!("/api/attachments/att-1"));
        assert_eq!(updated["bio"], json!("Line one\nLine two"));
        let cleared = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-p",
                    "expected_epoch": 2,
                    "bio": null,
                }),
                "owner",
                true,
                4000,
            )
            .expect("clear bio");
        assert_eq!(cleared["bio"], Value::Null);

        for bad_avatar in [
            "javascript:alert(1)",
            "http://tracker.example/pixel.png",
            "https://example.com/a.png",
            "data:text/html;base64,PHNjcmlwdD4=",
        ] {
            let err = reg
                .update_soul(
                    &json!({
                        "soul_id": "bot-p",
                        "expected_epoch": 3,
                        "avatar_url": bad_avatar,
                    }),
                    "owner",
                    true,
                    5000,
                )
                .expect_err("external/script avatar must reject");
            assert_eq!(err.code, -32602, "avatar {bad_avatar:?}");
        }
        let err = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-p",
                    "expected_epoch": 3,
                    "bio": "x\twith-tab",
                }),
                "owner",
                true,
                6000,
            )
            .expect_err("control char in bio must reject");
        assert_eq!(err.code, -32602);
        let err = reg
            .update_soul(
                &json!({
                    "soul_id": "bot-p",
                    "expected_epoch": 3,
                    "bio": "y".repeat(281),
                }),
                "owner",
                true,
                7000,
            )
            .expect_err("overlong bio must reject");
        assert_eq!(err.code, -32602);

        // List projection carries the same profile fields.
        let list = reg.list_value().expect("list");
        let row = list["souls"]
            .as_array()
            .expect("souls array")
            .iter()
            .find(|s| s["soul_id"] == "bot-p")
            .expect("bot-p in list");
        assert_eq!(row["avatar_url"], json!("/api/attachments/att-1"));
        assert_eq!(row["bio"], Value::Null);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn registry_load_creates_missing_data_dir_on_fresh_home() {
        // REGRESSION (live E2E P0-2): on a fresh HOME/data dir the journal
        // parent does not exist yet; bootstrap must create it instead of
        // failing with "soul journal open failed: No such file or directory"
        // and marking the registry corrupt.
        let base = std::env::temp_dir().join(format!(
            "souls-fresh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&base);
        let data_dir = base.join("nested").join("data");
        assert!(!data_dir.exists());
        let reg = SoulRegistry::load(&data_dir, "Mono", "owner", 1000);
        assert!(
            !reg.is_corrupt(),
            "fresh data dir must not mark registry corrupt: {:?}",
            reg.corrupt
        );
        let list = reg.list_value().expect("fresh souls list");
        assert_eq!(list["default_soul_id"], "soul");
        assert!(data_dir.join("souls.jsonl").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }
}
