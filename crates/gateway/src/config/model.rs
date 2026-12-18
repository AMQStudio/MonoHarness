//! `[providers]` and `[model]` TOML section parsers.

use toml_edit::Table;

use super::*;

pub(super) fn parse_providers_and_model_sections(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if root.contains_key("models") {
        return Err(removed(
            "models",
            "model preferences were removed; the registry declares efforts",
        ));
    }
    parse_providers_section(root, cfg)?;
    parse_model_section(root, cfg)?;
    parse_registry_section(root, cfg)?;
    Ok(())
}

fn parse_providers_section(root: &Table, _cfg: &mut GatewayConfig) -> Result<(), ConfigError> {
    if root.contains_key("providers") {
        return Err(removed(
            "providers",
            "declare providers in the registry (models.toml); keys stay in secrets.toml [providers.<id>] api_key",
        ));
    }
    Ok(())
}

fn parse_model_purposes(
    model_tbl: &dyn TableLike,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(purposes) = get_opt_table(model_tbl, "purposes")? {
        for (name, item) in purposes.iter() {
            let key = format!("model.purposes.{name}");
            if !matches!(name, "reason" | "classify" | "consolidate") {
                return Err(ConfigError::InvalidValue {
                    key,
                    value: name.to_owned(),
                    expected: "purpose 'reason', 'classify' or 'consolidate'",
                });
            }
            let tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: key.clone(),
                    expected: "table",
                })?;
            for legacy in ["provider", "model"] {
                if tbl.contains_key(legacy) {
                    return Err(removed(
                        &format!("{key}.{legacy}"),
                        "use [model.purposes.<purpose>] alias = \"<alias>\"",
                    ));
                }
            }
            let model = get_opt_str(tbl, "alias", &format!("{key}.alias"))?
                .map(|m| m.trim().to_owned())
                .filter(|m| !m.is_empty())
                .ok_or_else(|| ConfigError::InvalidValue {
                    key: format!("{key}.alias"),
                    value: String::new(),
                    expected: "non-empty model alias",
                })?;
            cfg.model
                .purposes
                .insert(name.to_owned(), PurposeModelConfig { model });
        }
    }
    Ok(())
}

fn parse_model_prices(
    model_tbl: &dyn TableLike,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(prices) = get_opt_table(model_tbl, "prices")? {
        for (name, item) in prices.iter() {
            let key = format!("model.prices.{name}");
            let tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: key.clone(),
                    expected: "table",
                })?;
            let price = |field: &str| -> Result<f64, ConfigError> {
                let full = format!("{key}.{field}");
                let v = get_opt_f64(tbl, field, &full)?.unwrap_or(0.0);
                if !v.is_finite() || v < 0.0 {
                    return Err(ConfigError::OutOfRange {
                        key: "model.prices",
                        value: v.to_string(),
                        range: ">= 0",
                    });
                }
                Ok(v)
            };
            let input_per_mtok = price("input_per_mtok")?;
            let output_per_mtok = price("output_per_mtok")?;
            cfg.model.prices.insert(
                name.to_owned(),
                ModelPrice {
                    input_per_mtok,
                    output_per_mtok,
                },
            );
        }
    }
    Ok(())
}

fn parse_model_usage_paths(
    model_tbl: &dyn TableLike,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(up_tbl) = get_opt_table(model_tbl, "usage_paths")? {
        if let Some(v) = get_opt_str(up_tbl, "input_tokens", "model.usage_paths.input_tokens")? {
            cfg.model.usage_paths.input_tokens = v;
        }
        if let Some(v) = get_opt_str(up_tbl, "output_tokens", "model.usage_paths.output_tokens")? {
            cfg.model.usage_paths.output_tokens = v;
        }
        if let Some(v) = get_opt_str(up_tbl, "cached_tokens", "model.usage_paths.cached_tokens")? {
            cfg.model.usage_paths.cached_tokens = v;
        }
        if let Some(v) = get_opt_str(
            up_tbl,
            "reasoning_tokens",
            "model.usage_paths.reasoning_tokens",
        )? {
            cfg.model.usage_paths.reasoning_tokens = v;
        }
        if let Some(v) = get_opt_str(up_tbl, "total_tokens", "model.usage_paths.total_tokens")? {
            cfg.model.usage_paths.total_tokens = v;
        }
        if let Some(v) = get_opt_str(up_tbl, "cost", "model.usage_paths.cost")? {
            cfg.model.usage_paths.cost = if v.trim().is_empty() { None } else { Some(v) };
        }
    }
    Ok(())
}

