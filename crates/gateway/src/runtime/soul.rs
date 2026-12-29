//! Soul bundle lifecycle, config overlay, RBAC narrowing, plugins, and capability views.

use super::*;

pub(super) type SoulCore = Core<Box<dyn Store + Send>>;

/// Runtime state of one assistant. The default assistant is simply the entry keyed by
/// [`crate::souls::DEFAULT_SOUL_ID`].
pub(super) struct Soul {
    pub(super) core: SoulCore,
    pub(super) doors: Box<dyn DoorController>,
    pub(super) language: String,
    pub(super) budget: DailyBudgetTracker,
    pub(super) epoch: Option<u64>,
}

/// Owned snapshot of everything soul creation needs from the owner context.
/// Passed into `ensure_soul_bundle` instead of `&OwnerTaskContext` so the
/// dispatcher never holds `&ctx` across the `spawn_blocking` await; every field
/// here is `Sync`.
pub(super) struct SoulBundleArgs {
    pub(super) data_root: std::path::PathBuf,
    pub(super) base_config: GatewayConfig,
    pub(super) provider_secrets: monoharness_reason::ProviderSecrets,
    pub(super) main_provider_override: Option<Arc<dyn ModelProvider>>,
    pub(super) model_exec: GatewayModelExecutor,
    pub(super) now: Time,
    pub(super) live_model: crate::provider::LiveModel,
    pub(super) template: CoreConfig,
    pub(super) router: BodyRouter,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) diagnostics: DiagnosticSink,
    pub(super) plugin_configs: Vec<crate::config::PluginConfig>,
    pub(super) plugin_secrets_path: Option<std::path::PathBuf>,
    pub(super) plugin_config_dir: Option<std::path::PathBuf>,
    pub(super) plugin_rbac_enabled: bool,
    pub(super) supervisors: SoulSupervisors,
    pub(super) soul_budgets: SoulBudgets,
}

impl SoulBundleArgs {
    pub(super) fn from_ctx(ctx: &OwnerTaskContext, template: &CoreConfig) -> Self {
        use crate::sync_util::UnpoisonedRwLockExt;
        let secrets = ctx
            .provider_secrets
            .read_unpoisoned("provider secrets lock")
            .clone();
        Self {
            data_root: ctx.soul_data_root.clone(),
            base_config: ctx.base_config.clone(),
            provider_secrets: secrets,
            main_provider_override: ctx.main_provider_override.clone(),
            model_exec: ctx.model_exec.clone(),
            now: ctx.clock.now(),
            live_model: ctx.model_exec.live_model().clone(),
            template: template.clone(),
            router: ctx.router.clone(),
            clock: Arc::clone(&ctx.clock),
            diagnostics: ctx.diagnostics.clone(),
            plugin_configs: ctx.plugin_configs.clone(),
            plugin_secrets_path: ctx.plugin_secrets_path.clone(),
            plugin_config_dir: ctx.plugin_config_dir.clone(),
            plugin_rbac_enabled: ctx.plugin_rbac_enabled,
            supervisors: Arc::clone(&ctx.soul_supervisors),
            soul_budgets: Arc::clone(&ctx.soul_budgets),
        }
    }
}

/// True when every capability matched by `entry` is also matched by `cover`.
/// Pattern forms: `*` (all), `pre*` (prefix), exact id. Fail-closed on mixed forms.
fn capability_pattern_covers(cover: &str, entry: &str) -> bool {
    if cover == "*" {
        return true;
    }
    match (cover.strip_suffix('*'), entry.strip_suffix('*')) {
        (Some(cp), Some(ep)) => ep.starts_with(cp),
        (Some(cp), None) => entry.starts_with(cp),
        (None, Some(_)) => false,
        (None, None) => cover == entry,
    }
}

