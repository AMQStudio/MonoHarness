//! Contract tests for the `models.toml` registry (shared fixtures with the TypeScript reader).

use std::path::PathBuf;

use monoharness_reason::model::registry::{
    Registry, RegistryError, RegistryHandle, RegistryLock, parse_route_model_name, route_model_name,
};
use serde_json::{Value, json};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/model-registry")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_dir().join(format!("{name}.toml"))).expect("fixture")
}

fn expected() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture_dir().join("expected.json")).unwrap())
        .expect("expected.json")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `name` the way a deployment would: structure, keys, then the optional lock.
fn load_case(
    name: &str,
    env_set: &[String],
    lock_from: Option<&str>,
) -> Result<Registry, RegistryError> {
    let registry = Registry::parse(&fixture(name))?;
    registry.check_keys(&|_, env| env_set.iter().any(|e| e == env))?;
    if let Some(src) = lock_from {
        registry.check_lock(&RegistryLock::from_registry(&Registry::parse(&fixture(
            src,
        ))?))?;
    }
    Ok(registry)
}

fn project(route: &monoharness_reason::model::registry::ResolvedRoute) -> Value {
    json!({
        "provider": route.provider,
        "upstream_model": route.upstream_model,
        "api_key_env": route.api_key_env,
        "nested_reasoning": route.flags.nested_reasoning,
        "response_format": route.flags.response_format,
        "named_tool_choice": route.flags.named_tool_choice,
        "parallel_tool_calls": route.flags.parallel_tool_calls,
        "output_limit_param": route.output_limit_param,
        "max_output": route.max_output,
    })
}

#[test]
fn model_registry_fixtures_parse() {
    let exp = expected();
    let all_env = strings(&exp["env_set"]);
    for (name, case) in exp["cases"].as_object().unwrap() {
        let env: Vec<String> = all_env
            .iter()
            .filter(|e| !strings(&case["env_unset"]).contains(e))
            .cloned()
            .collect();
        let got = load_case(name, &env, case["lock_from"].as_str());
        if let Some(code) = case["error"].as_str() {
            assert_eq!(got.expect_err(name).code(), code, "fixture {name}");
            continue;
        }
        let registry = got.unwrap_or_else(|e| panic!("fixture {name}: {e}"));
        for (key, want) in case["routes"].as_object().unwrap() {
            let (alias, idx) = key.rsplit_once('#').expect("alias#idx key");
            let idx: usize = idx.parse().expect("route index");
            let route = registry
                .resolve_route(alias, idx)
                .unwrap_or_else(|e| panic!("{key}: {e}"));
            assert_eq!(&project(&route), want, "route {key}");
        }
        for (key, code) in case["errors"].as_object().unwrap() {
            let alias = key.trim_end_matches("#0");
            let err = registry.resolve_route(alias, 0).expect_err(key);
            assert_eq!(err.code(), code.as_str().unwrap(), "route {key}");
        }
    }
}

#[test]
fn registry_rejects_literal_key() {
    let err = Registry::parse(&fixture("literal-key")).expect_err("literal key");
    assert_eq!(
        err,
        RegistryError::LiteralKey {
            path: "providers.alpha.api_key".to_owned()
        }
    );
    assert!(err.to_string().contains("providers.alpha.api_key"));
}

#[test]
fn resolve_route_precedence_table() {
    let src = r#"
        [providers.p]
        dialect = "openai_chat"
        base_url = "https://p.example/v1"
        api_key_env = "P_KEY"
        nested_reasoning = true
        response_format = true
        named_tool_choice = true
        parallel_tool_calls = true
        retry = { max_retries = 1, backoff_base_ms = 1, honor_x_should_retry = true, honor_retry_after = false }
        [models.m]
        nested_reasoning = false
        max_output = 100
        context_window = 1000
        routes = [
          { provider = "p", model = "up-0" },
          { provider = "p", model = "up-1", nested_reasoning = true, max_output = 5, context_window = 2000 },
        ]
    "#;
    let reg = Registry::parse(src).unwrap();
    let r0 = reg.resolve_route("m", 0).unwrap();
    let r1 = reg.resolve_route("m", 1).unwrap();
    // model beats provider; route beats model; untouched flags keep the provider value.
    assert!(!r0.flags.nested_reasoning && r1.flags.nested_reasoning);
    assert!(r0.flags.response_format && r0.flags.parallel_tool_calls);
    assert_eq!((r0.max_output, r1.max_output), (Some(100), Some(5)));
    assert_eq!(
        (r0.context_window, r1.context_window),
        (Some(1000), Some(2000))
    );
    assert!(!r0.retry.honor_retry_after && r0.retry.honor_x_should_retry);
    assert_eq!(r1.upstream_model, "up-1");
    assert_eq!(parse_route_model_name(&route_model_name("m", 1)), ("m", 1));
    assert_eq!(parse_route_model_name(&route_model_name("m", 0)), ("m", 0));
}

