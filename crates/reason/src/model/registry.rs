//! Single TOML provider/model registry (`models.toml`).
//!
//! Providers carry every wire behavior as a declared flag; models are immutable aliases that
//! own an ordered list of routes (`provider` + upstream model id). Precedence per field is
//! route > model > provider. Nothing here names a concrete provider: differences between
//! providers are flag values only. See `docs/model-registry.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use toml::Value;

/// Registry schema version understood by this reader.
pub const SCHEMA_VERSION: u32 = 1;

/// Typed registry failure; [`RegistryError::code`] is the stable machine label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    Parse {
        detail: String,
    },
    UnsupportedSchema {
        found: u32,
    },
    LiteralKey {
        path: String,
    },
    UnknownProvider {
        alias: String,
        route: usize,
        provider: String,
    },
    MissingKeyEnv {
        provider: String,
        env: String,
    },
    DuplicateAlias {
        alias: String,
    },
    RenamedOrRedefinedAlias {
        alias: String,
        why: &'static str,
    },
    RetiredWithoutMessage {
        alias: String,
    },
    FloatingUnmarked {
        alias: String,
    },
    EmptyRoutes {
        alias: String,
    },
    BadAliasCharset {
        alias: String,
    },
    OverrideNotAllowed {
        path: String,
    },
    MissingRequiredProviderField {
        provider: String,
        field: &'static str,
    },
    UnknownAlias {
        alias: String,
    },
    RetiredAlias {
        alias: String,
        message: String,
    },
    ProviderDisabled {
        provider: String,
    },
}

impl RegistryError {
    /// Stable snake_case code (shared with the TypeScript reader's fixtures).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Parse { .. } => "parse",
            Self::UnsupportedSchema { .. } => "unsupported_schema",
            Self::LiteralKey { .. } => "literal_key",
            Self::UnknownProvider { .. } => "unknown_provider",
            Self::MissingKeyEnv { .. } => "missing_key_env",
            Self::DuplicateAlias { .. } => "duplicate_alias",
            Self::RenamedOrRedefinedAlias { .. } => "renamed_or_redefined_alias",
            Self::RetiredWithoutMessage { .. } => "retired_without_message",
            Self::FloatingUnmarked { .. } => "floating_unmarked",
            Self::EmptyRoutes { .. } => "empty_routes",
            Self::BadAliasCharset { .. } => "bad_alias_charset",
            Self::OverrideNotAllowed { .. } => "override_not_allowed",
            Self::MissingRequiredProviderField { .. } => "missing_required_provider_field",
            Self::UnknownAlias { .. } => "unknown_alias",
            Self::RetiredAlias { .. } => "retired_alias",
            Self::ProviderDisabled { .. } => "provider_disabled",
        }
    }
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Self::Parse { detail } => write!(f, "{detail}"),
            Self::UnsupportedSchema { found } => {
                write!(
                    f,
                    "schema {found} is not supported (expected {SCHEMA_VERSION})"
                )
            }
            Self::LiteralKey { path } => {
                write!(f, "{path} must not hold a key value; use api_key_env")
            }
            Self::UnknownProvider {
                alias,
                route,
                provider,
            } => {
                write!(
                    f,
                    "models.{alias}.routes[{route}] names unknown provider '{provider}'"
                )
            }
            Self::MissingKeyEnv { provider, env } => {
                write!(
                    f,
                    "providers.{provider}: no key found in env var '{env}' or secrets"
                )
            }
            Self::DuplicateAlias { alias } => {
                write!(f, "alias or display_name '{alias}' is duplicated")
            }
            Self::RenamedOrRedefinedAlias { alias, why } => {
                write!(
                    f,
                    "alias '{alias}' {why}; aliases are immutable, add a new alias instead"
                )
            }
            Self::RetiredWithoutMessage { alias } => {
                write!(f, "models.{alias} is retired but has no retired_message")
            }
            Self::FloatingUnmarked { alias } => {
                write!(
                    f,
                    "models.{alias} ends in -latest but is not marked floating = true"
                )
            }
            Self::EmptyRoutes { alias } => write!(f, "models.{alias} has no routes"),
            Self::BadAliasCharset { alias } => {
                write!(f, "alias '{alias}' must match [a-z0-9][a-z0-9._-]*")
            }
            Self::OverrideNotAllowed { path } => {
                write!(f, "{path} may only be set on a provider")
            }
            Self::MissingRequiredProviderField { provider, field } => {
                write!(
                    f,
                    "providers.{provider} must set '{field}' (or [defaults.provider])"
                )
            }
            Self::UnknownAlias { alias } => write!(f, "unknown model alias '{alias}'"),
            Self::RetiredAlias { alias, message } => {
                write!(f, "alias '{alias}' is retired: {message}")
            }
            Self::ProviderDisabled { provider } => {
                write!(f, "provider '{provider}' is disabled (enabled = false)")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// Retry policy of a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub backoff_base_ms: u64,
    pub honor_x_should_retry: bool,
    pub honor_retry_after: bool,
}