/// An assistant's own daily token cap (`limits.daily_token_budget`, capped by its own
/// `model.daily_token_budget` if set). `None` means it is held only by the whole-app cap.
pub(super) fn soul_own_daily_token_budget(rec: &crate::souls::SoulRecord) -> Option<u64> {
    let from_model = rec
        .config_redacted
        .get("model")
        .and_then(|m| m.get("daily_token_budget"))
        .and_then(serde_json::Value::as_u64);
    let from_limits = rec
        .config_redacted
        .get("limits")
        .and_then(|l| l.get("daily_token_budget"))
        .and_then(serde_json::Value::as_u64);
    match (from_model, from_limits) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Applies per-soul `rbac.allow`/`rbac.deny` as a strictly narrowing layer:
/// role allows survive only when covered by a soul allow pattern; soul deny
/// patterns are unioned (deny is evaluated before allow/tier grants in Valve).
fn apply_rbac_narrowing(cfg: &mut GatewayConfig, allow: Option<&[String]>, deny: &[String]) {
    if allow.is_none() && deny.is_empty() {
        return;
    }
    let rbac = cfg.rbac.get_or_insert_with(Default::default);
    if let Some(allow) = allow {
        for role in rbac.roles.values_mut() {
            role.allow
                .retain(|e| allow.iter().any(|p| capability_pattern_covers(p, e)));
        }
    }
    if !deny.is_empty() {
        for role in rbac.roles.values_mut() {
            for d in deny {
                if !role.deny.iter().any(|x| x == d) {
                    role.deny.push(d.clone());
                }
            }
        }
    }
}

fn apply_rbac_override(cfg: &mut GatewayConfig, rbac_val: &serde_json::Value) {
    let path_list = |map: &serde_json::Map<String, serde_json::Value>, key: &str| {
        map.get(key).and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect::<Vec<String>>()
        })
    };
    let has_narrowing = rbac_val
        .as_object()
        .is_some_and(|m| m.contains_key("allow") || m.contains_key("deny"));
    if !has_narrowing
        && let Ok(full) = serde_json::from_value::<monoharness_valve::RbacConfig>(rbac_val.clone())
    {
        cfg.rbac = Some(full);
        return;
    }
    let Some(map) = rbac_val.as_object() else {
        return;
    };
    let allow = path_list(map, "allow");
    let deny = path_list(map, "deny").unwrap_or_default();
    let rbac = cfg.rbac.get_or_insert_with(Default::default);
    if let Some(fb) = map.get("fallback_role") {
        rbac.fallback_role = fb.as_str().map(ToOwned::to_owned);
    }
    if let Some(roles_val) = map.get("roles")
        && let Ok(roles) = serde_json::from_value::<
            std::collections::BTreeMap<String, monoharness_valve::RoleDefinition>,
        >(roles_val.clone())
    {
        rbac.roles = roles;
    }
    if let Some(ar_val) = map.get("actor_roles")
        && let Ok(ar) = serde_json::from_value::<std::collections::BTreeMap<ActorId, Vec<String>>>(
            ar_val.clone(),
        )
    {
        rbac.actor_roles = ar;
    }
    if let Some(pl_val) = map.get("places")
        && let Ok(pl) = serde_json::from_value::<
            std::collections::BTreeMap<PlaceId, monoharness_valve::PlaceAccessRule>,
        >(pl_val.clone())
    {
        rbac.places = pl;
    }
    if let Some(pb_val) = map.get("permission_bases")
        && let Ok(pb) = serde_json::from_value::<
            std::collections::BTreeMap<String, Option<monoharness_valve::RoleTier>>,
        >(pb_val.clone())
    {
        rbac.permission_bases = pb;
    }
    apply_rbac_narrowing(cfg, allow.as_deref(), &deny);
}

pub(crate) fn soul_effective_gateway_config(
    base: &GatewayConfig,
    rec: &crate::souls::SoulRecord,
) -> Result<(GatewayConfig, bool), String> {
    apply_soul_config_overlay(base, &rec.soul_id, &rec.display_name, &rec.config_redacted)
}

