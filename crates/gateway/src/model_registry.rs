//! Loading of the provider/model registry (`models.toml`) for the gateway: key lookup over
//! `secrets.toml` and the process environment, and the single entry points that turn
//! `[registry] path` into a validated [`Registry`].

use std::sync::Arc;

use monoharness_reason::model::genai_adapter::KeyLookup;
use monoharness_reason::model::registry::{Registry, RegistryError};
use monoharness_reason::{ProviderSecrets, SecretString};

use crate::config::RegistryConfig;

fn key_value(secrets: &ProviderSecrets, provider: &str, env_name: &str) -> Option<SecretString> {
    if let Some(k) = secrets
        .provider_keys
        .get(provider)
        .filter(|k| !k.is_empty())
    {
        return Some(k.clone());
    }
    std::env::var(env_name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(SecretString::new)
}

/// Key source for registry routes: `secrets.toml [providers.<id>] api_key`, then the env var
/// named by the provider's `api_key_env`.
#[must_use]
pub fn key_lookup(secrets: &ProviderSecrets) -> KeyLookup {
    let secrets = secrets.clone();
    Arc::new(move |provider, env_name| key_value(&secrets, provider, env_name))
}

/// Loads and validates the registry named by `[registry] path`; `None` when none is configured.
///
/// # Errors
/// Any [`RegistryError`] (unknown provider, missing key env, redefined alias, ...).
pub fn load_registry(
    registry: &RegistryConfig,
    secrets: &ProviderSecrets,
) -> Result<Option<Registry>, RegistryError> {
    let Some(path) = registry.path.as_deref() else {
        return Ok(None);
    };
    Registry::load(path, &|provider, env_name| {
        key_value(secrets, provider, env_name).is_some()
    })
    .map(Some)
}

/// Loads `[registry] path` without key or lock checks, returning both the parsed registry (when
/// valid) and a user-facing error naming the file and problem (when unreadable or invalid).
#[must_use]
pub fn inspect_registry(registry: &RegistryConfig) -> (Option<Registry>, Option<String>) {
    let Some(path) = registry.path.as_deref() else {
        return (None, None);
    };
    let src = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(e) => return (None, Some(format!("{}: {e}", path.display()))),
    };
    match Registry::parse(&src) {
        Ok(reg) => (Some(reg), None),
        Err(e) => (None, Some(format!("{}: {e}", path.display()))),
    }
}

/// The registry named by `[registry] path`, parsed without key or lock checks: read-only
/// views (model and provider lists, reload diffs). `None` when unset or unreadable; use
/// [`inspect_registry`] to surface parse errors.
#[must_use]
pub fn read_registry(registry: &RegistryConfig) -> Option<Registry> {
    inspect_registry(registry).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_registry_reports_file_and_missing_field() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("models.toml");
        std::fs::write(
            &path,
            r#"
schema = 1
[providers.bad]
dialect = "openai_chat"
base_url = "https://example.com/v1"
api_key_env = "BAD_KEY"
nested_reasoning = false
response_format = false
named_tool_choice = false
output_limit_param = "max_tokens"
retry = { max_retries = 1, backoff_base_ms = 100, honor_x_should_retry = true, honor_retry_after = true }
[models.m]
efforts = ["low", "high"]
routes = [{ provider = "bad", model = "m-1" }]
"#,
        )
        .expect("write models.toml");
        let (reg, err) = inspect_registry(&RegistryConfig {
            path: Some(path.clone()),
            ..RegistryConfig::default()
        });
        assert!(reg.is_none());
        let err = err.expect("parse error must be surfaced");
        assert!(err.contains("models.toml"), "error must name file: {err}");
        assert!(
            err.contains("parallel_tool_calls"),
            "error must name missing field: {err}"
        );
    }
}