/// Wire behavior flags (overridable per model and per route).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BehaviorFlags {
    pub nested_reasoning: bool,
    pub response_format: bool,
    pub named_tool_choice: bool,
    pub parallel_tool_calls: bool,
}

/// Optional capability overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub reasoning: Option<bool>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
}

impl Capabilities {
    fn over(self, base: Self) -> Self {
        Self {
            reasoning: self.reasoning.or(base.reasoning),
            tools: self.tools.or(base.tools),
            vision: self.vision.or(base.vision),
        }
    }
}

/// Wire protocol spoken by a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    /// `POST {base}/chat/completions`, Bearer auth.
    #[serde(rename = "openai_chat")]
    OpenAiChat,
    /// `POST {base}/messages`, `x-api-key` auth.
    #[serde(rename = "messages_api")]
    MessagesApi,
    /// `POST {base}/models/{model}:generateContent`, `x-goog-api-key` auth.
    #[serde(rename = "generate_content_api")]
    GenerateContentApi,
}

/// One provider: endpoint, key source and declared behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDef {
    pub id: String,
    /// Name the owner gave this account.
    pub display_name: Option<String>,
    pub dialect: Dialect,
    pub base_url: String,
    /// Env var name holding the key; `None` for keyless providers.
    pub api_key_env: Option<String>,
    pub flags: BehaviorFlags,
    pub retry: RetryPolicy,
    pub output_limit_param: Option<String>,
    pub omit_output_limit_for_reasoning: bool,
    /// A disabled provider is never routed and requires no key.
    pub enabled: bool,
}

/// What a model costs, in dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    /// Input that the provider had in its cache; the full input price when it says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input: Option<f64>,
    pub output: f64,
}

impl Price {
    /// Dollars for one call. `cached` tokens are part of `input`.
    #[must_use]
    pub fn cost(&self, input: u64, cached: u64, output: u64) -> f64 {
        let cached = cached.min(input);
        ((input - cached) as f64 * self.input
            + cached as f64 * self.cached_input.unwrap_or(self.input)
            + output as f64 * self.output)
            / 1e6
    }
}

/// Overrides allowed on a model or a route.
#[derive(Debug, Clone, Default, PartialEq)]
struct Overrides {
    nested_reasoning: Option<bool>,
    response_format: Option<bool>,
    named_tool_choice: Option<bool>,
    parallel_tool_calls: Option<bool>,
    output_limit_param: Option<String>,
    max_output: Option<u32>,
    context_window: Option<u64>,
    price: Option<Price>,
    efforts: Option<Vec<String>>,
    capabilities: Capabilities,
}

/// One route of an alias.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteDef {
    pub provider: String,
    pub model: String,
    overrides: Overrides,
}

/// Immutable model alias.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelDef {
    pub alias: String,
    pub display_name: String,
    /// Identity declared by the owner; part of the lock fingerprint.
    pub family: Option<String>,
    pub floating: bool,
    pub retired_message: Option<String>,
    pub routes: Vec<RouteDef>,
    overrides: Overrides,
}

impl ModelDef {
    /// `true` when the alias no longer accepts new requests.
    #[must_use]
    pub const fn retired(&self) -> bool {
        self.retired_message.is_some()
    }
}

