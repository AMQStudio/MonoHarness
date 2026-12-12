//! Secret loading (`secrets.toml` + environment variables) and inline-secret guards.

use core::fmt;
use std::collections::BTreeMap;
use std::path::Path;

use monoharness_reason::{
    ConfigSourceKind, ENV_MODEL_API_KEY, ENV_OPENAI_API_KEY, ProviderSecrets, SecretError,
    SecretString, validate_no_secrets_in_str,
};
use toml_edit::{DocumentMut, Item, Table, Value};

/// Errors produced when loading `secrets.toml` or detecting inline secrets in config files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretsLoadError {
    Io {
        path: String,
        detail: String,
    },
    Parse {
        path: String,
        detail: String,
    },
    InlineSecretInConfig {
        config_path: String,
        field: String,
        secrets_hint: String,
    },
    CoreSecret(SecretError),
}

impl fmt::Display for SecretsLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, detail } => {
                write!(f, "failed to read secrets file '{path}': {detail}")
            }
            Self::Parse { path, detail } => {
                write!(f, "invalid secrets file '{path}': {detail}")
            }
            Self::InlineSecretInConfig {
                config_path,
                field,
                secrets_hint,
            } => {
                write!(
                    f,
                    "inline secret found in config file '{config_path}' at '{field}'; \
                     secrets belong in {secrets_hint} or environment variables \
                     (such as {ENV_MODEL_API_KEY}, {ENV_OPENAI_API_KEY}), never in monoharness.toml, \
                     soul, or scenario files"
                )
            }
            Self::CoreSecret(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SecretsLoadError {}

impl From<SecretError> for SecretsLoadError {
    fn from(err: SecretError) -> Self {
        Self::CoreSecret(err)
    }
}

/// Canonical environment variable for attachment AEAD master key material.
pub const ENV_ATTACHMENT_MASTER_KEY: &str = "MONOHARNESS_ATTACHMENT_MASTER_KEY";

/// Canonical environment variable for out-of-band `I-HITL` approval attestation secret (`C-5`).
pub const ENV_APPROVAL_ATTESTATION_KEY: &str = "MONOHARNESS_APPROVAL_ATTESTATION_KEY";

/// Canonical forbidden key names that must never appear with values inside `monoharness.toml`.
#[must_use]
pub fn is_forbidden_secret_key(key: &str) -> bool {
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
            | "attachment_master_key"
            | "monoharness_attachment_master_key"
            | "attestation_key"
            | "approval_attestation_key"
            | "monoharness_approval_attestation_key"
            | "master_key"
            | "aead_key"
            | "encryption_key"
    )
}

fn looks_like_secret_literal(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.starts_with("Bearer ") && trimmed.len() > "Bearer ".len() + 6 {
        return true;
    }
    if (trimmed.starts_with("sk-") || trimmed.starts_with("sk-proj-")) && trimmed.len() >= 16 {
        return true;
    }
    false
}

/// Recursively verifies that a parsed `monoharness.toml` [`DocumentMut`] contains zero inline secrets.
pub fn validate_no_inline_secrets_in_toml(
    doc: &DocumentMut,
    config_path: &Path,
    secrets_path: &Path,
) -> Result<(), SecretsLoadError> {
    let config_str = config_path.display().to_string();
    let secrets_hint = format!("'{}'", secrets_path.display());
    scan_table(doc.as_table(), "$", &config_str, &secrets_hint)
}

fn scan_table(
    table: &Table,
    prefix: &str,
    config_path: &str,
    secrets_hint: &str,
) -> Result<(), SecretsLoadError> {
    for (key, item) in table.iter() {
        let field = format!("{prefix}.{key}");
        if is_forbidden_secret_key(key) && item_has_non_empty_value(item) {
            return Err(SecretsLoadError::InlineSecretInConfig {
                config_path: config_path.to_owned(),
                field,
                secrets_hint: secrets_hint.to_owned(),
            });
        }
        scan_item(item, &field, config_path, secrets_hint)?;
    }
    Ok(())
}

fn scan_item(
    item: &Item,
    field: &str,
    config_path: &str,
    secrets_hint: &str,
) -> Result<(), SecretsLoadError> {
    match item {
        Item::Table(t) => scan_table(t, field, config_path, secrets_hint),
        Item::ArrayOfTables(arr) => {
            for (idx, t) in arr.iter().enumerate() {
                let child = format!("{field}[{idx}]");
                scan_table(t, &child, config_path, secrets_hint)?;
            }
            Ok(())
        }
        Item::Value(val) => scan_value(val, field, config_path, secrets_hint),
        Item::None => Ok(()),
    }
}

