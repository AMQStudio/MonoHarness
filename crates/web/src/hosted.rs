//! Hosted-mode authentication and tenant policy (Phase 2).
//!
//! Hosted mode is selected **explicitly** by a `hosted_auth.json` trust
//! file in the data dir carrying `"mode": "hosted"`. An absent file is
//! standalone (unchanged legacy behavior); a present-but-invalid file
//! is a startup error — the process never silently downgrades to
//! cookie auth. In hosted mode the only accepted credential is a
//! short-lived Ed25519 service token minted by the control plane
//! (TTL <= 60s, clock-skew tolerance 5s); this process holds only
//! public verifying keys and can never mint tokens. Browser-session
//! cookies are rejected outright in hosted mode.
//!
//! Tenant policy (`tenant_policy.json`) is the single entitlement
//! representation: strict minimal schema, monotonic version pinned by
//! a persistent high-water mark (version + SHA-256 digest), hot
//! reloaded without restart. An invalid candidate is never activated;
//! the last valid policy stays active and status reports `degraded`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{Method, StatusCode};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Maximum accepted token lifetime in seconds (owner decision).
pub const MAX_TOKEN_TTL_SECS: u64 = 60;
/// Clock-skew tolerance in seconds for `iat`/`exp` checks.
pub const CLOCK_SKEW_SECS: u64 = 5;
pub const HOSTED_AUTH_FILE: &str = "hosted_auth.json";
pub const TENANT_POLICY_FILE: &str = "tenant_policy.json";
const HWM_FILE: &str = "tenant_policy.highwater.json";
const POLICY_SCHEMA_VERSION: u32 = 1;

