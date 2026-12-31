//! Secret and endpoint loading with strict isolation from scenario/soul files.
//!
//! Provider keys and endpoints are loaded exclusively from environment variables or
//! a dedicated secrets file (`ARCHITECTURE.md`, "Configuration and secrets"). A `.env`
//! file in the working directory supplies values for canonical names that are missing
//! from the process environment (process env always wins). Any key
//! or credential discovered inside a scenario or soul file fails loudly with a
//! diagnostic explaining where secrets belong.

use core::fmt;
use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// Collects `providers.<id>.api_key` entries from a flattened secrets map.
fn provider_keys_from_flat_map(flat: &BTreeMap<String, String>) -> BTreeMap<String, SecretString> {
    flat.iter()
        .filter_map(|(k, v)| {
            let id = k.strip_prefix("providers.")?.strip_suffix(".api_key")?;
            let v = v.trim();
            (!id.is_empty() && !v.is_empty()).then(|| (id.to_owned(), SecretString::new(v)))
        })
        .collect()
}

/// Redacted secret string wrapper whose `Debug` and `Display` never print secret material.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Wraps a secret string.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Exposes the underlying secret solely for constructing outbound auth headers.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Returns `true` if the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Non-secret configuration source kinds where provider secrets are forbidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSourceKind {
    Scenario,
    Soul,
    Prior,
}

impl ConfigSourceKind {
    /// Human-readable label for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scenario => "scenario",
            Self::Soul => "soul",
            Self::Prior => "prior",
        }
    }
}

impl fmt::Display for ConfigSourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Typed errors returned when loading or validating provider secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    MissingRequired {
        name: String,
        hint: String,
    },
    Io {
        path: String,
        detail: String,
    },
    Parse {
        detail: String,
    },
    SecretInConfigFile {
        source_kind: ConfigSourceKind,
        field: String,
    },
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingRequired { name, hint } => {
                write!(f, "missing required provider secret '{name}': {hint}")
            }
            Self::Io { path, detail } => {
                write!(f, "failed to read secrets file '{path}': {detail}")
            }
            Self::Parse { detail } => {
                write!(f, "invalid secrets file format: {detail}")
            }
            Self::SecretInConfigFile { source_kind, field } => {
                write!(
                    f,
                    "provider secret found in {source_kind} file at '{field}'; \
                     secrets belong in environment variables or a separate secrets file, \
                     never in scenario or soul files"
                )
            }
        }
    }
}

impl std::error::Error for SecretError {}

/// Canonical environment variable names for model and embedding providers.
pub const ENV_MODEL_API_KEY: &str = "MONOHARNESS_MODEL_API_KEY";
pub const ENV_MODEL_ENDPOINT: &str = "MONOHARNESS_MODEL_ENDPOINT";
pub const ENV_EMBED_API_KEY: &str = "MONOHARNESS_EMBED_API_KEY";
pub const ENV_EMBED_ENDPOINT: &str = "MONOHARNESS_EMBED_ENDPOINT";
pub const ENV_OPENAI_API_KEY: &str = "OPENAI_API_KEY";
pub const ENV_OPENAI_BASE_URL: &str = "OPENAI_BASE_URL";
/// Canonical OpenRouter API key variable name.
pub const ENV_OPENROUTER_API_KEY: &str = "OPENROUTER_API_KEY";

/// Parses `.env` content into a flat map. Supports comments, blank lines, an
/// optional `export ` prefix, and single/double-quoted values. Lines without
/// `=` are skipped and blank values count as unset. No variable expansion or
/// escape processing is performed. As an alias convenience, a bare `OPENROUTER`
/// entry also populates `OPENROUTER_API_KEY` when the canonical name is absent.
fn parse_dotenv_str(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2 {
            let bytes = value.as_bytes();
            let last = bytes[bytes.len() - 1];
            if (bytes[0] == b'"' && last == b'"') || (bytes[0] == b'\'' && last == b'\'') {
                value = &value[1..value.len() - 1];
            }
        }
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        map.insert(key.to_owned(), value.to_owned());
    }
    if let Some(bare) = map.get("OPENROUTER") {
        let bare = bare.clone();
        map.entry(ENV_OPENROUTER_API_KEY.to_owned()).or_insert(bare);
    }
    map
}