/// Applies a per-soul JSON config patch/snapshot onto `base`, returning `(effective_config, model_differs)`.
pub fn apply_soul_config_overlay(
    base: &GatewayConfig,
    soul_id: &str,
    display_name: &str,
    config: &serde_json::Value,
) -> Result<(GatewayConfig, bool), String> {
    let mut cfg = base.clone();
    if !display_name.trim().is_empty() {
        cfg.soul.name = display_name.to_owned();
    }
    let c = config;

    if let Some(dn) = c.get("display_name").and_then(|v| v.as_str())
        && !dn.trim().is_empty()
    {
        cfg.soul.name = dn.to_owned();
    }
    if let Some(lang) = c
        .pointer("/soul/language")
        .or_else(|| c.get("language"))
        .and_then(|v| v.as_str())
    {
        let norm = crate::notices::normalize_soul_language(lang)
            .ok_or_else(|| format!("invalid language '{lang}' for soul '{soul_id}'"))?;
        cfg.soul.language = norm.to_owned();
    }
    if let Some(tz) = c
        .pointer("/soul/timezone")
        .or_else(|| c.get("timezone"))
        .and_then(|v| v.as_str())
    {
        let tz_trim = tz.trim();
        if tz_trim.is_empty() || jiff::tz::TimeZone::get(tz_trim).is_err() {
            return Err(format!("invalid timezone '{tz}' for soul '{soul_id}'"));
        }
        cfg.soul.timezone = tz_trim.to_owned();
    }
    if let Some(name) = c.pointer("/soul/name").and_then(|v| v.as_str())
        && !name.trim().is_empty()
    {
        cfg.soul.name = name.to_owned();
    }
    if let Some(seed) = c
        .pointer("/soul/seed")
        .or_else(|| c.get("seed"))
        .and_then(|v| v.as_u64())
    {
        cfg.soul.seed = seed;
    }

    if let Some(model_str) = c.get("model").and_then(|v| v.as_str()) {
        cfg.model.model = model_str.to_owned();
    } else if let Some(m_obj) = c.get("model").and_then(|v| v.as_object()) {
        if let Some(m) = m_obj.get("alias").and_then(|v| v.as_str()) {
            cfg.model.model = m.to_owned();
        }
        if let Some(b) = m_obj.get("daily_token_budget") {
            cfg.model.daily_token_budget = b.as_u64();
        }
        if let Some(mot) = m_obj.get("max_output_tokens") {
            cfg.model.max_output_tokens = mot.as_u64().map(|v| v as u32);
        }
        if let Some(t) = m_obj.get("temperature") {
            cfg.model.temperature = t.as_f64().map(|f| f as f32);
        }
        if let Some(re) = m_obj.get("reasoning_effort") {
            cfg.model.reasoning_effort = re
                .as_str()
                .filter(|s| *s != "auto")
                .and_then(|s| s.parse::<monoharness_reason::ReasoningEffort>().ok());
        }
        if let Some(purposes) = m_obj.get("purposes").and_then(|v| v.as_object()) {
            for (pname, pval) in purposes {
                if pval.is_null() {
                    cfg.model.purposes.remove(pname);
                } else if let Some(po) = pval.as_object()
                    && let Some(m) = po.get("alias").and_then(|v| v.as_str())
                {
                    cfg.model.purposes.insert(
                        pname.clone(),
                        crate::config::PurposeModelConfig {
                            model: m.to_owned(),
                        },
                    );
                }
            }
        }
    }

    if let Some(limits) = c.get("limits").and_then(|v| v.as_object()) {
        if let Some(b) = limits.get("daily_token_budget").and_then(|v| v.as_u64()) {
            cfg.model.daily_token_budget =
                Some(cfg.model.daily_token_budget.map_or(b, |cur| cur.min(b)));
        }
        if let Some(m) = limits.get("max_output_tokens").and_then(|v| v.as_u64()) {
            let capped = u32::try_from(m).unwrap_or(u32::MAX);
            cfg.model.max_output_tokens = Some(
                cfg.model
                    .max_output_tokens
                    .map_or(capped, |cur| cur.min(capped)),
            );
        }
    }

    if let Some(v_obj) = c.get("valve").and_then(|v| v.as_object()) {
        if let Some(mode) = v_obj.get("mode").and_then(|v| v.as_str()) {
            cfg.valve.mode = mode.to_owned();
        }
        if let Some(mcw) = v_obj.get("max_chain_wakes").and_then(|v| v.as_u64()) {
            cfg.valve.max_chain_wakes = mcw as u32;
        }
        if let Some(mins) = v_obj.get("owner_takeover_minutes").and_then(|v| v.as_u64()) {
            cfg.valve.owner_takeover_minutes = mins.clamp(1, 1_440) as u32;
        }
        if let Some(b) = v_obj.get("answer_everyone").and_then(|v| v.as_bool()) {
            cfg.valve.answer_everyone = b;
        }
        if let Some(b) = v_obj.get("cedar_abac").and_then(|v| v.as_bool()) {
            cfg.valve.cedar_abac = b;
        }
        if let Some(b) = v_obj.get("line2_scope").and_then(|v| v.as_bool()) {
            cfg.valve.line2_scope = b;
        }
        if let Some(b) = v_obj.get("taint_blocking").and_then(|v| v.as_bool()) {
            cfg.valve.taint_blocking = b;
        }
        if let Some(b) = v_obj.get("pending_approval").and_then(|v| v.as_bool()) {
            cfg.valve.pending_approval = b;
        }
        if let Some(b) = v_obj.get("budget_guard").and_then(|v| v.as_bool()) {
            cfg.valve.budget_guard = b;
        }
        if let Some(b) = v_obj.get("chain_brake").and_then(|v| v.as_bool()) {
            cfg.valve.chain_brake = b;
        }
        if let Some(b) = v_obj.get("quiet_hours").and_then(|v| v.as_bool()) {
            cfg.valve.quiet_hours = b;
        }
        if let Some(s) = v_obj.get("quiet_hours_start").and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                cfg.valve.quiet_hours_start = None;
            } else if crate::config::parse_quiet_time(trimmed).is_ok() {
                cfg.valve.quiet_hours_start = Some(trimmed.to_owned());
            }
        }
        if let Some(s) = v_obj.get("quiet_hours_end").and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                cfg.valve.quiet_hours_end = None;
            } else if crate::config::parse_quiet_time(trimmed).is_ok() {
                cfg.valve.quiet_hours_end = Some(trimmed.to_owned());
            }
        }
        if let Some(b) = v_obj.get("proactive_cap").and_then(|v| v.as_bool()) {
            cfg.valve.proactive_cap = b;
        }
    }

    if let Some(rbac_val) = c.get("rbac") {
        apply_rbac_override(&mut cfg, rbac_val);
    }

    if let Some(p_obj) = c.get("plugins").and_then(|v| v.as_object()) {
        for (pid, pval) in p_obj {
            if pval.is_null() {
                cfg.plugins.retain(|p| p.id != *pid);
                continue;
            }
            let Some(po) = pval.as_object() else {
                continue;
            };
            if let Some(existing) = cfg.plugins.iter_mut().find(|p| p.id == *pid) {
                if let Some(en) = po.get("enabled").and_then(|v| v.as_bool()) {
                    existing.enabled = en;
                }
                if let Some(dn) = po.get("display_name") {
                    existing.display_name = dn.as_str().map(ToOwned::to_owned);
                }
                if let Some(sb) = po.get("sandbox").and_then(|v| v.as_bool()) {
                    existing.sandbox = sb;
                }
                if let Some(k) = po.get("kind").and_then(|v| v.as_str())
                    && let Some(parsed) = crate::config::PluginKind::parse(k)
                {
                    existing.kind = parsed;
                }
                if let Some(args_arr) = po.get("args").and_then(|v| v.as_array())
                    && let BodyTransportConfig::Stdio { args, .. } = &mut existing.transport
                {
                    *args = args_arr
                        .iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect();
                }
            } else if let Some(cmd) = po.get("command").and_then(|v| v.as_str()) {
                let kind = po
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .and_then(crate::config::PluginKind::parse)
                    .unwrap_or(crate::config::PluginKind::Capability);
                let args = po
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                cfg.plugins.push(PluginConfig {
                    id: pid.clone(),
                    display_name: po
                        .get("display_name")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned),
                    enabled: po.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                    kind,
                    transport: BodyTransportConfig::Stdio {
                        command: cmd.to_owned(),
                        args,
                    },
                    dependencies: Vec::new(),
                    optional_dependencies: Vec::new(),
                    sandbox: po.get("sandbox").and_then(|v| v.as_bool()).unwrap_or(false),
                    managed: false,
                    runtime_managed_lifecycle: false,
                    builtin: false,
                });
            }
            if let Some(perms) = po.get("permissions").and_then(|v| v.as_object()) {
                let rbac = cfg.rbac.get_or_insert_with(Default::default);
                let role_name = perms
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("member")
                    .to_owned();
                let entry = rbac.roles.entry(role_name.clone()).or_insert_with(|| {
                    monoharness_valve::RoleDefinition {
                        name: role_name,
                        base: monoharness_valve::RoleTier::Member,
                        allow: Vec::new(),
                        deny: Vec::new(),
                        approval: None,
                        label: None,
                        context: None,
                    }
                });
                if let Some(allow) = perms.get("allow").and_then(|v| v.as_array()) {
                    for cap in allow.iter().filter_map(|v| v.as_str()) {
                        if !entry.allow.iter().any(|c| c == cap) {
                            entry.allow.push(cap.to_owned());
                        }
                    }
                }
                if let Some(deny) = perms.get("deny").and_then(|v| v.as_array()) {
                    for cap in deny.iter().filter_map(|v| v.as_str()) {
                        if !entry.deny.iter().any(|c| c == cap) {
                            entry.deny.push(cap.to_owned());
                        }
                    }
                }
            }
        }
    }

    let model_differs = cfg.model != base.model;
    Ok((cfg, model_differs))
}

