//! Connecting a model account from a fresh install (fake local servers only).

use std::collections::BTreeMap;

use monoharness_gateway::{ConnectError, ConnectReason, ConnectRequest};
use serde_json::{Value, json};

use crate::registry_admin_tests::{CHAT_REPLY, Env, boot_fresh, models_seen, serve_with};

const TWO_MODELS: &str = r#"{"data":[{"id":"first"},{"id":"second"}]}"#;
const KEY: &str = "sk-connect-secret";

fn request(value: Value) -> ConnectRequest {
    serde_json::from_value(value).expect("connect request")
}

/// Content of every file in the data directory that a connection may write.
fn files(env: &Env) -> BTreeMap<&'static str, Option<String>> {
    [
        "models.toml",
        "models.lock",
        "secrets.toml",
        "monoharness.toml",
    ]
    .into_iter()
    .map(|name| {
        (
            name,
            std::fs::read_to_string(env.dir.path().join(name)).ok(),
        )
    })
    .collect()
}

fn ready(env: &Env) -> bool {
    env.owner.providers_list().expect("list")["current"]["ready"] == json!(true)
}

async fn connect(env: &Env, body: Value) -> Result<Value, (ConnectReason, String, Vec<String>)> {
    match env.owner.provider_connect(&request(body)).await {
        Ok(v) => Ok(v),
        Err(ConnectError::Test {
            reason,
            detail,
            models,
        }) => Err((reason, detail, models)),
        Err(ConnectError::Admin(e)) => panic!("unexpected admin error: {}", e.message),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_tested_account_is_saved_and_its_model_selected() {
    let (base, seen) = serve_with(|line, body| match line {
        l if l.starts_with("GET") => (200, TWO_MODELS),
        _ if body.contains("\"first\"") => (404, r#"{"error":{"message":"no such model"}}"#),
        _ => (200, CHAT_REPLY),
    });
    let env = boot_fresh().await;
    assert!(!ready(&env));

    let done = connect(
        &env,
        json!({ "base_url": format!("{base}/v1"), "api_key": KEY }),
    )
    .await
    .expect("connects");
    assert_eq!(
        done["model_id"],
        json!("second"),
        "the first model that answers"
    );
    assert_eq!(json!(env.owner.model_settings().model), done["alias"]);
    assert!(ready(&env));
    assert_eq!(models_seen(&seen), ["first", "second"]);
    assert!(!done.to_string().contains(KEY));
    let auth: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, headers, _)| headers.clone())
        .filter(|(name, _)| name == "authorization")
        .map(|(_, v)| v)
        .collect();
    assert!(!auth.is_empty() && auth.iter().all(|v| v == &format!("Bearer {KEY}")));
    let saved = files(&env);
    assert!(saved["secrets.toml"].as_deref().unwrap_or("").contains(KEY));
    for name in ["models.toml", "models.lock", "monoharness.toml"] {
        assert!(
            !saved[name].as_deref().unwrap_or("").contains(KEY),
            "{name}"
        );
    }
    assert!(env.log.snapshot().iter().all(|e| !e.message.contains(KEY)));
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_completion_without_visible_text_counts_as_success() {
    let (base, seen) = serve_with(|line, _| {
        if line.starts_with("GET") {
            (200, r#"{"data":[{"id":"thinker"}]}"#)
        } else {
            (
                200,
                r#"{"model":"thinker","choices":[{"message":{"content":"","reasoning_content":"Let me"},"finish_reason":"length"}],"usage":{"prompt_tokens":9,"completion_tokens":16,"total_tokens":25}}"#,
            )
        }
    });
    let env = boot_fresh().await;
    connect(&env, json!({ "base_url": format!("{base}/v1") }))
        .await
        .expect("a finished completion is enough");
    assert!(ready(&env));
    let body: Value = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(line, ..)| line.starts_with("POST"))
        .and_then(|(_, _, body)| serde_json::from_str(body).ok())
        .expect("completion request");
    assert_eq!(
        body["max_completion_tokens"],
        json!(16),
        "the test stays small: {body}"
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_test_gives_its_reason_and_changes_no_file() {
    let cases: [(u16, &'static str, ConnectReason); 6] = [
        (
            401,
            r#"{"error":{"message":"bad key sk-connect-secret"}}"#,
            ConnectReason::KeyRejected,
        ),
        (
            402,
            r#"{"error":{"message":"pay"}}"#,
            ConnectReason::NoCredit,
        ),
        (
            429,
            r#"{"error":{"code":"insufficient_quota"}}"#,
            ConnectReason::NoCredit,
        ),
        (
            429,
            r#"{"error":{"message":"slow"}}"#,
            ConnectReason::RateLimited,
        ),
        (
            400,
            r#"{"error":{"message":"no"}}"#,
            ConnectReason::NoModels,
        ),
        (
            503,
            r#"{"error":{"message":"down"}}"#,
            ConnectReason::Unreachable,
        ),
    ];
    let env = boot_fresh().await;
    let before = files(&env);
    for (status, answer, expected) in cases {
        let (base, _) = serve_with(move |line, _| {
            if line.starts_with("GET") {
                (200, TWO_MODELS)
            } else {
                (status, answer)
            }
        });
        let (reason, detail, models) = connect(
            &env,
            json!({ "base_url": format!("{base}/v1"), "api_key": KEY }),
        )
        .await
        .expect_err("must fail");
        assert_eq!(reason, expected, "HTTP {status}: {detail}");
        assert!(!detail.contains(KEY), "key in detail: {detail}");
        assert_eq!(models, ["first", "second"], "the owner can choose a model");
        assert_eq!(files(&env), before, "HTTP {status} wrote a file");
    }
    let (reason, ..) = connect(&env, json!({ "base_url": "http://127.0.0.1:9/v1" }))
        .await
        .expect_err("nothing listens there");
    assert_eq!(reason, ConnectReason::Unreachable);
    assert_eq!(files(&env), before);
    assert!(!ready(&env));
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_save_is_undone() {
    let (base, _) = serve_with(|line, _| {
        if line.starts_with("GET") {
            (200, TWO_MODELS)
        } else {
            (200, CHAT_REPLY)
        }
    });
    let env = boot_fresh().await;
    // Selecting the model is the last write; an unreadable config makes it fail after the key
    // and the registry are on disk.
    std::fs::write(env.dir.path().join("monoharness.toml"), "not toml [").unwrap();
    let before = files(&env);
    let result = env
        .owner
        .provider_connect(&request(
            json!({ "base_url": format!("{base}/v1"), "api_key": KEY }),
        ))
        .await;
    assert!(matches!(result, Err(ConnectError::Admin(_))), "{result:?}");
    assert_eq!(files(&env), before);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_new_key_for_the_selected_model_replaces_the_old_one() {
    let (base, seen) = serve_with(|line, _| {
        if line.starts_with("GET") {
            (200, TWO_MODELS)
        } else {
            (200, CHAT_REPLY)
        }
    });
    let env = boot_fresh().await;
    let first = connect(
        &env,
        json!({ "base_url": format!("{base}/v1"), "api_key": "sk-old" }),
    )
    .await
    .expect("first key");
    let again = connect(
        &env,
        json!({ "provider_id": first["provider"], "api_key": "sk-new" }),
    )
    .await
    .expect("second key");
    assert_eq!(again["alias"], first["alias"]);
    let secrets = files(&env)["secrets.toml"].clone().unwrap_or_default();
    assert!(secrets.contains("sk-new") && !secrets.contains("sk-old"));
    let last = seen.lock().unwrap().last().cloned().expect("request");
    assert!(
        last.1
            .contains(&("authorization".to_owned(), "Bearer sk-new".to_owned()))
    );
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_account_that_lost_its_key_does_not_block_another_one() {
    let answer = |line: &str, _: &str| {
        if line.starts_with("GET") {
            (200, TWO_MODELS)
        } else {
            (200, CHAT_REPLY)
        }
    };
    let (old, _) = serve_with(answer);
    let (new, _) = serve_with(answer);
    let env = boot_fresh().await;
    let first = connect(
        &env,
        json!({ "base_url": format!("{old}/v1"), "api_key": KEY }),
    )
    .await
    .expect("old account");
    std::fs::write(env.dir.path().join("secrets.toml"), "").unwrap();
    assert!(!ready(&env), "the old account lost its key");

    connect(
        &env,
        json!({ "base_url": format!("{new}/v1"), "api_key": "sk-new" }),
    )
    .await
    .expect("new account");
    assert!(ready(&env));
    connect(
        &env,
        json!({ "provider_id": first["provider"], "api_key": KEY }),
    )
    .await
    .expect("the old account can be connected again");
    assert_eq!(json!(env.owner.model_settings().model), first["alias"]);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_missing_key_is_reported_before_any_request() {
    let env = boot_fresh().await;
    let id = "sambanova";
    if std::env::var("SAMBANOVA_API_KEY").is_ok() {
        return;
    }
    let (reason, ..) = connect(&env, json!({ "provider_id": id }))
        .await
        .expect_err("needs a key");
    assert_eq!(reason, ConnectReason::KeyMissing);
    env.rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn detection_offers_a_saved_account_without_its_key() {
    let env = boot_fresh().await;
    env.owner
        .provider_add_from_preset("sambanova", Some(KEY))
        .await
        .expect("saved without a model");
    let found = env.owner.setup_detect().await.expect("detect");
    let row = found["detected"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == "sambanova"))
        .expect("saved account offered");
    assert_eq!(row["source"], json!("saved"));
    let text = found.to_string();
    assert!(!text.contains(KEY) && !text.contains("_API_KEY"), "{text}");
    env.rt.shutdown().await;
}