/// Reads `.env` in the current working directory when present. Never fails:
/// a missing or unreadable file simply yields an empty map.
pub fn dotenv_map_from_cwd() -> BTreeMap<String, String> {
    match std::fs::read_to_string(Path::new(".env")) {
        Ok(raw) => parse_dotenv_str(&raw),
        Err(_) => BTreeMap::new(),
    }
}

/// Environment lookup with `.env` fallback: the process environment wins,
/// and a `.env` file in the working directory supplies canonical names that
/// are missing or blank there. For loaders that inject their own lookup
/// (e.g. the gateway runtime) so every secret-loading path shares the same
/// precedence.
pub fn env_lookup_with_dotenv() -> impl Fn(&str) -> Option<String> {
    let dotenv = dotenv_map_from_cwd();
    move |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| dotenv.get(key).cloned())
    }
}

/// Provider keys and endpoints loaded from environment variables or a dedicated secrets file.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProviderSecrets {
    pub model_api_key: Option<SecretString>,
    pub model_endpoint: Option<String>,
    pub embed_api_key: Option<SecretString>,
    pub embed_endpoint: Option<String>,
    /// Per-provider keys from `secrets.toml` `[providers.<id>] api_key`, keyed by catalog id.
    pub provider_keys: BTreeMap<String, SecretString>,
}

impl fmt::Debug for ProviderSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSecrets")
            .field(
                "model_api_key",
                &self.model_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("model_endpoint", &self.model_endpoint)
            .field(
                "embed_api_key",
                &self.embed_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("embed_endpoint", &self.embed_endpoint)
            .field(
                "provider_keys",
                &self.provider_keys.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ProviderSecrets {
    /// Loads secrets and endpoints from process environment variables,
    /// falling back to a `.env` file in the working directory for canonical
    /// names that are missing or blank in the process environment (the
    /// process environment always wins over `.env`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(env_lookup_with_dotenv())
    }

    /// Loads secrets and endpoints using an injected environment lookup closure (for deterministic tests).
    #[must_use]
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };

        let model_api_key = non_empty(ENV_MODEL_API_KEY)
            .or_else(|| non_empty(ENV_OPENAI_API_KEY))
            .or_else(|| non_empty(ENV_OPENROUTER_API_KEY))
            .map(SecretString::new);
        let model_endpoint =
            non_empty(ENV_MODEL_ENDPOINT).or_else(|| non_empty(ENV_OPENAI_BASE_URL));
        let embed_api_key = non_empty(ENV_EMBED_API_KEY)
            .or_else(|| non_empty(ENV_MODEL_API_KEY))
            .or_else(|| non_empty(ENV_OPENAI_API_KEY))
            .or_else(|| non_empty(ENV_OPENROUTER_API_KEY))
            .map(SecretString::new);
        let embed_endpoint = non_empty(ENV_EMBED_ENDPOINT)
            .or_else(|| non_empty(ENV_MODEL_ENDPOINT))
            .or_else(|| non_empty(ENV_OPENAI_BASE_URL));

        Self {
            model_api_key,
            model_endpoint,
            embed_api_key,
            embed_endpoint,
            provider_keys: BTreeMap::new(),
        }
    }

    /// Resolves provider secrets and endpoints from a flat key-value map using canonical key precedence.
    #[must_use]
    pub fn from_flat_map(flat: &BTreeMap<String, String>) -> Self {
        let pick = |keys: &[&str]| -> Option<String> {
            keys.iter().find_map(|k| {
                flat.get(*k)
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
        };

        let model_api_key = pick(&[
            "model.api_key",
            "model_api_key",
            ENV_MODEL_API_KEY,
            "openai.api_key",
            "openai_api_key",
            ENV_OPENAI_API_KEY,
            ENV_OPENROUTER_API_KEY,
            "api_key",
        ])
        .map(SecretString::new);
        let model_endpoint = pick(&[
            "model.endpoint",
            "model.endpoint_url",
            "model_endpoint",
            ENV_MODEL_ENDPOINT,
            "openai.base_url",
            "openai_base_url",
            ENV_OPENAI_BASE_URL,
            "endpoint",
        ]);
        let embed_api_key = pick(&[
            "embed.api_key",
            "embed_api_key",
            ENV_EMBED_API_KEY,
            "model.api_key",
            "model_api_key",
            ENV_MODEL_API_KEY,
            "openai.api_key",
            "openai_api_key",
            ENV_OPENAI_API_KEY,
            ENV_OPENROUTER_API_KEY,
            "api_key",
        ])
        .map(SecretString::new);
        let embed_endpoint = pick(&[
            "embed.endpoint",
            "embed.endpoint_url",
            "embed_endpoint",
            ENV_EMBED_ENDPOINT,
            "model.endpoint",
            "model.endpoint_url",
            "model_endpoint",
            ENV_MODEL_ENDPOINT,
            "openai.base_url",
            "openai_base_url",
            ENV_OPENAI_BASE_URL,
            "endpoint",
        ]);

        Self {
            model_api_key,
            model_endpoint,
            embed_api_key,
            embed_endpoint,
            provider_keys: provider_keys_from_flat_map(flat),
        }
    }

    /// Parses a dedicated secrets file body (JSON object or `KEY=VALUE` lines).
    pub fn parse_secrets_str(raw: &str) -> Result<Self, SecretError> {
        let trimmed = raw.trim();
        let mut map: BTreeMap<String, String> = BTreeMap::new();

        if trimmed.starts_with('{') {
            let val: Value = serde_json::from_str(trimmed).map_err(|err| SecretError::Parse {
                detail: format!("invalid JSON secrets file: {err}"),
            })?;
            let obj = val.as_object().ok_or_else(|| SecretError::Parse {
                detail: "secrets JSON root must be an object".to_owned(),
            })?;
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    let s = s.trim();
                    if !s.is_empty() {
                        map.insert(k.to_owned(), s.to_owned());
                    }
                } else if !v.is_null() {
                    return Err(SecretError::Parse {
                        detail: format!("secret entry '{k}' must be a string or null"),
                    });
                }
            }
        } else {
            for (line_no, line) in raw.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (k, v) = line.split_once('=').ok_or_else(|| SecretError::Parse {
                    detail: format!("line {} missing '=' in KEY=VALUE format", line_no + 1),
                })?;
                let key = k.trim();
                let mut val = v.trim();
                if ((val.starts_with('"') && val.ends_with('"'))
                    || (val.starts_with('\'') && val.ends_with('\'')))
                    && val.len() >= 2
                {
                    val = &val[1..val.len() - 1];
                }
                if !key.is_empty() && !val.is_empty() {
                    map.insert(key.to_owned(), val.to_owned());
                }
            }
        }

        Ok(Self::from_flat_map(&map))
    }

    /// Returns all contained secrets for output scrubbing.
    #[must_use]
    pub fn all_secrets(&self) -> Vec<&SecretString> {
        let mut out = Vec::new();
        if let Some(k) = &self.model_api_key {
            out.push(k);
        }
        if let Some(k) = &self.embed_api_key {
            out.push(k);
        }
        out.extend(self.provider_keys.values());
        out
    }
}

