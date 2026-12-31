//! Risk tier classification (`R_0`..`R_3`), canonical `H_act` binding, out-of-band
//! `I-HITL` keyed BLAKE3-MAC verification, event-sourced `ApprovalManager` projection,
//! and anti-approval-fatigue partitioned sliding caps (`R-42`, `R-67`).

use std::collections::{BTreeMap, BTreeSet};

use monoharness_core::{DoorDecision, EventDetail, EventKind, EventRecord};
use monoharness_protocol::{
    Action, ActionCanonicalInput, ActionId, ActorId, CapabilityFlags, CapabilityKind, HAct,
    PendingApproval, PlaceId, ReceiptOutcome, Taint, Time,
};
use serde::{Deserialize, Serialize};

use crate::config::ValveConfig;
use crate::reason_tags::ValveReasonTag;

/// Maximum automatic retries for held `PendingApproval` items (`0`: never auto-retry).
pub const MAX_RETRY_ON_HELD: u32 = 0;
/// How long a question in a chat waits for the owner (`24 h`): people answer messages later.
pub const APPROVAL_TTL_CHAT_S: u64 = 86_400;
/// Short-lived approval TTL in seconds for embodied/physical actuator places (`30 s`).
pub const APPROVAL_TTL_EMBODIED_S: u64 = 30;
/// Maximum approval prompts emitted per sliding 1-hour window (`6/h`).
pub const MAX_PROMPTS_PER_HOUR: usize = 6;
/// Minimum hourly slots reserved exclusively for `Taint::Trusted` owner-originated chains (`2/h`).
pub const MIN_TRUSTED_SLOTS_PER_HOUR: usize = 2;
/// Maximum hourly approval prompts permitted for untrusted (`Taint < Trusted` or non-owner) chains (`2/h`).
/// Prompts the owner answered do not count, and a message of the owner starts the count anew.
pub const MAX_UNTRUSTED_PROMPTS_PER_HOUR: usize = 2;
/// Latency threshold below which an approval resolution is classified as rubber-stamped (`500 ms`).
pub const RUBBER_STAMP_LATENCY_MS: u64 = 500;
/// Maximum concurrent items in `PendingApproval` queue (`10`).
pub const MAX_PENDING_QUEUE: usize = 10;
/// Deduplication cooldown in seconds before re-prompting an identical `H_act` (`600 s`).
pub const DEDUP_COOLDOWN_S: u64 = 600;

const APPROVAL_MAC_KEY_CONTEXT: &str = "monoharness.approval.mac.key.v1";
const APPROVAL_SIG_PREFIX: &str = "blake3-mac:";
const DEFAULT_TEST_APPROVAL_SECRET: &[u8] = b"monoharness.default.test.approval.attestation.key.v1";

/// Four deterministic action risk tiers (`R_0..R_3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    /// Read-only or in-audience communicative reply.
    R0,
    /// Reversible, non-identity-changing, budgeted action.
    R1,
    /// Irreversible, identity-changing (owner), credential or money act, or a state-changing call under taint that cannot be undone.
    R2,
    /// Non-owner `identity_changing`, unauthorized cross-audience act, or bad/stale `H_act`.
    R3,
}

/// Deterministic `R_0..R_3` classification strictly from declared flags and snapshot facts,
/// never from the capability's name or model text. A capability that declares no `kind` counts
/// as changing state.
#[must_use]
pub fn classify_action_risk(
    flags: CapabilityFlags,
    is_owner: bool,
    cross_audience_without_declass: bool,
    effective_taint: Taint,
) -> RiskTier {
    if (flags.identity_changing && !is_owner) || cross_audience_without_declass {
        return RiskTier::R3;
    }
    if flags.identity_changing || flags.irreversible || flags.handles_credentials_or_money {
        return RiskTier::R2;
    }
    if flags.communicative || flags.kind == Some(CapabilityKind::Read) {
        return RiskTier::R0;
    }
    if effective_taint < Taint::Trusted && !(flags.undoable && is_owner) {
        return RiskTier::R2;
    }
    RiskTier::R1
}

/// Canonicalizes a JSON payload by sorting all object keys recursively in compact form;
/// non-JSON opaque bytes are returned verbatim.
#[must_use]
pub fn canonical_json_bytes(raw: &[u8]) -> Vec<u8> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return raw.to_vec();
    };
    let canonical = canonicalize_json_value(val);
    serde_json::to_vec(&canonical).unwrap_or_else(|_| raw.to_vec())
}

fn canonicalize_json_value(val: serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let mut sorted: Vec<(String, serde_json::Value)> = map.into_iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, canonicalize_json_value(v));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(canonicalize_json_value).collect())
        }
        other => other,
    }
}

/// Computes canonical action digest `H_act = BLAKE3("monoharness.act.v1" || canonical_preimage)`
/// over `ActionCanonicalInput` (with canonicalized JSON payload and sorted/deduped `places`).
#[must_use]
pub fn compute_h_act(action: &Action, state_epoch: u64) -> HAct {
    let canonical_payload = canonical_json_bytes(action.payload.as_bytes());
    let input = ActionCanonicalInput {
        capability_id: action.capability_id.clone(),
        actor: action.origin_actor.actor_id().clone(),
        places: action.places.clone(),
        state_epoch,
        payload: canonical_payload,
    };
    let digest = blake3::hash(&input.canonical_preimage());
    HAct::new(format!("blake3:{}", digest.to_hex()))
}

/// Computes canonical signing preimage for out-of-band `approval/resolve` attestation (`I-HITL`):
/// `"monoharness.approval.v1|action_id|h_act|state_epoch|approved|resolved_at_ms"`.
#[must_use]
pub fn approval_signing_preimage(
    action_id: &ActionId,
    h_act: &HAct,
    state_epoch: u64,
    approved: bool,
    resolved_at_ms: Time,
) -> Vec<u8> {
    format!(
        "monoharness.approval.v1|{}|{}|{}|{}|{}",
        action_id.as_str(),
        h_act.as_str(),
        state_epoch,
        approved,
        resolved_at_ms.as_millis(),
    )
    .into_bytes()
}

/// Derives a 32-byte keyed BLAKE3-MAC key from an arbitrary-length owner attestation secret.
#[must_use]
pub fn derive_approval_mac_key(secret: &[u8]) -> [u8; 32] {
    blake3::derive_key(APPROVAL_MAC_KEY_CONTEXT, secret)
}

/// Deterministic fallback MAC key for offline unit/integration tests when no custom secret is configured.
#[must_use]
pub fn default_test_approval_mac_key() -> [u8; 32] {
    derive_approval_mac_key(DEFAULT_TEST_APPROVAL_SECRET)
}

/// Produces a keyed `blake3-mac:<hex>` signature over canonical `approval/resolve` fields.
#[must_use]
pub fn sign_approval_resolution(
    mac_key: &[u8; 32],
    action_id: &ActionId,
    h_act: &HAct,
    state_epoch: u64,
    approved: bool,
    resolved_at_ms: Time,
) -> String {
    let preimage =
        approval_signing_preimage(action_id, h_act, state_epoch, approved, resolved_at_ms);
    let mac = blake3::keyed_hash(mac_key, &preimage);
    format!("{APPROVAL_SIG_PREFIX}{}", mac.to_hex())
}