fn scan_value(
    val: &Value,
    field: &str,
    config_path: &str,
    secrets_hint: &str,
) -> Result<(), SecretsLoadError> {
    match val {
        Value::String(s) => {
            if looks_like_secret_literal(s.value()) {
                return Err(SecretsLoadError::InlineSecretInConfig {
                    config_path: config_path.to_owned(),
                    field: field.to_owned(),
                    secrets_hint: secrets_hint.to_owned(),
                });
            }
            Ok(())
        }
        Value::InlineTable(t) => {
            for (key, v) in t.iter() {
                let child = format!("{field}.{key}");
                if is_forbidden_secret_key(key) && value_is_non_empty(v) {
                    return Err(SecretsLoadError::InlineSecretInConfig {
                        config_path: config_path.to_owned(),
                        field: child,
                        secrets_hint: secrets_hint.to_owned(),
                    });
                }
                scan_value(v, &child, config_path, secrets_hint)?;
            }
            Ok(())
        }
        Value::Array(arr) => {
            for (idx, v) in arr.iter().enumerate() {
                let child = format!("{field}[{idx}]");
                scan_value(v, &child, config_path, secrets_hint)?;
            }
            Ok(())
        }
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) | Value::Datetime(_) => Ok(()),
    }
}

fn item_has_non_empty_value(item: &Item) -> bool {
    match item {
        Item::None => false,
        Item::Value(v) => value_is_non_empty(v),
        Item::Table(t) => !t.is_empty(),
        Item::ArrayOfTables(a) => !a.is_empty(),
    }
}

fn value_is_non_empty(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.value().trim().is_empty(),
        _ => true,
    }
}

/// Validates that a soul or scenario file body contains no inline provider secrets.
pub fn validate_non_secret_file(
    source_kind: ConfigSourceKind,
    raw: &str,
) -> Result<(), SecretsLoadError> {
    validate_no_secrets_in_str(source_kind, raw)?;
    Ok(())
}

/// Loads [`ProviderSecrets`] from `secrets.toml` (if it exists) merged with environment lookup
/// (environment variables take precedence over `secrets.toml`). The injected lookup is
/// additionally backed by a cwd `.env` file for canonical names it misses, so runtime
/// settings and the lab resolve provider keys identically.
pub fn load_provider_secrets<F>(
    secrets_path: Option<&Path>,
    env_lookup: F,
) -> Result<ProviderSecrets, SecretsLoadError>
where
    F: Fn(&str) -> Option<String>,
{
    let file_secrets = match secrets_path {
        Some(path) if path.exists() => load_secrets_toml_file(path)?,
        _ => ProviderSecrets::default(),
    };
    let dotenv = monoharness_reason::secrets::dotenv_map_from_cwd();
    let env_secrets = ProviderSecrets::from_lookup(|key| {
        env_lookup(key)
            .filter(|v| !v.trim().is_empty())
            .or_else(|| dotenv.get(key).cloned())
    });

    Ok(ProviderSecrets {
        model_api_key: env_secrets.model_api_key.or(file_secrets.model_api_key),
        model_endpoint: env_secrets.model_endpoint.or(file_secrets.model_endpoint),
        embed_api_key: env_secrets.embed_api_key.or(file_secrets.embed_api_key),
        embed_endpoint: env_secrets.embed_endpoint.or(file_secrets.embed_endpoint),
        provider_keys: file_secrets.provider_keys,
    })
}

