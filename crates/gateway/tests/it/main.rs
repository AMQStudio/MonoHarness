mod attachment_tests;
mod audience_tests;
mod concierge_tests;
mod connect_tests;
mod early_message_tests;
mod fixtures;
mod gateway_tests;
mod give_up_tests;
mod golden_config;
mod governance_tests;
mod guest_tests;
mod hook_tests;
mod identity_tests;
mod long_work_tests;
mod mcp_integration_tests;
mod model_registry_tests;
mod multi_body_tests;
mod owner_link_tests;
mod ownership_tests;
mod parallel_tools_tests;
mod plugins_and_commands_tests;
mod prequeue_tool_rag_tests;
mod preview_tests;
mod proactive_delivery_tests;
mod receipt_tests;
mod registry_admin_tests;
mod restart_tests;
mod runtime_hardening_tests;
mod soul_isolation_tests;
mod stop_tests;
mod tool_disclosure_tests;
mod webui_first_tests;
mod worker_tests;

/// Locates the `fake_plugin` example binary across both the default workspace
/// `target/` directory and a custom Cargo `build.build-dir` location.
fn fake_plugin_bin() -> std::path::PathBuf {
    let mut roots = Vec::new();
    if let Some(parent) = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).parent() {
        roots.push(parent.to_path_buf());
    }
    if let Ok(dir) = std::env::var("CARGO_TARGET_DIR") {
        roots.push(std::path::PathBuf::from(dir));
    }
    if let Some(ws) = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
    {
        roots.push(ws.join("target"));
    }
    for root in &roots {
        for profile in ["debug", "release"] {
            let bin = root.join(profile).join("examples").join("fake_plugin");
            if bin.exists() {
                return bin;
            }
        }
    }
    panic!("fake_plugin example not built under {roots:?}");
}

/// The event log once it has stopped growing. Right after boot the runtime is still appending
/// the events that follow boot, so a count taken at once can miss some.
async fn settled_events(
    handle: &monoharness_gateway::GatewayHandle,
) -> Vec<monoharness_core::EventRecord> {
    let mut prev = handle.read_events().await.expect("read events");
    let mut quiet = 0;
    for _ in 0..400 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        let next = handle.read_events().await.expect("read events");
        quiet = if next.len() == prev.len() {
            quiet + 1
        } else {
            0
        };
        // An open turn may still wait for a slow model call, or for a person.
        if quiet > 0 && (open_turns(&next) == 0 || quiet >= 20) {
            return next;
        }
        prev = next;
    }
    panic!("event log kept growing after boot: {} events", prev.len());
}

/// Turns that have started and not ended yet.
fn open_turns(events: &[monoharness_core::EventRecord]) -> usize {
    let count = |wanted: &[&str]| {
        events
            .iter()
            .filter(|event| match &event.detail {
                Some(monoharness_core::EventDetail::Verdict { label, .. }) => {
                    wanted.contains(&label.as_str())
                }
                _ => false,
            })
            .count()
    };
    count(&["turn.started"]) - count(&["turn.completed", "turn.failed", "turn.cancelled"])
}
