//! Async side of `/settings`: every write goes through the gateway client (`config.apply`,
//! `secrets.set`, `plugins.*`) so an attached TUI edits the daemon exactly like a hosting one.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_gateway::ConfigSchema;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use crate::client::{GatewayClient, RuntimeEvent};
use crate::pairing::{PairCommand, PairingEvent, run_pairing};

/// Requests of the settings screens to the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsAction {
    /// `config.apply` with a merge patch; `ok` is the toast on success.
    /// `soul_id == None` is the legacy default-soul path; `Some(_)` routes through
    /// the audited, epoch-checked souls.update instead.
    Apply {
        soul_id: Option<String>,
        expected_epoch: Option<u64>,
        patch: Value,
        ok: String,
    },
    /// `secrets.set` (`section` is `env` or `top`); `None` removes the secret. The value is
    /// never echoed back or logged.
    Secret {
        soul_id: Option<String>,
        section: String,
        name: String,
        value: Option<SecretText>,
        ok: String,
    },
    /// `plugins.restart`.
    RestartPlugin { soul_id: Option<String>, id: String },
    /// Starts the pairing subprocess and streams its output.
    StartPairing(PairCommand),
    /// Cancels a running pairing.
    CancelPairing,
    /// Reads the capability ids of connected bodies and the actors seen in the event log for the
    /// RBAC pickers.
    LoadRbacHints { soul_id: Option<String> },
    /// Reads the live gateway configuration snapshot (`config.get`) so attached TUIs match the
    /// daemon.
    LoadConfigSnapshot { soul_id: Option<String> },
    /// Fetches the declarative configuration schema (`config.schema`) from the connected gateway.
    LoadConfigSchema,
    /// First-run wizard connection test: lists the provider's models with `key` (no gateway
    /// is running yet).
    WizardTest {
        provider: String,
        key: SecretText,
        base_url: Option<String>,
        dialect: Option<monoharness_reason::model::catalog::Dialect>,
    },
}

/// A secret value that never prints.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(String);

impl SecretText {
    /// Wraps `value`.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The plaintext (only for the write to the gateway).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(..)")
    }
}

/// Answers folded into the state by [`crate::TuiAppState::on_settings_event`].
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsEvent {
    /// A write finished.
    Done {
        soul_id: Option<String>,
        ok: String,
        restart_required: Vec<String>,
        result: Result<(), String>,
    },
    /// Output of the pairing process.
    Pairing(PairingEvent),
    /// Live configuration snapshot returned by `config.get` (soul-scoped when set).
    ConfigLoaded {
        soul_id: Option<String>,
        value: Value,
    },
    /// A non-default soul config write landed via souls.update (epoch advanced).
    SoulConfigApplied(crate::client::SoulView),
    /// Declarative configuration schema returned by `config.schema`.
    ConfigSchemaLoaded(Box<ConfigSchema>),
    /// Known capability ids, full `capabilities.list` payload, and seen actors for RBAC pickers.
    RbacHints {
        soul_id: Option<String>,
        capabilities: Vec<String>,
        capabilities_json: Option<Value>,
        actors: Vec<String>,
    },
    /// The wizard's connection test finished.
    WizardTested(crate::wizard::WizardTest),
}

static PAIRING_CANCEL: Mutex<Option<Arc<Notify>>> = Mutex::new(None);

