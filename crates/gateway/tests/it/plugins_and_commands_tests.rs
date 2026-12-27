use crate::fixtures::{runtime_options, start_test_gateway};
use std::sync::Arc;

use monoharness_core::{CoreConfig, EventDetail, MemStore};
use monoharness_gateway::{
    ApprovalPromptRequest, BodyTransportConfig, CAPABILITY_APPROVAL_PROMPT, Clock, CommandOutcome,
    CommandRegistry, CommandSpec, GatewayOptions, GatewayRuntime, GatewaySeams, IdentityResolver,
    LogLevel, PluginConfig, PluginEnvContext, PluginKind, SecretsLoadError, ValveDoorController,
    VirtualClock, build_plugin_env, load_plugin_env_secrets, load_provider_secrets,
    parse_config_str, resolve_plugin_boot_order,
};
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActorId, ApprovalResolveParams,
    ApprovalResolveResult, Audience, BodyDiscoverParams, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, OpaquePayload, Percept, PerceptEmitParams, PlaceId, Receipt,
    ReceiptOutcome, RpcId, Taint, TerminationReason, Time, Waist2Headers, Waist2Method,
    Waist2Request, Waist2Response,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider, ScriptedReply, SecretString};
use monoharness_valve::{
    ApprovalMode, RoleTier, Valve, ValveConfig, ValveSnapshot, derive_approval_mac_key,
    sign_approval_resolution,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader as TokioBufReader,
};
use tokio::sync::mpsc;

#[test]
fn parses_unified_plugins_roles_places_person_roles_and_legacy_bodies() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = tmp.path().join("monoharness.toml");
    let sec_path = tmp.path().join("secrets.toml");

    let toml = r#"
version = 1

[plugins.telegram]
enabled = true
kind = "adapter"
command = "monoharness-body-telegram"
args = ["--stdio"]
optional_dependencies = ["rbac"]

[plugins.memory_rag]
kind = "capability"
socket_path = "/tmp/memory-rag.sock"
dependencies = ["telegram"]

[plugins.disabled_mod]
enabled = false
command = "disabled-bin"

[[bodies]]
id = "telegram"
transport = "stdio"
command = "legacy-tg-ignored"

[[bodies]]
id = "legacy-cli"
transport = "stdio"
command = "monoharness-body-cli"

[roles]
fallback = "guest"

[roles.guest]
base = "guest"
allow = ["command.help", "identity.whoami"]
deny = ["wallet.*"]

[roles.trusted]
base = "trusted"
approval = "strict"
label = "Trusted Member"
context = "verified friend"

[places."tg:group:100"]
allow = ["tg.send", "command.help"]
deny = ["wallet.pay"]

[[person]]
actor_id = "owner"
owner = true
roles = ["trusted"]
body_id = "telegram"
account_id = "tg:user:123"

[[person]]
actor_id = "alice"
roles = ["guest"]
accounts = [{ body_id = "telegram", account_id = "tg:user:456" }]
"#;

    let cfg = parse_config_str(toml, &cfg_path, &sec_path).expect("parse unified config");
    assert_eq!(cfg.plugins.len(), 3);
    assert_eq!(cfg.bodies.len(), 2);

    let tg = cfg.plugins.iter().find(|p| p.id == "telegram").expect("tg");
    assert!(tg.enabled);
    assert_eq!(tg.kind, PluginKind::Adapter);
    assert_eq!(
        tg.transport,
        BodyTransportConfig::Stdio {
            command: "monoharness-body-telegram".to_owned(),
            args: vec!["--stdio".to_owned()],
        }
    );
    assert_eq!(tg.optional_dependencies, vec!["rbac"]);

    let rag = cfg
        .plugins
        .iter()
        .find(|p| p.id == "memory_rag")
        .expect("rag");
    assert_eq!(rag.kind, PluginKind::Capability);
    assert_eq!(
        rag.transport,
        BodyTransportConfig::UnixSocket {
            path: std::path::PathBuf::from("/tmp/memory-rag.sock"),
        }
    );
    assert_eq!(rag.dependencies, vec!["telegram"]);

    // `effective_plugins()` merges `[plugins.*]` and `[[bodies]]`, deduping `telegram` cleanly
    // in favor of `[plugins.telegram]`.
    let eff = cfg.effective_plugins();
    assert_eq!(eff.len(), 4);
    let eff_tg = eff.iter().find(|p| p.id == "telegram").expect("eff tg");
    assert_eq!(
        eff_tg.transport,
        BodyTransportConfig::Stdio {
            command: "monoharness-body-telegram".to_owned(),
            args: vec!["--stdio".to_owned()],
        }
    );
    let eff_legacy = eff
        .iter()
        .find(|p| p.id == "legacy-cli")
        .expect("eff legacy-cli");
    assert_eq!(eff_legacy.kind, PluginKind::Adapter);
    assert!(eff_legacy.enabled);

    let rbac = cfg.rbac.as_ref().expect("rbac populated");
    assert_eq!(rbac.fallback_role.as_deref(), Some("guest"));
    let trusted_role = rbac.roles.get("trusted").expect("trusted role");
    assert_eq!(trusted_role.base, RoleTier::Trusted);
    assert_eq!(trusted_role.approval, Some(ApprovalMode::Strict));
    assert_eq!(trusted_role.label.as_deref(), Some("Trusted Member"));
    assert_eq!(trusted_role.context.as_deref(), Some("verified friend"));

    let place_rule = rbac
        .places
        .get(&PlaceId::new("tg:group:100"))
        .expect("place rule");
    assert_eq!(place_rule.allow, vec!["tg.send", "command.help"]);
    assert_eq!(place_rule.deny, vec!["wallet.pay"]);

    assert_eq!(
        rbac.actor_roles.get(&ActorId::new("owner")),
        Some(&vec!["trusted".to_owned()])
    );
    assert_eq!(
        rbac.actor_roles.get(&ActorId::new("alice")),
        Some(&vec!["guest".to_owned()])
    );

    // Omitting [roles], [places], and [[person]].roles keeps rbac = None for 100% backward compat.
    let plain_toml = "version = 1\n[[person]]\nactor_id = \"owner\"\nowner = true\n";
    let plain_cfg = parse_config_str(plain_toml, &cfg_path, &sec_path).expect("plain cfg");
    assert!(plain_cfg.rbac.is_none());
}