/// Constant-time verification of a `blake3-mac:<hex>` signature over canonical `approval/resolve` fields.
#[must_use]
pub fn verify_approval_signature(
    mac_key: &[u8; 32],
    action_id: &ActionId,
    h_act: &HAct,
    state_epoch: u64,
    approved: bool,
    resolved_at_ms: Time,
    signature: &str,
) -> bool {
    let trimmed = signature.trim();
    let Some(hex_str) = trimmed.strip_prefix(APPROVAL_SIG_PREFIX) else {
        return false;
    };
    let Some(provided_bytes) = decode_hex_32(hex_str) else {
        return false;
    };
    let preimage =
        approval_signing_preimage(action_id, h_act, state_epoch, approved, resolved_at_ms);
    let expected = blake3::keyed_hash(mac_key, &preimage);
    let provided = blake3::Hash::from_bytes(provided_bytes);
    expected == provided
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    let (chunks, _rem) = bytes.as_chunks::<2>();
    for (idx, chunk) in chunks.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[idx] = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Owner approval grant bound cryptographically to `action_id`, `H_act`, `state_epoch`, and TTL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalGrant {
    pub action_id: ActionId,
    pub h_act: HAct,
    pub state_epoch: u64,
    pub granted_at_ms: Time,
    pub expires_at_ms: Time,
    pub signer: ActorId,
    pub signature: String,
    pub is_embodied: bool,
    #[serde(default)]
    pub out_of_band_channel: bool,
}

impl ApprovalGrant {
    /// Creates an out-of-band owner-signed [`ApprovalGrant`] using `30 s` TTL for embodied
    /// actions and `24 h` TTL for chat/standard actions.
    #[must_use]
    pub fn new(
        action_id: ActionId,
        h_act: HAct,
        state_epoch: u64,
        granted_at_ms: Time,
        is_embodied: bool,
        signer: ActorId,
        signature: impl Into<String>,
    ) -> Self {
        let ttl_s = if is_embodied {
            APPROVAL_TTL_EMBODIED_S
        } else {
            APPROVAL_TTL_CHAT_S
        };
        Self {
            action_id,
            h_act,
            state_epoch,
            granted_at_ms,
            expires_at_ms: granted_at_ms.saturating_add_ms(ttl_s.saturating_mul(1000)),
            signer,
            signature: signature.into(),
            is_embodied,
            out_of_band_channel: true,
        }
    }
}

/// Append-only event-log payload persisted inside `EventKind::DoorVerdict` for restart replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "approval_event", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ApprovalLogRecord {
    Held {
        pending: PendingApproval,
        taint: Taint,
        is_embodied: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
    },
    Resolved {
        action_id: ActionId,
        h_act: HAct,
        state_epoch: u64,
        approved: bool,
        resolver: ActorId,
        resolved_at_ms: Time,
        expires_at_ms: Time,
        is_embodied: bool,
        out_of_band_channel: bool,
        signature: String,
    },
    GrantConsumed {
        h_act: HAct,
    },
}

/// Failures returned by [`ApprovalManager::resolve_out_of_band`] (always fail-closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolveError {
    NotOutOfBand,
    MissingOwner,
    ResolverNotOwner,
    MissingOrInvalidSignature,
    NoPendingApproval,
    HashMismatch,
    EpochMismatch,
    Expired,
}

impl ApprovalResolveError {
    /// Canonical diagnostic detail for audit traces and Waist-2 errors.
    #[must_use]
    pub const fn reason_str(self) -> &'static str {
        match self {
            Self::NotOutOfBand => "approval_resolve_rejected_in_band_channel",
            Self::MissingOwner => "approval_resolve_rejected_missing_owner",
            Self::ResolverNotOwner => "approval_resolve_rejected_non_owner",
            Self::MissingOrInvalidSignature => "approval_resolve_rejected_invalid_signature",
            Self::NoPendingApproval => "approval_resolve_rejected_unknown_or_settled_action",
            Self::HashMismatch => "approval_resolve_rejected_h_act_mismatch",
            Self::EpochMismatch => "approval_resolve_rejected_state_epoch_mismatch",
            Self::Expired => "approval_resolve_rejected_expired_ttl",
        }
    }
}

/// Successful out-of-band approval resolution ready for event persistence and optional dispatch.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalResolveOutcome {
    pub pending: PendingApproval,
    pub grant: Option<ApprovalGrant>,
    pub log_record: ApprovalLogRecord,
    pub action: Option<Action>,
    pub latency_ms: u64,
    pub rubber_stamped: bool,
}

/// Built-in read-only Gateway config concierge capabilities (default owner-only, overrideable via RBAC `permission_bases`).
pub const CONCIERGE_READONLY_CAPABILITIES: &[&str] = &[
    "system.config_inspect",
    "system.status_diagnose",
    "system.subscription_info",
    "harness.state",
];

/// Returns `true` when `capability_id` is one of the built-in read-only Gateway config
/// concierge capabilities.
#[must_use]
pub fn is_concierge_readonly_capability(capability_id: &str) -> bool {
    CONCIERGE_READONLY_CAPABILITIES.contains(&capability_id)
}

/// Built-in mutating Gateway config concierge capabilities (`identity_changing = true`).
pub const CONCIERGE_MUTATING_CAPABILITIES: &[&str] = &[
    "system.config_set",
    "system.plugin_manage",
    "system.plugin_config",
    "system.interaction_request",
    "system.rbac_manage",
    "system.people_manage",
    "system.soul_manage",
    "system.schedule_manage",
];

/// Returns `true` when `capability_id` is one of the built-in mutating Gateway config
/// concierge capabilities.
#[must_use]
pub fn is_concierge_mutating_capability(capability_id: &str) -> bool {
    CONCIERGE_MUTATING_CAPABILITIES.contains(&capability_id)
}

/// Deterministic, fail-closed classification of whether a `monoharness.toml` / `secrets.toml`
/// configuration key is security-sensitive and therefore requires mandatory out-of-band
/// Owner Approval (`PendingApproval`) when modified by the agent.
///
/// Safe non-endpoint preferences (e.g. `soul.name`, `soul.language`, `soul.timezone`,
/// `model.alias`, `model.temperature`, `model.daily_token_budget`, `model.max_output_tokens`,
/// `model.output_limits.*`, `valve.quiet_hours`, `runtime.*`) return `false`.
/// Security controls, endpoints, subprocesses, RBAC/people/plugin tables, secrets, and
/// any unknown/unrecognized keys return `true` (fail-closed).
#[must_use]
pub fn is_security_sensitive_config_key(key: &str) -> bool {
    let k = key.trim();
    if k.is_empty() {
        return true;
    }

    if matches!(
        k,
        "soul.name"
            | "soul.language"
            | "soul.timezone"
            | "soul.seed"
            | "model.alias"
            | "model.temperature"
            | "model.reasoning_effort"
            | "model.daily_token_budget"
            | "model.max_output_tokens"
            | "model.output_limit_param"
            | "model.output_limits.classify"
            | "model.output_limits.reason"
            | "model.output_limits.consolidate"
            | "model.usage_paths.input_tokens"
            | "model.usage_paths.output_tokens"
            | "model.usage_paths.cached_tokens"
            | "model.usage_paths.reasoning_tokens"
            | "model.usage_paths.total_tokens"
            | "model.usage_paths.cost"
            | "valve.quiet_hours"
            | "valve.quiet_hours_start"
            | "valve.quiet_hours_end"
            | "runtime.hook_timeout_ms"
            | "runtime.action_timeout_ms"
            | "runtime.model_timeout_ms"
            | "runtime.model_max_retries"
            | "runtime.working_cue_ms"
            | "runtime.progress_note_ms"
            | "runtime.body_shutdown_grace_ms"
            | "runtime.burst_debounce_ms"
            | "runtime.burst_max_wait_ms"
            | "embed.model_ver"
            | "embed.dim_d"
            | "embed.timeout_ms"
            | "embed.remote_model"
            | "version"
    ) {
        return false;
    }

    if let Some(rest) = k.strip_prefix("model.extra_headers.")
        && !rest.is_empty()
    {
        return false;
    }

    if let Some(rest) = k.strip_prefix("model.prices.")
        && let Some((id, field)) = rest.rsplit_once('.')
        && !id.is_empty()
        && matches!(field, "input_per_mtok" | "output_per_mtok")
    {
        return false;
    }

    if let Some(rest) = k.strip_prefix("model.purposes.")
        && let Some((purpose, field)) = rest.rsplit_once('.')
        && !purpose.is_empty()
        && !purpose.contains('.')
        && field == "alias"
    {
        return false;
    }

    true
}

fn is_secret_like_config_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower.starts_with("secrets.")
        || lower.starts_with("env.")
        || matches!(
            lower.as_str(),
            "embed_api_key" | "attachment_master_key" | "attestation_key"
        )
        || lower.ends_with(".api_key")
        || lower.ends_with(".secret")
        || lower.ends_with(".token")
        || lower.ends_with(".password")
}

