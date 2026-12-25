//! Golden tests for the `monoharness.toml` parser (R0 behaviour lock).
//!
//! A full example config is parsed and its `GatewayConfig` (Debug form, every field) and
//! canonical JSON tree are compared byte-for-byte with the files next to this test. A table of
//! invalid configs locks the exact error each one produces. A parser refactor must keep all
//! three files identical.
//!
//! Regenerate only when a behaviour change is intended: `MONO_GOLDEN_UPDATE=1 cargo test -p
//! monoharness-gateway --test golden_config`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use monoharness_gateway::parse_config_str;

const FULL_CONFIG: &str = r#"version = 1
data_dir = "/var/lib/monoharness"

[soul]
name = "Mono"
language = "id"
timezone = "Asia/Jakarta"
seed = 42
core_config = "core.json"
instructions = "Answer briefly."

[runtime]
hook_timeout_ms = 2500
action_timeout_ms = 45000
model_timeout_ms = 90000
model_max_retries = 3
working_cue_ms = 1500
progress_note_ms = 20000
body_shutdown_grace_ms = 4000
burst_debounce_ms = 400
burst_max_wait_ms = 2000

[registry]
path = "models.toml"

[registry.fallback]
failure_threshold = 4
cooldown_secs = 120
backoff_base_ms = 250
max_retries = 2

[model]
alias = "alpha"
daily_token_budget = 500000
max_output_tokens = 4096
temperature = 0.7
reasoning_effort = "medium"
output_limit_param = "max_completion_tokens"

[model.purposes.classify]
alias = "beta"

[model.purposes.consolidate]
alias = "gamma"

[model.prices.alpha]
input_per_mtok = 0.15
output_per_mtok = 0.6

[model.output_limits]
reason = 2048
classify = 256
consolidate = 1024

[model.extra_headers]
X-Title = "MonoHarness"

[model.usage_paths]
input_tokens = "usage.prompt_tokens"
output_tokens = "usage.completion_tokens"
cached_tokens = "usage.prompt_tokens_details.cached_tokens"
reasoning_tokens = "usage.completion_tokens_details.reasoning_tokens"
total_tokens = "usage.total_tokens"
cost = "usage.cost"

[valve]
mode = "partial"
max_chain_wakes = 6
answer_everyone = true
cedar_abac = true
line2_scope = true
taint_blocking = false
pending_approval = true
budget_guard = true
chain_brake = true
quiet_hours = true
quiet_hours_start = "22:30"
quiet_hours_end = "6"
proactive_cap = true

[embed]
backend = "embeddinggemma2_http"
model_ver = "gemma2-300m"
dim_d = 768
timeout_ms = 3000
model_path = "/models/gemma.onnx"
endpoint_url = "http://127.0.0.1:8088/embed"
program = "embed-server"
args = ["--port", "8088"]
remote_model = "text-embedding-3-small"

[identity]
heuristic_merge_enabled = false
link_challenge_ttl_s = 600
link_max_attempts = 5
retroactive_merge = true
owner_escalation_guard = true

[web]
dictation = true

[plugins.telegram]
display_name = "Telegram"
enabled = true
kind = "adapter"
transport = "stdio"
command = "mono-telegram"
args = ["--poll"]
dependencies = ["workspace"]
optional_dependencies = ["web-search"]
sandbox = true
managed = true
runtime_managed_lifecycle = true

[plugins.workspace]
kind = "capability"
socket_path = "/run/mono/workspace.sock"

[[bodies]]
id = "cli"
command = "mono-cli-body"
args = ["--quiet"]

[[person]]
actor_id = "owner-1"
name = "Owner"
owner = true
body_id = "telegram"
account_id = "1001"
accounts = [{ body_id = "whatsapp", account_id = "62812" }]
roles = ["family"]

[[person]]
id = "guest-1"
name = "Guest"
is_owner = false
roles = ["visitor"]

[roles]
fallback = "visitor"

[roles.family]
base = "trusted"
allow = ["chat.speak", "workspace.*"]
deny = ["shell.exec"]
approval = "request"
label = "Family"
context = "Close family member."

[roles.visitor]
base = "guest"
approval = "strict"

[places."web:soul"]
allow = ["chat.speak"]
deny = ["workspace.write"]

[permission_bases]
"shell.exec" = "owner-only"
"workspace.write" = "trusted"
"#;