fn dummy_plugin(id: &str, enabled: bool, deps: &[&str], opt_deps: &[&str]) -> PluginConfig {
    PluginConfig {
        id: id.to_owned(),
        display_name: None,
        enabled,
        kind: PluginKind::Capability,
        transport: BodyTransportConfig::Stdio {
            command: format!("bin-{id}"),
            args: Vec::new(),
        },
        dependencies: deps.iter().map(|s| (*s).to_owned()).collect(),
        optional_dependencies: opt_deps.iter().map(|s| (*s).to_owned()).collect(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    }
}

#[test]
fn dependency_resolver_orders_topologically_and_isolates_missing_or_cyclic_plugins() {
    let plugins = vec![
        // Depends on `base` (satisfied) and optional `rbac` (built-in)
        dummy_plugin("app", true, &["base"], &["rbac"]),
        // Base plugin with no deps
        dummy_plugin("base", true, &[], &[]),
        // Disabled plugin
        dummy_plugin("off", false, &[], &[]),
        // Missing required dep `off` (disabled) -> skipped!
        dummy_plugin("needs-off", true, &["off"], &[]),
        // Transitive dependent on `needs-off` -> also skipped!
        dummy_plugin("needs-needs-off", true, &["needs-off"], &[]),
        // Missing unknown dep -> skipped!
        dummy_plugin("broken", true, &["nonexistent"], &[]),
        // Cycle: cyc_a <-> cyc_b -> both skipped, sibling `independent` unaffected!
        dummy_plugin("cyc_a", true, &["cyc_b"], &[]),
        dummy_plugin("cyc_b", true, &["cyc_a"], &[]),
        // Independent plugin with optional dependency on cyclic plugin -> STILL boots!
        dummy_plugin("independent", true, &[], &["cyc_a"]),
    ];

    let plan = resolve_plugin_boot_order(&plugins, &["rbac"]);
    let ordered_ids: Vec<&str> = plan.ordered.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ordered_ids, vec!["base", "app", "independent"]);

    let skipped_ids: Vec<&str> = plan.skipped.iter().map(|s| s.id.as_str()).collect();
    assert!(skipped_ids.contains(&"needs-off"));
    assert!(skipped_ids.contains(&"needs-needs-off"));
    assert!(skipped_ids.contains(&"broken"));
    assert!(skipped_ids.contains(&"cyc_a"));
    assert!(skipped_ids.contains(&"cyc_b"));
    assert!(
        !skipped_ids.contains(&"off"),
        "disabled plugin filtered cleanly"
    );
    assert!(!skipped_ids.contains(&"independent"));

    // Requiring `"rbac"` fails if `"rbac"` is not in `builtin_features`, succeeds if present.
    let rbac_plugins = vec![dummy_plugin("rbac_consumer", true, &["rbac"], &[])];
    let without_rbac = resolve_plugin_boot_order(&rbac_plugins, &[]);
    assert!(without_rbac.ordered.is_empty());
    assert_eq!(without_rbac.skipped.len(), 1);
    assert_eq!(without_rbac.skipped[0].id, "rbac_consumer");

    let with_rbac = resolve_plugin_boot_order(&rbac_plugins, &["rbac"]);
    assert_eq!(with_rbac.ordered.len(), 1);
    assert!(with_rbac.skipped.is_empty());
}

#[tokio::test]
async fn connect_configured_plugins_injects_plugin_config_state_and_rbac_env_vars() {
    let (rt, _clock, _diag) = start_test_gateway().await;
    let handle = rt.handle();
    let tmp = TempDir::new().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let data_dir = tmp.path().join("data");

    // POSIX shell micro-plugin that echoes injected env vars in body/discover capability description.
    let script = r#"IFS= read -r _line
printf '{"jsonrpc":"2.0","id":1,"result":{"body_id":"env-echo-body","protocol_version":{"major":1,"minor":0},"capabilities":[{"id":"env.echo","description":"cfg=%s|state=%s|bstate=%s|rbac=%s","places":["env:place"],"flags":{"communicative":false,"identity_changing":false,"irreversible":false},"typical_latency_ms":5,"capability_schema_hash":"h1"}],"places":["env:place"]}}\n' "$MONOHARNESS_PLUGIN_CONFIG" "$MONOHARNESS_PLUGIN_STATE_DIR" "$MONOHARNESS_BODY_STATE_DIR" "$MONOHARNESS_RBAC_ENABLED"
sleep 2"#;

    let plugins = vec![
        PluginConfig {
            id: "broken-missing-dep".to_owned(),
            display_name: None,
            enabled: true,
            kind: PluginKind::Capability,
            transport: BodyTransportConfig::Stdio {
                command: "/nonexistent/bin".to_owned(),
                args: Vec::new(),
            },
            dependencies: vec!["missing-dep".to_owned()],
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        },
        PluginConfig {
            id: "echo-plugin".to_owned(),
            display_name: None,
            enabled: true,
            kind: PluginKind::Adapter,
            transport: BodyTransportConfig::Stdio {
                command: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), script.to_owned()],
            },
            dependencies: Vec::new(),
            optional_dependencies: vec!["rbac".to_owned()],
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        },
    ];

    let env_ctx = PluginEnvContext {
        config_dir: Some(cfg_dir.clone()),
        data_dir: Some(data_dir.clone()),
        rbac_enabled: true,
        ..Default::default()
    };

    let runlog = monoharness_gateway::RunLog::new(
        Arc::new(VirtualClock::new(Time::from_millis(1_000))),
        monoharness_gateway::DiagnosticSink::default(),
        None,
    );
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::new(VirtualClock::new(Time::from_millis(1_000))),
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        plugins,
    );
    sup.start_enabled().await;
    assert_eq!(
        sup.info("broken-missing-dep").expect("broken slot").state,
        monoharness_gateway::PluginState::Failed
    );
    let echo_info = sup.info("echo-plugin").expect("echo slot");
    assert_eq!(echo_info.state, monoharness_gateway::PluginState::Running);
    assert_eq!(echo_info.body_id.as_deref(), Some("env-echo-body"));

    let caps = handle.router().all_capabilities();
    let echo_cap = caps
        .iter()
        .find(|c| c.id == CapabilityId::new("env.echo"))
        .expect("env.echo capability registered");

    let expected_cfg = cfg_dir.join("plugins").join("echo-plugin.toml");
    let expected_state = data_dir.join("plugins").join("echo-plugin");
    let expected_desc = format!(
        "cfg={}|state={}|bstate={}|rbac=1",
        expected_cfg.display(),
        expected_state.display(),
        expected_state.display(),
    );
    assert_eq!(echo_cap.description, expected_desc);

    sup.shutdown().await;
    rt.shutdown().await;
}