/// Fully resolved route: provider settings with model and route overrides applied.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedRoute {
    pub alias: String,
    pub route_index: usize,
    pub provider: String,
    pub upstream_model: String,
    pub dialect: Dialect,
    pub base_url: String,
    pub api_key_env: Option<String>,
    pub flags: BehaviorFlags,
    pub retry: RetryPolicy,
    pub output_limit_param: Option<String>,
    pub omit_output_limit_for_reasoning: bool,
    pub max_output: Option<u32>,
    pub context_window: Option<u64>,
    pub price: Option<Price>,
    pub efforts: Option<Vec<String>>,
    pub capabilities: Capabilities,
    pub display_name: String,
}

/// Validated registry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Registry {
    providers: BTreeMap<String, ProviderDef>,
    models: BTreeMap<String, ModelDef>,
}

// ---------------------------------------------------------------- raw TOML shapes

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawRetry {
    max_retries: Option<u32>,
    backoff_base_ms: Option<u64>,
    honor_x_should_retry: Option<bool>,
    honor_retry_after: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawProvider {
    display_name: Option<String>,
    dialect: Option<Dialect>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    keyless: Option<bool>,
    api_key: Option<Value>,
    nested_reasoning: Option<bool>,
    response_format: Option<bool>,
    named_tool_choice: Option<bool>,
    parallel_tool_calls: Option<bool>,
    output_limit_param: Option<String>,
    omit_output_limit_for_reasoning: Option<bool>,
    enabled: Option<bool>,
    retry: Option<RawRetry>,
}

/// Fields shared by `[models.*]` and its routes (`dialect`/`base_url`/`api_key_env` are only
/// declared to be rejected with a precise path).
#[derive(Deserialize, Default)]
struct RawOverrides {
    nested_reasoning: Option<bool>,
    response_format: Option<bool>,
    named_tool_choice: Option<bool>,
    parallel_tool_calls: Option<bool>,
    output_limit_param: Option<String>,
    max_output: Option<u32>,
    context_window: Option<u64>,
    price: Option<Price>,
    efforts: Option<Vec<String>>,
    capabilities: Option<Capabilities>,
    dialect: Option<Value>,
    base_url: Option<Value>,
    api_key_env: Option<Value>,
    api_key: Option<Value>,
    #[serde(flatten)]
    unknown: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawRoute {
    provider: String,
    model: String,
    #[serde(flatten)]
    over: RawOverrides,
}

#[derive(Deserialize, Default)]
struct RawModel {
    display_name: Option<String>,
    family: Option<String>,
    #[serde(default)]
    floating: bool,
    #[serde(default)]
    retired: bool,
    retired_message: Option<String>,
    #[serde(default)]
    routes: Vec<RawRoute>,
    #[serde(flatten)]
    over: RawOverrides,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDefaults {
    provider: Option<RawProvider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    schema: Option<u32>,
    #[serde(default)]
    defaults: RawDefaults,
    #[serde(default)]
    providers: BTreeMap<String, RawProvider>,
    #[serde(default)]
    models: BTreeMap<String, RawModel>,
}

fn alias_charset_ok(alias: &str) -> bool {
    let mut chars = alias.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn forbidden_override(over: &RawOverrides, path: &str) -> Result<(), RegistryError> {
    if over.api_key.is_some() {
        return Err(RegistryError::LiteralKey {
            path: format!("{path}.api_key"),
        });
    }
    if let Some(key) = over.unknown.keys().next() {
        return Err(RegistryError::Parse {
            detail: format!("unknown field '{path}.{key}'"),
        });
    }
    for (name, set) in [
        ("dialect", over.dialect.is_some()),
        ("base_url", over.base_url.is_some()),
        ("api_key_env", over.api_key_env.is_some()),
    ] {
        if set {
            return Err(RegistryError::OverrideNotAllowed {
                path: format!("{path}.{name}"),
            });
        }
    }
    Ok(())
}

fn to_overrides(over: RawOverrides) -> Overrides {
    Overrides {
        nested_reasoning: over.nested_reasoning,
        response_format: over.response_format,
        named_tool_choice: over.named_tool_choice,
        parallel_tool_calls: over.parallel_tool_calls,
        output_limit_param: over.output_limit_param,
        max_output: over.max_output,
        context_window: over.context_window,
        price: over.price,
        efforts: over.efforts,
        capabilities: over.capabilities.unwrap_or_default(),
    }
}

/// Maps a TOML parse failure inside a `[models.*]` header to `duplicate_alias`.
fn parse_error(src: &str, err: &toml::de::Error) -> RegistryError {
    let msg = err.message();
    if msg.contains("duplicate key")
        && let Some(span) = err.span()
        && let Some(line) = src.get(..span.start).and_then(|head| head.lines().last())
        && let Some(rest) = line.trim_start().strip_prefix("[models.")
    {
        let alias = rest.trim_end_matches(']').trim_matches('"').to_owned();
        return RegistryError::DuplicateAlias { alias };
    }
    RegistryError::Parse {
        detail: err.to_string(),
    }
}

fn build_provider(
    id: &str,
    raw: RawProvider,
    defaults: &RawProvider,
) -> Result<ProviderDef, RegistryError> {
    if raw.api_key.is_some() {
        return Err(RegistryError::LiteralKey {
            path: format!("providers.{id}.api_key"),
        });
    }
    let missing = |field: &'static str| RegistryError::MissingRequiredProviderField {
        provider: id.to_owned(),
        field,
    };
    let dialect = raw.dialect.ok_or_else(|| missing("dialect"))?;
    let base_url = raw
        .base_url
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| missing("base_url"))?;
    let keyless = raw.keyless.unwrap_or(false);
    let api_key_env = match (keyless, raw.api_key_env.filter(|s| !s.trim().is_empty())) {
        (true, _) => None,
        (false, Some(env)) => Some(env),
        (false, None) => return Err(missing("api_key_env")),
    };
    let flag = |own: Option<bool>, dflt: Option<bool>, name: &'static str| {
        own.or(dflt).ok_or_else(|| missing(name))
    };
    let flags = BehaviorFlags {
        nested_reasoning: flag(
            raw.nested_reasoning,
            defaults.nested_reasoning,
            "nested_reasoning",
        )?,
        response_format: flag(
            raw.response_format,
            defaults.response_format,
            "response_format",
        )?,
        named_tool_choice: flag(
            raw.named_tool_choice,
            defaults.named_tool_choice,
            "named_tool_choice",
        )?,
        parallel_tool_calls: flag(
            raw.parallel_tool_calls,
            defaults.parallel_tool_calls,
            "parallel_tool_calls",
        )?,
    };
    let own = raw.retry.unwrap_or_default();
    let dflt = defaults.retry.as_ref();
    let retry = RetryPolicy {
        max_retries: own
            .max_retries
            .or(dflt.and_then(|d| d.max_retries))
            .ok_or_else(|| missing("retry.max_retries"))?,
        backoff_base_ms: own
            .backoff_base_ms
            .or(dflt.and_then(|d| d.backoff_base_ms))
            .ok_or_else(|| missing("retry.backoff_base_ms"))?,
        honor_x_should_retry: own
            .honor_x_should_retry
            .or(dflt.and_then(|d| d.honor_x_should_retry))
            .ok_or_else(|| missing("retry.honor_x_should_retry"))?,
        honor_retry_after: own
            .honor_retry_after
            .or(dflt.and_then(|d| d.honor_retry_after))
            .ok_or_else(|| missing("retry.honor_retry_after"))?,
    };
    Ok(ProviderDef {
        id: id.to_owned(),
        display_name: raw.display_name.filter(|n| !n.trim().is_empty()),
        dialect,
        base_url,
        api_key_env,
        flags,
        retry,
        output_limit_param: raw
            .output_limit_param
            .or_else(|| defaults.output_limit_param.clone()),
        omit_output_limit_for_reasoning: raw
            .omit_output_limit_for_reasoning
            .or(defaults.omit_output_limit_for_reasoning)
            .unwrap_or(false),
        enabled: raw.enabled.unwrap_or(true),
    })
}

fn build_model(
    alias: &str,
    raw: RawModel,
    providers: &BTreeMap<String, ProviderDef>,
) -> Result<ModelDef, RegistryError> {
    if !alias_charset_ok(alias) {
        return Err(RegistryError::BadAliasCharset {
            alias: alias.to_owned(),
        });
    }
    let path = format!("models.{alias}");
    forbidden_override(&raw.over, &path)?;
    if raw.retired
        && raw
            .retired_message
            .as_deref()
            .is_none_or(|m| m.trim().is_empty())
    {
        return Err(RegistryError::RetiredWithoutMessage {
            alias: alias.to_owned(),
        });
    }
    if alias.ends_with("-latest") && !raw.floating {
        return Err(RegistryError::FloatingUnmarked {
            alias: alias.to_owned(),
        });
    }
    if raw.routes.is_empty() {
        return Err(RegistryError::EmptyRoutes {
            alias: alias.to_owned(),
        });
    }
    let mut routes = Vec::with_capacity(raw.routes.len());
    for (idx, r) in raw.routes.into_iter().enumerate() {
        forbidden_override(&r.over, &format!("{path}.routes[{idx}]"))?;
        if !providers.contains_key(&r.provider) {
            return Err(RegistryError::UnknownProvider {
                alias: alias.to_owned(),
                route: idx,
                provider: r.provider,
            });
        }
        routes.push(RouteDef {
            provider: r.provider,
            model: r.model,
            overrides: to_overrides(r.over),
        });
    }
    Ok(ModelDef {
        alias: alias.to_owned(),
        display_name: raw.display_name.unwrap_or_else(|| alias.to_owned()),
        family: raw.family,
        floating: raw.floating,
        retired_message: raw.retired.then(|| raw.retired_message.unwrap_or_default()),
        routes,
        overrides: to_overrides(raw.over),
    })
}

impl Registry {
    /// Parses and structurally validates a `models.toml` document (no env or lock checks).
    ///
    /// # Errors
    /// Returns the first [`RegistryError`] found.
    pub fn parse(src: &str) -> Result<Self, RegistryError> {
        let raw: RawFile = toml::from_str(src).map_err(|e| parse_error(src, &e))?;
        if let Some(found) = raw.schema.filter(|s| *s != SCHEMA_VERSION) {
            return Err(RegistryError::UnsupportedSchema { found });
        }
        let defaults = raw.defaults.provider.unwrap_or_default();
        for (name, set) in [
            ("dialect", defaults.dialect.is_some()),
            ("base_url", defaults.base_url.is_some()),
            ("api_key_env", defaults.api_key_env.is_some()),
        ] {
            if set {
                return Err(RegistryError::OverrideNotAllowed {
                    path: format!("defaults.provider.{name}"),
                });
            }
        }
        let mut providers = BTreeMap::new();
        for (id, p) in raw.providers {
            providers.insert(id.clone(), build_provider(&id, p, &defaults)?);
        }
        let mut models = BTreeMap::new();
        let mut display_names = BTreeSet::new();
        for (alias, m) in raw.models {
            let def = build_model(&alias, m, &providers)?;
            if !def.retired() && !display_names.insert(def.display_name.to_lowercase()) {
                return Err(RegistryError::DuplicateAlias {
                    alias: def.display_name,
                });
            }
            models.insert(alias, def);
        }
        Ok(Self { providers, models })
    }

    /// Fails with `missing_key_env` for every non-keyless provider used by a live alias that
    /// has no key. `has_key(provider_id, env_name)` consults env and secrets.
    ///
    /// # Errors
    /// [`RegistryError::MissingKeyEnv`] naming the env var (never a value).
    pub fn check_keys(&self, has_key: &dyn Fn(&str, &str) -> bool) -> Result<(), RegistryError> {
        let used: BTreeSet<&str> = self
            .models
            .values()
            .filter(|m| !m.retired())
            .flat_map(|m| m.routes.iter().map(|r| r.provider.as_str()))
            .collect();
        for id in used {
            let p = &self.providers[id];
            if !p.enabled {
                continue;
            }
            if let Some(env) = &p.api_key_env
                && !has_key(id, env)
            {
                return Err(RegistryError::MissingKeyEnv {
                    provider: id.to_owned(),
                    env: env.clone(),
                });
            }
        }
        Ok(())
    }

    /// Checks alias immutability against the committed lock.
    ///
    /// # Errors
    /// [`RegistryError::RenamedOrRedefinedAlias`] for a removed alias or a changed identity.
    pub fn check_lock(&self, lock: &RegistryLock) -> Result<(), RegistryError> {
        for (alias, fingerprint) in &lock.aliases {
            let Some(model) = self.models.get(alias) else {
                return Err(RegistryError::RenamedOrRedefinedAlias {
                    alias: alias.clone(),
                    why: "was removed from the registry",
                });
            };
            if &model.fingerprint() != fingerprint {
                return Err(RegistryError::RenamedOrRedefinedAlias {
                    alias: alias.clone(),
                    why: "changed identity (family/floating)",
                });
            }
        }
        Ok(())
    }

    /// Reads, parses and validates `path`; the sibling `models.lock` is enforced when present.
    ///
    /// # Errors
    /// Any [`RegistryError`], including I/O failures reported as `parse`.
    pub fn load(path: &Path, has_key: &dyn Fn(&str, &str) -> bool) -> Result<Self, RegistryError> {
        let read = |p: &Path| {
            std::fs::read_to_string(p).map_err(|e| RegistryError::Parse {
                detail: format!("cannot read {}: {e}", p.display()),
            })
        };
        let registry = Self::parse(&read(path)?)?;
        registry.check_keys(has_key)?;
        let lock_path = path.with_file_name("models.lock");
        if lock_path.exists() {
            registry.check_lock(&RegistryLock::parse(&read(&lock_path)?)?)?;
        }
        Ok(registry)
    }

    /// Aliases in order, retired ones included.
    pub fn aliases(&self) -> impl Iterator<Item = &ModelDef> {
        self.models.values()
    }

    /// The model definition for `alias`.
    #[must_use]
    pub fn model(&self, alias: &str) -> Option<&ModelDef> {
        self.models.get(alias)
    }

    /// Aliases `next` adds and aliases it newly retires, relative to `self`.
    #[must_use]
    pub fn diff(&self, next: &Registry) -> ReloadReport {
        ReloadReport {
            added: next
                .models
                .keys()
                .filter(|a| !self.models.contains_key(*a))
                .cloned()
                .collect(),
            retired: next
                .models
                .values()
                .filter(|m| {
                    m.retired() && self.models.get(&m.alias).is_some_and(|old| !old.retired())
                })
                .map(|m| m.alias.clone())
                .collect(),
        }
    }

    /// Providers in id order.
    pub fn providers(&self) -> impl Iterator<Item = &ProviderDef> {
        self.providers.values()
    }

    /// The provider definition for `id`.
    #[must_use]
    pub fn provider(&self, id: &str) -> Option<&ProviderDef> {
        self.providers.get(id)
    }

    /// Pure resolution of route `route_idx` of `alias` (route > model > provider).
    ///
    /// # Errors
    /// `unknown_alias` for a missing alias or route index, `retired_alias` with the message,
    /// `provider_disabled` when the route's provider has `enabled = false`.
    pub fn resolve_route(
        &self,
        alias: &str,
        route_idx: usize,
    ) -> Result<ResolvedRoute, RegistryError> {
        let unknown = || RegistryError::UnknownAlias {
            alias: alias.to_owned(),
        };
        let model = self.models.get(alias).ok_or_else(unknown)?;
        if let Some(message) = &model.retired_message {
            return Err(RegistryError::RetiredAlias {
                alias: alias.to_owned(),
                message: message.clone(),
            });
        }
        let route = model.routes.get(route_idx).ok_or_else(unknown)?;
        let p = &self.providers[&route.provider];
        if !p.enabled {
            return Err(RegistryError::ProviderDisabled {
                provider: p.id.clone(),
            });
        }
        let (r, m) = (&route.overrides, &model.overrides);
        Ok(ResolvedRoute {
            alias: alias.to_owned(),
            route_index: route_idx,
            provider: p.id.clone(),
            upstream_model: route.model.clone(),
            dialect: p.dialect,
            base_url: p.base_url.clone(),
            api_key_env: p.api_key_env.clone(),
            flags: BehaviorFlags {
                nested_reasoning: r
                    .nested_reasoning
                    .or(m.nested_reasoning)
                    .unwrap_or(p.flags.nested_reasoning),
                response_format: r
                    .response_format
                    .or(m.response_format)
                    .unwrap_or(p.flags.response_format),
                named_tool_choice: r
                    .named_tool_choice
                    .or(m.named_tool_choice)
                    .unwrap_or(p.flags.named_tool_choice),
                parallel_tool_calls: r
                    .parallel_tool_calls
                    .or(m.parallel_tool_calls)
                    .unwrap_or(p.flags.parallel_tool_calls),
            },
            retry: p.retry.clone(),
            output_limit_param: r
                .output_limit_param
                .clone()
                .or_else(|| m.output_limit_param.clone())
                .or_else(|| p.output_limit_param.clone()),
            omit_output_limit_for_reasoning: p.omit_output_limit_for_reasoning,
            max_output: r.max_output.or(m.max_output),
            context_window: r.context_window.or(m.context_window),
            price: r.price.or(m.price),
            efforts: r.efforts.clone().or_else(|| m.efforts.clone()),
            capabilities: r.capabilities.over(m.capabilities),
            display_name: model.display_name.clone(),
        })
    }
}

impl ModelDef {
    fn fingerprint(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(self.alias.as_bytes());
        h.update(&[0]);
        h.update(self.family.as_deref().unwrap_or("").as_bytes());
        h.update(&[0, u8::from(self.floating)]);
        h.finalize().to_hex().to_string()
    }
}

// ---------------------------------------------------------------- lock

/// Committed identity fingerprints (`models.lock`): `[aliases] "<alias>" = "<hex>"`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryLock {
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
}