/// Parses a `secrets.toml` file (TOML tables/keys, or fallback to `KEY=VALUE`/JSON via `reason`).
pub fn load_secrets_toml_file(path: &Path) -> Result<ProviderSecrets, SecretsLoadError> {
    let raw = std::fs::read_to_string(path).map_err(|err| SecretsLoadError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    parse_secrets_toml_str(&raw, path)
}

/// Parses `secrets.toml` contents into [`ProviderSecrets`].
pub fn parse_secrets_toml_str(raw: &str, path: &Path) -> Result<ProviderSecrets, SecretsLoadError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ProviderSecrets::default());
    }
    if trimmed.starts_with('{') {
        return ProviderSecrets::parse_secrets_str(trimmed).map_err(SecretsLoadError::from);
    }

    let doc = raw
        .parse::<DocumentMut>()
        .map_err(|err| SecretsLoadError::Parse {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;

    let mut flat: BTreeMap<String, String> = BTreeMap::new();
    collect_toml_strings(doc.as_table(), "", &mut flat, path)?;

    Ok(ProviderSecrets::from_flat_map(&flat))
}

/// Loads optional `[env]` plugin environment secrets from `secrets.toml`.
///
/// Returns an empty map if `path` does not exist, is empty, or is JSON-formatted.
pub fn load_plugin_env_secrets(
    path: &Path,
) -> Result<BTreeMap<String, SecretString>, SecretsLoadError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = std::fs::read_to_string(path).map_err(|err| SecretsLoadError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    parse_plugin_env_secrets_str(&raw, path)
}

/// Parses optional `[env]` plugin environment secrets from `secrets.toml` contents.
///
/// Empty or JSON-formatted inputs return an empty map for backward compatibility.
pub fn parse_plugin_env_secrets_str(
    raw: &str,
    path: &Path,
) -> Result<BTreeMap<String, SecretString>, SecretsLoadError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('{') {
        return Ok(BTreeMap::new());
    }

    let doc = raw
        .parse::<DocumentMut>()
        .map_err(|err| SecretsLoadError::Parse {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;

    let mut out = BTreeMap::new();
    let Some(env_item) = doc.get("env") else {
        return Ok(out);
    };
    if env_item.is_none() {
        return Ok(out);
    }
    let Some(env_table) = env_item.as_table_like() else {
        return Err(SecretsLoadError::Parse {
            path: path.display().to_string(),
            detail: "secret section '[env]' must be a table".to_owned(),
        });
    };

    for (key, item) in env_table.iter() {
        if item.is_none() {
            continue;
        }
        let Some(val_str) = item.as_str() else {
            return Err(SecretsLoadError::Parse {
                path: path.display().to_string(),
                detail: format!("secret entry 'env.{key}' must be a string"),
            });
        };
        let v = val_str.trim();
        if !v.is_empty() {
            out.insert(key.to_owned(), SecretString::new(v.to_owned()));
        }
    }

    Ok(out)
}

/// Secret key material for AEAD-at-rest attachment custody (`4.4`), loaded exclusively
/// from `secrets.toml` or environment variables (never from `monoharness.toml` or source code).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AttachmentSecrets {
    pub master_key: Option<SecretString>,
}

impl fmt::Debug for AttachmentSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachmentSecrets")
            .field(
                "master_key",
                &self.master_key.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Secret key material for out-of-band `I-HITL` approval MAC verification (`C-5`), loaded
/// exclusively from `secrets.toml` or environment variables (never from `monoharness.toml` or Core).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApprovalSecrets {
    pub attestation_key: Option<SecretString>,
}

impl fmt::Debug for ApprovalSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalSecrets")
            .field(
                "attestation_key",
                &self.attestation_key.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Combined provider, attachment custody, and approval attestation secrets loaded by Gateway.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct GatewaySecrets {
    pub providers: ProviderSecrets,
    pub attachments: AttachmentSecrets,
    pub approvals: ApprovalSecrets,
}

/// Loads [`AttachmentSecrets`] from `secrets.toml` (`[attachments].master_key`,
/// `attachment_master_key`, or `MONOHARNESS_ATTACHMENT_MASTER_KEY`) and environment variables,
/// with environment variables taking precedence.
pub fn load_attachment_secrets<F>(
    secrets_path: Option<&Path>,
    env_lookup: F,
) -> Result<AttachmentSecrets, SecretsLoadError>
where
    F: Fn(&str) -> Option<String>,
{
    let file_key = match secrets_path {
        Some(path) if path.exists() => {
            let raw = std::fs::read_to_string(path).map_err(|err| SecretsLoadError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
            parse_attachment_master_key_str(&raw, path)?
        }
        _ => None,
    };

    let env_key = env_lookup(ENV_ATTACHMENT_MASTER_KEY)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(SecretString::new);

    Ok(AttachmentSecrets {
        master_key: env_key.or(file_key),
    })
}

/// Loads [`ApprovalSecrets`] from `secrets.toml` (`[approvals].attestation_key`,
/// `approval_attestation_key`, or `MONOHARNESS_APPROVAL_ATTESTATION_KEY`) and environment variables,
/// with environment variables taking precedence.
pub fn load_approval_secrets<F>(
    secrets_path: Option<&Path>,
    env_lookup: F,
) -> Result<ApprovalSecrets, SecretsLoadError>
where
    F: Fn(&str) -> Option<String>,
{
    let file_key = match secrets_path {
        Some(path) if path.exists() => {
            let raw = std::fs::read_to_string(path).map_err(|err| SecretsLoadError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
            parse_approval_attestation_key_str(&raw, path)?
        }
        _ => None,
    };

    let env_key = env_lookup(ENV_APPROVAL_ATTESTATION_KEY)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(SecretString::new);

    Ok(ApprovalSecrets {
        attestation_key: env_key.or(file_key),
    })
}

/// Derives the 32-byte keyed BLAKE3-MAC approval attestation key from [`ApprovalSecrets`],
/// falling back to [`monoharness_valve::default_test_approval_mac_key`] when unconfigured.
#[must_use]
pub fn resolve_approval_mac_key(secrets: &ApprovalSecrets) -> [u8; 32] {
    match &secrets.attestation_key {
        Some(secret) => monoharness_valve::derive_approval_mac_key(secret.expose().as_bytes()),
        None => monoharness_valve::default_test_approval_mac_key(),
    }
}

/// Loads [`ProviderSecrets`], [`AttachmentSecrets`], and [`ApprovalSecrets`] from `secrets.toml` and `env_lookup`.
pub fn load_gateway_secrets<F>(
    secrets_path: Option<&Path>,
    env_lookup: F,
) -> Result<GatewaySecrets, SecretsLoadError>
where
    F: Fn(&str) -> Option<String>,
{
    let providers = load_provider_secrets(secrets_path, &env_lookup)?;
    let attachments = load_attachment_secrets(secrets_path, &env_lookup)?;
    let approvals = load_approval_secrets(secrets_path, env_lookup)?;
    Ok(GatewaySecrets {
        providers,
        attachments,
        approvals,
    })
}

fn parse_approval_attestation_key_str(
    raw: &str,
    path: &Path,
) -> Result<Option<SecretString>, SecretsLoadError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('{') {
        let val: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|err| SecretsLoadError::Parse {
                path: path.display().to_string(),
                detail: format!("invalid JSON secrets file: {err}"),
            })?;
        for key in [
            "approval_attestation_key",
            ENV_APPROVAL_ATTESTATION_KEY,
            "attestation_key",
        ] {
            if let Some(s) = val.get(key).and_then(serde_json::Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    return Ok(Some(SecretString::new(t.to_owned())));
                }
            }
        }
        return Ok(None);
    }

    let doc = raw
        .parse::<DocumentMut>()
        .map_err(|err| SecretsLoadError::Parse {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let mut flat: BTreeMap<String, String> = BTreeMap::new();
    collect_toml_strings(doc.as_table(), "", &mut flat, path)?;

    let found = [
        "approvals.attestation_key",
        "approvals.approval_attestation_key",
        "approval_attestation_key",
        ENV_APPROVAL_ATTESTATION_KEY,
        "attestation_key",
    ]
    .iter()
    .find_map(|k| flat.get(*k).cloned());

    Ok(found.map(SecretString::new))
}

fn parse_attachment_master_key_str(
    raw: &str,
    path: &Path,
) -> Result<Option<SecretString>, SecretsLoadError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('{') {
        let val: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|err| SecretsLoadError::Parse {
                path: path.display().to_string(),
                detail: format!("invalid JSON secrets file: {err}"),
            })?;
        for key in [
            "attachment_master_key",
            ENV_ATTACHMENT_MASTER_KEY,
            "master_key",
        ] {
            if let Some(s) = val.get(key).and_then(serde_json::Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    return Ok(Some(SecretString::new(t.to_owned())));
                }
            }
        }
        return Ok(None);
    }

    let doc = raw
        .parse::<DocumentMut>()
        .map_err(|err| SecretsLoadError::Parse {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let mut flat: BTreeMap<String, String> = BTreeMap::new();
    collect_toml_strings(doc.as_table(), "", &mut flat, path)?;

    let found = [
        "attachments.master_key",
        "attachments.attachment_master_key",
        "attachment_master_key",
        ENV_ATTACHMENT_MASTER_KEY,
        "master_key",
    ]
    .iter()
    .find_map(|k| flat.get(*k).cloned());

    Ok(found.map(SecretString::new))
}

fn collect_toml_strings(
    table: &Table,
    prefix: &str,
    out: &mut BTreeMap<String, String>,
    path: &Path,
) -> Result<(), SecretsLoadError> {
    for (k, item) in table.iter() {
        let full_key = if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        };
        match item {
            Item::Table(sub) => collect_toml_strings(sub, &full_key, out, path)?,
            Item::Value(Value::String(s)) => {
                let v = s.value().trim();
                if !v.is_empty() {
                    out.insert(full_key, v.to_owned());
                }
            }
            Item::Value(Value::InlineTable(it)) => {
                for (ik, iv) in it.iter() {
                    let sub_key = format!("{full_key}.{ik}");
                    if let Value::String(s) = iv {
                        let v = s.value().trim();
                        if !v.is_empty() {
                            out.insert(sub_key, v.to_owned());
                        }
                    } else {
                        return Err(SecretsLoadError::Parse {
                            path: path.display().to_string(),
                            detail: format!("secret entry '{sub_key}' must be a string"),
                        });
                    }
                }
            }
            Item::None => {}
            _ => {
                return Err(SecretsLoadError::Parse {
                    path: path.display().to_string(),
                    detail: format!("secret entry '{full_key}' must be a string or table"),
                });
            }
        }
    }
    Ok(())
}

/// Non-secret presence metadata for a configured secret key.
///
/// Intentionally carries zero secret bytes: only whether a non-empty value is present and
/// where it comes from (`"secrets_file"`, `"env"`, or `"none"`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SecretPresence {
    pub configured: bool,
    pub source: String,
}