#[test]
fn command_registry_help_and_execution_filter_by_rbac_without_llm() {
    let mut reg = CommandRegistry::new();
    let builtin_names: Vec<&str> = reg.all_commands().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        builtin_names,
        vec![
            "context", "doctor", "help", "link", "model", "plugins", "promises", "roles", "status",
            "usage", "whoami"
        ]
    );
    assert!(reg.get("approve").is_none());
    assert!(reg.get("deny").is_none());
    assert!(reg.get("/approve").is_none());
    assert!(reg.get("/deny").is_none());

    let tg_body = BodyId::new("body-telegram");
    reg.register_plugin_commands(
        &tg_body,
        vec![
            CommandSpec {
                name: "ping".to_owned(),
                summary: "Check adapter ping".to_owned(),
                usage: Some("/ping".to_owned()),
                permission: "tg.ping".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "admin_reset".to_owned(),
                summary: "Reset adapter cache".to_owned(),
                usage: Some("/admin_reset".to_owned()),
                permission: "tg.admin_reset".to_owned(),
                base_tier: Some(RoleTier::Admin),
                owner_plugin: None,
            },
        ],
    );

    let tmp = TempDir::new().expect("tempdir");
    let cfg = parse_config_str(
        r#"
version = 1

[roles]
fallback = "guest"

[roles.guest]
base = "guest"

[roles.admin]
base = "admin"

[[person]]
actor_id = "owner"
owner = true

[[person]]
actor_id = "alice"
roles = ["guest"]
"#,
        &tmp.path().join("monoharness.toml"),
        &tmp.path().join("secrets.toml"),
    )
    .expect("parse config");

    let rbac = cfg.rbac.as_ref().expect("rbac");
    let owner = ActorId::new("owner");
    let guest = ActorId::new("alice");
    let caps = vec![
        CapabilityId::new("tg.send"),
        CapabilityId::new("wallet.pay"),
    ];

    let guest_help =
        match reg.try_handle_slash_command("/help", &guest, &owner, None, Some(rbac), &caps) {
            Some(CommandOutcome::Handled {
                reply_text,
                actions: _,
            }) => reply_text,
            other => panic!("expected Handled for guest /help, got {other:?}"),
        };
    assert!(guest_help.contains("/help"));
    assert!(guest_help.contains("/whoami"));
    assert!(guest_help.contains("/status"));
    assert!(guest_help.contains("/ping"));
    assert!(!guest_help.contains("/context"));
    assert!(!guest_help.contains("/roles"));
    assert!(!guest_help.contains("/approve"));
    assert!(!guest_help.contains("/deny"));
    assert!(!guest_help.contains("/admin_reset"));

    let owner_help =
        match reg.try_handle_slash_command("/help", &owner, &owner, None, Some(rbac), &caps) {
            Some(CommandOutcome::Handled {
                reply_text,
                actions: _,
            }) => reply_text,
            other => panic!("expected Handled for owner /help, got {other:?}"),
        };
    assert!(owner_help.contains("/help"));
    assert!(owner_help.contains("/whoami"));
    assert!(owner_help.contains("/roles"));
    assert!(owner_help.contains("/context"));
    assert!(!owner_help.contains("/approve"));
    assert!(!owner_help.contains("/deny"));
    assert!(owner_help.contains("/status"));
    assert!(owner_help.contains("/ping"));
    assert!(owner_help.contains("/admin_reset"));

    // Guest and owner can both run /whoami.
    assert!(matches!(
        reg.try_handle_slash_command("/whoami", &guest, &owner, None, Some(rbac), &caps),
        Some(CommandOutcome::Handled { .. })
    ));
    assert!(matches!(
        reg.try_handle_slash_command("/whoami", &owner, &owner, None, Some(rbac), &caps),
        Some(CommandOutcome::Handled { .. })
    ));

    // Unauthorized command for guest is deterministically denied with zero LLM calls, while owner succeeds.
    let denied_roles =
        reg.try_handle_slash_command("/roles", &guest, &owner, None, Some(rbac), &caps);
    assert!(matches!(denied_roles, Some(CommandOutcome::Denied { .. })));
    let owner_roles =
        reg.try_handle_slash_command("/roles", &owner, &owner, None, Some(rbac), &caps);
    assert!(matches!(owner_roles, Some(CommandOutcome::Handled { .. })));

    // `/approve` and `/deny` are no longer built-in commands.
    assert_eq!(
        reg.try_handle_slash_command("/approve act-1", &guest, &owner, None, Some(rbac), &caps),
        None
    );
    assert_eq!(
        reg.try_handle_slash_command("/approve act-1", &owner, &owner, None, Some(rbac), &caps),
        None
    );
    assert_eq!(
        reg.try_handle_slash_command("/deny act-1", &owner, &owner, None, Some(rbac), &caps),
        None
    );

    // Permitted plugin command returns ForwardToPlugin; admin-only plugin command is denied for guest.
    let fwd =
        reg.try_handle_slash_command("/ping verbose", &guest, &owner, None, Some(rbac), &caps);
    assert_eq!(
        fwd,
        Some(CommandOutcome::ForwardToPlugin {
            body_id: tg_body.clone(),
            command: "ping".to_owned(),
            args: "verbose".to_owned(),
        })
    );
    let denied_admin_reset =
        reg.try_handle_slash_command("/admin_reset", &guest, &owner, None, Some(rbac), &caps);
    assert!(matches!(
        denied_admin_reset,
        Some(CommandOutcome::Denied { .. })
    ));
    let fwd_admin_reset =
        reg.try_handle_slash_command("/admin_reset now", &owner, &owner, None, Some(rbac), &caps);
    assert_eq!(
        fwd_admin_reset,
        Some(CommandOutcome::ForwardToPlugin {
            body_id: tg_body.clone(),
            command: "admin_reset".to_owned(),
            args: "now".to_owned(),
        })
    );

    // Disconnecting plugin unregisters only its commands; built-ins stay registered.
    reg.unregister_plugin_commands(&tg_body);
    assert!(reg.get("ping").is_none());
    assert!(reg.get("status").is_some());
    assert!(reg.get("context").is_some());
    assert!(reg.get("help").is_some());
}

