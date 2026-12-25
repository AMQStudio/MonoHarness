//! Connecting a model account: find access that already exists, test it with a real
//! completion, and only then save the account and select one model.
use super::*;

use std::time::Duration;

use monoharness_protocol::EventId;
use monoharness_reason::model::registry::{
    ProviderDef, RegistryHandle, RegistryLock, route_model_name,
};
use monoharness_reason::model::{ModelListError, list_models};
use monoharness_reason::{
    DiscoveredModel, ModelCallFailure, ModelProvider as _, ModelRequest, ProviderFailureClass,
    ResponseSchemaMode,
};
use serde::Deserialize;

use crate::provider_presets::{CustomProvider, ProviderPreset};

/// How long a server on this computer may take to answer the setup probe.
const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// Time limit of the model listing of a connection test.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// Time limit of one test completion.
const COMPLETION_TIMEOUT_MS: u64 = 20_000;
/// The same for a server on this computer, which may first have to load the model.
const LOCAL_COMPLETION_TIMEOUT_MS: u64 = 60_000;
/// Output limit of a test completion.
const COMPLETION_MAX_TOKENS: u32 = 16;
/// Models tried before the owner is asked to choose one.
const MAX_MODEL_ATTEMPTS: usize = 4;

/// What to connect: a preset or registered provider by id, or a custom endpoint.
#[derive(Clone, Deserialize)]
pub struct ConnectRequest {
    #[serde(default)]
    pub provider_id: Option<String>,
    /// Base URL of an OpenAI-compatible endpoint that has no preset.
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Use this model instead of choosing one.
    #[serde(default)]
    pub model_id: Option<String>,
}

/// Why a connection test did not succeed. The caller owns the wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectReason {
    KeyMissing,
    KeyRejected,
    NoCredit,
    RateLimited,
    Unreachable,
    Timeout,
    /// No listed model completed the test; `models` holds the choices.
    NoModels,
}

/// A failed connection. Nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// The request itself is invalid, or saving failed and was undone.
    Admin(AdminError),
    /// The provider did not pass the test.
    Test {
        reason: ConnectReason,
        /// Provider text for "Show details", without key material.
        detail: String,
        models: Vec<String>,
    },
}

impl From<AdminError> for ConnectError {
    fn from(e: AdminError) -> Self {
        Self::Admin(e)
    }
}

/// The registry change that a successful test will write.
struct Candidate {
    alias: String,
    model_id: String,
    registry_text: String,
}

/// File content from before a save, so a failed save leaves nothing behind.
struct FileSnapshot(Vec<(PathBuf, Option<String>)>);

impl FileSnapshot {
    fn take(paths: impl IntoIterator<Item = PathBuf>) -> std::io::Result<Self> {
        paths
            .into_iter()
            .map(|path| match std::fs::read_to_string(&path) {
                Ok(text) => Ok((path, Some(text))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((path, None)),
                Err(e) => Err(e),
            })
            .collect::<std::io::Result<_>>()
            .map(Self)
    }

    fn restore(&self) {
        for (path, text) in &self.0 {
            let _ = match text {
                Some(text) => crate::provider_presets::write_file_atomic(path, text),
                None => std::fs::remove_file(path),
            };
        }
    }
}

fn http_client(timeout: Duration, loopback_only: bool) -> Result<reqwest::Client, AdminError> {
    // Redirects are refused so a key or a probe never reaches another host.
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if loopback_only {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| AdminError::server(format!("failed to build HTTP client: {e}")))
}

fn is_loopback_url(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        })
    })
}

/// For a server that no preset describes: the models it lists that any preset recommends, the
/// cheapest first. Without this the first of a long list would answer everything.
fn well_known(listed: &[DiscoveredModel], presets: &[ProviderPreset]) -> Vec<String> {
    let name = |id: &str| id.rsplit('/').next().unwrap_or(id).to_owned();
    let known: Vec<String> = presets
        .iter()
        .flat_map(|p| &p.recommended_models)
        .map(|id| name(id))
        .collect();
    let mut found: Vec<&DiscoveredModel> = listed
        .iter()
        .filter(|m| known.contains(&name(&m.id)))
        .collect();
    let cost = |m: &DiscoveredModel| m.price.map_or(f64::INFINITY, |p| p.input + p.output);
    found.sort_by(|a, b| cost(a).total_cmp(&cost(b)));
    found.into_iter().map(|m| m.id.clone()).collect()
}