impl SecretPresence {
    fn none() -> Self {
        Self {
            configured: false,
            source: "none".to_owned(),
        }
    }

    fn from_source(source: &str) -> Self {
        Self {
            configured: true,
            source: source.to_owned(),
        }
    }
}

/// Returns a zero-secret presence map for known `secrets.toml` and environment secret keys
/// (`configured: true/false` + `source` only — never reads or returns plaintext values).
#[must_use]
pub fn secret_presence_map(secrets_path: &Path) -> BTreeMap<String, SecretPresence> {
    secret_presence_map_with_env(Some(secrets_path), |name| std::env::var(name).ok())
}

/// Deterministic variant of [`secret_presence_map`] accepting an injected environment lookup.
#[must_use]
pub fn secret_presence_map_with_env<F>(
    secrets_path: Option<&Path>,
    env_lookup: F,
) -> BTreeMap<String, SecretPresence>
where
    F: Fn(&str) -> Option<String>,
{
    let env_present =
        |name: &str| -> bool { env_lookup(name).is_some_and(|v| !v.trim().is_empty()) };

    // Collect only key names whose value in `secrets.toml` is a non-empty string; drop values immediately.
    let mut file_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    if let Some(path) = secrets_path
        && path.exists()
        && let Ok(raw) = std::fs::read_to_string(path)
    {
        let trimmed = raw.trim();
        if trimmed.starts_with('{') {
            if let Ok(serde_json::Value::Object(map)) =
                serde_json::from_str::<serde_json::Value>(trimmed)
            {
                for (k, v) in map {
                    if v.as_str().is_some_and(|s| !s.trim().is_empty()) {
                        file_keys.insert(k);
                    }
                }
            }
        } else if let Ok(doc) = raw.parse::<DocumentMut>() {
            collect_non_empty_toml_keys(doc.as_table(), "", &mut file_keys);
        }
    }

    let mut out = BTreeMap::new();

    // Top-level embed_api_key
    let embed_presence = if env_present("MONOHARNESS_EMBED_API_KEY") {
        SecretPresence::from_source("env")
    } else if file_keys.contains("embed_api_key")
        || file_keys.contains("MONOHARNESS_EMBED_API_KEY")
        || file_keys.contains("embed.api_key")
    {
        SecretPresence::from_source("secrets_file")
    } else {
        SecretPresence::none()
    };
    out.insert("embed_api_key".to_owned(), embed_presence);

    // Attachment master key
    let attach_presence = if env_present(ENV_ATTACHMENT_MASTER_KEY) {
        SecretPresence::from_source("env")
    } else if file_keys.contains("attachments.master_key")
        || file_keys.contains("attachments.attachment_master_key")
        || file_keys.contains("attachment_master_key")
        || file_keys.contains(ENV_ATTACHMENT_MASTER_KEY)
        || file_keys.contains("master_key")
    {
        SecretPresence::from_source("secrets_file")
    } else {
        SecretPresence::none()
    };
    out.insert("attachment_master_key".to_owned(), attach_presence);

    // Approval attestation key
    let attest_presence = if env_present(ENV_APPROVAL_ATTESTATION_KEY) {
        SecretPresence::from_source("env")
    } else if file_keys.contains("approvals.attestation_key")
        || file_keys.contains("approvals.approval_attestation_key")
        || file_keys.contains("approval_attestation_key")
        || file_keys.contains(ENV_APPROVAL_ATTESTATION_KEY)
        || file_keys.contains("attestation_key")
    {
        SecretPresence::from_source("secrets_file")
    } else {
        SecretPresence::none()
    };
    out.insert("attestation_key".to_owned(), attest_presence);

    // Catalog provider API keys
    for entry in monoharness_reason::model::catalog::entries() {
        let key = format!("providers.{}.api_key", entry.id);
        let in_env = entry.api_key_env.iter().any(|e| env_present(e));
        let presence = if in_env {
            SecretPresence::from_source("env")
        } else if file_keys.contains(&key) {
            SecretPresence::from_source("secrets_file")
        } else {
            SecretPresence::none()
        };
        out.insert(key, presence);
    }

    // Any extra `[providers.<id>].api_key` or `[env].<NAME>` keys present in `secrets.toml`
    for k in &file_keys {
        if k.starts_with("providers.") && k.ends_with(".api_key") {
            out.entry(k.clone())
                .or_insert_with(|| SecretPresence::from_source("secrets_file"));
        } else if let Some(env_name) = k.strip_prefix("env.")
            && !env_name.is_empty()
        {
            let presence = if env_present(env_name) {
                SecretPresence::from_source("env")
            } else {
                SecretPresence::from_source("secrets_file")
            };
            out.insert(k.clone(), presence);
        }
    }

    out
}

