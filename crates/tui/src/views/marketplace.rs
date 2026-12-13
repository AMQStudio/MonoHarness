//! `/marketplace`: Online Plugin Marketplace panel (`marketplace.catalog`,
//! `marketplace.info`, `marketplace.install`), covering official release-backed
//! plugins (`telegram`, `whatsapp`, `workspace`, `web-search`, `mcp-bridge`) as
//! well as explicit GitHub `owner/repo` installs.

use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{Value, json};

use crate::state::AppAction;

use super::{Detail, GovRequest, GovTag, Nav, Prompt, PromptFor, Row, Tone, ViewModel, jstr};

/// One row displayed in `/marketplace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplacePluginRow {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub kind: String,
    pub tier: String,
    pub binary: String,
    pub release_repo: String,
    pub secrets: Vec<String>,
    pub pairing_required: bool,
    pub installed: bool,
    pub installed_path: Option<String>,
    pub configured: bool,
    pub enabled: bool,
}

/// State for the `/marketplace` overlay panel.
#[derive(Debug, Clone, Default)]
pub struct MarketplaceView {
    pub nav: Nav,
    pub items: Vec<MarketplacePluginRow>,
    pub loaded: bool,
    pub installing_id: Option<String>,
    pub status_message: Option<String>,
    pub last_info_id: Option<String>,
}

#[must_use]
pub fn catalog_request() -> GovRequest {
    GovRequest::new(
        GovTag::MarketplaceCatalog,
        "marketplace.catalog",
        &json!({}),
    )
}

#[must_use]
pub fn info_request(id: &str) -> GovRequest {
    GovRequest::new(
        GovTag::MarketplaceInfo,
        "marketplace.info",
        &json!({ "id": id }),
    )
}

#[must_use]
pub fn install_request(id_or_repo: &str, from_source: bool, is_repo: bool) -> GovRequest {
    let params = if is_repo {
        json!({ "repo": id_or_repo, "from_source": from_source })
    } else {
        json!({ "id": id_or_repo, "from_source": from_source })
    };
    GovRequest::new(GovTag::MarketplaceInstall, "marketplace.install", &params)
}