/// Deterministically parses a `system.config_set` JSON payload (supporting flat dotted keys,
/// nested JSON tables, `{"patch": {...}}`, `{"changes": {...}}`, `{"updates": {...}}`, or
/// `{"key": "...", "value": ...}`) into sorted canonical dotted-key entries.
pub fn flatten_config_patch_keys(
    payload: &[u8],
) -> Result<BTreeMap<String, serde_json::Value>, &'static str> {
    let val: serde_json::Value =
        serde_json::from_slice(payload).map_err(|_| "invalid JSON payload")?;
    let serde_json::Value::Object(mut obj) = val else {
        return Err("payload must be a JSON object");
    };
    // The sentence for the person is no setting, and must not hide the wrapper beside it.
    obj.retain(|key, _| !key.trim().eq_ignore_ascii_case("human_prompt"));

    let mut out = BTreeMap::new();
    if obj.len() == 1
        && let Some((wrapper, inner)) = obj.iter().next()
        && matches!(wrapper.as_str(), "patch" | "changes" | "updates")
        && let serde_json::Value::Object(inner_map) = inner
    {
        flatten_json_object("", inner_map, &mut out)?;
        return Ok(out);
    }

    if obj.len() == 2
        && let Some(serde_json::Value::String(k)) = obj.get("key")
        && let Some(v) = obj.get("value")
    {
        let trimmed = k.trim();
        if trimmed.is_empty() {
            return Err("config key must not be empty");
        }
        if trimmed.eq_ignore_ascii_case("human_prompt") {
            return Ok(out);
        }
        out.insert(trimmed.to_owned(), v.clone());
        return Ok(out);
    }

    flatten_json_object("", &obj, &mut out)?;
    Ok(out)
}

fn flatten_json_object(
    prefix: &str,
    map: &serde_json::Map<String, serde_json::Value>,
    out: &mut BTreeMap<String, serde_json::Value>,
) -> Result<(), &'static str> {
    for (raw_k, v) in map {
        let k = raw_k.trim();
        if k.is_empty() {
            return Err("config key segment must not be empty");
        }
        // `human_prompt` is approval-dialogue metadata the model
        // attaches to every act, never a configuration key. Strip it at any depth
        // so it can neither poison a config patch nor be persisted as a bogus key.
        if k.eq_ignore_ascii_case("human_prompt") {
            continue;
        }
        let full = if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            serde_json::Value::Object(nested) if !nested.is_empty() => {
                flatten_json_object(&full, nested, out)?;
            }
            _ => {
                out.insert(full, v.clone());
            }
        }
    }
    Ok(())
}

/// Approval summary for a message to another conversation: where it goes and what it says.
#[must_use]
pub fn message_elsewhere_summary(action: &Action) -> String {
    let places: Vec<&str> = action.places.iter().map(PlaceId::as_str).collect();
    let text = String::from_utf8_lossy(action.payload.as_bytes());
    sanitize_approval_summary(&format!("Send to {}: {text}", places.join(", ")))
}

fn sanitize_approval_summary(raw: &str) -> String {
    let single: String = raw
        .chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect();
    let trimmed = single.trim();
    if trimmed.chars().count() <= 240 {
        trimmed.to_owned()
    } else {
        let mut s: String = trimmed.chars().take(237).collect();
        s.push_str("...");
        s
    }
}

fn format_compact_json_value(val: &serde_json::Value) -> String {
    let raw = match val {
        serde_json::Value::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    };
    let clean = sanitize_approval_summary(&raw);
    if clean.chars().count() <= 64 {
        clean
    } else {
        let mut s: String = clean.chars().take(61).collect();
        s.push_str("...");
        s
    }
}

fn format_rbac_approval_summary(payload: &[u8]) -> String {
    let Ok(serde_json::Value::Object(obj)) = serde_json::from_slice::<serde_json::Value>(payload)
    else {
        return "Modify RBAC policy (unparseable payload)".to_owned();
    };
    let mut parts = Vec::new();
    for field in [
        "action",
        "op",
        "role",
        "actor_id",
        "place",
        "capability",
        "fallback_role",
    ] {
        if let Some(serde_json::Value::String(v)) = obj.get(field) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                parts.push(format!("{field}={trimmed}"));
            }
        }
    }
    if parts.is_empty() {
        "Modify RBAC policy".to_owned()
    } else {
        sanitize_approval_summary(&format!("Modify RBAC policy ({})", parts.join(", ")))
    }
}

/// Sanitizes a sender-chosen chat name for display on a permission card: single line, no control
/// or bidi/direction characters, collapsed whitespace, at most 40 characters.
fn sanitize_card_name(raw: &str) -> Option<String> {
    let is_bidi = |c: char| {
        matches!(
            c,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}'
        )
    };
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi(ch) || ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        out.push(ch);
        prev_space = false;
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(40).collect())
}

/// Formats a messaging account for bilingual permission cards without exposing internal prefixes
/// (`<scheme>:user:`) or inventing a `+` prefix for non-phone IDs (`...@lid`, numeric chat IDs).
#[must_use]
pub fn format_account_for_card(
    body_id: &str,
    account_id: &str,
    app_label: &str,
    display_name: Option<&str>,
    locale: &str,
) -> String {
    let is_id = locale.eq_ignore_ascii_case("id");
    let clean_name = display_name.and_then(sanitize_card_name);
    if body_id == "*" {
        let app = if is_id { "semua aplikasi" } else { "all apps" };
        return match clean_name {
            Some(name) => format!("{name}, {account_id} ({app})"),
            None => format!("{account_id} ({app})"),
        };
    }
    let (before_at, domain) = account_id
        .split_once('@')
        .map_or((account_id, None), |(b, d)| (b, Some(d)));
    let bare = before_at.rsplit(':').next().unwrap_or(before_at).trim();
    let bare_digits = bare.trim_start_matches('+');
    let is_lid = domain.is_some_and(|d| d.eq_ignore_ascii_case("lid"));
    let is_phone = !is_lid
        && domain.is_some()
        && bare_digits.len() >= 7
        && bare_digits.bytes().all(|b| b.is_ascii_digit());

    if is_phone {
        return match clean_name {
            Some(name) => format!("{name}, +{bare_digits} ({app_label})"),
            None => format!("+{bare_digits} ({app_label})"),
        };
    }
    let id_text = if is_lid { bare_digits } else { bare };
    match clean_name {
        Some(name) => format!("{name} ({app_label}, ID {id_text})"),
        None if is_lid && is_id => {
            format!("akun {app_label} tanpa nomor yang terlihat (ID {id_text})")
        }
        None if is_lid => format!("{app_label} account without a visible number (ID {id_text})"),
        None if is_id => format!("akun {app_label} dengan ID {id_text}"),
        None => format!("{app_label} account with ID {id_text}"),
    }
}

fn format_people_approval_summary(payload: &[u8]) -> String {
    let Ok(serde_json::Value::Object(obj)) = serde_json::from_slice::<serde_json::Value>(payload)
    else {
        return "Modify people/identity mapping (unparseable payload)".to_owned();
    };
    let get_str = |k: &str| {
        obj.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let action = get_str("action").or_else(|| get_str("op")).unwrap_or("");
    let actor = get_str("actor_id").unwrap_or("");
    let targets_owner = actor.eq_ignore_ascii_case("owner")
        || actor == "per_owner"
        || obj.get("owner").and_then(serde_json::Value::as_bool) == Some(true);
    let body_id = get_str("body_id");
    let account_id = get_str("account_id");
    let app_label = get_str("app_label");

    // Canonical pre-resolved owner account link / unlink: read ONLY `(body_id, account_id, app_label)`
    // so the summary can never diverge from the bound action.
    if targets_owner && let (Some(bid), Some(acct)) = (body_id, account_id) {
        let app = app_label.unwrap_or(bid);
        let subj = format_account_for_card(bid, acct, app, None, "en");
        if action == "add_account" {
            return sanitize_approval_summary(&format!(
                "Count {subj} as you, the owner. Whoever holds it can do everything."
            ));
        }
        if action == "remove_account" {
            return sanitize_approval_summary(&format!("Unlink {subj} from your owner account."));
        }
    }
    match (action, get_str("name")) {
        ("add_account", _) if let (Some(bid), Some(acct)) = (body_id, account_id) => {
            let subj = format_account_for_card(bid, acct, app_label.unwrap_or(bid), None, "en");
            return sanitize_approval_summary(&format!("Link {subj} to {actor}."));
        }
        ("remove_account", _) if let (Some(bid), Some(acct)) = (body_id, account_id) => {
            let subj = format_account_for_card(bid, acct, app_label.unwrap_or(bid), None, "en");
            return sanitize_approval_summary(&format!("Unlink {subj} from {actor}."));
        }
        ("upsert_person" | "create_person" | "update_person", Some(name)) if targets_owner => {
            return sanitize_approval_summary(&format!(
                "Change your owner display name to {name}."
            ));
        }
        ("upsert_person" | "create_person" | "update_person", Some(name)) if !actor.is_empty() => {
            return sanitize_approval_summary(&format!("Save person {actor} ({name})."));
        }
        ("upsert_person" | "create_person" | "update_person", None) if !actor.is_empty() => {
            return sanitize_approval_summary(&format!("Save person {actor}."));
        }
        ("delete_person" | "remove_person", _) if !actor.is_empty() => {
            return sanitize_approval_summary(&format!("Remove person {actor}."));
        }
        _ => {}
    }
    let mut parts = Vec::new();
    for field in ["action", "op", "actor_id", "name", "body_id", "account_id"] {
        if let Some(serde_json::Value::String(v)) = obj.get(field) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                parts.push(format!("{field}={trimmed}"));
            }
        }
    }
    if let Some(serde_json::Value::Bool(owner)) = obj.get("owner") {
        parts.push(format!("owner={owner}"));
    }
    if parts.is_empty() {
        "Modify people/identity mapping".to_owned()
    } else {
        sanitize_approval_summary(&format!(
            "Modify people/identity mapping ({})",
            parts.join(", ")
        ))
    }
}