/// Checks non-secret presence for a single plugin environment secret `env.<NAME>`.
#[must_use]
pub fn env_secret_presence(secrets_path: &Path, env_name: &str) -> SecretPresence {
    if std::env::var(env_name).is_ok_and(|v| !v.trim().is_empty()) {
        return SecretPresence::from_source("env");
    }
    let map = secret_presence_map(secrets_path);
    map.get(&format!("env.{env_name}"))
        .cloned()
        .unwrap_or_else(SecretPresence::none)
}

fn collect_non_empty_toml_keys(
    table: &Table,
    prefix: &str,
    out: &mut std::collections::BTreeSet<String>,
) {
    for (k, item) in table.iter() {
        let full_key = if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        };
        match item {
            Item::Table(sub) => collect_non_empty_toml_keys(sub, &full_key, out),
            Item::Value(Value::String(s)) => {
                if !s.value().trim().is_empty() {
                    out.insert(full_key);
                }
            }
            Item::Value(Value::InlineTable(it)) => {
                for (ik, iv) in it.iter() {
                    if let Value::String(s) = iv
                        && !s.value().trim().is_empty()
                    {
                        out.insert(format!("{full_key}.{ik}"));
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod crlf_tests {
    use super::*;
    use monoharness_reason::model::catalog::{Dialect, custom_entry};

    #[test]
    fn env_secrets_trim_crlf_and_ascii_whitespace() {
        let env = |name: &str| -> Option<String> {
            match name {
                "TEST_PROVIDER_API_KEY" => Some("prov-secret-123\r\n".to_owned()),
                "MONOHARNESS_MODEL_API_KEY" => Some("  sk-model-456\r".to_owned()),
                "MONOHARNESS_ATTACHMENT_MASTER_KEY" => Some("attach-key-789\r\n".to_owned()),
                "MONOHARNESS_APPROVAL_ATTESTATION_KEY" => Some("\tapprove-key-000\r\n".to_owned()),
                _ => None,
            }
        };
        let loaded = load_gateway_secrets(None, env).expect("load env secrets");
        let mut entry = custom_entry(
            "test_provider",
            "https://example.invalid/v1",
            Dialect::GenerateContentApi,
            false,
        );
        entry.api_key_env = vec!["TEST_PROVIDER_API_KEY".to_owned()];
        let prov_key = loaded
            .providers
            .api_key_for(&entry, env)
            .expect("provider key resolved");
        assert_eq!(prov_key.expose(), "prov-secret-123");
        assert_eq!(
            loaded.providers.model_api_key.as_ref().map(|s| s.expose()),
            Some("sk-model-456")
        );
        assert_eq!(
            loaded.attachments.master_key.as_ref().map(|s| s.expose()),
            Some("attach-key-789")
        );
        assert_eq!(
            loaded
                .approvals
                .attestation_key
                .as_ref()
                .map(|s| s.expose()),
            Some("approve-key-000")
        );
    }
}