impl RegistryLock {
    /// Parses a lock document.
    ///
    /// # Errors
    /// `parse` when the document is not a valid lock.
    pub fn parse(src: &str) -> Result<Self, RegistryError> {
        toml::from_str(src).map_err(|e| RegistryError::Parse {
            detail: format!("models.lock: {e}"),
        })
    }

    /// Lock content for every alias of `registry`.
    #[must_use]
    pub fn from_registry(registry: &Registry) -> Self {
        Self {
            aliases: registry
                .models
                .values()
                .map(|m| (m.alias.clone(), m.fingerprint()))
                .collect(),
        }
    }

    /// Serializes to TOML.
    #[must_use]
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }
}

// ---------------------------------------------------------------- live handle

/// Alias changes introduced by a reload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReloadReport {
    pub added: Vec<String>,
    pub retired: Vec<String>,
}

/// Shared registry snapshot holder. Readers keep the `Arc` they took, so a reload never
/// changes a turn in flight.
#[derive(Debug, Default)]
pub struct RegistryHandle {
    current: RwLock<Arc<Registry>>,
}

impl RegistryHandle {
    /// Wraps `registry` as the active snapshot.
    #[must_use]
    pub fn new(registry: Registry) -> Self {
        Self {
            current: RwLock::new(Arc::new(registry)),
        }
    }

