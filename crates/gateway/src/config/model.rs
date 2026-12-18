//! `[providers]` and `[model]` TOML section parsers.

use toml_edit::Table;

use super::*;

pub(super) fn parse_providers_and_model_sections(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    parse_providers_section(root, cfg)?;
    parse_model_section(root, cfg)?;
    parse_models_preferences_section(root, cfg)?;
    Ok(())
}

fn parse_provider_entry_fields(
    tbl: &dyn TableLike,
    prefix: &str,
) -> Result<ProviderEntryConfig, ConfigError> {
    let enabled = get_opt_bool(tbl, "enabled", &format!("{prefix}.enabled"))?;
    let managed = get_opt_bool(tbl, "managed", &format!("{prefix}.managed"))?.unwrap_or(false);
    let display_name = get_opt_str(tbl, "display_name", &format!("{prefix}.display_name"))?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Ok(ProviderEntryConfig {
        enabled,
        managed,
        display_name,
    })
}

fn parse_providers_section(root: &Table, cfg: &mut GatewayConfig) -> Result<(), ConfigError> {
    let Some(providers_tbl) = get_opt_table(root, "providers")? else {
        return Ok(());
    };
    if providers_tbl.get("enabled").is_some_and(|i| !i.is_none()) {
        cfg.enabled_providers = get_opt_str_array(providers_tbl, "enabled", "providers.enabled")?;
    }

    for (name, item) in providers_tbl.iter() {
        if name == "enabled" || item.is_none() {
            continue;
        }
        if name == "custom" {
            let custom_tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: "providers.custom".to_owned(),
                    expected: "table",
                })?;
            for (cname, citem) in custom_tbl.iter() {
                let key = format!("providers.custom.{cname}");
                let valid_name = !cname.is_empty()
                    && cname.len() <= 64
                    && cname
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                if !valid_name {
                    return Err(ConfigError::InvalidValue {
                        key,
                        value: cname.to_owned(),
                        expected: "a name of 1..=64 characters of A-Z, a-z, 0-9, '-' or '_'",
                    });
                }
                let tbl = citem
                    .as_table_like()
                    .ok_or_else(|| ConfigError::InvalidType {
                        key: key.clone(),
                        expected: "table",
                    })?;
                let base_url = get_opt_str(tbl, "base_url", &format!("{key}.base_url"))?
                    .map(|u| u.trim().to_owned())
                    .filter(|u| !u.is_empty())
                    .ok_or_else(|| ConfigError::InvalidValue {
                        key: format!("{key}.base_url"),
                        value: String::new(),
                        expected: "a non-empty base URL",
                    })?;
                let dialect = match get_opt_str(tbl, "dialect", &format!("{key}.dialect"))?
                    .as_deref()
                {
                    None | Some("openai_chat") => {
                        monoharness_reason::model::catalog::Dialect::OpenAiChat
                    }
                    Some("messages_api") => {
                        monoharness_reason::model::catalog::Dialect::MessagesApi
                    }
                    Some("generate_content_api") => {
                        monoharness_reason::model::catalog::Dialect::GenerateContentApi
                    }
                    Some(other) => {
                        return Err(ConfigError::InvalidValue {
                            key: format!("{key}.dialect"),
                            value: other.to_owned(),
                            expected: "'openai_chat', 'messages_api', or 'generate_content_api'",
                        });
                    }
                };
                let keyless =
                    get_opt_bool(tbl, "keyless", &format!("{key}.keyless"))?.unwrap_or(false);
                let send_reasoning_body = get_opt_bool(
                    tbl,
                    "send_reasoning_body",
                    &format!("{key}.send_reasoning_body"),
                )?
                .unwrap_or(false);
                let omit_output_limit_for_reasoning = get_opt_bool(
                    tbl,
                    "omit_output_limit_for_reasoning",
                    &format!("{key}.omit_output_limit_for_reasoning"),
                )?
                .unwrap_or(false);
                let omit_response_format = get_opt_bool(
                    tbl,
                    "omit_response_format",
                    &format!("{key}.omit_response_format"),
                )?
                .unwrap_or(false);
                let output_limit_param = get_opt_str(
                    tbl,
                    "output_limit_param",
                    &format!("{key}.output_limit_param"),
                )?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
                let entry_cfg = parse_provider_entry_fields(tbl, &key)?;
                let mut entry = monoharness_reason::model::catalog::custom_entry(
                    cname, &base_url, dialect, keyless,
                );
                entry.enabled = entry_cfg.enabled;
                entry.managed = entry_cfg.managed;
                entry.display_name.clone_from(&entry_cfg.display_name);
                entry.send_reasoning_body = send_reasoning_body;
                entry.omit_output_limit_for_reasoning = omit_output_limit_for_reasoning;
                entry.omit_response_format = omit_response_format;
                entry.output_limit_param = output_limit_param;
                monoharness_reason::model::catalog::register_custom(entry.clone());
                cfg.custom_providers.push(entry);
                let existing = cfg.provider_configs.entry(cname.to_owned()).or_default();
                if entry_cfg.enabled.is_some() {
                    existing.enabled = entry_cfg.enabled;
                }
                existing.managed |= entry_cfg.managed;
                if entry_cfg.display_name.is_some() {
                    existing.display_name = entry_cfg.display_name;
                }
            }
            continue;
        }

        let key = format!("providers.{name}");
        let tbl = item
            .as_table_like()
            .ok_or_else(|| ConfigError::InvalidType {
                key: key.clone(),
                expected: "table",
            })?;
        let entry_cfg = parse_provider_entry_fields(tbl, &key)?;
        let existing = cfg.provider_configs.entry(name.to_owned()).or_default();
        if entry_cfg.enabled.is_some() {
            existing.enabled = entry_cfg.enabled;
        }
        existing.managed |= entry_cfg.managed;
        if entry_cfg.display_name.is_some() {
            existing.display_name = entry_cfg.display_name;
        }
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
            let model = get_opt_str(tbl, "model", &format!("{key}.model"))?
                .map(|m| m.trim().to_owned())
                .filter(|m| !m.is_empty())
                .ok_or_else(|| ConfigError::InvalidValue {
                    key: format!("{key}.model"),
                    value: String::new(),
                    expected: "non-empty model name",
                })?;
            let catalog_provider = match get_opt_str(tbl, "provider", &format!("{key}.provider"))? {
                None => None,
                Some(p) => Some(
                    monoharness_reason::model::catalog::find(&p)
                        .map(|e| e.id.clone())
                        .ok_or_else(|| ConfigError::InvalidValue {
                            key: format!("{key}.provider"),
                            value: p,
                            expected: "a catalog provider id",
                        })?,
                ),
            };
            cfg.model.purposes.insert(
                name.to_owned(),
                PurposeModelConfig {
                    catalog_provider,
                    model,
                },
            );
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