fn parse_registry_fallback(
    reg_tbl: &dyn TableLike,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    let Some(fb_tbl) = get_opt_table(reg_tbl, "fallback")? else {
        return Ok(());
    };
    let fb = &mut cfg.registry.fallback;
    if let Some(v) = get_opt_i64(
        fb_tbl,
        "failure_threshold",
        "registry.fallback.failure_threshold",
    )? {
        fb.failure_threshold =
            check_u64_range("registry.fallback.failure_threshold", v, 1, 100, "1..=100")? as u32;
    }
    if let Some(v) = get_opt_i64(fb_tbl, "cooldown_secs", "registry.fallback.cooldown_secs")? {
        fb.cooldown_secs =
            check_u64_range("registry.fallback.cooldown_secs", v, 1, 86_400, "1..=86400")?;
    }
    if let Some(v) = get_opt_i64(
        fb_tbl,
        "backoff_base_ms",
        "registry.fallback.backoff_base_ms",
    )? {
        fb.backoff_base_ms = check_u64_range(
            "registry.fallback.backoff_base_ms",
            v,
            0,
            60_000,
            "0..=60000",
        )?;
    }
    if let Some(v) = get_opt_i64(fb_tbl, "max_retries", "registry.fallback.max_retries")? {
        fb.max_retries =
            check_u64_range("registry.fallback.max_retries", v, 0, 10, "0..=10")? as u32;
    }
    Ok(())
}

fn parse_registry_section(root: &Table, cfg: &mut GatewayConfig) -> Result<(), ConfigError> {
    let Some(reg_tbl) = get_opt_table(root, "registry")? else {
        return Ok(());
    };
    if let Some(path) = get_opt_str(reg_tbl, "path", "registry.path")? {
        let path = path.trim();
        cfg.registry.path = (!path.is_empty()).then(|| PathBuf::from(path));
    }
    parse_registry_fallback(reg_tbl, cfg)
}

fn removed(key: &str, replacement: &'static str) -> ConfigError {
    ConfigError::RemovedKey {
        key: key.to_owned(),
        replacement,
    }
}