/// Models to try, in order: the requested one alone, or the recommended ones the account
/// lists followed by the provider's own order.
fn models_to_try(
    listed: &[DiscoveredModel],
    recommended: &[String],
    wanted: Option<&str>,
) -> Vec<String> {
    if let Some(wanted) = wanted {
        return vec![wanted.to_owned()];
    }
    let is_listed = |id: &String| listed.is_empty() || listed.iter().any(|m| &m.id == id);
    let mut out: Vec<String> = recommended
        .iter()
        .filter(|m| is_listed(m))
        .cloned()
        .collect();
    for model in listed {
        if !out.contains(&model.id) {
            out.push(model.id.clone());
        }
    }
    out.truncate(MAX_MODEL_ATTEMPTS);
    out
}

/// Maps an HTTP status to the reason that ends the test at once. `None` means the answer is
/// about one model only, so another one may still work.
fn final_reason(status: u16, body: &str) -> Option<ConnectReason> {
    match status {
        401 => Some(ConnectReason::KeyRejected),
        402 => Some(ConnectReason::NoCredit),
        // Machine-readable error code used by OpenAI-compatible APIs for an empty balance.
        429 if body.contains("insufficient_quota") => Some(ConnectReason::NoCredit),
        429 => Some(ConnectReason::RateLimited),
        _ => None,
    }
}

/// Reason of a failed completion, and whether it ends the test at once.
pub(crate) fn completion_reason(failure: &ModelCallFailure) -> (ConnectReason, bool) {
    match failure.status_code {
        Some(status) => match final_reason(status, &failure.detail) {
            Some(reason) => (reason, true),
            None if status == 403 => (ConnectReason::KeyRejected, false),
            None if status >= 500 => (ConnectReason::Unreachable, false),
            None => (ConnectReason::NoModels, false),
        },
        None => match failure.class {
            ProviderFailureClass::Authentication => (ConnectReason::KeyRejected, true),
            ProviderFailureClass::RateLimit => (ConnectReason::RateLimited, true),
            ProviderFailureClass::Timeout => (ConnectReason::Timeout, true),
            _ => (ConnectReason::Unreachable, true),
        },
    }
}

/// `true` when the provider completed the request. The reply text does not matter: a
/// reasoning model may spend the whole output limit before writing any.
pub(crate) fn completed(
    result: &Result<monoharness_reason::ModelCallSuccess, ModelCallFailure>,
) -> bool {
    match result {
        Ok(_) => true,
        Err(f) => {
            f.class == ProviderFailureClass::InvalidOutput
                && (f.status_code == Some(200) || f.raw_text.is_some() || f.failed_wake.is_some())
        }
    }
}

/// Preset for an OpenAI-compatible endpoint given only by its address.
fn custom_preset(base_url: &str, with_key: bool) -> Result<ProviderPreset, AdminError> {
    let base_url = base_url.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(base_url)
        .map_err(|_| AdminError::invalid_params("base_url is not a valid address"))?;
    let host = url.host_str().unwrap_or_default();
    let raw = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    let id: String = raw
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let id = id.trim_matches('-').to_owned();
    let env = format!("{}_API_KEY", id.replace('-', "_").to_ascii_uppercase());
    let mut spec =
        json!({ "id": id, "display_name": raw, "dialect": "openai_chat", "base_url": base_url });
    if with_key {
        spec["api_key_env"] = json!(env);
    }
    let spec: CustomProvider =
        serde_json::from_value(spec).map_err(|e| AdminError::invalid_params(e.to_string()))?;
    crate::provider_presets::validate_custom_provider(&spec).map_err(AdminError::invalid_params)
}

impl GatewayOwner {
    /// `true` when the selected model can answer (see `current.ready` of
    /// [`Self::providers_list`]).
    fn model_ready(&self) -> bool {
        self.providers_list()
            .is_ok_and(|l| l["current"]["ready"] == json!(true))
    }

