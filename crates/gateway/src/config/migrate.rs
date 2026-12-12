//! Legacy provider configuration migration and safe backup helpers.

use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, value};

use super::*;

/// Outcome of [`migrate_legacy_provider_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMigration {
    /// Catalog id or named custom provider the legacy endpoint became.
    pub provider: String,
    /// `true` when a new `[providers.custom.<name>]` was created (the owner may rename it).
    pub created_custom: bool,
    /// Whether an API key was moved to `[providers.<id>] api_key`.
    pub key_moved: bool,
}

pub(super) fn backup_file(path: &Path) -> Result<(), ConfigError> {
    let mut bak = path.as_os_str().to_owned();
    bak.push(".bak");
    let bak = PathBuf::from(bak);
    if !bak.exists() {
        std::fs::copy(path, &bak).map_err(|e| ConfigError::Io {
            path: bak.display().to_string(),
            detail: e.to_string(),
        })?;
    }
    Ok(())
}

/// One-time migration of the removed `openai_compatible` provider plus `model_endpoint` /
/// `model_api_key` secrets to a catalog provider (matched by base URL) or a named custom
/// provider. Writes `monoharness.toml.bak` and `secrets.toml.bak` first. Does nothing (and
/// returns `None`) when no legacy configuration is present or a file is not TOML.
pub fn migrate_legacy_provider_files(
    config_path: &Path,
    secrets_path: &Path,
) -> Result<Option<LegacyMigration>, ConfigError> {
    use monoharness_reason::model::catalog;
    let io = |p: &Path, e: std::io::Error| ConfigError::Io {
        path: p.display().to_string(),
        detail: e.to_string(),
    };
    let raw_cfg = std::fs::read_to_string(config_path).map_err(|e| io(config_path, e))?;
    let Ok(mut cfg_doc) = raw_cfg.parse::<DocumentMut>() else {
        return Ok(None);
    };
    let provider = cfg_doc
        .get("model")
        .and_then(|m| m.get("provider"))
        .and_then(|p| p.as_str())
        .map(|p| p.trim().to_owned());
    if !matches!(provider.as_deref(), Some("openai_compatible" | "openai")) {
        return Ok(None);
    }
    let raw_sec = if secrets_path.exists() {
        std::fs::read_to_string(secrets_path).map_err(|e| io(secrets_path, e))?
    } else {
        String::new()
    };
    let Ok(mut sec_doc) = raw_sec.parse::<DocumentMut>() else {
        return Ok(None);
    };
    // Values come from the same flattening the runtime used (top-level keys, `[model]`,
    // `[openai]`, bare `api_key` / `endpoint`), file contents only.
    let legacy = if secrets_path.exists() {
        load_secrets_toml_file(secrets_path).map_err(|e| ConfigError::Io {
            path: secrets_path.display().to_string(),
            detail: e.to_string(),
        })?
    } else {
        ProviderSecrets::default()
    };
    let endpoint = legacy
        .model_endpoint
        .clone()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_OPENAI_ENDPOINT.to_owned());
    let key = legacy
        .model_api_key
        .as_ref()
        .map(|k| k.expose().trim().to_owned())
        .filter(|v| !v.is_empty());

    backup_file(config_path)?;
    if secrets_path.exists() {
        backup_file(secrets_path)?;
    }

    let (id, created_custom) = if let Some(entry) = catalog::find_by_endpoint(&endpoint) {
        (entry.id.clone(), false)
    } else {
        let name = catalog::custom_name_from_url(&endpoint);
        let base = endpoint
            .trim()
            .trim_end_matches('/')
            .trim_end_matches("/chat/completions")
            .trim_end_matches('/')
            .to_owned();
        let root = cfg_doc.as_table_mut();
        let providers = root
            .entry("providers")
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: "providers".to_owned(),
                expected: "table",
            })?;
        providers.set_implicit(true);
        let custom = providers
            .entry("custom")
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: "providers.custom".to_owned(),
                expected: "table",
            })?;
        custom.set_implicit(true);
        let mut t = Table::new();
        t["base_url"] = value(base);
        t["dialect"] = value("openai_chat");
        if key.is_none() {
            t["keyless"] = value(true);
        }
        custom.insert(&name, Item::Table(t));
        (name, true)
    };
    cfg_doc["model"]["provider"] = value(id.clone());
    std::fs::write(config_path, cfg_doc.to_string()).map_err(|e| io(config_path, e))?;

    for k in [
        "model_endpoint",
        "model_api_key",
        "api_key",
        "endpoint",
        "openai_api_key",
        "openai_base_url",
        "MONOHARNESS_MODEL_API_KEY",
        "MONOHARNESS_MODEL_ENDPOINT",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
    ] {
        sec_doc.remove(k);
    }
    for (table, keys) in [
        ("model", &["api_key", "endpoint", "endpoint_url"][..]),
        ("openai", &["api_key", "base_url"][..]),
    ] {
        let empty = if let Some(t) = sec_doc.get_mut(table).and_then(Item::as_table_like_mut) {
            for k in keys {
                t.remove(k);
            }
            t.is_empty()
        } else {
            false
        };
        if empty {
            sec_doc.remove(table);
        }
    }
    let key_moved = key.is_some();
    if let Some(k) = key {
        let root = sec_doc.as_table_mut();
        let providers = root
            .entry("providers")
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: "providers".to_owned(),
                expected: "table",
            })?;
        providers.set_implicit(true);
        let prov = providers
            .entry(&id)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| ConfigError::InvalidType {
                key: "providers.<id>".to_owned(),
                expected: "table",
            })?;
        prov["api_key"] = value(k);
    }
    std::fs::write(secrets_path, sec_doc.to_string()).map_err(|e| io(secrets_path, e))?;
    Ok(Some(LegacyMigration {
        provider: id,
        created_custom,
        key_moved,
    }))
}
