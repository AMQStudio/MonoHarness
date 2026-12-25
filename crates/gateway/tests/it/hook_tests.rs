//! Plugins that declared a `guardrails.before_action` hook are asked before an action is sent.

use std::path::Path;
use std::sync::Arc;

use monoharness_core::{ContextPlan, DoorDecision, Doors, EventDetail, Input, NoopDoors};
use monoharness_gateway::{
    BodyTransportConfig, DoorsAdapter, GatewayHandle, PluginConfig, PluginEnvContext, PluginKind,
    PluginState, PluginSupervisor, RestartPolicy, RunLog, SystemClock, parse_plugin_contributes,
};
use monoharness_protocol::{
    Action, ActorId, Audience, OpaquePayload, Percept, PlaceId, ReceiptOutcome, Time,
};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider, ScriptedReply};
use tempfile::TempDir;

use crate::fixtures::{act_reply, runtime_options, start_runtime, test_gateway_config};
use crate::gateway_tests::{MockBodyBehavior, spawn_ndjson_mock_body};
use crate::{fake_plugin_bin, settled_events};

const ROOM: &str = "room:main";
const TEXT: &str = "see you at seven";

/// A plugin that wants to be asked before `chat.speak`.
struct HookPlugin<'a> {
    id: &'a str,
    on_failure: &'a str,
    args: Vec<String>,
}

impl<'a> HookPlugin<'a> {
    fn answering(id: &'a str, answer: &str) -> Self {
        Self {
            id,
            on_failure: "allow",
            args: vec!["--hook-answer".to_owned(), answer.to_owned()],
        }
    }

    fn install(&self, root: &Path) -> PluginConfig {
        let dir = root.join(self.id);
        std::fs::create_dir_all(&dir).expect("plugin dir");
        let command = dir.join("plugin");
        std::os::unix::fs::symlink(fake_plugin_bin(), &command).expect("link plugin binary");
        std::fs::write(
            dir.join("mono.plugin.toml"),
            format!(
                "id = \"{}\"\n[[contributes.events.hooks]]\nevent = \"guardrails.before_action\"\n\
                 capability_id = \"chat.speak\"\ntimeout_ms = 1000\non_failure = \"{}\"\n",
                self.id, self.on_failure
            ),
        )
        .expect("write manifest");
        let mut args = vec!["--body-id".to_owned(), format!("body-{}", self.id)];
        args.extend(self.args.iter().cloned());
        PluginConfig {
            id: self.id.to_owned(),
            display_name: None,
            enabled: true,
            kind: PluginKind::Capability,
            transport: BodyTransportConfig::Stdio {
                command: command.display().to_string(),
                args,
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        }
    }
}

struct RefuseActions;

impl Doors for RefuseActions {
    fn inbound(&mut self, _percept: &mut Percept) -> DoorDecision {
        DoorDecision::Allow
    }

    fn context(&mut self, _plan: &mut ContextPlan) -> DoorDecision {
        DoorDecision::Allow
    }

    fn action(&mut self, _action: &mut Action) -> DoorDecision {
        DoorDecision::Refuse {
            rule: "test".to_owned(),
            reason: "guardrails_said_no".to_owned(),
        }
    }
}

pub(crate) fn supervisor(
    handle: &GatewayHandle,
    dir: &Path,
    configs: Vec<PluginConfig>,
) -> PluginSupervisor {
    let clock = Arc::new(SystemClock::new());
    PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: None,
            data_dir: Some(dir.to_path_buf()),
            rbac_enabled: false,
            plugin_env: Default::default(),
        },
        clock.clone(),
        RunLog::new(clock, handle.diagnostics().clone(), None),
        RestartPolicy::default(),
        configs,
    )
}

/// How the action ended and whether its text reached the chat.
struct Ending {
    outcome: ReceiptOutcome,
    reason_code: Option<String>,
    detail: Option<String>,
    sent: bool,
}