#[tokio::test]
async fn secrets_toml_env_forwards_into_plugins_respects_process_env_and_redacts_logs() {
    let tmp = TempDir::new().expect("tempdir");
    let missing_path = tmp.path().join("missing-secrets.toml");
    assert!(
        load_plugin_env_secrets(&missing_path)
            .expect("missing secrets file returns empty")
            .is_empty()
    );

    let json_path = tmp.path().join("json-secrets.toml");
    std::fs::write(&json_path, r#"{"model_api_key":"sk-test-json-123456"}"#).expect("write json");
    assert!(
        load_plugin_env_secrets(&json_path)
            .expect("json secrets returns empty env")
            .is_empty()
    );

    let bad_env_path = tmp.path().join("bad-env-secrets.toml");
    std::fs::write(&bad_env_path, "[env]\nTELEGRAM_BOT_TOKEN = 123\n").expect("write bad env");
    assert!(matches!(
        load_plugin_env_secrets(&bad_env_path),
        Err(SecretsLoadError::Parse { .. })
    ));

    let secrets_path = tmp.path().join("secrets.toml");
    std::fs::write(
        &secrets_path,
        r#"
model_api_key = "provider-key-abc-999"

[env]
TELEGRAM_BOT_TOKEN = "tg-bot-token-secret-12345"
TAVILY_API_KEY = "tvly-secret-67890"
EMPTY_IGNORED = "   "
"#,
    )
    .expect("write secrets.toml");

    // `[env]` entries do not break ProviderSecrets loading.
    let provider_secrets =
        load_provider_secrets(Some(&secrets_path), |_| None).expect("load provider secrets");
    assert_eq!(
        provider_secrets
            .model_api_key
            .as_ref()
            .map(SecretString::expose),
        Some("provider-key-abc-999")
    );

    let mut plugin_env = load_plugin_env_secrets(&secrets_path).expect("load [env] secrets");
    assert_eq!(plugin_env.len(), 2);
    assert_eq!(
        plugin_env
            .get("TELEGRAM_BOT_TOKEN")
            .map(SecretString::expose),
        Some("tg-bot-token-secret-12345")
    );
    assert_eq!(
        plugin_env.get("TAVILY_API_KEY").map(SecretString::expose),
        Some("tvly-secret-67890")
    );

    // Explicit process env takes precedence over `[env]` from secrets.toml.
    let existing_env_key = std::env::vars_os()
        .find_map(|(k, _)| k.into_string().ok())
        .expect("at least one process env var");
    plugin_env.insert(
        existing_env_key.clone(),
        SecretString::new("should-not-override-process-env"),
    );

    let env_ctx = PluginEnvContext {
        config_dir: Some(tmp.path().join("cfg")),
        data_dir: Some(tmp.path().join("data")),
        rbac_enabled: false,
        plugin_env,
    };
    let built_envs = build_plugin_env("telegram", &env_ctx);
    assert!(
        built_envs
            .iter()
            .any(|(k, v)| k == "TELEGRAM_BOT_TOKEN" && v == "tg-bot-token-secret-12345")
    );
    assert!(
        !built_envs.iter().any(|(k, _)| k == &existing_env_key),
        "process env key '{existing_env_key}' must take precedence over secrets.toml [env]"
    );

    // Spawn a stdio plugin via `PluginSupervisor::start_enabled` and verify both env forwarding and redaction.
    let (rt, clock, diagnostics) = start_test_gateway().await;
    let handle = rt.handle();
    diagnostics.register_secret_values(env_ctx.plugin_env.values().map(SecretString::expose));
    let script = r#"IFS= read -r _line
printf '{"jsonrpc":"2.0","id":1,"result":{"body_id":"tg-env-body","protocol_version":{"major":1,"minor":0},"capabilities":[{"id":"tg.env.check","description":"tok=%s%s","places":["tg:chat:1"],"flags":{"communicative":false,"identity_changing":false,"irreversible":false},"typical_latency_ms":5,"capability_schema_hash":"h1"}],"places":["tg:chat:1"]}}\n' "$TELEGRAM_BOT_TOKEN" "$TAVILY_API_KEY"
sleep 2"#;
    let plugins = vec![PluginConfig {
        id: "telegram".to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Adapter,
        transport: BodyTransportConfig::Stdio {
            command: "/bin/sh".to_owned(),
            // It names one of the two keys, so it starts with that one.
            args: ["-c", script, "sh", "--token-env", "TELEGRAM_BOT_TOKEN"]
                .map(str::to_owned)
                .to_vec(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    }];

    let runlog = monoharness_gateway::RunLog::new(
        Arc::clone(&clock) as Arc<dyn Clock>,
        diagnostics.clone(),
        None,
    );
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        plugins,
    );
    sup.start_enabled().await;
    assert_eq!(
        sup.info("telegram").expect("telegram slot").state,
        monoharness_gateway::PluginState::Running
    );

    let caps = handle.router().all_capabilities();
    let check_cap = caps
        .iter()
        .find(|c| c.id == CapabilityId::new("tg.env.check"))
        .expect("tg.env.check capability");
    assert_eq!(check_cap.description, "tok=tg-bot-token-secret-12345");

    diagnostics.log(
        clock.now(),
        LogLevel::Warn,
        "test.redaction",
        "leaked token tg-bot-token-secret-12345 and tvly-secret-67890",
    );
    let recs = diagnostics.records();
    let last = recs.last().expect("diagnostic record");
    assert!(!last.message.contains("tg-bot-token-secret-12345"));
    assert!(!last.message.contains("tvly-secret-67890"));
    assert!(last.message.contains("[REDACTED]"));

    sup.shutdown().await;
    rt.shutdown().await;
}

struct MockAdapterEndpoint {
    outbound_tx: mpsc::UnboundedSender<String>,
    responses_rx: mpsc::UnboundedReceiver<Waist2Response<Value>>,
    executed_rx: mpsc::UnboundedReceiver<ActionExecuteParams>,
    task: tokio::task::JoinHandle<()>,
}

fn spawn_adapter_with_meta<R, W>(
    body_id: &str,
    places: Vec<PlaceId>,
    caps: Vec<&str>,
    meta: Option<Value>,
    reader: R,
    mut writer: W,
) -> MockAdapterEndpoint
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<String>();
    let (responses_tx, responses_rx) = mpsc::unbounded_channel::<Waist2Response<Value>>();
    let (executed_tx, executed_rx) = mpsc::unbounded_channel::<ActionExecuteParams>();

    let bid = BodyId::new(body_id);
    let cap_descs: Vec<CapabilityDescriptor> = caps
        .into_iter()
        .map(|cid| CapabilityDescriptor {
            id: CapabilityId::new(cid),
            description: format!("Capability {cid}"),
            places: places.clone(),
            flags: CapabilityFlags {
                communicative: true,
                identity_changing: false,
                irreversible: false,
                pin_static_core: cid == "chat.speak",
                gateway_internal: cid == "approval.prompt",
                handles_credentials_or_money: cid == "wallet.pay",
                ..CapabilityFlags::default()
            },
            typical_latency_ms: 10,
            capability_schema_hash: CapabilitySchemaHash::new("h1"),
            sensed_effect: None,
            parameters: None,
        })
        .collect();

    let task = tokio::spawn(async move {
        let mut buf_reader = TokioBufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                biased;
                maybe_out = outbound_rx.recv() => {
                    match maybe_out {
                        Some(msg) => {
                            if writer.write_all(msg.as_bytes()).await.is_err()
                                || writer.write_all(b"\n").await.is_err()
                                || writer.flush().await.is_err()
                            {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                read_res = buf_reader.read_line(&mut line) => {
                    let Ok(n) = read_res else { break; };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let raw: Value = serde_json::from_str(trimmed).expect("valid json");
                    if raw.get("method").is_none() {
                        if let Ok(resp) = serde_json::from_value::<Waist2Response<Value>>(raw) {
                            let _ = responses_tx.send(resp);
                        }
                        continue;
                    }
                    let req: Waist2Request<Value> = serde_json::from_value(raw).expect("valid req");
                    match req.method {
                        Waist2Method::BodyDiscover => {
                            let _p: BodyDiscoverParams = serde_json::from_value(req.params).expect("discover");
                            let res = BodyDiscoverResult {
                                body_id: bid.clone(),
                                protocol_version: CURRENT_PROTOCOL_VERSION,
                                capabilities: cap_descs.clone(),
                                places: places.clone(),
                            };
                            let mut val = serde_json::to_value(res).unwrap();
                            if let Some(m) = &meta {
                                val.as_object_mut().unwrap().insert("_meta".to_owned(), m.clone());
                            }
                            let resp = serde_json::to_string(&Waist2Response::ok(req.id, val)).unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                        }
                        Waist2Method::ActionExecute => {
                            let params: ActionExecuteParams = serde_json::from_value(req.params).expect("exec");
                            let _ = executed_tx.send(params.clone());
                            let receipt = Receipt {
                                action_id: params.action_id,
                                capability_id: params.capability_id,
                                outcome: ReceiptOutcome::Done,
                                reason_code: None,
                                detail: Some("ok".to_owned()),
                                termination_reason: Some(TerminationReason::Normal),
                                progress: Some(1.0),
                                delivered_units: Some(1),
                                h_act: params.h_act,
                                timestamp_ms: Time::from_millis(5_000_050),
                            };
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                ActionExecuteResult {
                                    accepted: true,
                                    receipt: Some(receipt),
                                },
                            ))
                            .unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                        }
                        Waist2Method::BodyShutdown => {
                            let resp = serde_json::to_string(&Waist2Response::ok(
                                req.id,
                                monoharness_protocol::BodyShutdownResult { accepted: true },
                            ))
                            .unwrap();
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.write_all(b"\n").await;
                            let _ = writer.flush().await;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    MockAdapterEndpoint {
        outbound_tx,
        responses_rx,
        executed_rx,
        task,
    }
}

#[test]
fn generic_approval_prompt_dispatch_and_attested_adapter_resolve_with_identity() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = parse_config_str(
        r#"
version = 1

[model]

[[person]]
actor_id = "owner"
owner = true
body_id = "body-telegram"
account_id = "tg:user:123"
"#,
        &tmp.path().join("monoharness.toml"),
        &tmp.path().join("secrets.toml"),
    )
    .expect("parse cfg");

    let owner = ActorId::new("owner");
    let mac_key = derive_approval_mac_key(b"wave2-approval-prompt-key");
    let clock = Arc::new(VirtualClock::new(Time::from_millis(5_000_000)));

    let mut snap = ValveSnapshot::new(monoharness_core::LogSeq::ZERO, clock.now());
    snap.owner_actor_id = Some(owner.clone());
    snap.known_actors.insert(owner.clone());
    snap.known_actors.insert(ActorId::new("soul"));
    snap.active_context_audience = Some(Audience::new([owner.clone(), ActorId::new("soul")]));
    let mut valve = Valve::with_default_policies(ValveConfig::default(), snap).expect("valve");
    valve.set_approval_attestation_key(mac_key);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async move {
        let scripted = Arc::new(ScriptedModelProvider::from_replies([ScriptedReply::text(
            json!({
                "acts": [{
                    "act": "act",
                    "capability_id": "wallet.pay",
                    "places": ["tg:chat:1"],
                    "people": ["owner"],
                    "payload": [112, 97, 121],
                    "motivation": 4,
                    "confidence_0_20": 18,
                    "used_ids": [],
                    "expected": null,
                    "domain": null
                }]
            })
            .to_string(),
        )]));

        let id_resolver =
            Arc::new(IdentityResolver::new(cfg.identity.clone(), &cfg.persons, None).expect("id"));
        let runtime = GatewayRuntime::start(
            cfg,
            &ProviderSecrets::default(),
            || Ok(MemStore::new()),
            CoreConfig {
                seed: 41,
                ..CoreConfig::default()
            },
            ValveDoorController::new(valve),
            GatewayOptions {
                seams: GatewaySeams {
                    identity: Some(id_resolver),
                    ..Default::default()
                },
                ..runtime_options(&ProviderSecrets::default(), clock.clone(), Some(scripted))
            },
        )
        .await
        .expect("start gateway");

        let handle = runtime.handle();

        // Adapter 1: declares `approval.prompt` + `_meta.commands`.
        let (gw1, b1) = tokio::io::duplex(64 * 1024);
        let (gw1_r, gw1_w) = tokio::io::split(gw1);
        let (b1_r, b1_w) = tokio::io::split(b1);
        let mut ep_prompt = spawn_adapter_with_meta(
            "body-telegram",
            vec![PlaceId::new("tg:chat:1")],
            vec!["wallet.pay", CAPABILITY_APPROVAL_PROMPT],
            Some(json!({
                "commands": [{
                    "name": "ping",
                    "summary": "Ping adapter",
                    "permission": "tg.ping",
                    "base_tier": "guest"
                }]
            })),
            b1_r,
            b1_w,
        );
        handle
            .connect_ndjson_body(gw1_r, gw1_w, Some(BodyId::new("body-telegram")))
            .await
            .expect("connect body-telegram");
        handle.register_out_of_band_control_body(BodyId::new("body-telegram"));

        // Adapter 2: does NOT declare `approval.prompt`.
        let (gw2, b2) = tokio::io::duplex(64 * 1024);
        let (gw2_r, gw2_w) = tokio::io::split(gw2);
        let (b2_r, b2_w) = tokio::io::split(b2);
        let ep_plain = spawn_adapter_with_meta(
            "body-plain",
            vec![PlaceId::new("plain:chat:1")],
            vec!["plain.send"],
            None,
            b2_r,
            b2_w,
        );
        handle
            .connect_ndjson_body(gw2_r, gw2_w, Some(BodyId::new("body-plain")))
            .await
            .expect("connect body-plain");

        // Verify _meta.commands from body/discover was automatically registered.
        assert!(
            handle
                .command_registry()
                .lock()
                .expect("lock")
                .get("ping")
                .is_some()
        );

        // Trigger held action via percept from tg:user:123 (resolved to `owner`).
        let mut p = Percept::minimal(
            ActorId::new("tg:user:123"),
            PlaceId::new("tg:chat:1"),
            Audience::new([ActorId::new("tg:user:123"), ActorId::new("soul")]),
            Time::from_millis(5_000_000),
            OpaquePayload::from_bytes(b"pay 10"),
        );
        p.addressees = vec![ActorId::new("soul")];
        p.taint = Taint::Trusted;

        let percept_req = Waist2Request::new(
            Some(RpcId::Int(1)),
            Waist2Method::PerceptEmit,
            PerceptEmitParams::from_percept(Waist2Headers::new("p1"), p),
        );
        ep_prompt
            .outbound_tx
            .send(serde_json::to_string(&percept_req).unwrap())
            .unwrap();
        let _ = ep_prompt.responses_rx.recv().await;

        let mut held_info = None;
        for _ in 0..50 {
            let events = handle.read_events().await.expect("events");
            for ev in &events {
                if let Some(EventDetail::Receipt {
                    action_id,
                    outcome: ReceiptOutcome::Held,
                    h_act: Some(h_act),
                    ..
                }) = &ev.detail
                {
                    held_info = Some((action_id.clone(), h_act.clone()));
                }
            }
            if held_info.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let (action_id, h_act) = held_info.expect("action held");

        let prompt_req = ApprovalPromptRequest {
            action_id: action_id.clone(),
            h_act: h_act.clone(),
            state_epoch: 0,
            capability_id: CapabilityId::new("wallet.pay"),
            target_places: vec![PlaceId::new("tg:chat:1")],
            summary: "Approve wallet.pay?".to_owned(),
            warning: None,
            expires_at_ms: Time::from_millis(5_300_000),
        };

        // Adapter without `approval.prompt` returns Ok(false) cleanly.
        let plain_sent = handle
            .router()
            .dispatch_approval_prompt(
                None,
                &PlaceId::new("plain:chat:1"),
                Audience::new([owner.clone()]),
                &prompt_req,
            )
            .await
            .expect("dispatch plain");
        assert!(!plain_sent);

        // Adapter declaring `approval.prompt` receives action/execute and returns Ok(true).
        let tg_sent = handle
            .router()
            .dispatch_approval_prompt(
                None,
                &PlaceId::new("tg:chat:1"),
                Audience::new([owner.clone()]),
                &prompt_req,
            )
            .await
            .expect("dispatch tg");
        assert!(tg_sent);

        let prompt_exec = ep_prompt.executed_rx.recv().await.expect("prompt exec");
        assert_eq!(
            prompt_exec.capability_id,
            CapabilityId::new(CAPABILITY_APPROVAL_PROMPT)
        );
        let decoded_prompt: ApprovalPromptRequest =
            serde_json::from_slice(prompt_exec.payload.as_bytes()).expect("prompt payload");
        assert_eq!(decoded_prompt.action_id, action_id);

        // Non-owner raw account `tg:user:999` tapping button fails deterministically in Valve.
        clock.advance_by(1_000);
        let sig = sign_approval_resolution(
            &mac_key,
            &action_id,
            &h_act,
            0,
            true,
            Time::from_millis(5_001_000),
        );
        let non_owner_resolve = Waist2Request::new(
            Some(RpcId::Int(2)),
            Waist2Method::ApprovalResolve,
            ApprovalResolveParams {
                headers: Waist2Headers::new("res-non-owner"),
                action_id: action_id.clone(),
                h_act: h_act.clone(),
                state_epoch: 0,
                approved: true,
                resolver: ActorId::new("tg:user:999"),
                resolved_at_ms: Time::from_millis(5_001_000),
                signature: Some(sig.clone()),
                out_of_band_channel: true,
                reason: None,
            },
        );
        ep_prompt
            .outbound_tx
            .send(serde_json::to_string(&non_owner_resolve).unwrap())
            .unwrap();
        let non_owner_resp = ep_prompt.responses_rx.recv().await.expect("non-owner resp");
        assert!(
            non_owner_resp.error.is_some(),
            "non-owner approval/resolve must be refused"
        );

        // Owner raw account `tg:user:123` resolves via `IdentityResolver` -> `"owner"` and succeeds!
        let owner_resolve = Waist2Request::new(
            Some(RpcId::Int(3)),
            Waist2Method::ApprovalResolve,
            ApprovalResolveParams {
                headers: Waist2Headers::new("res-owner"),
                action_id: action_id.clone(),
                h_act: h_act.clone(),
                state_epoch: 0,
                approved: true,
                resolver: ActorId::new("tg:user:123"),
                resolved_at_ms: Time::from_millis(5_001_000),
                signature: Some(sig),
                out_of_band_channel: true,
                reason: None,
            },
        );
        ep_prompt
            .outbound_tx
            .send(serde_json::to_string(&owner_resolve).unwrap())
            .unwrap();
        let owner_resp = ep_prompt.responses_rx.recv().await.expect("owner resp");
        assert!(
            owner_resp.error.is_none(),
            "expected owner approval/resolve to succeed, got {:?}",
            owner_resp.error
        );
        let parsed_res: ApprovalResolveResult =
            serde_json::from_value(owner_resp.result.unwrap()).expect("res");
        assert!(parsed_res.applied);

        let wallet_exec = loop {
            let exec = ep_prompt.executed_rx.recv().await.expect("wallet exec");
            if exec.capability_id == CapabilityId::new(CAPABILITY_APPROVAL_PROMPT) {
                continue;
            }
            break exec;
        };
        assert_eq!(wallet_exec.action_id, action_id);
        assert_eq!(wallet_exec.capability_id, CapabilityId::new("wallet.pay"));

        runtime.shutdown().await;
        let _ = ep_prompt.task.await;
        let _ = ep_plain.task.await;
    });
}

#[test]
fn body_discover_meta_display_name_and_config_display_name_are_captured() {
    let toml_src = r#"
version = 1

[plugins.matrix]
display_name = "Matrix Bridge"
enabled = true
kind = "adapter"
transport = "stdio"
command = "body-matrix"
"#;
    let tmp = TempDir::new().expect("tempdir");
    let parsed = parse_config_str(
        toml_src,
        &tmp.path().join("monoharness.toml"),
        &tmp.path().join("secrets.toml"),
    )
    .expect("parse plugin display_name");
    let matrix = parsed
        .plugins
        .iter()
        .find(|p| p.id == "matrix")
        .expect("matrix plugin");
    assert_eq!(matrix.display_name.as_deref(), Some("Matrix Bridge"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (runtime, _clock, _diag) = start_test_gateway().await;
        let handle = runtime.handle();
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_r, gw_w) = tokio::io::split(gw_stream);
        let (body_r, body_w) = tokio::io::split(body_stream);
        let meta = serde_json::json!({
            "display_name": "Matrix Bridge",
            "capability_labels": {
                "chat.speak": "Send Matrix Messages"
            }
        });
        let ep = spawn_adapter_with_meta(
            "body-matrix",
            vec![PlaceId::new("mx:room:1")],
            vec!["chat.speak"],
            Some(meta),
            body_r,
            body_w,
        );
        let bid = handle
            .connect_ndjson_body(gw_r, gw_w, Some(BodyId::new("body-matrix")))
            .await
            .expect("connect body-matrix");
        let names = handle.router().body_display_names();
        assert_eq!(names.get(&bid).map(String::as_str), Some("Matrix Bridge"));
        let cap_labels = handle.router().body_capability_labels();
        assert_eq!(
            cap_labels
                .get(&bid)
                .and_then(|m| m.get("chat.speak"))
                .map(String::as_str),
            Some("Send Matrix Messages")
        );

        runtime.shutdown().await;
        let _ = ep.task.await;
    });
}

#[allow(clippy::too_many_arguments)]
fn write_lazy_plugin(
    dir: &std::path::Path,
    plugin_id: &str,
    body_id: &str,
    cap_id: &str,
    place: &str,
    activation_events: &[&str],
    spawn_log: Option<&std::path::Path>,
    exec_log: Option<&std::path::Path>,
) -> PluginConfig {
    let pdir = dir.join(plugin_id);
    std::fs::create_dir_all(&pdir).expect("plugin dir");
    let acts = activation_events
        .iter()
        .map(|e| format!("\"{e}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest = format!(
        "id = \"{plugin_id}\"\nversion = \"0.1.0\"\n[contributes]\nactivation_events = [{acts}]\n"
    );
    std::fs::write(pdir.join("manifest.toml"), manifest).expect("manifest");
    let bin = pdir.join("run.sh");
    let spawn_stmt = spawn_log
        .map(|p| format!("echo spawn >> '{}'\n", p.display()))
        .unwrap_or_default();
    let exec_stmt = exec_log
        .map(|p| format!("echo exec >> '{}'\n", p.display()))
        .unwrap_or_default();
    let script = format!(
        r#"#!/bin/sh
{spawn_stmt}while IFS= read -r line; do
  case "$line" in
    *'"method":"body/discover"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"body_id":"{body_id}","protocol_version":{{"major":1,"minor":0}},"capabilities":[{{"id":"{cap_id}","description":"lazy","places":["{place}"],"flags":{{"communicative":false,"identity_changing":false,"irreversible":false}},"typical_latency_ms":5,"capability_schema_hash":"h1"}}],"places":["{place}"]}}}}\n' "$id"
      ;;
    *'"method":"action/execute"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      aid=$(printf '%s' "$line" | sed -n 's/.*"action_id":"\([^"]*\)".*/\1/p')
      {exec_stmt}printf '{{"jsonrpc":"2.0","id":%s,"result":{{"accepted":true,"receipt":{{"action_id":"%s","capability_id":"{cap_id}","outcome":"done","termination_reason":"normal","detail":"ok","timestamp_ms":1000}}}}}}\n' "$id" "$aid"
      ;;
    *'"method":"body/shutdown"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
    );
    std::fs::write(&bin, script).expect("script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();
    }
    PluginConfig {
        id: plugin_id.to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Capability,
        transport: BodyTransportConfig::Stdio {
            command: bin.display().to_string(),
            args: Vec::new(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    }
}

fn test_action(id: &str, cap_id: &str, place: &str) -> monoharness_protocol::Action {
    monoharness_protocol::Action {
        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
        action_id: monoharness_protocol::ActionId::new(id),
        capability_id: CapabilityId::new(cap_id),
        places: vec![PlaceId::new(place)],
        audience: Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        origin_actor: monoharness_protocol::OriginActor::new(ActorId::new("soul")),
        taint: Taint::Trusted,
        payload: OpaquePayload::from_bytes(b"{}"),
        correlation_id: None,
        expected_effect: None,
        h_act: None,
        timestamp_ms: Time::from_millis(1_000),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_capability_and_place() {
    let tmp = TempDir::new().expect("tempdir");
    let exec_cap = tmp.path().join("cap.exec");
    let exec_place = tmp.path().join("place.exec");
    let cap_cfg = write_lazy_plugin(
        tmp.path(),
        "lazy-cap",
        "lazy-cap-body",
        "lazy.ping",
        "lazy:cap",
        &["on_capability:lazy.ping"],
        None,
        Some(&exec_cap),
    );
    let place_cfg = write_lazy_plugin(
        tmp.path(),
        "lazy-place",
        "lazy-place-body",
        "place.ping",
        "lazy:room",
        &["on_place:lazy:"],
        None,
        Some(&exec_place),
    );

    let (rt, clock, diag) = start_test_gateway().await;
    let handle = rt.handle();
    let runlog = monoharness_gateway::RunLog::new(Arc::clone(&clock) as Arc<dyn Clock>, diag, None);
    let env_ctx = PluginEnvContext {
        data_dir: Some(tmp.path().join("data")),
        ..Default::default()
    };
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![cap_cfg, place_cfg],
    );
    sup.start_enabled().await;
    assert_eq!(
        sup.info("lazy-cap").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );
    assert_eq!(
        sup.info("lazy-place").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle
            .router()
            .dispatch_action_for_soul(test_action("act-cap", "lazy.ping", "web:soul"), None),
    )
    .await
    .expect("capability dispatch timed out");
    assert_eq!(
        sup.info("lazy-cap").unwrap().state,
        monoharness_gateway::PluginState::Running
    );
    assert!(
        exec_cap.exists(),
        "capability call must execute after start"
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle
            .router()
            .dispatch_action_for_soul(test_action("act-pl", "place.ping", "lazy:room"), None),
    )
    .await
    .expect("place dispatch timed out");
    assert_eq!(
        sup.info("lazy-place").unwrap().state,
        monoharness_gateway::PluginState::Running
    );
    assert!(exec_place.exists(), "place call must execute after start");

    sup.shutdown().await;
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_concurrent_actions_start_once() {
    let tmp = TempDir::new().expect("tempdir");
    let spawn_log = tmp.path().join("spawn.log");
    let exec_log = tmp.path().join("exec.log");
    let cfg = write_lazy_plugin(
        tmp.path(),
        "lazy-once",
        "lazy-once-body",
        "once.ping",
        "once:place",
        &["on_capability:once.ping"],
        Some(&spawn_log),
        Some(&exec_log),
    );
    let (rt, clock, diag) = start_test_gateway().await;
    let handle = rt.handle();
    let runlog = monoharness_gateway::RunLog::new(Arc::clone(&clock) as Arc<dyn Clock>, diag, None);
    let env_ctx = PluginEnvContext {
        data_dir: Some(tmp.path().join("data")),
        ..Default::default()
    };
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![cfg],
    );
    sup.start_enabled().await;
    assert_eq!(
        sup.info("lazy-once").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );

    let r1 = handle.router().clone();
    let r2 = handle.router().clone();
    tokio::time::timeout(std::time::Duration::from_secs(10), async move {
        tokio::join!(
            r1.dispatch_action_for_soul(test_action("act-c1", "once.ping", "once:place"), None),
            r2.dispatch_action_for_soul(test_action("act-c2", "once.ping", "once:place"), None),
        )
    })
    .await
    .expect("concurrent dispatch timed out");

    let spawns = std::fs::read_to_string(&spawn_log).unwrap_or_default();
    assert_eq!(
        spawns.lines().count(),
        1,
        "must start once, got: {spawns:?}"
    );
    let execs = std::fs::read_to_string(&exec_log).unwrap_or_default();
    assert_eq!(
        execs.lines().count(),
        2,
        "both actions must execute, got: {execs:?}"
    );

    sup.shutdown().await;
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_for_the_assistant_that_calls_it() {
    let tmp = TempDir::new().expect("tempdir");
    let (rt, clock, diag) = start_test_gateway().await;
    let router = rt.handle().router().clone();
    let mut assistants = Vec::new();
    for soul in ["first", "second"] {
        let dir = tmp.path().join(soul);
        std::fs::create_dir_all(&dir).expect("soul dir");
        let execs = dir.join("exec.log");
        let cfg = write_lazy_plugin(
            &dir,
            "lazy-own",
            "lazy-own-body",
            "own.ping",
            "own:place",
            &["on_capability:own.ping"],
            None,
            Some(&execs),
        );
        let sup = monoharness_gateway::PluginSupervisor::new_for_soul_with_router(
            router.clone(),
            PluginEnvContext {
                data_dir: Some(dir.join("data")),
                ..Default::default()
            },
            Arc::clone(&clock) as Arc<dyn Clock>,
            monoharness_gateway::RunLog::new(
                Arc::clone(&clock) as Arc<dyn Clock>,
                diag.clone(),
                None,
            ),
            monoharness_gateway::RestartPolicy::default(),
            vec![cfg],
            soul.to_owned(),
        );
        sup.start_enabled().await;
        assistants.push((soul, sup, execs));
    }

    // The assistant whose plugins were set up first still reaches its own, and only its own.
    let call = router.dispatch_action_for_soul(
        test_action("act-own", "own.ping", "own:place"),
        Some("first"),
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), call)
        .await
        .expect("dispatch timed out");
    assert!(assistants[0].2.exists(), "the caller's plugin ran");
    assert!(!assistants[1].2.exists(), "the other one did not");
    assert_eq!(
        assistants[1].1.info("lazy-own").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );

    for (_, sup, _) in assistants {
        sup.shutdown().await;
    }
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_ignores_disabled_unmatched_and_crashed() {
    let tmp = TempDir::new().expect("tempdir");
    let mut disabled = write_lazy_plugin(
        tmp.path(),
        "lazy-disabled",
        "lazy-disabled-body",
        "dis.ping",
        "dis:place",
        &["on_capability:dis.ping"],
        None,
        None,
    );
    disabled.enabled = false;
    let unmatched = write_lazy_plugin(
        tmp.path(),
        "lazy-other",
        "lazy-other-body",
        "unmatched.ping",
        "unmatched:place",
        &["on_capability:something.else"],
        None,
        None,
    );
    let broken_dir = tmp.path().join("lazy-crashed");
    std::fs::create_dir_all(&broken_dir).unwrap();
    std::fs::write(
        broken_dir.join("manifest.toml"),
        "id = \"lazy-crashed\"\nversion = \"0.1.0\"\n[contributes]\nactivation_events = [\"on_capability:crash.ping\"]\n",
    )
    .unwrap();
    let broken_bin = broken_dir.join("missing.sh");
    let crashed = PluginConfig {
        id: "lazy-crashed".to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Capability,
        transport: BodyTransportConfig::Stdio {
            command: broken_bin.display().to_string(),
            args: Vec::new(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };
    let (rt, clock, diag) = start_test_gateway().await;
    let handle = rt.handle();
    let runlog = monoharness_gateway::RunLog::new(Arc::clone(&clock) as Arc<dyn Clock>, diag, None);
    let env_ctx = PluginEnvContext {
        data_dir: Some(tmp.path().join("data")),
        ..Default::default()
    };
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![disabled, unmatched, crashed],
    );
    sup.start_enabled().await;
    // Crash the broken plugin once so it enters Failed state.
    let _ = sup.start("lazy-crashed").await;
    assert_eq!(
        sup.info("lazy-crashed").unwrap().state,
        monoharness_gateway::PluginState::Failed
    );

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        handle
            .router()
            .dispatch_action_for_soul(test_action("act-dis", "dis.ping", "dis:place"), None)
            .await;
        handle
            .router()
            .dispatch_action_for_soul(
                test_action("act-unm", "unmatched.ping", "unmatched:place"),
                None,
            )
            .await;
        handle
            .router()
            .dispatch_action_for_soul(test_action("act-cr", "crash.ping", "crash:place"), None)
            .await;
    })
    .await
    .expect("ignored dispatch timed out");

    assert_eq!(
        sup.info("lazy-disabled").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );
    assert_eq!(
        sup.info("lazy-other").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );
    assert_eq!(
        sup.info("lazy-crashed").unwrap().state,
        monoharness_gateway::PluginState::Failed
    );
    let mut refused_ids = Vec::new();
    for _ in 0..50 {
        let events = handle.read_events().await.expect("events");
        refused_ids = events
            .iter()
            .filter_map(|e| match &e.detail {
                Some(monoharness_core::EventDetail::Receipt {
                    action_id,
                    outcome: monoharness_protocol::ReceiptOutcome::Refused,
                    ..
                }) => Some(action_id.as_str().to_owned()),
                _ => None,
            })
            .collect();
        if ["act-dis", "act-unm", "act-cr"]
            .iter()
            .all(|exp| refused_ids.iter().any(|r| r == exp))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    for expected in ["act-dis", "act-unm", "act-cr"] {
        assert!(
            refused_ids.iter().any(|r| r == expected),
            "expected refusal receipt for {expected}, got {refused_ids:?}"
        );
    }

    sup.shutdown().await;
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_fail_refuses_once() {
    let tmp = TempDir::new().expect("tempdir");
    let pdir = tmp.path().join("lazy-fail");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(
        pdir.join("manifest.toml"),
        "id = \"lazy-fail\"\nversion = \"0.1.0\"\n[contributes]\nactivation_events = [\"on_capability:fail.ping\"]\n",
    )
    .unwrap();
    let bin = pdir.join("fail.sh");
    std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();
    }
    let cfg = PluginConfig {
        id: "lazy-fail".to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Capability,
        transport: BodyTransportConfig::Stdio {
            command: bin.display().to_string(),
            args: Vec::new(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    };

    let (rt, clock, diag) = start_test_gateway().await;
    let handle = rt.handle();
    let runlog = monoharness_gateway::RunLog::new(Arc::clone(&clock) as Arc<dyn Clock>, diag, None);
    let env_ctx = PluginEnvContext {
        data_dir: Some(tmp.path().join("data")),
        ..Default::default()
    };
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![cfg],
    );
    sup.start_enabled().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle
            .router()
            .dispatch_action_for_soul(test_action("act-fail", "fail.ping", "fail:place"), None),
    )
    .await
    .expect("fail dispatch timed out");

    let mut matching_receipts = 0;
    for _ in 0..50 {
        let events = handle.read_events().await.expect("events");
        matching_receipts = events
            .iter()
            .filter(|e| {
                matches!(
                    &e.detail,
                    Some(monoharness_core::EventDetail::Receipt {
                        action_id,
                        outcome: monoharness_protocol::ReceiptOutcome::Refused,
                        ..
                    }) if action_id.as_str() == "act-fail"
                )
            })
            .count();
        if matching_receipts > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(matching_receipts, 1, "action must be refused exactly once");

    sup.shutdown().await;
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_starts_on_demand_ui_event() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = write_lazy_plugin(
        tmp.path(),
        "lazy-ui",
        "lazy-ui-body",
        "ui.ping",
        "ui:place",
        &["on_ui:lazy-ui"],
        None,
        None,
    );
    let (rt, clock, diag) = start_test_gateway().await;
    let handle = rt.handle();
    let runlog = monoharness_gateway::RunLog::new(Arc::clone(&clock) as Arc<dyn Clock>, diag, None);
    let env_ctx = PluginEnvContext {
        data_dir: Some(tmp.path().join("data")),
        ..Default::default()
    };
    let sup = monoharness_gateway::PluginSupervisor::new(
        handle,
        env_ctx,
        Arc::clone(&clock) as Arc<dyn Clock>,
        runlog,
        monoharness_gateway::RestartPolicy::default(),
        vec![cfg],
    );
    sup.start_enabled().await;
    assert_eq!(
        sup.info("lazy-ui").unwrap().state,
        monoharness_gateway::PluginState::Stopped
    );
    assert!(sup.activate_for(&["on_ui:lazy-ui".to_owned()]).await);
    assert_eq!(
        sup.info("lazy-ui").unwrap().state,
        monoharness_gateway::PluginState::Running
    );
    sup.shutdown().await;
    rt.shutdown().await;
}