/// Plugins an assistant runs as its own instances.
fn soul_plugin_configs(
    args: &SoulBundleArgs,
    rec: &crate::souls::SoulRecord,
    eff_cfg: &GatewayConfig,
) -> Vec<crate::config::PluginConfig> {
    use crate::sync_util::UnpoisonedRwLockExt;
    let own = rec.config_redacted.get("plugins");
    let configs = if own.is_some_and(serde_json::Value::is_object) {
        eff_cfg.effective_plugins()
    } else {
        args.plugin_configs.clone()
    };
    let is_on = plugin_is_on(
        &args.model_exec,
        &args.router,
        &args.data_root,
        &rec.soul_id,
        own,
    );
    let filtered: Vec<crate::config::PluginConfig> = configs
        .into_iter()
        .filter(|c| {
            let general = args.plugin_configs.iter().find(|p| p.id == c.id);
            is_on(&c.id, general.map_or(c.enabled, |p| p.enabled))
        })
        .map(|c| crate::config::PluginConfig { enabled: true, ..c })
        .collect();
    let builtins = args
        .model_exec
        .plugin_supervisor_handle()
        .read_unpoisoned("plugin supervisor lock")
        .as_ref()
        .map(crate::supervisor::PluginSupervisor::builtins)
        .unwrap_or_default();
    if builtins.is_empty() {
        filtered
    } else {
        crate::plugins::merge_builtin_plugins(&builtins, filtered).0
    }
}

/// Answers "is this plugin on for `soul_id`", given the plugin and its general switch.
pub(super) fn plugin_is_on<'a>(
    model_exec: &GatewayModelExecutor,
    router: &'a BodyRouter,
    data_root: &'a std::path::Path,
    soul_id: &'a str,
    own: Option<&'a serde_json::Value>,
) -> impl Fn(&str, bool) -> bool + 'a {
    let supervisor = model_exec.plugin_supervisor_handle();
    move |id, general| {
        use crate::sync_util::UnpoisonedRwLockExt;
        let body = supervisor
            .read_unpoisoned("plugin supervisor lock")
            .as_ref()
            .and_then(|s| s.info(id))
            .and_then(|i| i.body_id);
        let scope = crate::plugins::plugin_scope(router, data_root, body.as_deref(), id);
        crate::plugins::plugin_on_for(soul_id, own, id, scope, general)
    }
}