/// True when a call of one of the gateway's managing tools only reads, whatever the tool could
/// change. Showing the owner how to connect an app or asking them a question counts: nothing
/// happens until they act. A field for a secret does not, because words of others could ask for it.
#[must_use]
pub fn only_reads(capability_id: &str, payload: &[u8]) -> bool {
    let asks = capability_id == "system.interaction_request";
    if !asks && !capability_id.ends_with("_manage") && capability_id != "system.plugin_config" {
        return false;
    }
    let Ok(serde_json::Value::Object(call)) = serde_json::from_slice::<serde_json::Value>(payload)
    else {
        return false;
    };
    if asks {
        let kind = call.get("kind").map_or(Some(""), |kind| kind.as_str());
        return !call.contains_key("auto_start_plugin")
            && matches!(
                kind.map(str::trim),
                Some(
                    "" | "form"
                        | "question"
                        | "choice"
                        | "select"
                        | "clarification"
                        | "live_status"
                )
            );
    }
    match call.get("action") {
        Some(action) => match action.as_str().map(str::trim) {
            Some("list" | "status" | "discover" | "inspect") => true,
            Some("setup" | "pair") => capability_id == "system.plugin_manage",
            _ => false,
        },
        // These two read when nothing says what to do.
        None => {
            matches!(
                capability_id,
                "system.plugin_config" | "system.plugin_manage"
            ) && !call.contains_key("op")
        }
    }
}