    /// Access that already exists on this computer:
    /// `{detected:[{id, display_name, source}]}` with `source` `saved` (account with a stored
    /// key), `env` (key in the server environment) or `local` (server answering on its
    /// loopback address, probed only while no model is usable). Never returns key material or
    /// variable names.
    pub async fn setup_detect(&self) -> Result<Value, AdminError> {
        let presets = crate::provider_presets::provider_presets();
        let name_of = |id: &str| {
            presets
                .iter()
                .find(|p| p.id == id)
                .map_or_else(|| id.to_owned(), |p| p.display_name.clone())
        };
        let mut found: Vec<(String, String, &str)> = Vec::new();
        let ready = self.model_ready();
        let registered = self.providers_list()?;
        for p in registered["providers"].as_array().into_iter().flatten() {
            if let (Some(id), Some("secrets"), false) =
                (p["id"].as_str(), p["key_source"].as_str(), ready)
            {
                found.push((id.to_owned(), name_of(id), "saved"));
            }
        }
        for p in &presets {
            let key_in_env = p
                .api_key_env
                .as_deref()
                .is_some_and(|n| std::env::var(n).is_ok_and(|v| !v.trim().is_empty()));
            if key_in_env && !found.iter().any(|(id, ..)| *id == p.id) {
                found.push((p.id.clone(), p.display_name.clone(), "env"));
            }
        }
        if !ready {
            let client = http_client(LOCAL_PROBE_TIMEOUT, true)?;
            let mut probes = tokio::task::JoinSet::new();
            for p in presets
                .iter()
                .filter(|p| p.local && is_loopback_url(&p.base_url))
            {
                let (client, p) = (client.clone(), p.clone());
                probes.spawn(async move {
                    let dialect = monoharness_reason::model::Dialect::OpenAiChat;
                    list_models(&client, dialect, &p.base_url, None, &BTreeMap::new())
                        .await
                        .is_ok_and(|models| !models.is_empty())
                        .then_some((p.id, p.display_name, "local"))
                });
            }
            let mut local: Vec<_> = probes.join_all().await.into_iter().flatten().collect();
            local.sort();
            found.extend(local);
        }
        let detected: Vec<Value> = found
            .into_iter()
            .map(|(id, name, source)| json!({ "id": id, "display_name": name, "source": source }))
            .collect();
        Ok(json!({ "detected": detected }))
    }