/// Each case: a name and a config body. Every case must fail to parse.
const INVALID_CASES: &[(&str, &str)] = &[
    ("missing_version", "data_dir = \"x\"\n"),
    ("version_not_integer", "version = \"1\"\n"),
    ("unsupported_version", "version = 2\n"),
    ("negative_version", "version = -1\n"),
    ("toml_syntax", "version = 1\n[soul\n"),
    ("empty_data_dir", "version = 1\ndata_dir = \"  \"\n"),
    ("empty_soul_name", "version = 1\n[soul]\nname = \"\"\n"),
    ("bad_language", "version = 1\n[soul]\nlanguage = \"fr\"\n"),
    (
        "bad_timezone",
        "version = 1\n[soul]\ntimezone = \"Mars/Base\"\n",
    ),
    ("negative_seed", "version = 1\n[soul]\nseed = -3\n"),
    ("soul_not_table", "version = 1\nsoul = 3\n"),
    (
        "hook_timeout_zero",
        "version = 1\n[runtime]\nhook_timeout_ms = 0\n",
    ),
    (
        "retries_too_high",
        "version = 1\n[runtime]\nmodel_max_retries = 11\n",
    ),
    (
        "burst_wait_below_debounce",
        "version = 1\n[runtime]\nburst_debounce_ms = 500\nburst_max_wait_ms = 100\n",
    ),
    (
        "progress_below_cue",
        "version = 1\n[runtime]\nworking_cue_ms = 5000\nprogress_note_ms = 1000\n",
    ),
    (
        "removed_model_provider",
        "version = 1\n[model]\nprovider = \"openai\"\n",
    ),
    ("empty_model_alias", "version = 1\n[model]\nalias = \" \"\n"),
    (
        "bad_purpose",
        "version = 1\n[model.purposes.dream]\nalias = \"a\"\n",
    ),
    (
        "temperature_out_of_range",
        "version = 1\n[model]\ntemperature = 3.5\n",
    ),
    (
        "bad_reasoning_effort",
        "version = 1\n[model]\nreasoning_effort = \"huge\"\n",
    ),
    (
        "protected_extra_header",
        "version = 1\n[model.extra_headers]\nAuthorization = \"x\"\n",
    ),
    (
        "protocol_extra_header",
        "version = 1\n[model.extra_headers]\nContent-Type = \"text/plain\"\n",
    ),
    (
        "negative_price",
        "version = 1\n[model.prices.alpha]\ninput_per_mtok = -1.0\n",
    ),
    (
        "bad_valve_mode",
        "version = 1\n[valve]\nmode = \"strict\"\n",
    ),
    (
        "bad_quiet_hours",
        "version = 1\n[valve]\nquiet_hours_start = \"25:00\"\n",
    ),
    (
        "valve_bool_type",
        "version = 1\n[valve]\nbudget_guard = \"yes\"\n",
    ),
    (
        "bad_embed_backend",
        "version = 1\n[embed]\nbackend = \"magic\"\n",
    ),
    ("embed_dim_zero", "version = 1\n[embed]\ndim_d = 0\n"),
    (
        "heuristic_merge_on",
        "version = 1\n[identity]\nheuristic_merge_enabled = true\n",
    ),
    (
        "escalation_guard_off",
        "version = 1\n[identity]\nowner_escalation_guard = false\n",
    ),
    (
        "person_without_actor",
        "version = 1\n[[person]]\nname = \"x\"\n",
    ),
    (
        "bad_plugin_kind",
        "version = 1\n[plugins.p]\nkind = \"widget\"\ncommand = \"p\"\n",
    ),
    (
        "ambiguous_plugin_transport",
        "version = 1\n[plugins.p]\ncommand = \"p\"\nsocket_path = \"/s\"\n",
    ),
    (
        "bad_plugin_transport",
        "version = 1\n[plugins.p]\ntransport = \"tcp\"\ncommand = \"p\"\n",
    ),
    ("bodies_not_array", "version = 1\nbodies = 3\n"),
    ("bad_role_base", "version = 1\n[roles.r]\nbase = \"god\"\n"),
    (
        "bad_role_approval",
        "version = 1\n[roles.r]\nbase = \"guest\"\napproval = \"never\"\n",
    ),
    (
        "bad_permission_base",
        "version = 1\n[permission_bases]\n\"x.y\" = \"root\"\n",
    ),
    (
        "inline_secret",
        "version = 1\n[model]\napi_key = \"sk-live\"\n",
    ),
];

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(name)
}

fn assert_golden(name: &str, actual: &str) {
    let path = golden_path(name);
    if std::env::var_os("MONO_GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, actual).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read golden {}: {e}", path.display()));
    assert!(
        expected == actual,
        "golden {name} differs from the current output; behaviour changed.\n--- expected\n{expected}\n--- actual\n{actual}"
    );
}

#[test]
fn full_config_parses_to_golden_gateway_config() {
    let cfg = parse_config_str(
        FULL_CONFIG,
        Path::new("/etc/mono/monoharness.toml"),
        Path::new("/etc/mono/secrets.toml"),
    )
    .expect("full example config parses");
    assert_golden("golden_config.debug.txt", &format!("{cfg:#?}\n"));
    let tree = serde_json::to_string_pretty(&cfg.to_json_tree()).expect("json tree");
    assert_golden("golden_config.tree.json", &format!("{tree}\n"));
}

#[test]
fn minimal_config_parses_to_golden_defaults() {
    let cfg = parse_config_str(
        "version = 1\n",
        Path::new("monoharness.toml"),
        Path::new("secrets.toml"),
    )
    .expect("minimal config parses");
    let tree = serde_json::to_string_pretty(&cfg.to_json_tree()).expect("json tree");
    assert_golden("golden_config.defaults.txt", &format!("{cfg:#?}\n{tree}\n"));
}

#[test]
fn invalid_configs_fail_with_golden_errors() {
    let mut out = String::new();
    for (name, body) in INVALID_CASES {
        let err = parse_config_str(
            body,
            Path::new("monoharness.toml"),
            Path::new("secrets.toml"),
        )
        .expect_err(name);
        writeln!(out, "## {name}\n{err}\n{err:?}\n").expect("write");
    }
    assert_golden("golden_config.errors.txt", &out);
}

#[test]
fn role_settings_refused() {
    let err = parse_config_str(
        "version = 1\n[roles.member]\nbase = \"member\"\n[roles.member.settings]\nquota = 10\n",
        Path::new("monoharness.toml"),
        Path::new("secrets.toml"),
    )
    .expect_err("roles.<name>.settings must be refused");
    let msg = err.to_string();
    assert!(
        msg.contains("roles.member.settings"),
        "expected error to name roles.member.settings, got: {msg}"
    );
}
