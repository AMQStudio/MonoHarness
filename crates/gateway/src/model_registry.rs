//! Loading of the provider/model registry (`models.toml`) for the gateway: key lookup over
//! `secrets.toml` and the process environment, and the single entry points that turn
//! `[registry] path` into a validated [`Registry`].

use std::sync::Arc;

use monoharness_reason::model::genai_adapter::KeyLookup;
use monoharness_reason::model::registry::{Registry, RegistryError};
use monoharness_reason::{ProviderSecrets, SecretString};

use crate::config::GatewayConfig;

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
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Option<Registry>, RegistryError> {
    let Some(path) = config.registry.path.as_deref() else {
        return Ok(None);
    };
    Registry::load(path, &|provider, env_name| {
        key_value(secrets, provider, env_name).is_some()
    })
    .map(Some)
}

/// The registry named by `[registry] path`, parsed without key or lock checks: read-only
/// views (model and provider lists, reload diffs). `None` when unset or unreadable; the live
/// provider validates strictly on load and reload.
#[must_use]
pub fn read_registry(config: &GatewayConfig) -> Option<Registry> {
    let src = std::fs::read_to_string(config.registry.path.as_deref()?).ok()?;
    Registry::parse(&src).ok()
}