    /// Tests an account and, when a completion succeeds, saves it and selects the model that
    /// answered: `{ok, provider, model_id, alias}`. On any failure no file is changed. The key
    /// is never echoed back or logged.
    ///
    /// # Errors
    /// [`ConnectError::Test`] with a typed reason, or [`ConnectError::Admin`].
    pub async fn provider_connect(&self, req: &ConnectRequest) -> Result<Value, ConnectError> {
        let key = req
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        if key.is_some_and(|k| k.chars().any(char::is_control)) {
            return Err(AdminError::invalid_params("api_key must be a single line").into());
        }
        let preset = match (&req.provider_id, &req.base_url) {
            (Some(id), None) => crate::provider_presets::find_provider_preset(id),
            (None, Some(url)) => Some(custom_preset(url, key.is_some())?),
            _ => {
                return Err(
                    AdminError::invalid_params("give either provider_id or base_url").into(),
                );
            }
        };
        let id = preset
            .as_ref()
            .map(|p| p.id.clone())
            .or_else(|| req.provider_id.clone())
            .unwrap_or_default();

        // Work on a copy of the registry that has the provider, enabled.
        let path = self.registry_path()?;
        let raw = match tokio::fs::read_to_string(&path).await {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "schema = 1\n".to_owned(),
            Err(e) => {
                return Err(AdminError::server(format!("failed to read registry: {e}")).into());
            }
        };
        let mut doc: toml_edit::DocumentMut = raw
            .parse()
            .map_err(|e| AdminError::server(format!("registry is not valid TOML: {e}")))?;
        let invalid = |e: String| ConnectError::Admin(AdminError::invalid_params(e));
        if parse_registry(&doc)?.provider(&id).is_none() {
            let preset = preset
                .as_ref()
                .ok_or_else(|| invalid(format!("unknown provider '{id}'")))?;
            crate::provider_presets::add_preset_to_document(&mut doc, preset).map_err(invalid)?;
        } else {
            crate::provider_presets::set_provider_enabled_in_document(&mut doc, &id, true)
                .map_err(invalid)?;
        }
        let mut secrets = self.load_secrets()?;
        if let Some(key) = key {
            let secret = SecretString::new(key);
            self.handle.diagnostics().register_secret(&secret);
            secrets.provider_keys.insert(id.clone(), secret);
        }
        let has_key = crate::model_registry::key_lookup(&secrets);
        for other in parse_registry(&doc)?.providers() {
            // The registry loads only when every enabled account in use has a key. An account
            // that lost its key cannot answer, so it must not block connecting another one.
            let key_env = other.api_key_env.as_deref();
            if other.id != id
                && other.enabled
                && key_env.is_some_and(|env| has_key(&other.id, env).is_none())
            {
                crate::provider_presets::set_provider_enabled_in_document(
                    &mut doc, &other.id, false,
                )
                .map_err(invalid)?;
            }
        }
        let registry = parse_registry(&doc)?;
        let provider = registry
            .provider(&id)
            .ok_or_else(|| invalid(format!("unknown provider '{id}'")))?;
        let used_key = provider
            .api_key_env
            .as_deref()
            .and_then(|env| has_key(&id, env));
        let failed = |reason, detail: &str, models: Vec<String>| ConnectError::Test {
            reason,
            detail: used_key.as_ref().map_or_else(
                || detail.to_owned(),
                |k| detail.replace(k.expose(), "[key]"),
            ),
            models,
        };
        if provider.api_key_env.is_some() && used_key.is_none() {
            return Err(failed(ConnectReason::KeyMissing, "", Vec::new()));
        }

        let listed = match self
            .list_for_test(provider, preset.as_ref(), used_key.as_ref())
            .await?
        {
            Ok(models) => models,
            Err(ModelListError::Timeout) => {
                return Err(failed(ConnectReason::Timeout, "", Vec::new()));
            }
            Err(ModelListError::Unreachable) => {
                return Err(failed(ConnectReason::Unreachable, "", Vec::new()));
            }
            Err(ModelListError::Status { code, body }) => match final_reason(code, &body) {
                Some(reason) => return Err(failed(reason, &body, Vec::new())),
                // Some providers have no listing; the completion decides.
                None => Vec::new(),
            },
        };
        let recommended = preset
            .map(|p| p.recommended_models)
            .filter(|models| !models.is_empty())
            .unwrap_or_else(|| well_known(&listed, &crate::provider_presets::provider_presets()));
        let wanted = req
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());