#[test]
fn registry_validation_codes_name_alias_and_route() {
    let err = Registry::parse(&fixture("unknown-provider")).expect_err("unknown provider");
    assert_eq!(
        err,
        RegistryError::UnknownProvider {
            alias: "deepseek-v4.1-flash-1214".to_owned(),
            route: 1,
            provider: "ghost".to_owned()
        }
    );
    let err = Registry::parse(&fixture("override-forbidden")).expect_err("override");
    assert_eq!(
        err,
        RegistryError::OverrideNotAllowed {
            path: "models.deepseek-v4.1-flash-1214.routes[1].base_url".to_owned()
        }
    );
    let reg = Registry::parse(&fixture("valid")).unwrap();
    let err = reg
        .check_keys(&|_, env| env != "ALPHA_API_KEY")
        .expect_err("missing env");
    assert_eq!(
        err,
        RegistryError::MissingKeyEnv {
            provider: "alpha".to_owned(),
            env: "ALPHA_API_KEY".to_owned()
        }
    );
}

#[test]
fn lock_fingerprint_change_fails() {
    let valid = Registry::parse(&fixture("valid")).unwrap();
    let lock = RegistryLock::from_registry(&valid);
    valid.check_lock(&lock).expect("unchanged registry passes");
    // Round trip through the committed TOML form.
    assert_eq!(RegistryLock::parse(&lock.to_toml()).unwrap(), lock);

    let redefined = Registry::parse(&fixture("redefined-alias")).unwrap();
    let err = redefined.check_lock(&lock).expect_err("identity changed");
    assert_eq!(err.code(), "renamed_or_redefined_alias");

    // Dropping a locked alias is rejected too (it could be reused later).
    let mut shrunk = lock.clone();
    shrunk
        .aliases
        .insert("gone-alias".to_owned(), "00".to_owned());
    assert!(valid.check_lock(&shrunk).is_err());

    // Routes are not identity: re-pointing an alias at another provider keeps the lock valid.
    let moved = fixture("valid").replace(
        r#"{ provider = "alpha", model = "deepseek-v4.1-flash-1214" }"#,
        r#"{ provider = "beta", model = "elsewhere" }"#,
    );
    Registry::parse(&moved)
        .unwrap()
        .check_lock(&lock)
        .expect("route change is free");
}

#[test]
fn reload_registry_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.toml");
    std::fs::write(&path, fixture("valid")).unwrap();
    let handle = RegistryHandle::new(Registry::load(&path, &|_, _| true).unwrap());
    let before = handle.snapshot();

    // A broken edit is rejected and the old registry keeps serving.
    std::fs::write(&path, fixture("unknown-provider")).unwrap();
    let err = handle.reload(&path, &|_, _| true).expect_err("fail closed");
    assert_eq!(err.code(), "unknown_provider");
    assert_eq!(*handle.snapshot(), *before);

    // A valid edit swaps atomically; readers holding the old snapshot are unaffected.
    let edited = fixture("valid")
        .replace(
            "[models.\"legacy-model-0901\"]",
            "[models.\"new-model-1\"]\nroutes = [{ provider = \"alpha\", model = \"n\" }]\n\n[models.\"older-model\"]\nretired = true\nretired_message = \"gone\"\nroutes = [{ provider = \"alpha\", model = \"o\" }]\n\n[models.\"legacy-model-0901\"]",
        )
        .replace("deepseek-flash-latest\"]\nfloating = true", "deepseek-flash-latest\"]\nretired = true\nretired_message = \"pinned elsewhere\"\nfloating = true");
    std::fs::write(&path, edited).unwrap();
    let report = handle.reload(&path, &|_, _| true).expect("valid reload");
    assert_eq!(
        report.added,
        vec!["new-model-1".to_owned(), "older-model".to_owned()]
    );
    assert_eq!(report.retired, vec!["deepseek-flash-latest".to_owned()]);
    assert!(before.model("new-model-1").is_none());
    assert!(handle.snapshot().model("new-model-1").is_some());
}