fn parse_plugin_list(v: &Value) -> Vec<MarketplacePluginRow> {
    let source = v
        .get("online_plugins")
        .and_then(Value::as_array)
        .or_else(|| v.get("entries").and_then(Value::as_array));
    let Some(arr) = source else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = jstr(item, "id");
            if id.is_empty() {
                return None;
            }
            let secrets = item
                .get("secrets")
                .or_else(|| item.pointer("/requested_access/secrets"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let pairing_required = item
                .get("pairing_required")
                .or_else(|| item.pointer("/requested_access/pairing_required"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(MarketplacePluginRow {
                id,
                display_name: jstr(item, "display_name"),
                description: jstr(item, "description"),
                kind: jstr(item, "kind"),
                tier: jstr(item, "tier"),
                binary: jstr(item, "binary"),
                release_repo: jstr(item, "release_repo"),
                secrets,
                pairing_required,
                installed: item
                    .get("installed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                installed_path: item
                    .get("installed_path")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                configured: item
                    .get("configured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                enabled: item
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

impl MarketplaceView {
    pub fn set_catalog(&mut self, v: &Value) {
        self.items = parse_plugin_list(v);
        self.loaded = true;
        self.nav.clamp(self.items.len());
    }

    pub fn info_detail(v: &Value) -> Detail {
        let entry = v.get("entry").unwrap_or(v);
        let id = jstr(entry, "id");
        let name = v
            .pointer("/resolved_copy/display_name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| jstr(entry, "display_name"));
        let summary = v
            .pointer("/resolved_copy/summary")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| jstr(entry, "description"));
        let mut lines = vec![
            format!("Plugin: {name} ({id})"),
            format!("Summary: {summary}"),
            format!(
                "Kind: {} · Tier: {} · Binary: {}",
                jstr(entry, "kind"),
                jstr(entry, "tier"),
                jstr(entry, "binary")
            ),
        ];
        let repo = jstr(entry, "release_repo");
        if !repo.is_empty() {
            lines.push(format!("Release repository: {repo}"));
        }
        if let Some(path) = entry.get("installed_path").and_then(Value::as_str) {
            lines.push(format!("Installed binary: {path}"));
        } else {
            lines.push("Status: available for online install (SHA-256 verified)".to_owned());
        }
        if let Some(secrets) = entry
            .pointer("/requested_access/secrets")
            .and_then(Value::as_array)
        {
            let names: Vec<&str> = secrets.iter().filter_map(Value::as_str).collect();
            if !names.is_empty() {
                lines.push(format!("Required secrets: {}", names.join(", ")));
            }
        }
        if entry
            .pointer("/requested_access/pairing_required")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            lines.push("Setup: interactive pairing required after install".to_owned());
        }
        Detail {
            title: format!("Marketplace · {id}"),
            lines,
            offset: 0,
        }
    }

    pub fn on_installed(&mut self, v: &Value) {
        self.installing_id = None;
        let id = jstr(v, "id");
        let version = jstr(v, "version");
        let path = jstr(v, "installed_path");
        let needs_setup = v
            .get("needs_setup")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.status_message = Some(if needs_setup {
            format!(
                "Installed '{id}' ({version}) at {path} — configure secrets/pairing in /settings"
            )
        } else {
            format!("Installed & enabled '{id}' ({version}) at {path}")
        });
    }

    pub fn on_install_error(&mut self, err: &str) {
        self.installing_id = None;
        self.status_message = Some(format!("Install failed: {err}"));
    }

    pub fn select_row(&mut self, row: usize, visible: usize) {
        self.nav.selected = row.min(self.items.len().saturating_sub(1));
        self.nav.step(0, self.items.len(), visible);
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        visible: usize,
        prompt: &mut Option<Prompt>,
    ) -> Vec<AppAction> {
        if self.nav.handle_key(key, self.items.len(), visible) {
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('r') => {
                self.status_message = Some("Refreshing marketplace catalog...".to_owned());
                vec![AppAction::Gov(catalog_request())]
            }
            KeyCode::Enter | KeyCode::Char('i') => {
                let Some(row) = self.items.get(self.nav.selected) else {
                    return Vec::new();
                };
                self.installing_id = Some(row.id.clone());
                self.status_message = Some(format!("Installing '{}'...", row.id));
                vec![AppAction::Gov(install_request(&row.id, false, false))]
            }
            KeyCode::Char('b') => {
                let Some(row) = self.items.get(self.nav.selected) else {
                    return Vec::new();
                };
                self.installing_id = Some(row.id.clone());
                self.status_message = Some(format!("Building '{}' from source...", row.id));
                vec![AppAction::Gov(install_request(&row.id, true, false))]
            }
            KeyCode::Char('d') | KeyCode::Char(' ') => {
                let Some(row) = self.items.get(self.nav.selected) else {
                    return Vec::new();
                };
                vec![AppAction::Gov(info_request(&row.id))]
            }
            KeyCode::Char('g') => {
                *prompt = Some(Prompt {
                    label: "Install GitHub plugin repo (owner/repo)".to_owned(),
                    text: String::new(),
                    purpose: PromptFor::MarketplaceRepo,
                });
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn view(&self) -> ViewModel {
        let header = match (&self.installing_id, &self.status_message) {
            (Some(id), _) => format!("Installing '{id}' (verifying SHA-256)..."),
            (None, Some(msg)) => msg.clone(),
            (None, None) => format!(
                "{} official online plugins · Enter/i install release · b build source · g GitHub repo",
                self.items.len()
            ),
        };
        let rows = self
            .items
            .iter()
            .map(|r| {
                let badge = if r.enabled {
                    "[enabled]"
                } else if r.installed || r.configured {
                    "[installed]"
                } else {
                    "[available]"
                };
                let setup_hint = if !r.secrets.is_empty() {
                    format!(" · needs {}", r.secrets.join(","))
                } else if r.pairing_required {
                    " · needs pairing".to_owned()
                } else {
                    String::new()
                };
                let tone = if r.enabled || r.installed {
                    Tone::Good
                } else {
                    Tone::Normal
                };
                Row::new(
                    format!(
                        "{:<12} {:<11} {} · {}{} — {}",
                        r.id, badge, r.kind, r.release_repo, setup_hint, r.description
                    ),
                    tone,
                )
            })
            .collect();
        ViewModel {
            title: "Plugin Marketplace".to_owned(),
            header,
            rows,
            selected: (!self.items.is_empty()).then_some(self.nav.selected),
            offset: self.nav.offset,
            footer:
                "Enter/i: install  b: build source  d: info  g: GitHub repo  r: refresh  Esc: close"
                    .to_owned(),
            empty: if self.loaded {
                "No marketplace plugins returned by gateway.".to_owned()
            } else {
                "Loading online plugin marketplace...".to_owned()
            },
        }
    }
}