/// Extracts `reloaded.restart_required` keys from a `config.apply` / `config.reload` JSON response.
#[must_use]
pub fn extract_restart_required(val: &Value) -> Vec<String> {
    val.pointer("/reloaded/restart_required")
        .or_else(|| val.get("restart_required"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Formats the success toast for a saved setting, explicitly naming any keys requiring a restart.
#[must_use]
pub fn format_apply_ok_toast(ok: &str, restart_required: &[String]) -> String {
    if restart_required.is_empty() {
        ok.to_owned()
    } else if ok.trim().is_empty() {
        format!(
            "Saved — restart required for: {}",
            restart_required.join(", ")
        )
    } else {
        format!(
            "{ok} — restart required for: {}",
            restart_required.join(", ")
        )
    }
}

/// Runs one action against `client` and reports through `tx`.
static SOULS_IDEM_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Fresh idempotency key for one souls.update attempt (std only, no new dependency).
fn souls_idem_key() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = SOULS_IDEM_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("tui-settings-{ms}-{n}")
}

pub async fn run_settings_action(
    action: SettingsAction,
    client: Arc<dyn GatewayClient>,
    tx: mpsc::UnboundedSender<RuntimeEvent>,
) {
    let send = |ev: SettingsEvent| {
        let _ = tx.send(RuntimeEvent::Settings(ev));
    };
    match action {
        SettingsAction::Apply {
            soul_id,
            expected_epoch,
            patch,
            ok,
        } => {
            let mut restart_required = Vec::new();
            let result = match &soul_id {
                None => match client.config_apply(patch).await {
                    Ok(val) => {
                        restart_required = extract_restart_required(&val);
                        Ok(())
                    }
                    Err(e) => Err(e.message),
                },
                Some(id) => {
                    let params = crate::client::UpdateSoulParams {
                        soul_id: id.clone(),
                        display_name: patch
                            .pointer("/soul/name")
                            .and_then(serde_json::Value::as_str)
                            .map(ToOwned::to_owned),
                        config_patch: Some(patch),
                        expected_epoch: expected_epoch.unwrap_or(0),
                        idempotency_key: souls_idem_key(),
                        grant_id: None,
                        approval_id: None,
                    };
                    match client.souls_update(params).await {
                        Ok(view) => {
                            send(SettingsEvent::SoulConfigApplied(view));
                            Ok(())
                        }
                        Err(e) => Err(e.message),
                    }
                }
            };
            if result.is_ok()
                && let Ok(snapshot) = client.config_get(soul_id.clone()).await
            {
                send(SettingsEvent::ConfigLoaded {
                    soul_id: soul_id.clone(),
                    value: snapshot,
                });
            }
            send(SettingsEvent::Done {
                soul_id,
                ok,
                restart_required,
                result,
            });
        }
        SettingsAction::Secret {
            soul_id,
            section,
            name,
            value,
            ok,
        } => {
            let result = client
                .secrets_set_named(
                    soul_id.clone(),
                    section,
                    name,
                    value.map(|v| v.expose().to_owned()),
                )
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            send(SettingsEvent::Done {
                soul_id,
                ok,
                restart_required: Vec::new(),
                result,
            });
        }
        SettingsAction::RestartPlugin { soul_id, id } => {
            let result = client
                .plugins_restart(soul_id.clone(), id.clone())
                .await
                .map_err(|e| e.message);
            send(SettingsEvent::Done {
                soul_id,
                ok: format!("Restarted plugin '{id}'"),
                restart_required: Vec::new(),
                result,
            });
        }
        a @ SettingsAction::WizardTest { .. } => {
            run_settings_action_without_client(a, tx.clone()).await
        }
        SettingsAction::LoadConfigSnapshot { soul_id } => {
            match client.config_get(soul_id.clone()).await {
                Ok(val) => send(SettingsEvent::ConfigLoaded {
                    soul_id,
                    value: val,
                }),
                Err(e) => send(SettingsEvent::Done {
                    soul_id,
                    ok: String::new(),
                    restart_required: Vec::new(),
                    result: Err(e.message),
                }),
            }
        }
        SettingsAction::LoadConfigSchema => match client.config_schema().await {
            Ok(schema) => send(SettingsEvent::ConfigSchemaLoaded(Box::new(schema))),
            Err(e) => send(SettingsEvent::Done {
                soul_id: None,
                ok: String::new(),
                restart_required: Vec::new(),
                result: Err(e.message),
            }),
        },
        SettingsAction::LoadRbacHints { soul_id } => {
            let capabilities_json = client
                .gov_call(
                    "capabilities.list".to_owned(),
                    crate::client::with_soul_id(serde_json::json!({}), soul_id.as_deref()),
                )
                .await
                .ok();
            let capabilities: Vec<String> = capabilities_json
                .as_ref()
                .and_then(|v| v.get("capabilities").and_then(Value::as_array))
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let events = client
                .gov_call(
                    "events.query".to_owned(),
                    crate::client::with_soul_id(
                        serde_json::json!({ "limit": 1000 }),
                        soul_id.as_deref(),
                    ),
                )
                .await;
            let mut actors: Vec<String> = events
                .ok()
                .and_then(|v| v.get("events").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|e| e.get("actor").and_then(Value::as_str).map(str::to_owned))
                .filter(|a| {
                    !matches!(a.as_str(), "soul" | "core" | "gateway" | "valve")
                        && !a.starts_with("body-")
                        && !a.starts_with("builtin-")
                })
                .collect();
            actors.sort();
            actors.dedup();
            send(SettingsEvent::RbacHints {
                soul_id,
                capabilities,
                capabilities_json,
                actors,
            });
        }
        other @ (SettingsAction::StartPairing(_) | SettingsAction::CancelPairing) => {
            run_settings_action_without_client(other, tx.clone()).await;
        }
    }
}

/// Pairing needs no gateway client: runs it without one (a TUI whose gateway is down can still
/// pair, the session file lives in the data dir).
pub async fn run_settings_action_without_client(
    action: SettingsAction,
    tx: mpsc::UnboundedSender<RuntimeEvent>,
) {
    let send = |ev: SettingsEvent| {
        let _ = tx.send(RuntimeEvent::Settings(ev));
    };
    match action {
        SettingsAction::StartPairing(cmd) => {
            let cancel = Arc::new(Notify::new());
            *PAIRING_CANCEL.lock().expect("pairing lock") = Some(Arc::clone(&cancel));
            let (ptx, mut prx) = mpsc::unbounded_channel();
            let runner = tokio::spawn(run_pairing(cmd, ptx, cancel));
            while let Some(ev) = prx.recv().await {
                send(SettingsEvent::Pairing(ev));
            }
            let _ = runner.await;
            *PAIRING_CANCEL.lock().expect("pairing lock") = None;
        }
        SettingsAction::CancelPairing => {
            if let Some(n) = PAIRING_CANCEL.lock().expect("pairing lock").as_ref() {
                n.notify_one();
            }
        }
        SettingsAction::WizardTest {
            provider,
            key,
            base_url,
            dialect,
        } => {
            let started = std::time::Instant::now();
            let res = tokio::task::spawn_blocking(move || {
                let secret = (!key.expose().is_empty())
                    .then(|| monoharness_reason::SecretString::new(key.expose()));
                if let Some(entry) = monoharness_reason::model::catalog::find(&provider) {
                    monoharness_reason::model::discovery::list_models(
                        entry,
                        secret.as_ref(),
                        base_url.as_deref(),
                    )
                    .map(|models| models.into_iter().map(|m| m.id).collect::<Vec<_>>())
                    .map_err(|e| e.to_string())
                } else if provider == "custom" {
                    let url = base_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "custom provider requires a base URL".to_owned())?;
                    let custom = monoharness_reason::model::catalog::custom_entry(
                        "custom",
                        url,
                        dialect.unwrap_or(monoharness_reason::model::catalog::Dialect::OpenAiChat),
                        secret.is_none(),
                    );
                    monoharness_reason::model::discovery::list_models(
                        &custom,
                        secret.as_ref(),
                        None,
                    )
                    .map(|models| models.into_iter().map(|m| m.id).collect::<Vec<_>>())
                    .map_err(|e| e.to_string())
                } else {
                    Err(format!("unknown provider '{provider}'"))
                }
            })
            .await
            .unwrap_or_else(|e| Err(format!("connection test task failed: {e}")));
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            send(SettingsEvent::WizardTested(crate::wizard::WizardTest {
                result: res,
                latency_ms,
            }));
        }
        other => send(SettingsEvent::Done {
            soul_id: None,
            ok: String::new(),
            restart_required: Vec::new(),
            result: Err(format!(
                "{} ({other:?})",
                crate::locale::strings(&crate::locale::UiLocale::en(), None).mono_not_running
            )),
        }),
    }
}