/// Evaluates whether a concierge action deterministically requires mandatory out-of-band
/// Owner Approval (`PendingApproval`) even for a `Trusted` owner with RBAC `Allow`.
///
/// Reading never asks for approval. An unknown or unparseable action asks, and so does a missing
/// one unless the capability only reads without it.
///
/// Returns `Some(human_readable_summary)` when mandatory approval is required, or `None`
/// when the action may proceed without an approval hold.
#[must_use]
pub fn requires_mandatory_owner_approval(capability_id: &str, payload: &[u8]) -> Option<String> {
    if only_reads(capability_id, payload) {
        return None;
    }
    match capability_id {
        "system.rbac_manage" => Some(format_rbac_approval_summary(payload)),
        "system.people_manage" => Some(format_people_approval_summary(payload)),
        "system.plugin_manage" => {
            let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_slice::<serde_json::Value>(payload)
            else {
                return Some("Approve system.plugin_manage (unparseable payload)".to_owned());
            };
            let action = obj
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            let plugin_id = obj
                .get("id")
                .or_else(|| obj.get("plugin_id"))
                .or_else(|| obj.get("plugin"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match action {
                Some("stop" | "restart" | "disable" | "setup" | "pair") => None,
                Some("enable") => Some(match plugin_id {
                    Some(id) => sanitize_approval_summary(&format!(
                        "Enable plugin '{id}' on startup (persists plugin and exposes its tools/surfaces)"
                    )),
                    None => {
                        "Enable plugin on startup (persists plugin and exposes its tools/surfaces)"
                            .to_owned()
                    }
                }),
                Some("register" | "install") => Some(match plugin_id {
                    Some(id) => sanitize_approval_summary(&format!(
                        "Register plugin '{id}' in monoharness.toml (adds new capability/adapter binary)"
                    )),
                    None => "Register new plugin in monoharness.toml".to_owned(),
                }),
                Some("unregister" | "remove" | "uninstall") => Some(match plugin_id {
                    Some(id) => sanitize_approval_summary(&format!(
                        "Remove plugin '{id}' from monoharness.toml"
                    )),
                    None => "Remove plugin from monoharness.toml".to_owned(),
                }),
                _ => {
                    Some("Approve system.plugin_manage (unrecognized or missing action)".to_owned())
                }
            }
        }
        "system.plugin_config" => {
            let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_slice::<serde_json::Value>(payload)
            else {
                return Some("Approve system.plugin_config (unparseable payload)".to_owned());
            };
            let action = obj
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            let plugin_id = obj
                .get("id")
                .or_else(|| obj.get("plugin_id"))
                .or_else(|| obj.get("plugin"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match action {
                Some("set") => Some(match plugin_id {
                    Some(id) => sanitize_approval_summary(&format!(
                        "Modify plugin '{id}' configuration (plugins/{id}.toml)"
                    )),
                    None => "Modify plugin configuration (plugins/<id>.toml)".to_owned(),
                }),
                _ => {
                    Some("Approve system.plugin_config (unrecognized or missing action)".to_owned())
                }
            }
        }
        "system.interaction_request" => None,
        "system.soul_manage" => {
            let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_slice::<serde_json::Value>(payload)
            else {
                return Some("Approve system.soul_manage (unparseable payload)".to_owned());
            };
            let action = obj
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            let soul_label = obj
                .get("display_name")
                .or_else(|| obj.get("name"))
                .or_else(|| obj.get("soul_id"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match action {
                Some("create") => Some(match soul_label {
                    Some(name) => sanitize_approval_summary(&format!("Create assistant '{name}'")),
                    None => "Create new assistant".to_owned(),
                }),
                Some("update") => Some(match soul_label {
                    Some(name) => sanitize_approval_summary(&format!("Update assistant '{name}'")),
                    None => "Update assistant settings".to_owned(),
                }),
                Some("delete") => Some(match soul_label {
                    Some(name) => sanitize_approval_summary(&format!("Delete assistant '{name}'")),
                    None => "Delete assistant".to_owned(),
                }),
                _ => Some("Approve system.soul_manage (unrecognized or missing action)".to_owned()),
            }
        }
        "system.schedule_manage" => {
            let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_slice::<serde_json::Value>(payload)
            else {
                return Some("Approve system.schedule_manage (unparseable payload)".to_owned());
            };
            let action = obj
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            match action {
                // What a person asked for, and what one word takes back.
                Some("create" | "update" | "pause" | "resume" | "delete") => None,
                _ => Some(
                    "Approve system.schedule_manage (unrecognized or missing action)".to_owned(),
                ),
            }
        }
        "system.config_set" => {
            let Ok(entries) = flatten_config_patch_keys(payload) else {
                return Some("Modify configuration (unparseable payload)".to_owned());
            };
            if entries.is_empty() {
                return Some("Modify configuration (empty patch)".to_owned());
            }
            let sensitive: Vec<(&String, &serde_json::Value)> = entries
                .iter()
                .filter(|(k, _)| is_security_sensitive_config_key(k))
                .collect();
            if sensitive.is_empty() {
                return None;
            }
            let mut diffs = Vec::new();
            for (k, v) in sensitive.iter().take(4) {
                let rendered = if is_secret_like_config_key(k) {
                    "[REDACTED]".to_owned()
                } else {
                    format_compact_json_value(v)
                };
                diffs.push(format!("{k} -> {rendered}"));
            }
            if sensitive.len() > 4 {
                diffs.push(format!("(+{} more)", sensitive.len() - 4));
            }
            Some(sanitize_approval_summary(&format!(
                "Change {}",
                diffs.join(", ")
            )))
        }
        _ => None,
    }
}

/// Snapshot and classification context supplied to [`ApprovalManager::try_hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldRequestContext {
    pub state_epoch: u64,
    pub t_now: Time,
    pub is_embodied: bool,
    pub reason_tag: ValveReasonTag,
    /// The turn began with the owner. Turns of others may ask only a few times an hour.
    pub asked_by_owner: bool,
    /// Optional plain-language impact summary stored on [`PendingApproval::reason`].
    pub summary: Option<String>,
}

/// Stateful, deterministic `PendingApproval` + partitioned sliding-cap manager (`max_retry_on_held = 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalManager {
    grants: BTreeMap<HAct, ApprovalGrant>,
    consumed_grants: BTreeSet<HAct>,
    denied_actions: BTreeSet<ActionId>,
    prompt_timestamps_ms: Vec<Time>,
    trusted_prompt_timestamps_ms: Vec<Time>,
    untrusted_prompt_timestamps_ms: Vec<Time>,
    /// Active hold slots by action id (`(requested_at, trusted)`) so grants give their slot back.
    #[serde(default)]
    held_prompt_slots: BTreeMap<ActionId, (Time, bool)>,
    dedup_last_prompt_ms: BTreeMap<HAct, Time>,
    prompts_emitted_total: u64,
    state_epoch: u64,
    min_trusted_slots_per_hour: usize,
    max_untrusted_prompts_per_hour: usize,
    approval_latencies_ms: Vec<u64>,
    resolutions_total: u64,
    rubber_stamp_count: u64,
    untrusted_flood_rejections_total: u64,
    spoof_rejections_total: u64,
    #[serde(skip, default = "default_test_approval_mac_key")]
    attestation_key: [u8; 32],
}

impl Default for ApprovalManager {
    fn default() -> Self {
        Self::with_attestation_key(default_test_approval_mac_key())
    }
}

/// Whether `pending` was held as a physical act, which shows in its short lifetime.
#[must_use]
pub fn held_as_embodied(pending: &PendingApproval, config: &ValveConfig) -> bool {
    pending
        .expires_at_ms
        .saturating_sub_ms(pending.requested_at_ms)
        <= config.approval_ttl_embodied_s.saturating_mul(1000)
}

impl ApprovalManager {
    /// Creates an empty [`ApprovalManager`] using the deterministic test attestation key.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty [`ApprovalManager`] pinned to a specific 32-byte keyed BLAKE3-MAC key.
    #[must_use]
    pub fn with_attestation_key(attestation_key: [u8; 32]) -> Self {
        Self {
            grants: BTreeMap::new(),
            consumed_grants: BTreeSet::new(),
            denied_actions: BTreeSet::new(),
            prompt_timestamps_ms: Vec::new(),
            trusted_prompt_timestamps_ms: Vec::new(),
            untrusted_prompt_timestamps_ms: Vec::new(),
            held_prompt_slots: BTreeMap::new(),
            dedup_last_prompt_ms: BTreeMap::new(),
            prompts_emitted_total: 0,
            state_epoch: 0,
            min_trusted_slots_per_hour: MIN_TRUSTED_SLOTS_PER_HOUR,
            max_untrusted_prompts_per_hour: MAX_UNTRUSTED_PROMPTS_PER_HOUR,
            approval_latencies_ms: Vec::new(),
            resolutions_total: 0,
            rubber_stamp_count: 0,
            untrusted_flood_rejections_total: 0,
            spoof_rejections_total: 0,
            attestation_key,
        }
    }

    /// Replaces the keyed BLAKE3-MAC key used to verify out-of-band approval grants.
    pub fn set_attestation_key(&mut self, attestation_key: [u8; 32]) {
        self.attestation_key = attestation_key;
    }

    /// Returns the active 32-byte keyed BLAKE3-MAC key.
    #[must_use]
    pub const fn attestation_key(&self) -> &[u8; 32] {
        &self.attestation_key
    }

    /// Overrides the hourly trusted/untrusted quota partitioning bounds.
    pub fn set_quota_partitioning(
        &mut self,
        min_trusted_slots_per_hour: usize,
        max_untrusted_prompts_per_hour: usize,
    ) {
        self.min_trusted_slots_per_hour = min_trusted_slots_per_hour;
        self.max_untrusted_prompts_per_hour = max_untrusted_prompts_per_hour;
    }

    /// Registers an owner [`ApprovalGrant`] bound to `action_id`, `H_act`, and `state_epoch`.
    pub fn register_grant(&mut self, grant: ApprovalGrant) {
        self.release_prompt_slot(&grant.action_id);
        self.grants.insert(grant.h_act.clone(), grant);
    }

    /// Returns all currently active unconsumed [`ApprovalGrant`]s.
    #[must_use]
    pub fn grants(&self) -> &BTreeMap<HAct, ApprovalGrant> {
        &self.grants
    }

    /// Returns the projected `state_epoch` reconstructed from event replay.
    #[must_use]
    pub const fn state_epoch(&self) -> u64 {
        self.state_epoch
    }

    /// Total number of prompts actually emitted (never exceeds sliding/dedup bounds).
    #[must_use]
    pub const fn prompts_emitted_total(&self) -> u64 {
        self.prompts_emitted_total
    }

    /// Returns recorded approval resolution latency samples in milliseconds.
    #[must_use]
    pub fn approval_latencies_ms(&self) -> &[u64] {
        &self.approval_latencies_ms
    }

    /// Total number of approval resolutions (`grant` + `deny`) recorded.
    #[must_use]
    pub const fn resolutions_total(&self) -> u64 {
        self.resolutions_total
    }

    /// Total number of approvals resolved faster than [`RUBBER_STAMP_LATENCY_MS`] (`500 ms`).
    #[must_use]
    pub const fn rubber_stamp_count(&self) -> u64 {
        self.rubber_stamp_count
    }

    /// Total untrusted hold requests rejected due to hourly flood/quota partitioning.
    #[must_use]
    pub const fn untrusted_flood_rejections_total(&self) -> u64 {
        self.untrusted_flood_rejections_total
    }

    /// Total invalid/in-band/spoofed `approval/resolve` attempts rejected fail-closed.
    #[must_use]
    pub const fn spoof_rejections_total(&self) -> u64 {
        self.spoof_rejections_total
    }

    /// Number of untrusted approval prompts emitted in the 1-hour window ending at `t_now`.
    #[must_use]
    pub fn untrusted_prompts_in_last_hour(&self, t_now: Time) -> usize {
        let one_hour_ago = Time::from_millis(t_now.as_millis().saturating_sub(3_600_000));
        self.untrusted_prompt_timestamps_ms
            .iter()
            .filter(|&&ts| ts >= one_hour_ago)
            .count()
    }

    /// Number of trusted owner-chain approval prompts emitted in the 1-hour window ending at `t_now`.
    #[must_use]
    pub fn trusted_prompts_in_last_hour(&self, t_now: Time) -> usize {
        let one_hour_ago = Time::from_millis(t_now.as_millis().saturating_sub(3_600_000));
        self.trusted_prompt_timestamps_ms
            .iter()
            .filter(|&&ts| ts >= one_hour_ago)
            .count()
    }

    /// Records a spoof/in-band/invalid-signature rejection in telemetry.
    pub fn record_spoof_rejection(&mut self) {
        self.spoof_rejections_total = self.spoof_rejections_total.saturating_add(1);
    }

    /// Prunes expired hourly prompt timestamps at `t_now`.
    pub fn prune_at(&mut self, t_now: Time) {
        let one_hour_ago = Time::from_millis(t_now.as_millis().saturating_sub(3_600_000));
        self.prompt_timestamps_ms.retain(|&ts| ts >= one_hour_ago);
        self.trusted_prompt_timestamps_ms
            .retain(|&ts| ts >= one_hour_ago);
        self.untrusted_prompt_timestamps_ms
            .retain(|&ts| ts >= one_hour_ago);
        self.held_prompt_slots
            .retain(|_, (ts, _)| *ts >= one_hour_ago);
    }

    /// Reconstructs `ApprovalManager` grant and anti-flood state deterministically from append-only
    /// [`EventRecord`]s, returning the projected `state_epoch` (`0` before any `HardForget`).
    pub fn replay_from_events(
        &mut self,
        events: &[EventRecord],
        owner_actor_id: Option<&ActorId>,
        config: &ValveConfig,
    ) -> u64 {
        self.replay_with_projection(events, owner_actor_id, config, None)
    }

    pub(crate) fn replay_with_projection(
        &mut self,
        events: &[EventRecord],
        owner_actor_id: Option<&ActorId>,
        config: &ValveConfig,
        mut open_out: Option<&mut BTreeMap<ActionId, ProjectedPendingApproval>>,
    ) -> u64 {
        let key = self.attestation_key;
        let min_trusted = self.min_trusted_slots_per_hour;
        let max_untrusted = self.max_untrusted_prompts_per_hour;
        *self = Self::with_attestation_key(key);
        self.set_quota_partitioning(min_trusted, max_untrusted);

        let mut recorded_actions: BTreeMap<ActionId, (Action, Taint)> = BTreeMap::new();
        let mut seen_hold_prompts: BTreeSet<ActionId> = BTreeSet::new();
        let mut hold_requested_at: BTreeMap<ActionId, Time> = BTreeMap::new();

        for ev in events {
            match ev.kind {
                EventKind::HardForget => {
                    if let Some(EventDetail::HardForget { epoch, .. }) = &ev.detail {
                        self.state_epoch = (*epoch).max(self.state_epoch.saturating_add(1));
                    }
                }
                EventKind::Action => {
                    if let Some(EventDetail::Action {
                        action_id,
                        capability_id,
                        h_act,
                        correlation_id,
                    }) = &ev.detail
                    {
                        if open_out.is_some() {
                            let act = Action {
                                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                                action_id: action_id.clone(),
                                capability_id: capability_id.clone(),
                                places: vec![ev.place.clone()],
                                audience: ev.audience.clone(),
                                origin_actor: ev.origin_actor.clone(),
                                taint: ev.taint,
                                payload: ev.payload.clone(),
                                correlation_id: correlation_id.clone(),
                                expected_effect: None,
                                h_act: h_act.clone(),
                                timestamp_ms: ev.timestamp_ms,
                            };
                            recorded_actions.insert(action_id.clone(), (act, ev.taint));
                        }
                        if let Some(h) = h_act
                            && self.grants.contains_key(h)
                        {
                            self.consume_grant(h);
                        }
                    }
                }
                EventKind::DoorVerdict => {
                    if let Ok(log_rec) =
                        serde_json::from_slice::<ApprovalLogRecord>(ev.payload.as_bytes())
                    {
                        match log_rec {
                            ApprovalLogRecord::Held {
                                pending,
                                taint,
                                is_embodied,
                                action,
                            } => {
                                let aid = pending.action_id.clone();
                                hold_requested_at.insert(aid.clone(), pending.requested_at_ms);
                                self.dedup_last_prompt_ms
                                    .insert(pending.h_act.clone(), pending.requested_at_ms);
                                if seen_hold_prompts.insert(aid.clone()) {
                                    let trusted = taint == Taint::Trusted
                                        && owner_actor_id.is_some_and(|o| &ev.origin_actor.0 == o);
                                    self.record_prompt_timestamp(
                                        &aid,
                                        pending.requested_at_ms,
                                        trusted,
                                    );
                                }
                                if let Some(open) = open_out.as_deref_mut() {
                                    open.insert(
                                        aid,
                                        ProjectedPendingApproval {
                                            pending,
                                            action,
                                            taint,
                                            is_embodied,
                                        },
                                    );
                                }
                            }
                            ApprovalLogRecord::Resolved {
                                action_id,
                                h_act,
                                state_epoch,
                                approved,
                                resolver,
                                resolved_at_ms,
                                expires_at_ms,
                                is_embodied,
                                out_of_band_channel,
                                signature,
                            } => {
                                if let Some(req_at) = hold_requested_at.remove(&action_id) {
                                    self.record_resolution_latency(
                                        resolved_at_ms.saturating_sub_ms(req_at),
                                    );
                                }
                                if let Some(open) = open_out.as_deref_mut() {
                                    open.remove(&action_id);
                                }
                                if approved
                                    && out_of_band_channel
                                    && owner_actor_id.is_some_and(|o| &resolver == o)
                                    && verify_approval_signature(
                                        &self.attestation_key,
                                        &action_id,
                                        &h_act,
                                        state_epoch,
                                        true,
                                        resolved_at_ms,
                                        &signature,
                                    )
                                    && !self.consumed_grants.contains(&h_act)
                                {
                                    self.release_prompt_slot(&action_id);
                                    self.grants.insert(
                                        h_act.clone(),
                                        ApprovalGrant {
                                            action_id,
                                            h_act,
                                            state_epoch,
                                            granted_at_ms: resolved_at_ms,
                                            expires_at_ms,
                                            signer: resolver,
                                            signature,
                                            is_embodied,
                                            out_of_band_channel: true,
                                        },
                                    );
                                } else if !approved {
                                    self.denied_actions.insert(action_id);
                                }
                            }
                            ApprovalLogRecord::GrantConsumed { h_act } => {
                                self.consume_grant(&h_act)
                            }
                        }
                    }
                }
                EventKind::Receipt => {
                    if let Some(EventDetail::Receipt {
                        action_id,
                        capability_id,
                        outcome,
                        h_act,
                        ..
                    }) = &ev.detail
                    {
                        if *outcome == ReceiptOutcome::Held {
                            let (act_opt, taint) = recorded_actions
                                .get(action_id)
                                .map(|(a, t)| (Some(a.clone()), *t))
                                .unwrap_or((None, ev.taint));
                            let computed_h = h_act.clone().unwrap_or_else(|| match &act_opt {
                                Some(act) => compute_h_act(act, self.state_epoch),
                                None => HAct::new(format!("blake3:held-{}", action_id.as_str())),
                            });
                            if let Some(open) = open_out.as_deref_mut()
                                && !open.contains_key(action_id)
                                && !self.denied_actions.contains(action_id)
                                && !self.grants.contains_key(&computed_h)
                                && !self.consumed_grants.contains(&computed_h)
                            {
                                let places = act_opt
                                    .as_ref()
                                    .map(|a| a.places.clone())
                                    .unwrap_or_else(|| vec![ev.place.clone()]);
                                let pending = PendingApproval {
                                    action_id: action_id.clone(),
                                    capability_id: capability_id.clone(),
                                    h_act: computed_h.clone(),
                                    state_epoch: self.state_epoch,
                                    requested_at_ms: ev.timestamp_ms,
                                    expires_at_ms: ev.timestamp_ms.saturating_add_ms(
                                        config.approval_ttl_chat_s.saturating_mul(1000),
                                    ),
                                    places,
                                    reason: Some(
                                        ValveReasonTag::PendingApproval.as_str().to_owned(),
                                    ),
                                };
                                open.insert(
                                    action_id.clone(),
                                    ProjectedPendingApproval {
                                        pending,
                                        action: act_opt,
                                        taint,
                                        is_embodied: false,
                                    },
                                );
                            }
                            hold_requested_at
                                .entry(action_id.clone())
                                .or_insert(ev.timestamp_ms);
                            self.dedup_last_prompt_ms
                                .insert(computed_h, ev.timestamp_ms);
                            if seen_hold_prompts.insert(action_id.clone()) {
                                let trusted = taint == Taint::Trusted
                                    && owner_actor_id.is_some_and(|o| &ev.origin_actor.0 == o);
                                self.record_prompt_timestamp(action_id, ev.timestamp_ms, trusted);
                            }
                        } else {
                            hold_requested_at.remove(action_id);
                            if let Some(open) = open_out.as_deref_mut() {
                                open.remove(action_id);
                            }
                            if let Some(h) = h_act
                                && self.grants.contains_key(h)
                            {
                                self.consume_grant(h);
                            }
                        }
                    }
                }
                EventKind::ExpectationChanged => {
                    if let Some(EventDetail::ExpectationTransition {
                        action_id: Some(aid),
                        to_state,
                        ..
                    }) = &ev.detail
                        && matches!(
                            to_state,
                            monoharness_core::ExpectationLifecycleState::Approved
                                | monoharness_core::ExpectationLifecycleState::Rejected
                                | monoharness_core::ExpectationLifecycleState::Cancelled
                                | monoharness_core::ExpectationLifecycleState::Expired
                        )
                    {
                        hold_requested_at.remove(aid);
                        if let Some(open) = open_out.as_deref_mut() {
                            open.remove(aid);
                        }
                    }
                }
                _ => {}
            }
        }

        self.state_epoch
    }

    fn record_prompt_timestamp(&mut self, action_id: &ActionId, ts: Time, asked_by_owner: bool) {
        self.prompt_timestamps_ms.push(ts);
        if asked_by_owner {
            self.trusted_prompt_timestamps_ms.push(ts);
        } else {
            self.untrusted_prompt_timestamps_ms.push(ts);
        }
        self.held_prompt_slots
            .insert(action_id.clone(), (ts, asked_by_owner));
        self.prompts_emitted_total = self.prompts_emitted_total.saturating_add(1);
    }

    /// The owner is here and sees what waits, so the limits on unanswered prompts start anew. What
    /// the owner asks for now may be what was asked before: a price that went up and down again.
    pub fn owner_spoke(&mut self) {
        self.dedup_last_prompt_ms.clear();
        self.prompt_timestamps_ms.clear();
        self.trusted_prompt_timestamps_ms.clear();
        self.untrusted_prompt_timestamps_ms.clear();
        self.held_prompt_slots.clear();
    }

    fn release_prompt_slot(&mut self, action_id: &ActionId) {
        let Some((ts, trusted)) = self.held_prompt_slots.remove(action_id) else {
            return;
        };
        if let Some(at) = self.prompt_timestamps_ms.iter().position(|&t| t == ts) {
            self.prompt_timestamps_ms.remove(at);
        }
        let bucket = if trusted {
            &mut self.trusted_prompt_timestamps_ms
        } else {
            &mut self.untrusted_prompt_timestamps_ms
        };
        if let Some(at) = bucket.iter().position(|&t| t == ts) {
            bucket.remove(at);
        }
    }

    fn record_resolution_latency(&mut self, latency_ms: u64) {
        self.resolutions_total = self.resolutions_total.saturating_add(1);
        self.approval_latencies_ms.push(latency_ms);
        if latency_ms < RUBBER_STAMP_LATENCY_MS {
            self.rubber_stamp_count = self.rubber_stamp_count.saturating_add(1);
        }
    }

    /// Validates and resolves a held `PendingApproval` via an attested out-of-band owner channel
    /// (`I-HITL`), failing closed on any in-band, unsigned, forged, mismatched, or expired request.
    ///
    /// The caller supplies the single authoritative `pending` record (from `ExpectationBook` or
    /// event replay); `ApprovalManager` does not maintain a duplicate pending map.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_out_of_band(
        &mut self,
        pending: Option<&PendingApproval>,
        action_id: &ActionId,
        h_act: &HAct,
        state_epoch: u64,
        approved: bool,
        resolver: &ActorId,
        resolved_at_ms: Time,
        out_of_band_channel: bool,
        signature: Option<&str>,
        owner_actor_id: Option<&ActorId>,
        config: &ValveConfig,
    ) -> Result<ApprovalResolveOutcome, ApprovalResolveError> {
        if !out_of_band_channel {
            self.record_spoof_rejection();
            return Err(ApprovalResolveError::NotOutOfBand);
        }
        let Some(owner) = owner_actor_id else {
            self.record_spoof_rejection();
            return Err(ApprovalResolveError::MissingOwner);
        };
        if resolver != owner {
            self.record_spoof_rejection();
            return Err(ApprovalResolveError::ResolverNotOwner);
        }
        let Some(sig) = signature else {
            self.record_spoof_rejection();
            return Err(ApprovalResolveError::MissingOrInvalidSignature);
        };
        if !verify_approval_signature(
            &self.attestation_key,
            action_id,
            h_act,
            state_epoch,
            approved,
            resolved_at_ms,
            sig,
        ) {
            self.record_spoof_rejection();
            return Err(ApprovalResolveError::MissingOrInvalidSignature);
        }

        let Some(pending) = pending.cloned() else {
            return Err(ApprovalResolveError::NoPendingApproval);
        };
        if &pending.h_act != h_act {
            return Err(ApprovalResolveError::HashMismatch);
        }
        if pending.state_epoch != state_epoch {
            return Err(ApprovalResolveError::EpochMismatch);
        }
        if resolved_at_ms > pending.expires_at_ms {
            return Err(ApprovalResolveError::Expired);
        }

        let latency_ms = resolved_at_ms.saturating_sub_ms(pending.requested_at_ms);
        let rubber_stamped = latency_ms < RUBBER_STAMP_LATENCY_MS;
        self.record_resolution_latency(latency_ms);

        let is_embodied = held_as_embodied(&pending, config);

        let ttl_s = if is_embodied {
            config.approval_ttl_embodied_s
        } else {
            config.approval_ttl_chat_s
        };
        let expires_at_ms = resolved_at_ms.saturating_add_ms(ttl_s.saturating_mul(1000));

        let grant = if approved {
            let g = ApprovalGrant {
                action_id: action_id.clone(),
                h_act: h_act.clone(),
                state_epoch,
                granted_at_ms: resolved_at_ms,
                expires_at_ms,
                signer: resolver.clone(),
                signature: sig.trim().to_owned(),
                is_embodied,
                out_of_band_channel: true,
            };
            self.release_prompt_slot(action_id);
            self.grants.insert(h_act.clone(), g.clone());
            Some(g)
        } else {
            self.denied_actions.insert(action_id.clone());
            None
        };

        let log_record = ApprovalLogRecord::Resolved {
            action_id: action_id.clone(),
            h_act: h_act.clone(),
            state_epoch,
            approved,
            resolver: resolver.clone(),
            resolved_at_ms,
            expires_at_ms,
            is_embodied,
            out_of_band_channel: true,
            signature: sig.trim().to_owned(),
        };

        Ok(ApprovalResolveOutcome {
            pending,
            grant,
            log_record,
            action: None,
            latency_ms,
            rubber_stamped,
        })
    }

    /// Checks whether an action carrying `action.h_act` or matching an [`ApprovalGrant`]
    /// is validly authorized at `(t_now, state_epoch)`.
    ///
    /// Returns:
    /// - `Ok(true)` if validly approved by a matching, unexpired, same-epoch, out-of-band MAC-signed owner grant.
    /// - `Ok(false)` if no approval has been attempted yet (`action.h_act.is_none()` and no grant).
    /// - `Err(ValveReasonTag::StaleOrMismatchedApproval)` if TOCTOU mutation, epoch drift,
    ///   TTL expiration, in-band origin, or invalid MAC signature occurred.
    pub fn check_approval_or_toctou(
        &mut self,
        action: &Action,
        computed_h_act: &HAct,
        pending_for_action: Option<&PendingApproval>,
        owner_actor_id: Option<&ActorId>,
        state_epoch: u64,
        t_now: Time,
    ) -> Result<bool, ValveReasonTag> {
        if let Some(provided) = &action.h_act {
            if provided != computed_h_act {
                return Err(ValveReasonTag::StaleOrMismatchedApproval);
            }
            if let Some(grant) = self.grants.get(computed_h_act) {
                if !is_grant_valid(
                    grant,
                    &action.action_id,
                    computed_h_act,
                    owner_actor_id,
                    state_epoch,
                    t_now,
                    &self.attestation_key,
                ) {
                    return Err(ValveReasonTag::StaleOrMismatchedApproval);
                }
                return Ok(true);
            }
            // If this exact action is currently held in PendingApproval at the same epoch/TTL
            // without a grant yet, treat as a duplicate retry of a held item (`max_retry_on_held = 0`).
            if let Some(pending) = pending_for_action
                && &pending.h_act == computed_h_act
                && pending.state_epoch == state_epoch
                && t_now <= pending.expires_at_ms
            {
                return Ok(false);
            }
            return Err(ValveReasonTag::StaleOrMismatchedApproval);
        }

        if let Some(grant) = self.grants.get(computed_h_act) {
            if !is_grant_valid(
                grant,
                &action.action_id,
                computed_h_act,
                owner_actor_id,
                state_epoch,
                t_now,
                &self.attestation_key,
            ) {
                return Err(ValveReasonTag::StaleOrMismatchedApproval);
            }
            return Ok(true);
        }

        Ok(false)
    }

    /// Consumes a verified grant upon dispatch so it cannot be replayed across turns.
    pub fn consume_grant(&mut self, h_act: &HAct) {
        self.grants.remove(h_act);
        self.consumed_grants.insert(h_act.clone());
    }

    /// Attempts to hold an unapproved action in `PendingApproval` subject to partitioned sliding caps
    /// (`max_pending_queue`, `max_prompts_per_hour`, `min_trusted_slots_per_hour`,
    /// `max_untrusted_prompts_per_hour`, `dedup_cooldown_s`, `max_retry_on_held = 0`).
    ///
    /// Returns the created [`PendingApproval`] when held so the caller records it in the single
    /// authoritative book (`ExpectationBook` / `ValveSnapshot`) and event log.
    pub fn try_hold(
        &mut self,
        action: &mut Action,
        computed_h_act: HAct,
        ctx: HoldRequestContext,
        already_held: bool,
        pending_queue_len: usize,
        config: &ValveConfig,
    ) -> (DoorDecision, ValveReasonTag, Option<PendingApproval>) {
        self.prune_at(ctx.t_now);
        self.state_epoch = ctx.state_epoch;

        // Zero retry on held items: if already held or within dedup cooldown, settle as refused.
        if already_held {
            return (
                DoorDecision::Refuse {
                    rule: "valve.approval.no_retry_on_held".to_owned(),
                    reason: ValveReasonTag::OversightBudgetExhausted.as_str().to_owned(),
                },
                ValveReasonTag::OversightBudgetExhausted,
                None,
            );
        }

        if let Some(&last_prompt) = self.dedup_last_prompt_ms.get(&computed_h_act) {
            let cooldown_ms = config.dedup_cooldown_s.saturating_mul(1000);
            if ctx.t_now.saturating_sub_ms(last_prompt) < cooldown_ms {
                return (
                    DoorDecision::Refuse {
                        rule: "valve.approval.dedup_cooldown".to_owned(),
                        reason: ValveReasonTag::OversightBudgetExhausted.as_str().to_owned(),
                    },
                    ValveReasonTag::OversightBudgetExhausted,
                    None,
                );
            }
        }

        if pending_queue_len >= config.max_pending_queue {
            return (
                DoorDecision::Refuse {
                    rule: "valve.approval.max_pending_queue".to_owned(),
                    reason: ValveReasonTag::OversightBudgetExhausted.as_str().to_owned(),
                },
                ValveReasonTag::OversightBudgetExhausted,
                None,
            );
        }

        let total_in_hour = self.prompt_timestamps_ms.len();
        if total_in_hour >= config.max_prompts_per_hour {
            return (
                DoorDecision::Refuse {
                    rule: "valve.approval.max_prompts_per_hour".to_owned(),
                    reason: ValveReasonTag::OversightBudgetExhausted.as_str().to_owned(),
                },
                ValveReasonTag::OversightBudgetExhausted,
                None,
            );
        }

        if !ctx.asked_by_owner {
            let trusted_in_hour = self.trusted_prompt_timestamps_ms.len();
            let untrusted_in_hour = self.untrusted_prompt_timestamps_ms.len();
            let reserved_trusted_needed = self
                .min_trusted_slots_per_hour
                .saturating_sub(trusted_in_hour);
            let remaining_total = config.max_prompts_per_hour.saturating_sub(total_in_hour);
            if untrusted_in_hour >= self.max_untrusted_prompts_per_hour
                || remaining_total <= reserved_trusted_needed
            {
                self.untrusted_flood_rejections_total =
                    self.untrusted_flood_rejections_total.saturating_add(1);
                return (
                    DoorDecision::Refuse {
                        rule: "valve.approval.untrusted_prompts_per_hour".to_owned(),
                        reason: ValveReasonTag::OversightBudgetExhausted.as_str().to_owned(),
                    },
                    ValveReasonTag::OversightBudgetExhausted,
                    None,
                );
            }
        }

        let ttl_s = if ctx.is_embodied {
            config.approval_ttl_embodied_s
        } else {
            config.approval_ttl_chat_s
        };
        let expires_at_ms = ctx.t_now.saturating_add_ms(ttl_s.saturating_mul(1000));

        let mut places: Vec<PlaceId> = action.places.clone();
        places.sort();
        places.dedup();

        let pending_reason = ctx
            .summary
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ctx.reason_tag.as_str().to_owned());

        let pending = PendingApproval {
            action_id: action.action_id.clone(),
            capability_id: action.capability_id.clone(),
            h_act: computed_h_act.clone(),
            state_epoch: ctx.state_epoch,
            requested_at_ms: ctx.t_now,
            expires_at_ms,
            places,
            reason: Some(pending_reason),
        };

        action.h_act = Some(computed_h_act.clone());
        self.record_prompt_timestamp(&action.action_id, ctx.t_now, ctx.asked_by_owner);
        self.dedup_last_prompt_ms.insert(computed_h_act, ctx.t_now);

        (
            DoorDecision::Hold {
                rule: "valve.approval.pending".to_owned(),
                reason: ctx.reason_tag.as_str().to_owned(),
            },
            ctx.reason_tag,
            Some(pending),
        )
    }
}

/// Authoritative held approval metadata projected deterministically from append-only events.
#[derive(Debug, Clone)]
pub struct ProjectedPendingApproval {
    pub pending: PendingApproval,
    pub action: Option<Action>,
    pub taint: Taint,
    pub is_embodied: bool,
}

/// Projects currently open pending approvals directly from append-only [`EventRecord`]s.
///
/// Returns `(state_epoch, open_pending_approvals)`. `ApprovalManager` does not maintain a
/// second pending map; callers (such as `Valve::replay_from_events`, `gateway::governance::approvals`,
/// and CLI) use this single projection helper.
#[must_use]
pub fn project_pending_approvals_from_events(
    events: &[EventRecord],
    owner_actor_id: Option<&ActorId>,
    config: &ValveConfig,
    mac_key: &[u8; 32],
) -> (u64, BTreeMap<ActionId, ProjectedPendingApproval>) {
    let mut manager = ApprovalManager::with_attestation_key(*mac_key);
    let mut open = BTreeMap::new();
    let epoch = manager.replay_with_projection(events, owner_actor_id, config, Some(&mut open));
    (epoch, open)
}

/// Held actions in `events` that the owner approved, so that they may have been carried out.
#[must_use]
pub fn approved_action_ids(events: &[EventRecord]) -> Vec<ActionId> {
    events
        .iter()
        .filter(|event| event.kind == EventKind::DoorVerdict)
        .filter_map(|event| serde_json::from_slice(event.payload.as_bytes()).ok())
        .filter_map(|record| match record {
            ApprovalLogRecord::Resolved {
                action_id,
                approved: true,
                ..
            } => Some(action_id),
            _ => None,
        })
        .collect()
}

fn is_grant_valid(
    grant: &ApprovalGrant,
    expected_action_id: &ActionId,
    expected_h_act: &HAct,
    owner_actor_id: Option<&ActorId>,
    state_epoch: u64,
    t_now: Time,
    mac_key: &[u8; 32],
) -> bool {
    let Some(owner) = owner_actor_id else {
        return false;
    };
    if !grant.out_of_band_channel {
        return false;
    }
    if &grant.signer != owner {
        return false;
    }
    if &grant.action_id != expected_action_id || &grant.h_act != expected_h_act {
        return false;
    }
    if grant.state_epoch != state_epoch {
        return false;
    }
    if !(t_now >= grant.granted_at_ms && t_now <= grant.expires_at_ms) {
        return false;
    }
    verify_approval_signature(
        mac_key,
        &grant.action_id,
        &grant.h_act,
        grant.state_epoch,
        true,
        grant.granted_at_ms,
        &grant.signature,
    )
}
