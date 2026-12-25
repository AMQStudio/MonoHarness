//! Tool calls of one step: reads run together, writes to one resource one after the other.

use std::path::Path;
use std::sync::Arc;

use monoharness_core::Input;
use monoharness_gateway::{
    BodyTransportConfig, DoorsAdapter, PluginConfig, PluginKind, PluginState, SystemClock,
};
use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
use monoharness_reason::{ProviderSecrets, ScriptedModelProvider, ScriptedReply};
use serde_json::{Value, json};

use crate::fake_plugin_bin;
use crate::fixtures::{runtime_options, start_runtime, test_gateway_config};
use crate::hook_tests::{plugin_root, supervisor};

const WORK_MS: u64 = 300;
const ID: &str = "files";

fn install(root: &Path, declares_concurrent: bool) -> PluginConfig {
    let dir = root.join(ID);
    std::fs::create_dir_all(&dir).expect("plugin dir");
    let command = dir.join("plugin");
    std::os::unix::fs::symlink(fake_plugin_bin(), &command).expect("link plugin binary");
    std::fs::write(
        dir.join("mono.plugin.toml"),
        "id = \"files\"\n\
         [contributes.capabilities.\"files.read\"]\nkind = \"read\"\nresource = \"/path\"\n\
         [contributes.capabilities.\"files.write\"]\nkind = \"write\"\nresource = \"/path\"\n",
    )
    .expect("write manifest");
    let record = root.join("record").display().to_string();
    let args = [
        "--body-id",
        "body-files",
        "--work-ms",
        &WORK_MS.to_string(),
        "--concurrent",
        &declares_concurrent.to_string(),
        "--record-file",
        &record,
    ];
    PluginConfig {
        id: ID.to_owned(),
        display_name: None,
        enabled: true,
        kind: PluginKind::Capability,
        transport: BodyTransportConfig::Stdio {
            command: command.display().to_string(),
            args: args.map(str::to_owned).to_vec(),
        },
        dependencies: Vec::new(),
        optional_dependencies: Vec::new(),
        sandbox: false,
        managed: false,
        runtime_managed_lifecycle: false,
        builtin: false,
    }
}

/// When a call was worked on, in milliseconds.
#[derive(Debug)]
struct Work {
    start: u64,
    end: u64,
}

/// Lets the model make `calls` in one step and returns when the plugin worked on each of them.
async fn run_step(declares_concurrent: bool, calls: &[(&str, &str)]) -> Vec<Work> {
    let dir = plugin_root();
    let acts: Vec<Value> = calls
        .iter()
        .map(|(capability, path)| {
            json!({
                "act": "act",
                "capability_id": capability,
                "places": ["fake:body-files"],
                "people": [],
                "payload": json!({ "path": path }).to_string().as_bytes(),
                "motivation": 5,
                "confidence_0_20": 20,
                "used_ids": [],
                "expected": null,
                "domain": null
            })
        })
        .collect();
    let mut provider = ScriptedModelProvider::from_replies([ScriptedReply::text(
        json!({ "acts": acts }).to_string(),
    )]);
    provider.set_fallback(ScriptedReply::text(r#"{"acts":[]}"#));
    let secrets = ProviderSecrets::default();
    let clock = Arc::new(SystemClock::new());
    let mut cfg = test_gateway_config();
    cfg.runtime.burst_debounce_ms = 0;
    let runtime = start_runtime(
        cfg,
        &secrets,
        DoorsAdapter(monoharness_core::NoopDoors),
        runtime_options(&secrets, clock, Some(Arc::new(provider))),
    )
    .await;
    let handle = runtime.handle();
    let supervisor = supervisor(
        &handle,
        dir.path(),
        vec![install(dir.path(), declares_concurrent)],
    );
    let _ = supervisor.start(ID).await;
    let state = supervisor.info(ID).expect("plugin info").state;
    assert_eq!(state, PluginState::Running);

    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new("room:main"),
        Audience::new(["per_owner", "soul"].map(ActorId::new)),
        Time::from_millis(1_000_000),
        OpaquePayload::from_bytes(b"do it".as_slice()),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(Input::Percept(Box::new(percept)))
        .await
        .expect("submit percept");

    let mut lines = Vec::new();
    for _ in 0..400 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        let record = std::fs::read_to_string(dir.path().join("record")).unwrap_or_default();
        lines = record.lines().map(str::to_owned).collect();
        if lines.len() == calls.len() * 2 {
            break;
        }
    }
    supervisor.stop(ID).await.expect("stop plugin");
    runtime.shutdown().await;
    assert_eq!(lines.len(), calls.len() * 2, "every call ran: {lines:?}");
    let at = |mark: &str, call: &str| {
        lines
            .iter()
            .find_map(|line| {
                let (time, what) = line.strip_prefix(mark)?.trim().split_once(' ')?;
                (what == call).then(|| time.parse().expect("time"))
            })
            .expect("recorded")
    };
    calls
        .iter()
        .map(|(capability, path)| {
            let call = format!("{capability} {}", json!({ "path": path }));
            Work {
                start: at("start", &call),
                end: at("end", &call),
            }
        })
        .collect()
}

fn overlap(a: &Work, b: &Work) -> bool {
    a.start < b.end && b.start < a.end
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_reads_take_as_long_as_the_slowest() {
    let reads = [
        ("files.read", "a"),
        ("files.read", "b"),
        ("files.read", "c"),
    ];
    let work = run_step(true, &reads).await;
    let start = work.iter().map(|w| w.start).min().expect("work");
    let end = work.iter().map(|w| w.end).max().expect("work");
    assert!(end - start < 2 * WORK_MS, "{} ms: {work:?}", end - start);
}

#[tokio::test(flavor = "multi_thread")]
async fn serial_writes_to_one_resource_keep_their_order() {
    let calls = [
        ("files.write", "a"),
        ("files.write", "b"),
        ("files.read", "a"),
    ];
    let work = run_step(true, &calls).await;
    assert!(
        work[2].start >= work[0].end,
        "a read sees the write before it: {work:?}"
    );
    assert!(
        overlap(&work[0], &work[1]),
        "other resources do not wait: {work:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_declares_nothing_gets_one_request_at_a_time() {
    let work = run_step(false, &[("files.read", "a"), ("files.read", "b")]).await;
    assert!(!overlap(&work[0], &work[1]), "{work:?}");
}