fn parse_model_fallback(
    model_tbl: &dyn TableLike,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    let Some(fb_tbl) = get_opt_table(model_tbl, "fallback")? else {
        return Ok(());
    };
    if fb_tbl.contains_key("targets") {
        let raw_targets = get_opt_str_array(fb_tbl, "targets", "model.fallback.targets")?;
        let mut validated = Vec::with_capacity(raw_targets.len());
        for raw in raw_targets {
            let trimmed = raw.trim();
            let Some((prov_raw, model_raw)) = trimmed.split_once(':') else {
                return Err(ConfigError::InvalidValue {
                    key: "model.fallback.targets".to_owned(),
                    value: raw,
                    expected: "'<provider>:<model>' with non-empty provider and model",
                });
            };
            let prov = prov_raw.trim();
            let model = model_raw.trim();
            if prov.is_empty() || model.is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "model.fallback.targets".to_owned(),
                    value: raw,
                    expected: "'<provider>:<model>' with non-empty provider and model",
                });
            }
            if prov != "scripted" && monoharness_reason::model::catalog::find(prov).is_none() {
                return Err(ConfigError::InvalidValue {
                    key: "model.fallback.targets".to_owned(),
                    value: raw,
                    expected: "'<provider>:<model>' where provider is 'scripted' or a catalog provider id",
                });
            }
            validated.push(format!("{prov}:{model}"));
        }
        cfg.model.fallback.targets = validated;
    }
    if let Some(v) = get_opt_i64(
        fb_tbl,
        "failure_threshold",
        "model.fallback.failure_threshold",
    )? {
        cfg.model.fallback.failure_threshold =
            check_u64_range("model.fallback.failure_threshold", v, 1, 100, "1..=100")? as u32;
    }
    if let Some(v) = get_opt_i64(fb_tbl, "cooldown_secs", "model.fallback.cooldown_secs")? {
        cfg.model.fallback.cooldown_secs =
            check_u64_range("model.fallback.cooldown_secs", v, 1, 86_400, "1..=86400")?;
    }
    if let Some(v) = get_opt_i64(fb_tbl, "backoff_base_ms", "model.fallback.backoff_base_ms")? {
        cfg.model.fallback.backoff_base_ms =
            check_u64_range("model.fallback.backoff_base_ms", v, 0, 60_000, "0..=60000")?;
    }
    if let Some(v) = get_opt_i64(fb_tbl, "max_retries", "model.fallback.max_retries")? {
        cfg.model.fallback.max_retries =
            check_u64_range("model.fallback.max_retries", v, 0, 10, "0..=10")? as u32;
    }
    Ok(())
}