    /// The active snapshot.
    #[must_use]
    pub fn snapshot(&self) -> Arc<Registry> {
        Arc::clone(
            &self
                .current
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Builds and validates the registry at `path`, then swaps it in atomically. On any
    /// error the previous registry stays active.
    ///
    /// # Errors
    /// The [`RegistryError`] that rejected the new registry.
    pub fn reload(
        &self,
        path: &Path,
        has_key: &dyn Fn(&str, &str) -> bool,
    ) -> Result<ReloadReport, RegistryError> {
        let next = Registry::load(path, has_key)?;
        let mut slot = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let report = slot.diff(&next);
        *slot = Arc::new(next);
        Ok(report)
    }
}

/// Request model name that selects route `idx` of `alias` (`alias` for route 0, otherwise
/// `alias#idx`). `#` is outside the alias charset, so the form is unambiguous.
#[must_use]
pub fn route_model_name(alias: &str, idx: usize) -> String {
    if idx == 0 {
        alias.to_owned()
    } else {
        format!("{alias}#{idx}")
    }
}

/// Inverse of [`route_model_name`].
#[must_use]
pub fn parse_route_model_name(name: &str) -> (&str, usize) {
    name.split_once('#')
        .and_then(|(alias, idx)| idx.parse().ok().map(|i| (alias, i)))
        .unwrap_or((name, 0))
}