// ------------------------------------------------------------------ trust

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostedAuthFile {
    mode: String,
    tenant_id: String,
    issuer: String,
    audience: String,
    keys: Vec<HostedKeyFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostedKeyFile {
    kid: String,
    public_key_pem: String,
}

/// Verified hosted-mode identity attached to the request extensions.
#[derive(Debug, Clone)]
pub struct HostedIdentity {
    pub subject: String,
    pub tenant_id: String,
    pub scopes: Vec<String>,
}

impl HostedIdentity {
    #[must_use]
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

#[derive(Debug, Deserialize)]
// `aud`/`iss` are validated by jsonwebtoken against the trust config;
// the fields exist so their presence is required and typed.
#[allow(dead_code)]
struct ServiceTokenClaims {
    sub: String,
    aud: String,
    iss: String,
    tenant_id: String,
    scope: String,
    jti: String,
    iat: u64,
    exp: u64,
}

/// Hosted verifier material loaded from the explicit trust file.
pub struct HostedAuth {
    tenant_id: String,
    issuer: String,
    audience: String,
    keys: BTreeMap<String, DecodingKey>,
}

impl std::fmt::Debug for HostedAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostedAuth")
            .field("tenant_id", &self.tenant_id)
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("kids", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl HostedAuth {
    #[must_use]
    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    /// Verifies a bearer token end-to-end (signature, algorithm pinning,
    /// kid keyring, issuer/audience, expiry, TTL bound, tenant binding).
    /// Returns `(http_status, stable_error_code)` on failure; codes never
    /// embed token material. Validation happens only at request start —
    /// a token expiring mid-stream does not abort a running turn.
    pub fn verify(&self, token: &str) -> Result<HostedIdentity, (StatusCode, &'static str)> {
        let header =
            decode_header(token).map_err(|_| err(StatusCode::UNAUTHORIZED, "token_invalid"))?;
        if header.alg != Algorithm::EdDSA {
            return Err(err(StatusCode::UNAUTHORIZED, "token_bad_algorithm"));
        }
        let kid = header
            .kid
            .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "token_missing_kid"))?;
        let Some(key) = self.keys.get(&kid) else {
            return Err(err(StatusCode::UNAUTHORIZED, "token_bad_kid"));
        };
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.set_audience(&[self.audience.as_str()]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.leeway = CLOCK_SKEW_SECS;
        validation.validate_exp = true;
        validation.required_spec_claims.clear();
        for claim in [
            "exp",
            "iat",
            "sub",
            "aud",
            "iss",
            "tenant_id",
            "scope",
            "jti",
        ] {
            validation.required_spec_claims.insert(claim.to_string());
        }
        let decoded = decode::<ServiceTokenClaims>(token, key, &validation).map_err(|e| {
            use jsonwebtoken::errors::ErrorKind;
            let code = match e.kind() {
                ErrorKind::ExpiredSignature => "token_expired",
                ErrorKind::InvalidAudience => "token_bad_aud",
                ErrorKind::InvalidIssuer => "token_bad_iss",
                ErrorKind::InvalidSignature => "token_invalid_signature",
                ErrorKind::ImmatureSignature => "token_not_yet_valid",
                ErrorKind::MissingRequiredClaim(_) => "token_missing_claim",
                _ => "token_invalid",
            };
            err(StatusCode::UNAUTHORIZED, code)
        })?;
        let claims = decoded.claims;
        if claims.exp <= claims.iat || claims.exp - claims.iat > MAX_TOKEN_TTL_SECS {
            return Err(err(StatusCode::UNAUTHORIZED, "token_ttl_exceeded"));
        }
        let now = now_epoch_secs();
        if claims.iat > now + CLOCK_SKEW_SECS {
            return Err(err(StatusCode::UNAUTHORIZED, "token_not_yet_valid"));
        }
        if claims.tenant_id != self.tenant_id {
            return Err(err(StatusCode::FORBIDDEN, "tenant_mismatch"));
        }
        if claims.sub.trim().is_empty() || claims.jti.trim().is_empty() {
            return Err(err(StatusCode::UNAUTHORIZED, "token_missing_claim"));
        }
        Ok(HostedIdentity {
            subject: claims.sub,
            tenant_id: claims.tenant_id,
            scopes: claims
                .scope
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect(),
        })
    }
}

fn err(status: StatusCode, code: &'static str) -> (StatusCode, &'static str) {
    (status, code)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Loads the explicit hosted trust file from `data_dir`.
///
/// `Ok(None)` = file absent = standalone. Any present-but-invalid
/// configuration is `Err` and the caller must refuse startup.
pub fn load_hosted_auth(data_dir: &Path) -> Result<Option<Arc<HostedAuth>>, String> {
    let path = data_dir.join(HOSTED_AUTH_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("hosted auth file unreadable: {e}"))?;
    let file: HostedAuthFile =
        serde_json::from_str(&text).map_err(|e| format!("hosted auth file invalid: {e}"))?;
    if file.mode != "hosted" {
        return Err(format!(
            "hosted auth file must declare \"mode\": \"hosted\" (got {:?})",
            file.mode
        ));
    }
    for (field, value) in [
        ("tenant_id", &file.tenant_id),
        ("issuer", &file.issuer),
        ("audience", &file.audience),
    ] {
        if value.trim().is_empty() {
            return Err(format!("hosted auth {field} must not be empty"));
        }
    }
    if file.keys.is_empty() {
        return Err("hosted auth must carry at least one verifying key".to_string());
    }
    let mut keys = BTreeMap::new();
    for key in &file.keys {
        if key.kid.trim().is_empty() {
            return Err("hosted auth key kid must not be empty".to_string());
        }
        if keys.contains_key(&key.kid) {
            return Err(format!("duplicate hosted kid {:?}", key.kid));
        }
        let decoding = DecodingKey::from_ed_pem(key.public_key_pem.as_bytes())
            .map_err(|e| format!("hosted key {:?} is not a valid Ed25519 PEM: {e}", key.kid))?;
        keys.insert(key.kid.clone(), decoding);
    }
    Ok(Some(Arc::new(HostedAuth {
        tenant_id: file.tenant_id,
        issuer: file.issuer,
        audience: file.audience,
        keys,
    })))
}

/// Extracts the service token from an `Authorization: Bearer …` header.
/// Browser-supplied identity headers are never consulted anywhere in
/// hosted mode — this header, minted by the control plane, is the only
/// identity channel.
#[must_use]
pub fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let rest = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let token = rest.trim();
    (!token.is_empty()).then_some(token)
}

// ---------------------------------------------------------------- telemetry

fn append_jsonl(path: &Path, line: &str) {
    use std::io::Write as _;
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() > 1024 * 1024
    {
        let rotated = path.with_extension("jsonl.1");
        let _ = std::fs::rename(path, rotated);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Best-effort telemetry event (`web_telemetry.jsonl`, rotated at 1 MiB).
/// Telemetry must never break the request path, so IO failures are
/// deliberately dropped — unlike feedback records, which are strict.
/// Fields must never contain token material or secrets.
pub fn record_telemetry(data_dir: &Path, event: &str, fields: Value) {
    let mut record = serde_json::json!({"ts_ms": now_epoch_secs() * 1000, "event": event});
    if let (Some(dst), Value::Object(src)) = (record.as_object_mut(), &fields) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let line = serde_json::to_string(&record).unwrap_or_default();
    append_jsonl(&data_dir.join("web_telemetry.jsonl"), &line);
}

/// Strictly appends one answer-preference record to `web_feedback.jsonl`.
/// Errors are returned so the handler can surface persistence failure
/// instead of pretending the user's preference was saved.
pub fn record_feedback(data_dir: &Path, record: &Value) -> Result<(), String> {
    let mut line = record.clone();
    if let Some(obj) = line.as_object_mut() {
        obj.insert("ts_ms".to_string(), Value::from(now_epoch_secs() * 1000));
    }
    let text = serde_json::to_string(&line).map_err(|e| e.to_string())?;
    let path = data_dir.join("web_feedback.jsonl");
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("feedback store open failed: {e}"))?;
    writeln!(f, "{text}").map_err(|e| format!("feedback store write failed: {e}"))?;
    Ok(())
}

// ------------------------------------------------------------------ scopes

/// Maps `(method, /api/... path)` to the scope a hosted token must carry.
/// `None` means any valid hosted token suffices (status handshake only).
/// Deny-by-default: unknown mutating routes require `runtime:admin`,
/// unknown reads require `sessions:read`.
#[must_use]
pub fn required_scope(method: &Method, path: &str) -> Option<&'static str> {
    let seg: Vec<&str> = path
        .strip_prefix("/api/")
        .unwrap_or(path)
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let head = seg.first().copied().unwrap_or("");
    let second = seg.get(1).copied().unwrap_or("");
    let joined = seg.join("/");
    let read = *method == Method::GET || *method == Method::HEAD;
    let scope: &str = match head {
        "status" => return None,
        "setup" => {
            if second == "status" {
                "sessions:read"
            } else {
                "runtime:admin"
            }
        }
        "sessions" => {
            if ["chat", "cancel", "regenerate"].contains(&seg.last().copied().unwrap_or("")) {
                "turn:submit"
            } else if read {
                "sessions:read"
            } else {
                "sessions:write"
            }
        }
        "turns" => {
            if second == "feedback" && !read {
                "sessions:write"
            } else if read {
                "sessions:read"
            } else {
                "runtime:admin"
            }
        }
        "questions" | "interactions" => {
            if read {
                "sessions:read"
            } else {
                "turn:submit"
            }
        }
        "skills" => {
            if read {
                "sessions:read"
            } else {
                "sessions:write"
            }
        }
        "souls" => {
            if read {
                "sessions:read"
            } else {
                "souls:write"
            }
        }
        "approvals" => {
            if read {
                "sessions:read"
            } else {
                "approvals:act"
            }
        }
        "config" => {
            if second == "schema" {
                "providers:read"
            } else if read {
                "sessions:read"
            } else {
                "config:write"
            }
        }
        "providers" | "models" => {
            if read {
                "providers:read"
            } else if head == "models" {
                "sessions:write"
            } else {
                "runtime:admin"
            }
        }
        "attachments" => {
            if read {
                "workspace:read"
            } else {
                "workspace:write"
            }
        }
        "workspace" => {
            if read {
                "workspace:read"
            } else {
                "workspace:write"
            }
        }
        "artifacts" => {
            if read {
                "workspace:read"
            } else {
                "workspace:write"
            }
        }
        "plugins" => {
            if second == "contributions" || second == "icon" || second == "ui" {
                if joined.contains("/invoke") && !read {
                    "workspace:write"
                } else {
                    "sessions:read"
                }
            } else if second == "config" && read {
                "runtime:admin"
            } else if read && second != "marketplace" {
                "sessions:read"
            } else {
                "runtime:admin"
            }
        }
        "people" => {
            if read {
                "sessions:read"
            } else {
                "sessions:write"
            }
        }
        "rbac" | "policy" | "doctor" | "update" => "runtime:admin",
        _ => {
            if read {
                "sessions:read"
            } else {
                "runtime:admin"
            }
        }
    };
    Some(scope)
}

// ------------------------------------------------------------------ policy

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantPolicyModels {
    pub allowed: Vec<String>,
    pub default: String,
    pub byok_allowed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantPolicyFile {
    pub schema_version: u32,
    pub policy_version: u64,
    pub tenant_id: String,
    pub issued_at: String,
    pub models: TenantPolicyModels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyStateKind {
    Missing,
    Ok,
    Degraded,
}

#[derive(Debug, Clone)]
pub struct PolicySnapshot {
    pub kind: PolicyStateKind,
    pub active: Option<TenantPolicyFile>,
    pub digest: Option<String>,
    pub last_error: Option<String>,
}

impl PolicySnapshot {
    fn missing() -> Self {
        Self {
            kind: PolicyStateKind::Missing,
            active: None,
            digest: None,
            last_error: None,
        }
    }

    /// Whether `provider/model` (or bare `model`) is entitled.
    /// No active policy denies everything (deny-by-default).
    #[must_use]
    pub fn allows_model(&self, provider: Option<&str>, model: &str) -> bool {
        let Some(policy) = &self.active else {
            return false;
        };
        policy
            .models
            .allowed
            .iter()
            .any(|a| a == model || provider.is_some_and(|p| a == &format!("{p}/{model}")))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct HighWaterMark {
    policy_version: u64,
    digest: String,
}

/// Mutable tenant-policy state: active snapshot plus a polling watcher.
pub struct TenantPolicyState {
    snapshot: RwLock<PolicySnapshot>,
    dir: PathBuf,
    tenant_id: String,
    high_water: RwLock<Option<HighWaterMark>>,
}

impl TenantPolicyState {
    pub fn new(data_dir: &Path, tenant_id: &str) -> Arc<Self> {
        let state = Arc::new(Self {
            snapshot: RwLock::new(PolicySnapshot::missing()),
            dir: data_dir.to_path_buf(),
            tenant_id: tenant_id.to_string(),
            high_water: RwLock::new(None),
        });
        state.load_high_water();
        state.reload_once();
        state
    }

    #[must_use]
    pub fn snapshot(&self) -> PolicySnapshot {
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn load_high_water(&self) {
        let path = self.dir.join(HWM_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<HighWaterMark>(&text) {
            Ok(hwm) => {
                *self.high_water.write().unwrap_or_else(|e| e.into_inner()) = Some(hwm);
            }
            Err(e) => {
                let mut snap = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
                snap.kind = PolicyStateKind::Degraded;
                snap.last_error = Some(format!("high-water mark unreadable: {e}"));
            }
        }
    }

    fn persist_high_water(&self, hwm: &HighWaterMark) {
        let path = self.dir.join(HWM_FILE);
        let tmp = self
            .dir
            .join(format!("{HWM_FILE}.tmp-{}", std::process::id()));
        let write = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(serde_json::to_string(hwm).unwrap_or_default().as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &path)
        })();
        if write.is_ok() {
            *self.high_water.write().unwrap_or_else(|e| e.into_inner()) = Some(HighWaterMark {
                policy_version: hwm.policy_version,
                digest: hwm.digest.clone(),
            });
        }
    }

    /// Reads the policy file once; activates it iff fully valid and not
    /// a rollback. Rejections keep the last valid policy active and
    /// mark the snapshot `degraded` with the reason.
    pub fn reload_once(&self) {
        let path = self.dir.join(TENANT_POLICY_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => {
                let mut snap = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
                if snap.active.is_none() {
                    snap.kind = PolicyStateKind::Missing;
                } else {
                    snap.kind = PolicyStateKind::Degraded;
                    snap.last_error = Some("tenant policy file missing after load".to_string());
                }
                return;
            }
        };
        let digest = hex_encode(&Sha256::digest(&bytes));
        let reject = |state: &Self, reason: String| {
            record_telemetry(
                &state.dir,
                "policy_rejected",
                serde_json::json!({"reason": reason.chars().take(200).collect::<String>()}),
            );
            let mut snap = state.snapshot.write().unwrap_or_else(|e| e.into_inner());
            if snap.active.is_some() {
                snap.kind = PolicyStateKind::Degraded;
            }
            snap.last_error = Some(reason);
        };
        let policy: TenantPolicyFile = match serde_json::from_slice(&bytes) {
            Ok(p) => p,
            Err(e) => return reject(self, format!("policy parse failed: {e}")),
        };
        if let Err(reason) = self.validate_shape(&policy) {
            return reject(self, reason);
        }
        if let Some(hwm) = self
            .high_water
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            if policy.policy_version < hwm.policy_version {
                return reject(
                    self,
                    format!(
                        "policy version {} below high-water mark {}",
                        policy.policy_version, hwm.policy_version
                    ),
                );
            }
            if policy.policy_version == hwm.policy_version && digest != hwm.digest {
                return reject(
                    self,
                    format!(
                        "policy version {} digest mismatch (same-version replacement refused)",
                        policy.policy_version
                    ),
                );
            }
        }
        let needs_hwm = self
            .high_water
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_none_or(|h| h.policy_version != policy.policy_version || h.digest != digest);
        if needs_hwm {
            self.persist_high_water(&HighWaterMark {
                policy_version: policy.policy_version,
                digest: digest.clone(),
            });
        }
        let accepted_version = policy.policy_version;
        let mut snap = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
        let changed = snap.digest.as_deref() != Some(digest.as_str());
        snap.kind = PolicyStateKind::Ok;
        snap.active = Some(policy);
        snap.digest = Some(digest);
        snap.last_error = None;
        drop(snap);
        if changed {
            record_telemetry(
                &self.dir,
                "policy_accepted",
                serde_json::json!({"policy_version": accepted_version}),
            );
        }
    }

    fn validate_shape(&self, policy: &TenantPolicyFile) -> Result<(), String> {
        if policy.schema_version != POLICY_SCHEMA_VERSION {
            return Err(format!(
                "unsupported policy schema_version {}",
                policy.schema_version
            ));
        }
        if policy.tenant_id != self.tenant_id {
            return Err("policy tenant_id does not match runtime tenant binding".to_string());
        }
        if !policy.issued_at.contains('T') {
            return Err("policy issued_at must be an RFC3339 timestamp".to_string());
        }
        let mut seen = BTreeSet::new();
        for m in &policy.models.allowed {
            if m.trim().is_empty() {
                return Err("policy allowed model must not be empty".to_string());
            }
            if !seen.insert(m.clone()) {
                return Err(format!("policy allowed model {m:?} duplicated"));
            }
        }
        if policy.models.allowed.is_empty() {
            if !policy.models.default.is_empty() {
                return Err("policy default must be empty when allowed is empty".to_string());
            }
        } else if !policy.models.allowed.contains(&policy.models.default) {
            return Err("policy default model must be in allowed".to_string());
        }
        Ok(())
    }

    /// Spawns the lightweight polling watcher (1s). Directory-level
    /// observation makes atomic-replacement by the control plane
    /// visible even behind container mounts.
    pub fn spawn_watcher(self: &Arc<Self>) {
        let state = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                state.reload_once();
            }
        });
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}

/// Collects `(provider, model)` references from a request/config value:
/// soul param `model` strings, model sections (`model.provider` +
/// `model.model`), and chat body `model` fields. Callers dedup.
pub fn collect_model_refs(value: &Value, out: &mut Vec<(Option<String>, String)>) {
    match value {
        Value::Object(map) => {
            if let Some(model) = map.get("model").and_then(Value::as_str)
                && !model.trim().is_empty()
            {
                let provider = map
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                out.push((provider, model.to_string()));
            }
            for child in map.values() {
                collect_model_refs(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_model_refs(item, out);
            }
        }
        _ => {}
    }
}

/// Filters `providers[].models` in a providers-list payload down to
/// entitled models (hosted mode only). Missing policy empties lists.
pub fn filter_provider_models(snapshot: &PolicySnapshot, payload: &mut Value) {
    let Some(rows) = payload.get_mut("providers").and_then(Value::as_array_mut) else {
        return;
    };
    for row in rows.iter_mut() {
        let Some(obj) = row.as_object_mut() else {
            continue;
        };
        let provider = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned);
        let Some(models) = obj.get_mut("models").and_then(Value::as_array_mut) else {
            continue;
        };
        models.retain(|m| {
            let id = match m {
                Value::String(s) => Some(s.as_str()),
                Value::Object(o) => o.get("id").and_then(Value::as_str),
                _ => None,
            };
            id.is_some_and(|id| snapshot.allows_model(provider.as_deref(), id))
        });
        let count = models.len();
        obj.insert("model_count".to_string(), Value::from(count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUB: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAaFrSi+8tlIUM+oDL0ryBTQXCkaFlsanAB11iR+wfO9M=\n-----END PUBLIC KEY-----\n";

    fn write_trust(dir: &Path, value: &Value) {
        std::fs::write(
            dir.join(HOSTED_AUTH_FILE),
            serde_json::to_string(value).expect("json"),
        )
        .expect("write trust");
    }

    fn valid_trust() -> Value {
        serde_json::json!({
            "mode": "hosted",
            "tenant_id": "tenant_001",
            "issuer": "monosaas-control",
            "audience": "runtime-instance-1",
            "keys": [{"kid": "k1", "public_key_pem": PUB}],
        })
    }

    #[test]
    fn absent_trust_file_means_standalone() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(load_hosted_auth(dir.path()).expect("load").is_none());
    }

    #[test]
    fn invalid_explicit_hosted_configs_are_startup_errors() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Wrong mode declared explicitly.
        let mut v = valid_trust();
        v["mode"] = serde_json::json!("standalone");
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Public keys missing.
        let mut v = valid_trust();
        v["keys"] = serde_json::json!([]);
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Tenant missing.
        let mut v = valid_trust();
        v["tenant_id"] = serde_json::json!("");
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Garbage PEM.
        let mut v = valid_trust();
        v["keys"][0]["public_key_pem"] = serde_json::json!("not a pem");
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Duplicate kid.
        let mut v = valid_trust();
        v["keys"] = serde_json::json!([
            {"kid": "k1", "public_key_pem": PUB},
            {"kid": "k1", "public_key_pem": PUB},
        ]);
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Unknown field (strict schema).
        let mut v = valid_trust();
        v["surprise"] = serde_json::json!(true);
        write_trust(dir.path(), &v);
        assert!(load_hosted_auth(dir.path()).is_err());
        // Valid config loads.
        write_trust(dir.path(), &valid_trust());
        let loaded = load_hosted_auth(dir.path())
            .expect("valid loads")
            .expect("hosted");
        assert_eq!(loaded.tenant_id(), "tenant_001");
    }

    #[test]
    fn scope_classifier_covers_core_routes() {
        use axum::http::Method;
        assert_eq!(required_scope(&Method::GET, "/api/status"), None);
        assert_eq!(
            required_scope(&Method::POST, "/api/sessions/web:mono/chat"),
            Some("turn:submit")
        );
        assert_eq!(
            required_scope(&Method::POST, "/api/sessions/web:mono/cancel"),
            Some("turn:submit")
        );
        assert_eq!(
            required_scope(&Method::PATCH, "/api/config"),
            Some("config:write")
        );
        assert_eq!(
            required_scope(&Method::POST, "/api/approvals/x/resolve"),
            Some("approvals:act")
        );
        assert_eq!(
            required_scope(&Method::POST, "/api/setup/complete"),
            Some("runtime:admin")
        );
        assert_eq!(
            required_scope(&Method::DELETE, "/api/some/future/thing"),
            Some("runtime:admin")
        );
    }
}