/// Returns `true` if a configuration field name looks like a provider credential/secret key.
fn is_forbidden_secret_key_name(key: &str) -> bool {
    let norm = key.trim().to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "api_key"
            | "apikey"
            | "provider_key"
            | "provider_api_key"
            | "model_api_key"
            | "embed_api_key"
            | "openai_api_key"
            | "secret"
            | "secret_key"
            | "client_secret"
            | "api_secret"
            | "auth_token"
            | "bearer_token"
            | "access_token"
            | "private_key"
            | "authorization"
            | "password"
            | "monoharness_model_api_key"
            | "monoharness_embed_api_key"
    )
}

fn looks_like_embedded_secret_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.starts_with("Bearer ") && trimmed.len() > "Bearer ".len() + 6 {
        return true;
    }
    if (trimmed.starts_with("sk-") || trimmed.starts_with("sk-proj-")) && trimmed.len() >= 16 {
        return true;
    }
    false
}

/// Validates that a parsed scenario, soul, or prior JSON value contains no provider secrets.
pub fn validate_no_secrets_in_json(
    source_kind: ConfigSourceKind,
    value: &Value,
) -> Result<(), SecretError> {
    validate_json_recursive(source_kind, value, "$")
}

fn validate_json_recursive(
    source_kind: ConfigSourceKind,
    value: &Value,
    path: &str,
) -> Result<(), SecretError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let child_path = format!("{path}.{k}");
                if is_forbidden_secret_key_name(k) {
                    let has_value = match v {
                        Value::Null => false,
                        Value::String(s) => !s.trim().is_empty(),
                        _ => true,
                    };
                    if has_value {
                        return Err(SecretError::SecretInConfigFile {
                            source_kind,
                            field: child_path,
                        });
                    }
                }
                validate_json_recursive(source_kind, v, &child_path)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                validate_json_recursive(source_kind, item, &child_path)?;
            }
            Ok(())
        }
        Value::String(s) => {
            if looks_like_embedded_secret_value(s) {
                return Err(SecretError::SecretInConfigFile {
                    source_kind,
                    field: path.to_owned(),
                });
            }
            Ok(())
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

/// Validates that raw scenario or soul text (JSON or key/value text) contains no provider secrets.
pub fn validate_no_secrets_in_str(
    source_kind: ConfigSourceKind,
    raw: &str,
) -> Result<(), SecretError> {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        return validate_no_secrets_in_json(source_kind, &val);
    }

    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=').or_else(|| trimmed.split_once(':')) {
            let key = k.trim().trim_matches('"').trim_matches('\'');
            let val = v.trim().trim_matches('"').trim_matches('\'');
            if is_forbidden_secret_key_name(key) && !val.is_empty() && val != "null" {
                return Err(SecretError::SecretInConfigFile {
                    source_kind,
                    field: format!("line {}:{}", idx + 1, key),
                });
            }
            if looks_like_embedded_secret_value(val) {
                return Err(SecretError::SecretInConfigFile {
                    source_kind,
                    field: format!("line {}:{}", idx + 1, key),
                });
            }
        } else if looks_like_embedded_secret_value(trimmed) {
            return Err(SecretError::SecretInConfigFile {
                source_kind,
                field: format!("line {}", idx + 1),
            });
        }
    }
    Ok(())
}