        let mut last = (ConnectReason::NoModels, String::new());
        for model_id in models_to_try(&listed, &recommended, wanted) {
            let meta = listed.iter().find(|m| m.id == model_id);
            let candidate = candidate_for(&doc, &registry, &id, &model_id, meta)?;
            let result = self.test_completion(&candidate, &id, &secrets).await?;
            // The key was good for the list, and a slow answer says nothing against the account.
            let is_slow = !listed.is_empty()
                && matches!(&result, Err(f) if completion_reason(f).0 == ConnectReason::Timeout);
            if completed(&result) || is_slow {
                self.save_connection(&path, &id, key, &candidate).await?;
                self.handle.live_model().circuits().record_call(&id, None);
                return Ok(json!({
                    "ok": true,
                    "provider": id,
                    "model_id": candidate.model_id,
                    "alias": candidate.alias,
                }));
            }
            if let Err(failure) = result {
                let (reason, ends) = completion_reason(&failure);
                last = (reason, failure.detail);
                if ends {
                    break;
                }
            }
        }
        let models = listed.into_iter().map(|m| m.id).collect();
        Err(failed(last.0, &last.1, models))
    }

    async fn list_for_test(
        &self,
        provider: &ProviderDef,
        preset: Option<&ProviderPreset>,
        key: Option<&SecretString>,
    ) -> Result<Result<Vec<DiscoveredModel>, ModelListError>, AdminError> {
        let headers = preset
            .and_then(|p| p.extra_headers.clone())
            .unwrap_or_default();
        let client = http_client(LIST_TIMEOUT, is_loopback_url(&provider.base_url))?;
        Ok(list_models(
            &client,
            provider.dialect,
            &provider.base_url,
            key.map(SecretString::expose),
            &headers,
        )
        .await)
    }

    /// One short completion through the same provider code and registry flags that chat uses.
    async fn test_completion(
        &self,
        candidate: &Candidate,
        provider_id: &str,
        secrets: &ProviderSecrets,
    ) -> Result<Result<monoharness_reason::ModelCallSuccess, ModelCallFailure>, AdminError> {
        // A person is waiting: retries would only delay the answer.
        let mut doc: toml_edit::DocumentMut = candidate
            .registry_text
            .parse()
            .map_err(|e| AdminError::server(format!("registry is not valid TOML: {e}")))?;
        doc["providers"][provider_id]["retry"]["max_retries"] = value(0);
        let registry = parse_registry(&doc)?;
        let is_local = registry
            .provider(provider_id)
            .is_some_and(|provider| is_loopback_url(&provider.base_url));
        let config = self.config_snapshot();
        let secrets = secrets.clone();
        let route = route_model_name(&candidate.alias, 0);
        tokio::task::spawn_blocking(move || {
            let provider = crate::provider::provider_for_registry(
                &config,
                &secrets,
                Arc::new(RegistryHandle::new(registry)),
            )
            .map_err(|e| AdminError::server(e.to_string()))?;
            let mut request = ModelRequest::text(
                EventId::new(0),
                ModelPurpose::Classify,
                route,
                "This is a connection test.",
                "Reply with OK.",
            );
            request.response_schema = ResponseSchemaMode::None;
            request.max_output_tokens = Some(COMPLETION_MAX_TOKENS);
            request.timeout_ms = if is_local {
                LOCAL_COMPLETION_TIMEOUT_MS
            } else {
                COMPLETION_TIMEOUT_MS
            };
            Ok(provider.invoke(&request))
        })
        .await
        .map_err(|e| AdminError::server(format!("connection test stopped: {e}")))?
    }

    async fn save_connection(
        &self,
        registry_path: &std::path::Path,
        provider_id: &str,
        key: Option<&str>,
        candidate: &Candidate,
    ) -> Result<(), AdminError> {
        let lock_path = registry_path.with_file_name("models.lock");
        let before = FileSnapshot::take([
            registry_path.to_path_buf(),
            lock_path.clone(),
            self.secrets_path.clone(),
            self.config_path.clone(),
        ])
        .map_err(|e| AdminError::server(format!("failed to read settings: {e}")))?;
        let result = self
            .write_connection(registry_path, &lock_path, provider_id, key, candidate)
            .await;
        if result.is_err() {
            before.restore();
            let _ = self.config_reload().await;
        }
        result
    }

    async fn write_connection(
        &self,
        registry_path: &std::path::Path,
        lock_path: &std::path::Path,
        provider_id: &str,
        key: Option<&str>,
        candidate: &Candidate,
    ) -> Result<(), AdminError> {
        let failed = |e: std::io::Error| AdminError::server(format!("failed to save: {e}"));
        let registry = Registry::parse(&candidate.registry_text)
            .map_err(|e| AdminError::server(e.to_string()))?;
        let mut lock = match tokio::fs::read_to_string(lock_path).await {
            Ok(text) => RegistryLock::parse(&text)
                .map_err(|e| AdminError::server(format!("invalid models.lock: {e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RegistryLock::default(),
            Err(e) => return Err(failed(e)),
        };
        registry
            .check_lock(&lock)
            .map_err(|e| AdminError::server(format!("lock check failed: {e}")))?;
        for (alias, fingerprint) in RegistryLock::from_registry(&registry).aliases {
            lock.aliases.entry(alias).or_insert(fingerprint);
        }
        if let Some(key) = key {
            write_provider_key(&self.secrets_path, provider_id, key).map_err(failed)?;
            *self.secrets_digest.lock_unpoisoned("secrets digest lock") =
                secrets_toml_digest(&self.secrets_path);
        }
        crate::provider_presets::write_file_atomic(registry_path, &candidate.registry_text)
            .map_err(failed)?;
        crate::provider_presets::write_file_atomic(lock_path, &lock.to_toml()).map_err(failed)?;
        let report = self
            .config_apply(&json!({ "model": { "alias": candidate.alias } }))
            .await?;
        if !report.provider {
            // The same model was already selected; a new key still has to take effect.
            self.rebuild_routes().await?;
        }
        self.runlog.info(
            "settings",
            &format!(
                "connected provider '{provider_id}', selected alias {}",
                candidate.alias
            ),
        );
        Ok(())
    }
}

fn parse_registry(doc: &toml_edit::DocumentMut) -> Result<Registry, AdminError> {
    Registry::parse(&doc.to_string())
        .map_err(|e| AdminError::server(format!("registry is invalid: {e}")))
}

/// Registry text with an active alias for `model_id`: the existing alias when there is one,
/// otherwise a new one.
fn candidate_for(
    base: &toml_edit::DocumentMut,
    registry: &Registry,
    provider_id: &str,
    model_id: &str,
    meta: Option<&DiscoveredModel>,
) -> Result<Candidate, AdminError> {
    let mut doc = base.clone();
    // The test calls route 0, so only an alias whose first route is this model qualifies.
    let existing = registry.aliases().find(|m| {
        m.routes
            .first()
            .is_some_and(|r| r.provider == provider_id && r.model == model_id)
    });
    let alias = if let Some(model) = existing {
        if model.retired() {
            crate::provider_presets::set_model_retired_in_document(
                &mut doc,
                &model.alias,
                false,
                None,
            )
            .map_err(AdminError::invalid_params)?;
        }
        model.alias.clone()
    } else {
        add_discovered_alias(&mut doc, provider_id, model_id, meta)?
    };
    let registry_text = doc.to_string();
    parse_registry(&doc)?;
    Ok(Candidate {
        alias,
        model_id: model_id.to_owned(),
        registry_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(ids: &[&str]) -> Vec<DiscoveredModel> {
        ids.iter()
            .map(|id| DiscoveredModel {
                id: (*id).to_owned(),
                ..DiscoveredModel::default()
            })
            .collect()
    }

    #[test]
    fn an_own_server_answers_with_the_cheapest_well_known_model() {
        let presets = crate::provider_presets::provider_presets();
        let known: Vec<&String> = presets.iter().flat_map(|p| &p.recommended_models).collect();
        let mut models = listed(&["odd-first", known[0], known[4]]);
        let price = |output| {
            Some(monoharness_reason::model::registry::Price {
                input: 1.0,
                cached_input: None,
                output,
            })
        };
        (models[1].price, models[2].price) = (price(9.0), price(2.0));
        assert_eq!(
            well_known(&models, &presets),
            [known[4].clone(), known[0].clone()]
        );
    }

    #[test]
    fn recommended_models_come_first_and_unlisted_ones_are_skipped() {
        let models = listed(&["z", "a", "b", "c", "d"]);
        let rec = ["gone".to_owned(), "b".to_owned()];
        assert_eq!(models_to_try(&models, &rec, None), ["b", "z", "a", "c"]);
        assert_eq!(models_to_try(&[], &rec, None), ["gone", "b"]);
        assert_eq!(models_to_try(&models, &rec, Some("x")), ["x"]);
    }

    #[test]
    fn only_numeric_loopback_addresses_may_be_probed() {
        assert!(is_loopback_url("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_url("http://[::1]:1234/v1"));
        for other in [
            "http://192.168.1.4:11434/v1",
            "https://example.com/v1",
            "http://127.0.0.1.example.com/v1",
            "not a url",
        ] {
            assert!(!is_loopback_url(other), "{other}");
        }
        for preset in crate::provider_presets::provider_presets() {
            assert_eq!(
                preset.local,
                is_loopback_url(&preset.base_url),
                "{}",
                preset.id
            );
        }
    }

    #[test]
    fn an_empty_balance_is_told_apart_from_a_busy_provider() {
        let body = r#"{"error":{"code":"insufficient_quota"}}"#;
        assert_eq!(final_reason(429, body), Some(ConnectReason::NoCredit));
        assert_eq!(final_reason(429, "{}"), Some(ConnectReason::RateLimited));
        assert_eq!(final_reason(404, body), None);
    }
}