fn soul_plugin_secret_names(
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    target: &str,
) -> Vec<String> {
    let mut names = reg.plugin_secret_names(target);
    if let Some(p_obj) = rec
        .config_redacted
        .get("plugins")
        .and_then(|v| v.as_object())
    {
        for pval in p_obj.values() {
            if let Some(arr) = pval.get("env_allowlist").and_then(|v| v.as_array()) {
                for item in arr.iter().filter_map(|v| v.as_str()) {
                    if !names.iter().any(|n| n == item) {
                        names.push(item.to_owned());
                    }
                }
            }
        }
    }
    names
}

fn soul_plugin_env_ctx(
    args: &SoulBundleArgs,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    rbac_enabled: bool,
) -> crate::plugins::PluginEnvContext {
    let shared = args.plugin_secrets_path.as_deref();
    let ids = args.plugin_configs.iter().map(|p| p.id.as_str());
    let plugin_env = soul_plugin_env(&args.router, &args.data_root, shared, reg, rec, ids)
        .unwrap_or_else(|e| {
            args.diagnostics.log(
                args.now,
                LogLevel::Warn,
                "gateway.soul_plugins",
                &format!("soul '{}' plugin secrets unavailable: {e}", rec.soul_id),
            );
            std::collections::BTreeMap::new()
        });
    crate::plugins::PluginEnvContext {
        config_dir: args.plugin_config_dir.clone(),
        data_dir: Some(args.data_root.join("souls").join(&rec.soul_id)),
        rbac_enabled: args.plugin_rbac_enabled || rbac_enabled,
        plugin_env,
    }
}

/// Secrets entered for one assistant only.
pub(crate) fn soul_secrets_path(data_root: &std::path::Path, soul_id: &str) -> std::path::PathBuf {
    data_root.join("souls").join(soul_id).join("secrets.toml")
}

/// Secrets for the plugins of one assistant: from the shared ones those on its allowlist and
/// those that plugins for all assistants declare, then the ones entered for it.
pub(crate) fn soul_plugin_env<'a>(
    router: &BodyRouter,
    data_root: &std::path::Path,
    shared: Option<&std::path::Path>,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    plugin_ids: impl Iterator<Item = &'a str>,
) -> Result<
    std::collections::BTreeMap<String, monoharness_reason::SecretString>,
    crate::secrets::SecretsLoadError,
> {
    let mut names = soul_plugin_secret_names(reg, rec, &rec.soul_id);
    for id in plugin_ids {
        let dirs = crate::plugins::default_plugin_candidate_dirs(data_root, id);
        let about = crate::plugins::plugin_visual_metadata(router, None, id, &dirs);
        if about.assistant_scope == crate::plugins::AssistantScope::AllAssistants {
            let secrets = about.config_schema.into_iter().filter(|f| f.secret);
            names.extend(secrets.map(|f| f.key));
        }
    }
    let mut env = std::collections::BTreeMap::new();
    if let Some(path) = shared {
        env = filter_plugin_secrets(&crate::secrets::load_plugin_env_secrets(path)?, &names);
    }
    let own = soul_secrets_path(data_root, &rec.soul_id);
    env.extend(crate::secrets::load_plugin_env_secrets(&own)?);
    Ok(env)
}