/// Lets the model say one thing with `plugins` running.
async fn speak_with<D: Doors + Send + 'static>(
    doors: D,
    plugins: &[HookPlugin<'_>],
    dir: &Path,
) -> Ending {
    let mut provider = ScriptedModelProvider::from_replies([act_reply("chat.speak", ROOM, TEXT)]);
    provider.set_fallback(ScriptedReply::text(r#"{"acts":[]}"#));
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(SystemClock::new());
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let runtime = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(doors),
        runtime_options(&secrets, clock.clone(), Some(Arc::new(provider))),
    )
    .await;
    let handle = runtime.handle();
    let (sent, chat) = spawn_ndjson_mock_body(
        &handle,
        "body-chat",
        ROOM,
        "chat.speak",
        MockBodyBehavior::ImmediateDone,
    );
    // The mock body spins when its command channel closes, so it stays open until the end.
    let _commands = chat.wait_connected().await;

    let supervisor = supervisor(
        &handle,
        dir,
        plugins.iter().map(|p| p.install(dir)).collect(),
    );
    for plugin in plugins {
        let _ = supervisor.start(plugin.id).await;
        let state = supervisor.info(plugin.id).expect("plugin info").state;
        assert_eq!(state, PluginState::Running, "{}", plugin.id);
    }

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new(ROOM),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"say hi".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");
    let (outcome, reason_code, detail) = receipt(&handle).await;
    for plugin in plugins {
        supervisor.stop(plugin.id).await.expect("stop plugin");
    }
    runtime.shutdown().await;
    Ending {
        outcome,
        reason_code,
        detail,
        sent: sent
            .await
            .expect("chat body")
            .iter()
            .any(|action| action.payload.as_bytes() == TEXT.as_bytes()),
    }
}

/// Waits for the receipt of the action.
async fn receipt(handle: &GatewayHandle) -> (ReceiptOutcome, Option<String>, Option<String>) {
    for _ in 0..200 {
        for event in settled_events(handle).await {
            if let Some(EventDetail::Receipt {
                outcome,
                reason_code,
                detail,
                ..
            }) = event.detail
            {
                return (outcome, reason_code, detail);
            }
        }
    }
    panic!("the action never got a receipt");
}

pub(crate) fn plugin_root() -> TempDir {
    tempfile::Builder::new()
        .prefix("hooks-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target")
}

#[tokio::test(flavor = "multi_thread")]
async fn before_action_hook_can_stop_an_allowed_action() {
    let dir = plugin_root();
    let ending = speak_with(
        NoopDoors,
        &[HookPlugin::answering("office", "deny")],
        dir.path(),
    )
    .await;
    assert_eq!(ending.outcome, ReceiptOutcome::Refused);
    assert_eq!(ending.reason_code.as_deref(), Some("plugin_hook_denied"));
    assert!(
        ending
            .detail
            .is_some_and(|d| d.contains("outside working hours")),
        "the plugin's reason must reach the assistant"
    );
    assert!(!ending.sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn before_action_hook_cannot_allow_what_guardrails_refused() {
    let dir = plugin_root();
    let ending = speak_with(
        RefuseActions,
        &[HookPlugin::answering("eager", "allow")],
        dir.path(),
    )
    .await;
    assert_eq!(ending.outcome, ReceiptOutcome::Refused);
    assert_ne!(ending.reason_code.as_deref(), Some("plugin_hook_denied"));
    assert!(!ending.sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn before_action_hook_without_an_answer_follows_on_failure() {
    for (on_failure, expected, expected_sent) in [
        ("allow", ReceiptOutcome::Done, true),
        ("deny", ReceiptOutcome::Refused, false),
    ] {
        let dir = plugin_root();
        let plugin = HookPlugin {
            on_failure,
            ..HookPlugin::answering("quiet", "silent")
        };
        let ending = speak_with(NoopDoors, &[plugin], dir.path()).await;
        assert_eq!(
            (ending.outcome, ending.sent),
            (expected, expected_sent),
            "{on_failure}"
        );
    }
}

/// Each plugin answers only after the other was asked too, so asking one by one runs into the
/// time limit and refuses the action.
#[tokio::test(flavor = "multi_thread")]
async fn before_action_hooks_are_asked_at_the_same_time() {
    let dir = plugin_root();
    let file = |name: &str| dir.path().join(name).display().to_string();
    let meeting = |id, mine: &str, theirs: &str| HookPlugin {
        id,
        on_failure: "deny",
        args: vec![
            "--hook-meet".to_owned(),
            format!("{},{}", file(mine), file(theirs)),
        ],
    };
    let plugins = [meeting("one", "a", "b"), meeting("two", "b", "a")];
    let ending = speak_with(NoopDoors, &plugins, dir.path()).await;
    assert_eq!((ending.outcome, ending.sent), (ReceiptOutcome::Done, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_with_an_unknown_hook_event_does_not_start() {
    let dir = plugin_root();
    let runtime = crate::fixtures::start_test_gateway().await.0;
    let handle = runtime.handle();
    let config = HookPlugin::answering("odd", "allow").install(dir.path());
    let manifest = dir.path().join("odd").join("mono.plugin.toml");
    let text = std::fs::read_to_string(&manifest).expect("manifest");
    std::fs::write(&manifest, text.replace("before_action", "before_lunch")).expect("manifest");
    let supervisor = supervisor(&handle, dir.path(), vec![config]);
    let _ = supervisor.start("odd").await;
    let info = supervisor.info("odd").expect("plugin info");
    assert_eq!(info.state, PluginState::Failed);
    assert!(
        info.reason.is_some_and(|r| r.contains("before_lunch")),
        "the reason names the unknown event"
    );
    runtime.shutdown().await;
}

#[test]
fn before_action_hook_is_the_only_hook_a_manifest_can_declare() {
    let manifest = |event: &str| {
        format!(
            "[[contributes.events.hooks]]\nevent = \"{event}\"\ncapability_id = \"chat.speak\"\n"
        )
    };
    let known = parse_plugin_contributes(&manifest("guardrails.before_action")).expect("known");
    assert_eq!(known.events.hooks.len(), 1);
    let refused = parse_plugin_contributes(&manifest("guardrails.before_context"))
        .expect_err("an event the gateway never asks about");
    assert!(refused.contains("guardrails.before_context"), "{refused}");
}