fn parse_model_section(root: &Table, cfg: &mut GatewayConfig) -> Result<(), ConfigError> {
    if let Some(model_tbl) = get_opt_table(root, "model")? {
        if let Some(prov) = get_opt_str(model_tbl, "provider", "model.provider")? {
            if let Some(kind) = ModelProviderKind::parse(&prov) {
                cfg.model.provider = kind;
                cfg.model.catalog_provider = None;
            } else if let Some(entry) = monoharness_reason::model::catalog::find(&prov) {
                cfg.model.provider = ModelProviderKind::OpenAiCompatible;
                cfg.model.catalog_provider = Some(entry.id.clone());
            } else {
                return Err(ConfigError::InvalidValue {
                    key: "model.provider".to_owned(),
                    value: prov,
                    expected: "'openai_compatible', 'scripted' or a catalog provider id",
                });
            }
        }
        if let Some(opts) = get_opt_table(model_tbl, "provider_options")?
            && let Some(url) = get_opt_str(opts, "base_url", "model.provider_options.base_url")?
        {
            let url = url.trim();
            cfg.model.provider_base_url = (!url.is_empty()).then(|| url.to_owned());
        }
        parse_model_purposes(model_tbl, cfg)?;
        parse_model_prices(model_tbl, cfg)?;
        if let Some(model_name) = get_opt_str(model_tbl, "model", "model.model")? {
            if model_name.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "model.model".to_owned(),
                    value: model_name,
                    expected: "non-empty model name",
                });
            }
            cfg.model.model = model_name;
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
        parse_model_fallback(model_tbl, cfg)?;
    }

    Ok(())
}

fn parse_models_preferences_section(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    let prefs_tbl = if let Some(models_tbl) = get_opt_table(root, "models")? {
        get_opt_table(models_tbl, "preferences")?
    } else {
        None
    };
    let model_prefs_tbl = if let Some(model_tbl) = get_opt_table(root, "model")? {
        get_opt_table(model_tbl, "preferences")?
    } else {
        None
    };
    for (section_prefix, tbl_opt) in [
        ("models.preferences", prefs_tbl),
        ("model.preferences", model_prefs_tbl),
    ] {
        let Some(tbl) = tbl_opt else {
            continue;
        };
        for (model_key, item) in tbl.iter() {
            let trimmed_key = model_key.trim();
            if trimmed_key.is_empty() || item.is_none() {
                continue;
            }
            let full_prefix = format!("{section_prefix}.{trimmed_key}");
            let entry_tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: full_prefix.clone(),
                    expected: "table",
                })?;
            let enabled_in_selector = get_opt_bool(
                entry_tbl,
                "enabled_in_selector",
                &format!("{full_prefix}.enabled_in_selector"),
            )?
            .unwrap_or(true);
            let default_effort = match get_opt_str(
                entry_tbl,
                "default_effort",
                &format!("{full_prefix}.default_effort"),
            )? {
                None => None,
                Some(raw) => {
                    let t = raw.trim();
                    if t.is_empty() {
                        None
                    } else if t.eq_ignore_ascii_case("auto") {
                        Some("auto".to_owned())
                    } else {
                        let parsed = t.parse::<monoharness_reason::ReasoningEffort>().map_err(|_| {
                            ConfigError::InvalidValue {
                                key: format!("{full_prefix}.default_effort"),
                                value: raw,
                                expected: "auto | off | minimal | low | medium | high | xhigh | max",
                            }
                        })?;
                        Some(parsed.as_str().to_owned())
                    }
                }
            };
            cfg.model.preferences.insert(
                trimmed_key.to_owned(),
                ModelPreference {
                    enabled_in_selector,
                    default_effort,
                },
            );
        }
    }
    Ok(())
}