/// Keeps only allowlisted secret names (per-soul `plugin_secrets` config).
fn filter_plugin_secrets(
    all: &std::collections::BTreeMap<String, monoharness_reason::SecretString>,
    names: &[String],
) -> std::collections::BTreeMap<String, monoharness_reason::SecretString> {
    let mut out = std::collections::BTreeMap::new();
    for name in names {
        if let Some(value) = all.get(name) {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

/// Runs the plugins of one assistant: child processes bound to it only (registered
/// "{plugin}@{soul}"), with their own state directories and with the secrets of its
/// `plugin_secrets` allowlist. When they run already, only what changed is restarted.
pub(super) async fn start_soul_plugins(
    args: &SoulBundleArgs,
    reg: &crate::souls::SoulRegistry,
    rec: &crate::souls::SoulRecord,
    eff_cfg: &GatewayConfig,
) {
    let target = rec.soul_id.as_str();
    let configs = soul_plugin_configs(args, rec, eff_cfg);
    let running = args
        .supervisors
        .lock_unpoisoned("soul supervisors lock")
        .get(target)
        .cloned();
    let env_ctx = soul_plugin_env_ctx(args, reg, rec, eff_cfg.rbac.is_some());
    if let Some(running) = running {
        if running.env_context() == env_ctx {
            running.reload(configs).await;
            return;
        }
        // Another key or folder: all of them start anew, after the old ones are gone.
        running.shutdown().await;
        args.supervisors
            .lock_unpoisoned("soul supervisors lock")
            .remove(target);
    }
    if configs.is_empty() {
        return;
    }
    // What these plugins say stands in the same log as that of the shared ones.
    let shared = {
        use crate::sync_util::UnpoisonedRwLockExt;
        args.model_exec
            .plugin_supervisor_handle()
            .read_unpoisoned("plugin supervisor lock")
            .as_ref()
            .map(crate::supervisor::PluginSupervisor::runlog)
    };
    let runlog = shared.unwrap_or_else(|| {
        crate::runlog::RunLog::new(Arc::clone(&args.clock), args.diagnostics.clone(), None)
    });
    let sup = Arc::new(
        crate::supervisor::PluginSupervisor::new_for_soul_with_router(
            args.router.clone(),
            env_ctx,
            Arc::clone(&args.clock),
            runlog,
            crate::supervisor::RestartPolicy::default(),
            configs,
            target.to_owned(),
        ),
    );
    let builtins = {
        use crate::sync_util::UnpoisonedRwLockExt;
        args.model_exec
            .plugin_supervisor_handle()
            .read_unpoisoned("plugin supervisor lock")
            .as_ref()
            .map(crate::supervisor::PluginSupervisor::builtins)
            .unwrap_or_default()
    };
    if !builtins.is_empty() {
        sup.set_builtins(builtins);
    }
    args.supervisors
        .lock_unpoisoned("soul supervisors lock")
        .insert(target.to_owned(), Arc::clone(&sup));
    sup.start_enabled().await;
}

pub(super) async fn ensure_soul_bundle(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    args: &SoulBundleArgs,
    target: &str,
) -> Result<(), String> {
    if souls.contains_key(target) {
        return Ok(());
    }
    if target == crate::souls::DEFAULT_SOUL_ID {
        return Err("default soul bundle missing".to_owned());
    }
    let data_root = &args.data_root;
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    let Some(rec) = reg.soul_record(target) else {
        return Err(format!("soul not found: {target}"));
    };
    if rec.state != "registered" && rec.state != "active" {
        return Err(format!("soul not routable: {target} (state {})", rec.state));
    }
    let (eff_cfg, model_differs) = soul_effective_gateway_config(&args.base_config, &rec)?;
    if model_differs {
        let soul_routes = build_model_routes_async(
            &eff_cfg,
            &args.provider_secrets,
            args.main_provider_override.clone(),
        )
        .await
        .map_err(|e| {
            format!("soul '{target}' model routing failed closed (no fallback to default): {e}")
        })?;
        args.live_model.set_soul_routes(target, soul_routes);
    } else {
        args.live_model.register_soul_from_default(target);
    }

    let root = data_root.join("souls").join(target);
    let store: Box<dyn Store + Send> = Box::new(
        monoharness_store::SegmentedStore::open(monoharness_store::StoreConfig::new(root))
            .map_err(|e| e.to_string())?,
    );
    let mut cfg = args.template.clone();
    cfg.seed = eff_cfg.soul.seed;
    cfg.daily_budget_limit = eff_cfg.model.daily_token_budget.unwrap_or(0) as f64;
    let mut core = Core::open(store, cfg).map_err(|e| e.to_string())?;
    core.set_soul_actor_id(monoharness_protocol::ActorId::new(target));
    core.set_soul_timezone(
        &eff_cfg.soul.timezone,
        Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
    );
    start_soul_plugins(args, &reg, &rec, &eff_cfg).await;
    // Policy-bundle verification block_on()s a solver runtime internally, so
    // construction must run on a blocking thread (same pattern as cli/common.rs).
    let owner_actor = crate::governance::owner_actor_from_cfg(Some(eff_cfg.policy_sections()));
    let mut snapshot =
        crate::governance::build_valve_snapshot(eff_cfg.policy_sections(), &owner_actor, args.now);
    snapshot.known_actors.insert(ActorId::new(target));
    let valve_cfg = crate::governance::build_valve_config(eff_cfg.policy_sections());
    let valve = tokio::task::spawn_blocking(move || {
        monoharness_valve::Valve::with_default_policies(valve_cfg, snapshot)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let mut doors = crate::seams::ValveDoorController::new(valve);
    doors.attach_router(args.router.clone());
    let existing_events = core
        .store()
        .read_in_order(None, usize::MAX)
        .unwrap_or_default();
    doors.replay_from_store_events(&existing_events);
    doors.sync_state_epoch(core.state().epoch);
    args.model_exec.set_soul_render_config(target, &eff_cfg);
    let own_limit = soul_own_daily_token_budget(&rec);
    let budget = {
        let mut guard = args.soul_budgets.lock_unpoisoned("soul budgets lock");
        let tracker = guard.entry(target.to_owned()).or_insert_with(|| {
            let t = DailyBudgetTracker::new(args.now, own_limit);
            super::dispatch::seed_budget_from_events(&t, &existing_events, args.now);
            t
        });
        tracker.set_limit(own_limit);
        tracker.clone()
    };
    souls.insert(
        target.to_owned(),
        Soul {
            core,
            doors: Box::new(doors),
            language: eff_cfg.soul.language.clone(),
            budget,
            epoch: Some(rec.epoch),
        },
    );
    Ok(())
}

/// Per-soul capability view for doors sync: plugin-owned capabilities are
/// visible only when the plugin is in the soul's `plugins` config; pure-body
/// capabilities stay visible. Souls without a `plugins` config see the full
/// global catalog (legacy/default behavior). Fail-closed on unknown soul.
/// Merged capability view for one soul: bodies bound to a different soul are
/// excluded (per-soul plugin instances never leak into another soul's view).
pub(crate) fn capabilities_for_soul_view(
    router: &BodyRouter,
    soul_id: &str,
) -> Vec<monoharness_protocol::CapabilityDescriptor> {
    let by_body = router.capabilities_by_body();
    let mut by_id: std::collections::BTreeMap<
        monoharness_protocol::CapabilityId,
        monoharness_protocol::CapabilityDescriptor,
    > = std::collections::BTreeMap::new();
    for (bid, caps) in &by_body {
        if router
            .body_soul(bid)
            .is_some_and(|bound| bound.as_str() != soul_id)
        {
            continue;
        }
        for cap in caps {
            match by_id.get_mut(&cap.id) {
                Some(existing) => {
                    existing.places.extend(cap.places.iter().cloned());
                    existing.flags = existing.flags.combined_with(cap.flags);
                    if existing.description.trim().is_empty() && !cap.description.trim().is_empty()
                    {
                        existing.description = cap.description.clone();
                    }
                }
                None => {
                    by_id.insert(cap.id.clone(), cap.clone());
                }
            }
        }
    }
    let mut out: Vec<monoharness_protocol::CapabilityDescriptor> = by_id.into_values().collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Makes the model of this assistant see the tools in `view` and no others. While a plugin is
/// still starting (not `settled`), the tools of disconnected bodies stay, so that a restart does
/// not take them away for a moment. Ways to speak stay: replies need them.
pub(super) fn offer_capabilities(
    core: &mut SoulCore,
    ctx: &OwnerTaskContext,
    view: &[monoharness_protocol::CapabilityDescriptor],
    settled: bool,
) {
    // A manifest adds to the flags once its plugin has connected.
    let is_offered = |c: &monoharness_protocol::CapabilityDescriptor| {
        let known = core.state().capability_catalog.get(&c.id);
        known.is_some_and(|e| e.active && e.descriptor.flags == c.flags)
    };
    let wanted = |id: &monoharness_protocol::CapabilityId| view.iter().any(|c| &c.id == id);
    let mut changed: Vec<_> = view
        .iter()
        .filter(|c| !is_offered(c))
        .map(|c| (c.clone(), true))
        .collect();
    let connected = ctx.router.all_capabilities();
    let is_connected = |id| connected.iter().any(|c| &c.id == id);
    changed.extend(
        core.state()
            .capability_catalog
            .values()
            .filter(|e| e.active && !e.descriptor.flags.communicative)
            .map(|e| &e.descriptor)
            .filter(|c| !wanted(&c.id) && (settled || is_connected(&c.id)))
            .map(|c| (c.clone(), false)),
    );
    if changed.is_empty() {
        return;
    }
    let indexed = ctx
        .pre_queue_service
        .as_ref()
        .map(|pq| pq.core_capability_catalog())
        .unwrap_or_default();
    for (descriptor, active) in changed {
        let pinned = descriptor.flags.pin_static_core;
        let found = indexed.iter().find(|e| e.descriptor.id == descriptor.id);
        core.register_capability_item(monoharness_core::CapabilityCatalogEntry {
            embedding: found.and_then(|e| e.embedding.clone()),
            descriptor,
            is_static_core: pinned,
            owner_signed: pinned,
            active,
            audience: Audience::default(),
        });
    }
}

/// Capabilities offered to an assistant: those of the plugins that are on for it. The flag says
/// whether all these plugins have started or cannot start.
pub(super) fn soul_capability_view(
    ctx: &OwnerTaskContext,
    soul_id: &str,
) -> (Vec<monoharness_protocol::CapabilityDescriptor>, bool) {
    use crate::sync_util::UnpoisonedRwLockExt;
    if ctx.soul_data_root.as_os_str().is_empty() {
        return (capabilities_for_soul_view(&ctx.router, soul_id), false);
    }
    let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
    let record = reg.soul_record(soul_id);
    if record.is_none() && soul_id != crate::souls::DEFAULT_SOUL_ID {
        return (Vec::new(), false);
    }
    let own = record
        .as_ref()
        .and_then(|r| r.config_redacted.get("plugins"));
    let is_on = plugin_is_on(
        &ctx.model_exec,
        &ctx.router,
        &ctx.soul_data_root,
        soul_id,
        own,
    );
    let shared = ctx
        .model_exec
        .plugin_supervisor_handle()
        .read_unpoisoned("plugin supervisor lock")
        .as_ref()
        .map(|s| s.list())
        .unwrap_or_default();
    let own_instances = ctx
        .soul_supervisors
        .lock_unpoisoned("soul supervisors lock")
        .get(soul_id)
        .map(|s| s.list())
        .unwrap_or_default();
    let mut plugin_body_to_id = std::collections::BTreeMap::new();
    let mut enabled = Vec::new();
    let mut settled = true;
    for (plugins, general) in [(shared, true), (own_instances, false)] {
        for p in plugins {
            if is_on(&p.id, general && p.enabled) {
                use crate::supervisor::PluginState::{Starting, Stopped};
                settled &= !matches!(p.state, Starting | Stopped);
                enabled.push(p.id.clone());
            }
            if let Some(body) = p.body_id {
                plugin_body_to_id.insert(BodyId::new(body), p.id);
            }
        }
    }
    let by_body = ctx.router.capabilities_by_body();
    let mut by_id: std::collections::BTreeMap<
        monoharness_protocol::CapabilityId,
        monoharness_protocol::CapabilityDescriptor,
    > = std::collections::BTreeMap::new();
    for (body_id, caps) in &by_body {
        let bound_soul = ctx.router.body_soul(body_id);
        if bound_soul.as_deref().is_some_and(|b| b != soul_id) {
            continue;
        }
        let allowed = match plugin_body_to_id.get(body_id) {
            Some(pid) => enabled.contains(pid),
            None => match bound_soul {
                Some(_) => body_id
                    .as_str()
                    .split('@')
                    .next()
                    .is_some_and(|p| enabled.iter().any(|e| e == p)),
                None => true,
            },
        };
        if !allowed {
            continue;
        }
        for cap in caps {
            match by_id.get_mut(&cap.id) {
                Some(existing) => {
                    existing.places.extend(cap.places.iter().cloned());
                    existing.flags = existing.flags.combined_with(cap.flags);
                }
                None => {
                    by_id.insert(cap.id.clone(), cap.clone());
                }
            }
        }
    }
    let mut out: Vec<monoharness_protocol::CapabilityDescriptor> = by_id.into_values().collect();
    monoharness_protocol::sort_capabilities(&mut out);
    (out, settled)
}

/// Per-dispatch revalidation for non-default souls: the registry record must
/// still exist, be non-tombstoned, and match the live bundle's epoch.
/// Mismatch evicts the bundle and refuses this envelope (fail-closed; the
/// next envelope recreates the bundle fresh via `ensure_soul_bundle`).
pub(super) fn stop_soul_supervisor(supervisors: &SoulSupervisors, target: &str) {
    let sup = {
        let mut map = supervisors.lock_unpoisoned("soul supervisors lock");
        map.remove(target)
    };
    if let Some(sup) = sup {
        tokio::spawn(async move {
            sup.shutdown().await;
        });
    }
}

pub(super) fn revalidate_soul_bundle(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    data_root: &std::path::Path,
    target: &str,
    supervisors: &SoulSupervisors,
) -> Result<(), String> {
    if target == crate::souls::DEFAULT_SOUL_ID {
        return Ok(());
    }
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    let Some(rec) = reg.soul_record(target) else {
        souls.remove(target);
        stop_soul_supervisor(supervisors, target);
        return Err(format!("soul not found: {target}"));
    };
    if rec.state == "tombstoned" {
        souls.remove(target);
        stop_soul_supervisor(supervisors, target);
        return Err(format!("soul tombstoned: {target}"));
    }
    let soul_epoch = souls.get(target).and_then(|s| s.epoch);
    if let Some(epoch) = soul_epoch
        && epoch != rec.epoch
    {
        // Its plugins go on: a linked chat app must not drop out because a word was changed.
        souls.remove(target);
        return Err(format!(
            "soul epoch stale: bundle {epoch}, registry {}",
            rec.epoch
        ));
    }
    Ok(())
}

/// Static place→soul binding from owner config (registry `places`), if any.
pub(super) fn place_bound_soul(data_root: &std::path::Path, place: &PlaceId) -> Option<String> {
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    reg.place_bindings().get(place.as_str()).cloned()
}

/// Spoof guard: a percept addressed to a registered soul other than the
/// routed target must never be delivered (in particular not to Mono).
pub(super) fn spoofed_addressee(
    data_root: &std::path::Path,
    percept: &monoharness_protocol::Percept,
    target: &str,
) -> Option<String> {
    let reg = crate::souls::SoulRegistry::load_readonly(data_root);
    percept
        .addressees
        .iter()
        .find(|a| a.as_str() != target && reg.soul_record(a.as_str()).is_some())
        .map(|a| a.as_str().to_owned())
}

/// Seeds the ownership index from a live bundle's replayed pending approvals.
pub(super) fn seed_bundle_owners(
    souls: &std::collections::BTreeMap<String, Soul>,
    ctx: &mut OwnerTaskContext,
    target: &str,
) {
    if let Some(soul) = souls.get(target) {
        for (action_id, h_act) in soul.doors.pending_approvals() {
            index_insert(&mut ctx.action_owners, action_id, target, Some(h_act));
        }
    }
}

#[cfg(test)]
mod soul_plugin_env_tests {
    use super::filter_plugin_secrets;
    use monoharness_reason::SecretString;

    #[test]
    fn filter_keeps_only_allowlisted_names() {
        let all: std::collections::BTreeMap<String, SecretString> = [
            ("ALLOWED".to_owned(), SecretString::new("yes")),
            ("DENIED".to_owned(), SecretString::new("no")),
        ]
        .into_iter()
        .collect();
        let filtered = filter_plugin_secrets(&all, &["ALLOWED".to_owned(), "MISSING".to_owned()]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered["ALLOWED"].expose(), "yes");
        assert!(!filtered.contains_key("DENIED"));
        assert!(filter_plugin_secrets(&all, &[]).is_empty());
    }
}