fn parse_model_section(root: &Table, cfg: &mut GatewayConfig) -> Result<(), ConfigError> {
    if let Some(model_tbl) = get_opt_table(root, "model")? {
        for (legacy, replacement) in [
            (
                "provider",
                "pick providers in the registry; select a model with [model] alias",
            ),
            ("model", "use [model] alias = \"<alias>\""),
            ("provider_options", "set base_url on the registry provider"),
            (
                "fallback",
                "order the alias routes in the registry; policy lives in [registry.fallback]",
            ),
            (
                "preferences",
                "model preferences were removed; the registry declares efforts",
            ),
        ] {
            if model_tbl.contains_key(legacy) {
                return Err(removed(&format!("model.{legacy}"), replacement));
            }
        }
        parse_model_purposes(model_tbl, cfg)?;
        parse_model_prices(model_tbl, cfg)?;
        if let Some(alias) = get_opt_str(model_tbl, "alias", "model.alias")? {
            if alias.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "model.alias".to_owned(),
                    value: alias,
                    expected: "non-empty model alias",
                });
            }
            cfg.model.model = alias.trim().to_owned();
        }
        if let Some(budget) =
            get_opt_i64(model_tbl, "daily_token_budget", "model.daily_token_budget")?
        {
            cfg.model.daily_token_budget = check_u64_range(
                "model.daily_token_budget",
                budget,
                1,
                100_000_000,
                "1..=100000000",
            )?;
        }
        if let Some(max_tok) =
            get_opt_i64(model_tbl, "max_output_tokens", "model.max_output_tokens")?
        {
            let v = check_u64_range(
                "model.max_output_tokens",
                max_tok,
                1,
                1_000_000,
                "1..=1000000",
            )?;
            cfg.model.max_output_tokens = Some(v as u32);
        }
        if let Some(temp) = get_opt_f64(model_tbl, "temperature", "model.temperature")? {
            if !temp.is_finite() || !(0.0..=2.0).contains(&temp) {
                return Err(ConfigError::OutOfRange {
                    key: "model.temperature",
                    value: temp.to_string(),
                    range: "0.0..=2.0",
                });
            }
            cfg.model.temperature = Some(temp as f32);
        }
        if let Some(effort_raw) =
            get_opt_str(model_tbl, "reasoning_effort", "model.reasoning_effort")?
        {
            let trimmed = effort_raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                cfg.model.reasoning_effort = None;
            } else {
                let parsed = trimmed
                    .parse::<monoharness_reason::ReasoningEffort>()
                    .map_err(|_| ConfigError::InvalidValue {
                        key: "model.reasoning_effort".to_owned(),
                        value: effort_raw,
                        expected: "auto | off | minimal | low | medium | high | xhigh | max",
                    })?;
                cfg.model.reasoning_effort = Some(parsed);
            }
        }
        if let Some(param) =
            get_opt_str(model_tbl, "output_limit_param", "model.output_limit_param")?
        {
            if param.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "model.output_limit_param".to_owned(),
                    value: param,
                    expected: "non-empty parameter name",
                });
            }
            cfg.model.output_limit_param = param.trim().to_owned();
        }
        if let Some(lim_tbl) = get_opt_table(model_tbl, "output_limits")? {
            if let Some(v) = get_opt_i64(lim_tbl, "reason", "model.output_limits.reason")? {
                cfg.model.output_limits.reason =
                    check_u64_range("model.output_limits.reason", v, 1, 1_000_000, "1..=1000000")?
                        as u32;
            }
            if let Some(v) = get_opt_i64(lim_tbl, "classify", "model.output_limits.classify")? {
                cfg.model.output_limits.classify = check_u64_range(
                    "model.output_limits.classify",
                    v,
                    1,
                    1_000_000,
                    "1..=1000000",
                )? as u32;
            }
            if let Some(v) = get_opt_i64(lim_tbl, "consolidate", "model.output_limits.consolidate")?
            {
                cfg.model.output_limits.consolidate = check_u64_range(
                    "model.output_limits.consolidate",
                    v,
                    1,
                    1_000_000,
                    "1..=1000000",
                )? as u32;
            }
        }
        if let Some(hdr_tbl) = get_opt_table(model_tbl, "extra_headers")? {
            for (k, val) in hdr_tbl.iter() {
                let valid_name =
                    monoharness_reason::validate_extra_header_name(k).map_err(|_| {
                        ConfigError::InvalidValue {
                            key: format!("model.extra_headers.{k}"),
                            value: k.to_owned(),
                            expected: "non-protocol HTTP header name (cannot override Authorization, Content-Type, Content-Length, or Host)",
                        }
                    })?;
                let s = val.as_str().ok_or_else(|| ConfigError::InvalidType {
                    key: format!("model.extra_headers.{k}"),
                    expected: "string",
                })?;
                cfg.model.extra_headers.push((valid_name, s.to_owned()));
            }
        }
        parse_model_usage_paths(model_tbl, cfg)?;
    }

    Ok(())
}
