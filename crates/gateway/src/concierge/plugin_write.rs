//! `system.plugin_write`: an assistant writes a plugin for the owner. A draft runs nowhere. Only
//! `plugin.publish`, a card that the owner applies, puts it to work; each published version is
//! kept, so that `plugin.restore` can go back.

use std::path::{Path, PathBuf};

use tokio::fs;

use super::*;
use crate::action_registry::{SecretFieldSpec, UndoRecord};

/// The hidden command of this program that serves a plugin written by an assistant.
const SERVE: &str = "__builtin-script";
const FILE: &str = "plugin.js";
/// A plugin file is written by hand, not generated.
const MOST_CODE: usize = 256 * 1024;
pub(crate) const INVALID_PLUGIN_ID: &str =
    "plugin_id: small letters, digits and -, such as my-shop";

fn draft_dir(owner: &GatewayOwner, id: &str) -> PathBuf {
    owner.data_dir().join("plugin_drafts").join(id)
}

fn home(owner: &GatewayOwner, id: &str) -> PathBuf {
    owner.data_dir().join("plugins").join(id)
}

fn version_dir(owner: &GatewayOwner, id: &str, version: u32) -> PathBuf {
    let versions = home(owner, id).join("versions");
    versions.join(format!("v{version}"))
}

/// The versions that were published, the oldest first.
fn versions(owner: &GatewayOwner, id: &str) -> Vec<u32> {
    let entries = std::fs::read_dir(home(owner, id).join("versions"));
    let mut all: Vec<u32> = (entries.into_iter().flatten().flatten())
        .filter_map(|e| e.file_name().to_str()?.strip_prefix('v')?.parse().ok())
        .collect();
    all.sort_unstable();
    all
}

/// The version at work; `None` for an app that no assistant wrote.
pub(crate) fn current_version(owner: &GatewayOwner, id: &str) -> Option<u32> {
    if !is_plugin_id(id) {
        return None;
    }
    let text = std::fs::read_to_string(home(owner, id).join("version")).ok()?;
    text.trim().parse().ok()
}

fn arguments(folder: &Path, id: &str) -> Vec<String> {
    [SERVE, &folder.display().to_string(), "--id", id]
        .map(str::to_owned)
        .to_vec()
}

/// What the plugin file in `folder` says about itself, read in a process of its own.
async fn look(folder: &Path, id: &str) -> Value {
    let told = match std::env::current_exe() {
        Ok(exe) => {
            let mut command = tokio::process::Command::new(exe);
            command.args(arguments(folder, id)).arg("--describe");
            command.kill_on_drop(true).output().await
        }
        Err(e) => Err(e),
    };
    let looked = told
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok());
    looked.unwrap_or_else(|| json!({ "ok": false, "problems": ["the plugin cannot be read"] }))
}

