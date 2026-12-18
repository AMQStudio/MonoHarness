mod attachment_tests;
mod catalog_admin_tests;
mod catalog_provider_tests;
mod concierge_tests;
mod gateway_tests;
mod governance_tests;
mod guest_tests;
mod identity_tests;
mod model_registry_tests;
mod multi_body_tests;
mod ownership_tests;
mod plugins_and_commands_tests;
mod prequeue_tool_rag_tests;
mod preview_tests;
mod receipt_tests;
mod runtime_hardening_tests;
mod soul_isolation_tests;
mod webui_first_tests;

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
