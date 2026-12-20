//! Shared CLI test fixtures: the single place that knows the registry/config shape `serve`
//! needs to pass its startup readiness check.

use std::path::Path;

/// Registry with one keyless provider serving alias `scripted-test`.
pub const KEYLESS_REGISTRY: &str = r#"schema = 1
[providers.local]
dialect = "openai_chat"
base_url = "http://127.0.0.1:9/v1"
keyless = true
nested_reasoning = false
response_format = true
named_tool_choice = false
parallel_tool_calls = false
retry = { max_retries = 0, backoff_base_ms = 0, honor_x_should_retry = true, honor_retry_after = true }
[models.scripted-test]
display_name = "Scripted test"
routes = [{ provider = "local", model = "scripted-test" }]
"#;

/// `[registry]` + `[model]` header lines selecting `scripted-test` from `models.toml`
/// (further `[model]` keys may follow).
pub const MODEL_SECTIONS: &str =
    "[registry]\npath = \"models.toml\"\n\n[model]\nalias = \"scripted-test\"";

/// Writes `models.toml` next to `cfg_path`.
pub fn write_registry(cfg_path: &Path) {
    std::fs::write(cfg_path.with_file_name("models.toml"), KEYLESS_REGISTRY)
        .expect("write registry");
}