/// Scrubs any occurrences of explicit `secrets` (including percent-encoded, base64, and
/// JSON-escaped forms for values >= 6 bytes) and `Bearer` / `sk-` token patterns from `text`.
#[must_use]
pub fn redact_secrets(text: &str, secrets: &[&SecretString]) -> String {
    let refs: Vec<&str> = secrets
        .iter()
        .map(|s| s.expose())
        .filter(|raw| !raw.is_empty())
        .collect();
    let prepared = monoharness_protocol::redact::PreparedRedactor::new(&refs);
    redact_secrets_prepared(text, &prepared)
}

/// Fast path using a precomputed [`monoharness_protocol::redact::PreparedRedactor`] plus
/// `Bearer` / `sk-` token scrubbing.
#[must_use]
pub fn redact_secrets_prepared(
    text: &str,
    redactor: &monoharness_protocol::redact::PreparedRedactor,
) -> String {
    let out = redactor.redact_including_short(text, "[REDACTED]");
    scrub_bearer_tokens(&out)
}

fn scrub_bearer_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("Bearer ") {
        out.push_str(&rest[..pos]);
        out.push_str("Bearer [REDACTED]");
        let after = &rest[pos + "Bearer ".len()..];
        let token_len = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}' | ']'))
            .unwrap_or(after.len());
        rest = &after[token_len..];
    }
    out.push_str(rest);

    // Also scrub inline `sk-...` tokens of length >= 12.
    let mut final_out = String::with_capacity(out.len());
    let mut rem = out.as_str();
    while let Some(pos) = rem.find("sk-") {
        final_out.push_str(&rem[..pos]);
        let after = &rem[pos..];
        let tok_len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        if tok_len >= 12 {
            final_out.push_str("[REDACTED]");
        } else {
            final_out.push_str(&after[..tok_len]);
        }
        rem = &after[tok_len..];
    }
    final_out.push_str(rem);
    final_out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn provider_keys_never_appear_in_debug_or_redacted_text() {
        let secrets = ProviderSecrets::from_flat_map(&flat(&[(
            "providers.openai.api_key",
            "sk-super-secret-value-123",
        )]));
        let dbg = format!("{secrets:?}");
        assert!(!dbg.contains("sk-super-secret-value-123"), "{dbg}");
        assert!(dbg.contains("openai"));
        let scrubbed = redact_secrets(
            "error with sk-super-secret-value-123 inside",
            &secrets.all_secrets(),
        );
        assert!(
            !scrubbed.contains("sk-super-secret-value-123"),
            "{scrubbed}"
        );
    }

    #[test]
    fn from_flat_map_respects_precedence_and_skips_blank_values() {
        let mut map = BTreeMap::new();
        map.insert("api_key".to_owned(), "sk-bare".to_owned());
        map.insert("endpoint".to_owned(), "https://bare.invalid/v1".to_owned());
        let bare = ProviderSecrets::from_flat_map(&map);
        assert_eq!(
            bare.model_api_key.as_ref().map(SecretString::expose),
            Some("sk-bare")
        );
        assert_eq!(
            bare.model_endpoint.as_deref(),
            Some("https://bare.invalid/v1")
        );
        assert_eq!(
            bare.embed_api_key.as_ref().map(SecretString::expose),
            Some("sk-bare")
        );
        assert_eq!(
            bare.embed_endpoint.as_deref(),
            Some("https://bare.invalid/v1")
        );

        // Higher-precedence keys override lower ones, while blank values are ignored.
        map.insert(ENV_OPENAI_API_KEY.to_owned(), "sk-env-openai".to_owned());
        map.insert("openai.api_key".to_owned(), "  sk-dot-openai  ".to_owned());
        map.insert("model.api_key".to_owned(), "   ".to_owned());
        map.insert(
            "openai.base_url".to_owned(),
            "https://openai.invalid/v1".to_owned(),
        );
        map.insert(
            "model.endpoint_url".to_owned(),
            "  https://model.invalid/v1 ".to_owned(),
        );
        map.insert("model.endpoint".to_owned(), "\t\n".to_owned());
        let model_override = ProviderSecrets::from_flat_map(&map);
        assert_eq!(
            model_override
                .model_api_key
                .as_ref()
                .map(SecretString::expose),
            Some("sk-dot-openai")
        );
        assert_eq!(
            model_override.model_endpoint.as_deref(),
            Some("https://model.invalid/v1")
        );
        // Embed falls back to model.endpoint_url and openai.api_key when embed.* are absent.
        assert_eq!(
            model_override
                .embed_api_key
                .as_ref()
                .map(SecretString::expose),
            Some("sk-dot-openai")
        );
        assert_eq!(
            model_override.embed_endpoint.as_deref(),
            Some("https://model.invalid/v1")
        );

        // Explicit embed keys win for embed_* without disturbing model_*.
        map.insert("model.api_key".to_owned(), "sk-model-top".to_owned());
        map.insert("embed.api_key".to_owned(), "sk-embed-top".to_owned());
        map.insert(
            "embed.endpoint".to_owned(),
            "https://embed.invalid/v1".to_owned(),
        );
        let full = ProviderSecrets::from_flat_map(&map);
        assert_eq!(
            full.model_api_key.as_ref().map(SecretString::expose),
            Some("sk-model-top")
        );
        assert_eq!(
            full.embed_api_key.as_ref().map(SecretString::expose),
            Some("sk-embed-top")
        );
        assert_eq!(
            full.embed_endpoint.as_deref(),
            Some("https://embed.invalid/v1")
        );
    }

    #[test]
    fn parse_secrets_str_delegates_to_from_flat_map_for_json_and_kv() {
        let json_body = r#"{
            "model.api_key": " sk-json-model ",
            "openai.base_url": "https://json-model.invalid/v1",
            "embed_api_key": "sk-json-embed",
            "empty_key": "   "
        }"#;
        let parsed_json = ProviderSecrets::parse_secrets_str(json_body).expect("parse json");
        assert_eq!(
            parsed_json.model_api_key.as_ref().map(SecretString::expose),
            Some("sk-json-model")
        );
        assert_eq!(
            parsed_json.model_endpoint.as_deref(),
            Some("https://json-model.invalid/v1")
        );
        assert_eq!(
            parsed_json.embed_api_key.as_ref().map(SecretString::expose),
            Some("sk-json-embed")
        );
        assert_eq!(
            parsed_json.embed_endpoint.as_deref(),
            Some("https://json-model.invalid/v1")
        );

        let kv_body = "# comment\nmodel_api_key='sk-kv-model'\nembed.endpoint=\"https://kv-embed.invalid/v1\"\n";
        let parsed_kv = ProviderSecrets::parse_secrets_str(kv_body).expect("parse kv");
        assert_eq!(
            parsed_kv.model_api_key.as_ref().map(SecretString::expose),
            Some("sk-kv-model")
        );
        assert_eq!(
            parsed_kv.embed_endpoint.as_deref(),
            Some("https://kv-embed.invalid/v1")
        );
    }

    #[test]
    fn parse_dotenv_str_handles_comments_export_quotes_and_skips_junk() {
        let raw = "# comment\n\nMONOHARNESS_MODEL_API_KEY=sk-process\nexport OPENAI_API_KEY=\"sk-quoted\"\nEMPTY=\nNO_EQUALS_LINE\nSINGLE='sk-single'\nSPACED =  spaced-value  \n";
        let map = super::parse_dotenv_str(raw);
        assert_eq!(
            map.get("MONOHARNESS_MODEL_API_KEY").map(String::as_str),
            Some("sk-process")
        );
        assert_eq!(
            map.get("OPENAI_API_KEY").map(String::as_str),
            Some("sk-quoted")
        );
        assert_eq!(map.get("SINGLE").map(String::as_str), Some("sk-single"));
        assert_eq!(map.get("SPACED").map(String::as_str), Some("spaced-value"));
        assert!(!map.contains_key("EMPTY"));
        assert!(!map.contains_key("NO_EQUALS_LINE"));
    }

    #[test]
    fn parse_dotenv_str_aliases_bare_openrouter_key() {
        let map = super::parse_dotenv_str("OPENROUTER=sk-or-x\n");
        assert_eq!(
            map.get("OPENROUTER_API_KEY").map(String::as_str),
            Some("sk-or-x")
        );

        let both =
            super::parse_dotenv_str("OPENROUTER=sk-or-bare\nOPENROUTER_API_KEY=sk-or-canonical\n");
        assert_eq!(
            both.get("OPENROUTER_API_KEY").map(String::as_str),
            Some("sk-or-canonical")
        );
        let secrets = ProviderSecrets::from_flat_map(&both);
        assert_eq!(
            secrets.model_api_key.as_ref().map(SecretString::expose),
            Some("sk-or-canonical")
        );
    }

    #[test]
    fn redact_secrets_scrubs_encoded_forms() {
        use base64::Engine as _;
        let key = "qa-diag+x/y=z&k w";
        let sec = SecretString::new(key);
        let url_enc = "qa-diag%2Bx%2Fy%3Dz%26k%20w";
        let url_low = "qa-diag%2bx%2fy%3dz%26k+w";
        let b64 = base64::engine::general_purpose::STANDARD.encode(key);
        let b64_url = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
        let text = format!("plain={key} u={url_enc} l={url_low} b={b64} bu={b64_url} keep=hello");
        let out = super::redact_secrets(&text, &[&sec]);
        assert!(!out.contains(key), "{out}");
        assert!(!out.contains(url_enc), "{out}");
        assert!(!out.contains(url_low), "{out}");
        assert!(!out.contains(&b64), "{out}");
        assert!(!out.contains(&b64_url), "{out}");
        assert!(out.contains("keep=hello"), "{out}");
    }

    #[test]
    fn bench_redact_secrets_20_keys_10kb() {
        let keys: Vec<SecretString> = (0..20)
            .map(|i| SecretString::new(format!("qa-key-{i:02}+a/b=c&d e?{i:04}")))
            .collect();
        let refs: Vec<&SecretString> = keys.iter().collect();
        let text = "ordinary log line with status=200 and message=ok\n".repeat(210); // ~10.3 KB
        let start = std::time::Instant::now();
        let iters = 20u32;
        for _ in 0..iters {
            let _ = super::redact_secrets(&text, &refs);
        }
        let per_call = start.elapsed() / iters;
        let prepared_refs: Vec<&str> = keys.iter().map(SecretString::expose).collect();
        let prepared = monoharness_protocol::redact::PreparedRedactor::new(&prepared_refs);
        let p_start = std::time::Instant::now();
        for _ in 0..iters {
            let _ = super::redact_secrets_prepared(&text, &prepared);
        }
        let p_per_call = p_start.elapsed() / iters;
        eprintln!(
            "BENCH redact_secrets 20 keys x {} bytes: unprepared={:.3} ms/call, prepared={:.3} ms/call",
            text.len(),
            per_call.as_secs_f64() * 1000.0,
            p_per_call.as_secs_f64() * 1000.0
        );
    }
}
