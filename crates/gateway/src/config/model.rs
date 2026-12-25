//! `[model]` and `[registry]` sections, and the removed `[providers]` / `[models]` formats.

use super::*;

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawModel {
    provider: Removed,
    model: Removed,
    provider_options: Removed,
    fallback: Removed,
    preferences: Removed,
    purposes: Option<Entries<RawPurpose>>,
    prices: Option<Entries<RawPrice>>,
    alias: Option<String>,
    daily_token_budget: Option<i64>,
    max_output_tokens: Option<i64>,
    temperature: Option<f64>,
    reasoning_effort: Option<String>,
    output_limit_param: Option<String>,
    output_limits: Option<RawOutputLimits>,
    extra_headers: Option<Entries<String>>,
    usage_paths: Option<RawUsagePaths>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawPurpose {
    provider: Removed,
    model: Removed,
    alias: Option<String>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawPrice {
    input_per_mtok: Option<f64>,
    output_per_mtok: Option<f64>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawOutputLimits {
    reason: Option<i64>,
    classify: Option<i64>,
    consolidate: Option<i64>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawUsagePaths {
    input_tokens: Option<String>,
    output_tokens: Option<String>,
    cached_tokens: Option<String>,
    reasoning_tokens: Option<String>,
    total_tokens: Option<String>,
    cost: Option<String>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawRegistry {
    path: Option<String>,
    fallback: Option<RawFallback>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawFallback {
    failure_threshold: Option<i64>,
    cooldown_secs: Option<i64>,
    backoff_base_ms: Option<i64>,
    max_retries: Option<i64>,
}

pub(super) fn validate_model_sections(
    models: Removed,
    providers: Removed,
    model: Option<RawModel>,
    registry: Option<RawRegistry>,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if models.is_some() {
        return Err(removed(
            "models",
            "model preferences were removed; the registry declares efforts",
        ));
    }
    if providers.is_some() {
        return Err(removed(
            "providers",
            "declare providers in the registry (models.toml); keys stay in secrets.toml [providers.<id>] api_key",
        ));
    }
    if let Some(model) = model {
        validate_model(model, &mut cfg.model)?;
    }
    if let Some(registry) = registry {
        validate_registry(registry, &mut cfg.registry)?;
    }
    Ok(())
}

fn removed(key: &str, replacement: &'static str) -> ConfigError {
    ConfigError::RemovedKey {
        key: key.to_owned(),
        replacement,
    }
}

fn validate_model(raw: RawModel, model: &mut ModelConfig) -> Result<(), ConfigError> {
    for (present, legacy, replacement) in [
        (
            raw.provider.is_some(),
            "provider",
            "pick providers in the registry; select a model with [model] alias",
        ),
        (
            raw.model.is_some(),
            "model",
            "use [model] alias = \"<alias>\"",
        ),
        (
            raw.provider_options.is_some(),
            "provider_options",
            "set base_url on the registry provider",
        ),
        (
            raw.fallback.is_some(),
            "fallback",
            "order the alias routes in the registry; policy lives in [registry.fallback]",
        ),
        (
            raw.preferences.is_some(),
            "preferences",
            "model preferences were removed; the registry declares efforts",
        ),
    ] {
        if present {
            return Err(removed(&format!("model.{legacy}"), replacement));
        }
    }
    for (name, purpose) in raw.purposes.map(|p| p.0).unwrap_or_default() {
        let key = format!("model.purposes.{name}");
        if !matches!(name.as_str(), "reason" | "classify" | "consolidate") {
            return Err(ConfigError::InvalidValue {
                key,
                value: name,
                expected: "purpose 'reason', 'classify' or 'consolidate'",
            });
        }
        for (present, legacy) in [
            (purpose.provider.is_some(), "provider"),
            (purpose.model.is_some(), "model"),
        ] {
            if present {
                return Err(removed(
                    &format!("{key}.{legacy}"),
                    "use [model.purposes.<purpose>] alias = \"<alias>\"",
                ));
            }
        }
        let alias = purpose
            .alias
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty())
            .ok_or_else(|| ConfigError::InvalidValue {
                key: format!("{key}.alias"),
                value: String::new(),
                expected: "non-empty model alias",
            })?;
        model
            .purposes
            .insert(name, PurposeModelConfig { model: alias });
    }
    for (name, price) in raw.prices.map(|p| p.0).unwrap_or_default() {
        let check = |v: Option<f64>| -> Result<f64, ConfigError> {
            let v = v.unwrap_or(0.0);
            if !v.is_finite() || v < 0.0 {
                return Err(ConfigError::OutOfRange {
                    key: "model.prices",
                    value: v.to_string(),
                    range: ">= 0",
                });
            }
            Ok(v)
        };
        let input_per_mtok = check(price.input_per_mtok)?;
        let output_per_mtok = check(price.output_per_mtok)?;
        model.prices.insert(
            name,
            Price {
                input: input_per_mtok,
                cached_input: None,
                output: output_per_mtok,
            },
        );
    }
    if let Some(alias) = raw.alias {
        if alias.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "model.alias".to_owned(),
                value: alias,
                expected: "non-empty model alias",
            });
        }
        model.model = alias.trim().to_owned();
    }
    if let Some(budget) = raw.daily_token_budget {
        model.daily_token_budget = Some(check_u64_range(
            "model.daily_token_budget",
            budget,
            1,
            100_000_000,
            "1..=100000000",
        )?);
    }
    if let Some(max_tok) = raw.max_output_tokens {
        let v = check_u64_range(
            "model.max_output_tokens",
            max_tok,
            1,
            1_000_000,
            "1..=1000000",
        )?;
        model.max_output_tokens = Some(v as u32);
    }
    if let Some(temp) = raw.temperature {
        if !temp.is_finite() || !(0.0..=2.0).contains(&temp) {
            return Err(ConfigError::OutOfRange {
                key: "model.temperature",
                value: temp.to_string(),
                range: "0.0..=2.0",
            });
        }
        model.temperature = Some(temp as f32);
    }
    if let Some(effort_raw) = raw.reasoning_effort {
        let trimmed = effort_raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            model.reasoning_effort = None;
        } else {
            let parsed = trimmed
                .parse::<monoharness_reason::ReasoningEffort>()
                .map_err(|_| ConfigError::InvalidValue {
                    key: "model.reasoning_effort".to_owned(),
                    value: effort_raw.clone(),
                    expected: "auto | off | minimal | low | medium | high | xhigh | max",
                })?;
            model.reasoning_effort = Some(parsed);
        }
    }
    if let Some(param) = raw.output_limit_param {
        if param.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "model.output_limit_param".to_owned(),
                value: param,
                expected: "non-empty parameter name",
            });
        }
        model.output_limit_param = param.trim().to_owned();
    }
    if let Some(limits) = raw.output_limits {
        let out = &mut model.output_limits;
        for (v, key, field) in [
            (limits.reason, "model.output_limits.reason", &mut out.reason),
            (
                limits.classify,
                "model.output_limits.classify",
                &mut out.classify,
            ),
            (
                limits.consolidate,
                "model.output_limits.consolidate",
                &mut out.consolidate,
            ),
        ] {
            if let Some(v) = v {
                *field = check_u64_range(key, v, 1, 1_000_000, "1..=1000000")? as u32;
            }
        }
    }
    for (k, val) in raw.extra_headers.map(|h| h.0).unwrap_or_default() {
        let valid_name = monoharness_reason::validate_extra_header_name(&k).map_err(|_| {
            ConfigError::InvalidValue {
                key: format!("model.extra_headers.{k}"),
                value: k.clone(),
                expected: "non-protocol HTTP header name (cannot override Authorization, Content-Type, Content-Length, or Host)",
            }
        })?;
        model.extra_headers.push((valid_name, val));
    }
    if let Some(paths) = raw.usage_paths {
        let up = &mut model.usage_paths;
        for (v, field) in [
            (paths.input_tokens, &mut up.input_tokens),
            (paths.output_tokens, &mut up.output_tokens),
            (paths.cached_tokens, &mut up.cached_tokens),
            (paths.reasoning_tokens, &mut up.reasoning_tokens),
            (paths.total_tokens, &mut up.total_tokens),
        ] {
            if let Some(v) = v {
                *field = v;
            }
        }
        if let Some(v) = paths.cost {
            up.cost = if v.trim().is_empty() { None } else { Some(v) };
        }
    }
    Ok(())
}

fn validate_registry(raw: RawRegistry, registry: &mut RegistryConfig) -> Result<(), ConfigError> {
    if let Some(path) = raw.path {
        let path = path.trim();
        registry.path = (!path.is_empty()).then(|| PathBuf::from(path));
    }
    let Some(fb_raw) = raw.fallback else {
        return Ok(());
    };
    let fb = &mut registry.fallback;
    if let Some(v) = fb_raw.failure_threshold {
        fb.failure_threshold =
            check_u64_range("registry.fallback.failure_threshold", v, 1, 100, "1..=100")? as u32;
    }
    if let Some(v) = fb_raw.cooldown_secs {
        fb.cooldown_secs =
            check_u64_range("registry.fallback.cooldown_secs", v, 1, 86_400, "1..=86400")?;
    }
    if let Some(v) = fb_raw.backoff_base_ms {
        fb.backoff_base_ms = check_u64_range(
            "registry.fallback.backoff_base_ms",
            v,
            0,
            60_000,
            "0..=60000",
        )?;
    }
    if let Some(v) = fb_raw.max_retries {
        fb.max_retries =
            check_u64_range("registry.fallback.max_retries", v, 0, 10, "0..=10")? as u32;
    }
    Ok(())
}