fn mark_of(code: &[u8]) -> String {
    let hash = monoharness_core::blake3::hash(code);
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes the plugin file into `folder`, which may not exist yet.
async fn keep(folder: &Path, code: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(folder).await?;
    fs::write(folder.join(FILE), code).await
}

/// Marks the draft as it is now, so that no other one is published by the same card.
fn draft_mark(owner: &GatewayOwner, id: &str) -> Option<String> {
    let code = std::fs::read(draft_dir(owner, id).join(FILE)).ok()?;
    Some(mark_of(&code))
}

/// What the owner sees and gives before a draft goes to work.
pub(crate) struct DraftCard {
    pub mark: String,
    pub about: String,
    pub powers: String,
    pub powers_id: String,
    /// The key that is still missing.
    pub key: Option<SecretFieldSpec>,
}

pub(crate) async fn card_of_draft(owner: &GatewayOwner, id: &str) -> Result<DraftCard, String> {
    if !is_plugin_id(id) {
        return Err(INVALID_PLUGIN_ID.to_owned());
    }
    let mark = draft_mark(owner, id).ok_or("there is no draft: write one first")?;
    let looked = look(&draft_dir(owner, id), id).await;
    if looked["ok"] != json!(true) {
        return Err(format!("the draft is not ready: {}", looked["problems"]));
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let (mut powers, mut powers_id) = (text(&looked["powers"]), text(&looked["powers_id"]));
    if let Some(version) = current_version(owner, id) {
        let before = look(&version_dir(owner, id, version), id).await;
        let had = before["hosts"].as_array().cloned().unwrap_or_default();
        let new: Vec<String> = (looked["hosts"].as_array().into_iter().flatten())
            .filter(|host| !had.contains(host))
            .map(text)
            .collect();
        if !new.is_empty() {
            let new = new.join(", ");
            powers = format!("New address: {new}. {powers}");
            powers_id = format!("Alamat baru: {new}. {powers_id}");
        }
    }
    Ok(DraftCard {
        mark,
        about: format!("{}: {}", text(&looked["name"]), text(&looked["about"])),
        powers,
        powers_id,
        key: missing_key(owner, &looked).map(|key| SecretFieldSpec {
            name: text(&key["label"]),
            hint: text(&key["help"]),
        }),
    })
}

/// The first key that the plugin needs and the owner has not given.
fn missing_key(owner: &GatewayOwner, looked: &Value) -> Option<Value> {
    let has = owner.plugin_env_context().plugin_env;
    let mut keys = looked["secrets"].as_array().into_iter().flatten();
    keys.find(|key| !has.contains_key(key["env"].as_str().unwrap_or_default()))
        .cloned()
}

/// Puts a published version to work.
async fn activate(
    owner: &GatewayOwner,
    id: &str,
    version: u32,
    looked: &Value,
) -> Result<Value, String> {
    let dir = home(owner, id);
    let put = async {
        fs::copy(version_dir(owner, id, version).join(FILE), dir.join(FILE)).await?;
        let manifest = looked["manifest"].as_str().unwrap_or_default();
        fs::write(dir.join("mono.plugin.toml"), manifest).await?;
        fs::write(dir.join("version"), version.to_string()).await
    };
    put.await
        .map_err(|e| format!("the app was not put in place: {e}"))?;
    let mut args = arguments(&dir, id);
    for key in looked["secrets"].as_array().into_iter().flatten() {
        let name = key["env"].as_str().unwrap_or_default();
        args.extend(["--key-env".to_owned(), name.to_owned()]);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let patch = json!({ "plugins": { id: {
        "kind": "capability", "enabled": true, "transport": "stdio", "command": exe, "args": args,
    } } });
    owner.config_apply(&patch).await.map_err(|e| e.message)?;
    // The settings can be the same with a new file: the running one has to be read again.
    let _ = owner.plugins_restart(id).await;
    Ok(json!({ "plugin_id": id, "version": version }))
}

/// `plugin.publish`: the draft that the card showed becomes the next version.
pub(crate) async fn publish(
    owner: &GatewayOwner,
    input: &Value,
    secret: Option<&str>,
) -> Result<(Value, UndoRecord), String> {
    let id = input["plugin_id"].as_str().unwrap_or_default();
    if !is_plugin_id(id) {
        return Err(INVALID_PLUGIN_ID.to_owned());
    }
    let draft = fs::read(draft_dir(owner, id).join(FILE)).await;
    let code = draft.map_err(|e| e.to_string())?;
    if input["draft"].as_str() != Some(&mark_of(&code)) {
        return Err("the draft changed after this card was shown: a new card is needed".to_owned());
    }
    let before = current_version(owner, id);
    let at_work = match before {
        Some(v) => fs::read(version_dir(owner, id, v).join(FILE)).await.ok(),
        None => None,
    };
    // The same file again only brings the next key.
    let version = match before.filter(|_| at_work.as_ref() == Some(&code)) {
        Some(same) => same,
        None => versions(owner, id).last().map_or(1, |last| last + 1),
    };
    let dir = version_dir(owner, id, version);
    (keep(&dir, &code).await).map_err(|e| format!("the version was not kept: {e}"))?;
    let looked = look(&dir, id).await;
    if looked["ok"] != json!(true) {
        if before != Some(version) {
            let _ = fs::remove_dir_all(&dir).await;
        }
        return Err(format!("the draft has problems: {}", looked["problems"]));
    }
    if let (Some(value), Some(key)) = (secret, missing_key(owner, &looked)) {
        let env = key["env"].as_str().unwrap_or_default();
        let kept = owner.secrets_set_named("env", env, Some(value));
        kept.map_err(|e| e.message)?;
    }
    let mut done = activate(owner, id, version, &looked).await?;
    if let Some(next) = missing_key(owner, &looked) {
        done["still_missing"] = next["label"].clone();
    } else if looked["login"].is_object() && !home(owner, id).join("login.json").exists() {
        connect(owner, id, looked["name"].as_str().unwrap_or(id));
    }
    let (undo, undo_input) = match before {
        Some(old) => ("plugin.restore", json!({ "plugin_id": id, "version": old })),
        None => ("plugin.remove", json!({ "plugin_id": id })),
    };
    let undo = UndoRecord {
        id: undo.to_owned(),
        read_input: json!({ "plugin_id": id }),
        applied_to: Value::Null,
        undo_input,
    };
    Ok((done, undo))
}

/// Shows the card with the code that the owner types on the page of the service.
fn connect(owner: &GatewayOwner, id: &str, name: &str) {
    let plugins = owner.effective_plugins();
    let Some(plugin) = plugins.iter().find(|p| p.id == id) else {
        return;
    };
    let mut command_args = arguments(&home(owner, id), id);
    command_args.push("--login".to_owned());
    let step = crate::readiness::PluginSetupStep {
        id: "login".to_owned(),
        title: name.to_owned(),
        description: String::new(),
        kind: "subprocess_stream".to_owned(),
        secret_env: None,
        command_args,
        params_schema: None,
    };
    let none = serde_json::Map::new();
    let soul = Some(crate::souls::DEFAULT_SOUL_ID);
    owner.connect_plugin(plugin, &step, &owner.plugin_env_context(), "", &none, soul);
}

/// `plugin.restore`: an older version goes back to work, and becomes the draft again.
pub(crate) async fn restore(
    owner: &GatewayOwner,
    input: &Value,
) -> Result<(Value, UndoRecord), String> {
    let id = input["plugin_id"].as_str().unwrap_or_default();
    if !is_plugin_id(id) {
        return Err(INVALID_PLUGIN_ID.to_owned());
    }
    let now =
        current_version(owner, id).ok_or("no assistant wrote this app: it has no versions")?;
    let all = versions(owner, id);
    let asked = input["version"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok());
    let older = asked.or_else(|| all.iter().copied().rfind(|v| *v < now));
    let to = older.ok_or("there is no older version")?;
    if !all.contains(&to) {
        return Err(format!("there is no version {to}, only {all:?}"));
    }
    let dir = version_dir(owner, id, to);
    let looked = look(&dir, id).await;
    if looked["ok"] != json!(true) {
        return Err(format!(
            "version {to} cannot be read: {}",
            looked["problems"]
        ));
    }
    let code = fs::read(dir.join(FILE)).await.map_err(|e| e.to_string())?;
    let kept = keep(&draft_dir(owner, id), &code).await;
    kept.map_err(|e| e.to_string())?;
    let done = activate(owner, id, to, &looked).await?;
    let undo = UndoRecord {
        id: "plugin.restore".to_owned(),
        read_input: json!({ "plugin_id": id }),
        applied_to: json!(to),
        undo_input: json!({ "plugin_id": id, "version": now }),
    };
    Ok((done, undo))
}

pub(crate) fn is_plugin_id(id: &str) -> bool {
    id.len() <= 32
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && (id.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Applies `edits` one after the other; each `old` has to stand exactly once.
fn edited(mut code: String, edits: &[Value]) -> Result<String, String> {
    for edit in edits {
        let old = edit["old"].as_str().unwrap_or_default();
        let new = edit["new"].as_str().unwrap_or_default();
        if old.is_empty() || code.matches(old).count() != 1 {
            return Err(old.to_owned());
        }
        code = code.replacen(old, new, 1);
    }
    Ok(code)
}

pub(super) async fn handle_plugin_write(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> ConciergeOutcome {
    if let Err(message) = harness_change::is_owner_trusted(owner, CAP_PLUGIN_WRITE, prov) {
        return refuse(
            "OWNER_TRUSTED_ONLY",
            json!({ "code": "OWNER_TRUSTED_ONLY", "message": message }),
        );
    }
    let args = match parse_concierge_args(payload) {
        Ok(args) => args,
        Err(refusal) => return refusal,
    };
    let Some(id) = extract_plugin_id_arg(&args).filter(|id| is_plugin_id(id)) else {
        return invalid_params(INVALID_PLUGIN_ID);
    };
    let is_known = owner.effective_plugins().iter().any(|p| p.id == id);
    if current_version(owner, id).is_none() && (is_known || owner.is_in_catalog(id).await) {
        return refuse(
            "NOT_YOURS",
            json!({
                "code": "NOT_YOURS",
                "message": format!("'{id}' is an app that somebody else wrote and cannot be rewritten. Write one of your own beside it, with another plugin_id."),
            }),
        );
    }
    let dir = draft_dir(owner, id);
    let now = fs::read_to_string(dir.join(FILE)).await.ok();
    let edits = args.get("edits").and_then(Value::as_array);
    let edits = edits.map_or(&[][..], Vec::as_slice);
    let code = req_non_empty_str(&args, "code").map(str::to_owned);
    let is_read = code.is_none() && edits.is_empty();
    let Some(code) = code.or_else(|| now.clone()) else {
        return refuse(
            "NO_DRAFT",
            json!({ "code": "NO_DRAFT", "message": "Nothing is written yet: give `code`, the whole plugin.js. Read the skill plugin-creator first." }),
        );
    };
    let code = match edited(code, edits) {
        Ok(code) => code,
        Err(old) => {
            return refuse(
                "EDIT_NOT_FOUND",
                json!({ "code": "EDIT_NOT_FOUND", "message": "`old` must stand exactly once in the file. Nothing was changed.", "old": old, "code_now": now }),
            );
        }
    };
    if code.len() > MOST_CODE {
        return invalid_params("code: the file is too long");
    }
    if let Err(e) = keep(&dir, code.as_bytes()).await {
        return failed("DRAFT_NOT_KEPT", e.to_string());
    }
    let looked = look(&dir, id).await;
    let is_ok = looked["ok"] == json!(true);
    let mut answer = json!({
        "ok": is_ok,
        "plugin_id": id,
        "problems": looked["problems"],
        "version_at_work": current_version(owner, id),
        "versions": versions(owner, id),
        "next": if is_ok {
            "The draft is sound and does nothing yet. Call harness.change with {\"changes\":[{\"id\":\"plugin.publish\",\"input\":{\"plugin_id\":\"…\"}}]} now: the person gets one card that says what the app may do and has a field for its key. Never ask for a key in the chat."
        } else {
            "Put the problems right with `edits` or a new `code`."
        },
    });
    if is_ok {
        answer["what_it_may_do"] = looked["powers"].clone();
        let tools = looked["tools"].as_array().into_iter().flatten();
        answer["tools"] = tools.map(|tool| tool["name"].clone()).collect();
    }
    if is_read {
        answer["code"] = json!(code);
    }
    done(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_that_fits_twice_or_nowhere_changes_nothing() {
        let edit = |old: &str| vec![json!({ "old": old, "new": "x" })];
        let code = || "a b a".to_owned();
        assert_eq!(edited(code(), &edit("b")).as_deref(), Ok("a x a"));
        assert_eq!(edited(code(), &edit("a")).as_deref(), Err(&"a".to_owned()));
        assert_eq!(edited(code(), &edit("c")).as_deref(), Err(&"c".to_owned()));
    }

    #[tokio::test]
    async fn traversal_plugin_ids_are_rejected_at_every_entry_point() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let escape = dir.path().join("escape");
        std::fs::create_dir_all(data_dir.join("plugin_drafts")).expect("drafts dir");
        std::fs::create_dir_all(data_dir.join("plugins")).expect("plugins dir");
        std::fs::create_dir_all(&escape).expect("escape dir");
        std::fs::write(escape.join(FILE), "plugin({})").expect("escape plugin");
        std::fs::write(escape.join("version"), "1").expect("escape version");

        let cfg_path = dir.path().join("monoharness.toml");
        let secrets_path = dir.path().join("secrets.toml");
        std::fs::write(
            &cfg_path,
            format!(
                "version = 1\ndata_dir = {:?}\n",
                data_dir.display().to_string()
            ),
        )
        .expect("config");
        std::fs::write(&secrets_path, "").expect("secrets");
        let cfg = crate::config::load_config_file(&cfg_path, &secrets_path).expect("load config");
        let secrets = monoharness_reason::ProviderSecrets::default();
        let rt = crate::runtime::GatewayRuntime::start(
            cfg.clone(),
            &secrets,
            || Ok(monoharness_core::MemStore::new()),
            monoharness_core::CoreConfig::default(),
            monoharness_core::NoopDoors,
            crate::runtime::GatewayOptions {
                clock: std::sync::Arc::new(crate::clock::SystemClock::new()),
                provider: Some(std::sync::Arc::new(
                    monoharness_reason::ScriptedModelProvider::new(),
                )),
                diagnostics: crate::DiagnosticSink::new(&secrets),
                cues: crate::CueRecorder::new(),
                seams: crate::GatewaySeams::default(),
                plugin_secrets_path: None,
                plugin_config_dir: None,
            },
        )
        .await
        .expect("start gateway");
        let handle = rt.handle();
        let runlog = crate::runlog::RunLog::new(
            std::sync::Arc::clone(handle.clock()),
            handle.diagnostics().clone(),
            None,
        );
        let supervisor = crate::supervisor::PluginSupervisor::new(
            handle.clone(),
            crate::plugins::PluginEnvContext {
                config_dir: None,
                data_dir: Some(data_dir.clone()),
                rbac_enabled: false,
                plugin_env: Default::default(),
            },
            std::sync::Arc::new(crate::clock::SystemClock::new()),
            runlog.clone(),
            crate::supervisor::RestartPolicy::default(),
            cfg.effective_plugins(),
        );
        let owner = GatewayOwner::new(crate::owner::OwnerParams {
            handle,
            supervisor,
            runlog,
            mode: crate::OwnerMode::Serve,
            config: cfg,
            config_path: cfg_path,
            secrets_path,
            data_dir,
            owner_actor: ActorId::new("per_owner"),
        });

        for bad in [
            "../escape",
            "../../etc",
            "/abs",
            "a/b",
            "",
            "../x",
            "/tmp/x",
        ] {
            assert_eq!(current_version(&owner, bad), None, "{bad}");
            let expected = if bad.is_empty() {
                "missing required field 'plugin_id'"
            } else {
                INVALID_PLUGIN_ID
            };
            assert_eq!(
                crate::action_registry::read_action_value(
                    &owner,
                    "plugin.restore",
                    &json!({ "plugin_id": bad }),
                )
                .err()
                .as_deref(),
                Some(expected),
                "read_action_value plugin.restore {bad}"
            );
            assert_eq!(
                card_of_draft(&owner, bad).await.err().as_deref(),
                Some(INVALID_PLUGIN_ID),
                "{bad}"
            );
            assert_eq!(
                publish(&owner, &json!({ "plugin_id": bad }), None)
                    .await
                    .err()
                    .as_deref(),
                Some(INVALID_PLUGIN_ID),
                "{bad}"
            );
            assert_eq!(
                restore(&owner, &json!({ "plugin_id": bad, "version": 1 }))
                    .await
                    .err()
                    .as_deref(),
                Some(INVALID_PLUGIN_ID),
                "{bad}"
            );
        }
        assert_eq!(
            crate::action_registry::read_action_value(
                &owner,
                "plugin.restore",
                &json!({ "plugin_id": "my-shop" }),
            ),
            Ok(json!(null))
        );
    }
}
