//! First-run wizard: provider list from the catalog, key entry with a connection test, model
//! picker over the discovered list, plugin selection. A raw endpoint is only asked for the
//! `custom` provider.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use serde_json::json;

use monoharness_reason::model::catalog;

use crate::config::{install_builtin_plugin, write_or_update_gateway_config};
use crate::core::hitmap::{HitTarget, ScrollId};
use crate::core::input::{PasteTarget, sanitize_paste};
use crate::core::overlay::OverlayId;
use crate::core::theme::render_dimmed_backdrop;
use crate::core::viewport::scroll_offset_for_row;
use crate::settings::{SetupWizardState, WizardKeyPhase, WizardStep};
use crate::settings_runtime::{SecretText, SettingsAction};
use crate::state::{AppAction, HitRegions, TuiAppState};
use crate::theme::ThemePalette;
use crate::ui_util::{ListRow, boxed, centered, render_list, trunc};
use crate::widgets::scrollbar::render_vertical_scrollbar;

/// The test result of the wizard's connection test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WizardTest {
    pub result: Result<Vec<String>, String>,
    pub latency_ms: u64,
}

impl PasteTarget for SetupWizardState {
    fn paste_text(&mut self, raw: &str) -> bool {
        let cleaned = sanitize_paste(raw, false);
        if cleaned.is_empty() {
            return false;
        }
        match self.step {
            WizardStep::Step1Provider => {
                self.search.push_str(&cleaned);
                self.sel = 0;
                self.off = 0;
                true
            }
            WizardStep::StepEndpoint => {
                if self.endpoint_field == 1 {
                    self.custom_name.push_str(&cleaned);
                } else {
                    self.endpoint.push_str(&cleaned);
                }
                self.error = None;
                true
            }
            WizardStep::StepKey => {
                if matches!(self.key_phase, WizardKeyPhase::Testing) {
                    return false;
                }
                let token: String = cleaned.chars().filter(|c| !c.is_whitespace()).collect();
                if token.is_empty() {
                    return false;
                }
                self.api_key.push_str(&token);
                self.key_phase = WizardKeyPhase::Editing;
                true
            }
            WizardStep::StepModel => {
                self.model_search.push_str(&cleaned);
                self.model_sel = 0;
                self.model_off = 0;
                true
            }
            WizardStep::Step2Plugins => false,
        }
    }
}

impl TuiAppState {
    fn wizard_viewport_rows(&self) -> usize {
        let bx_h = 24u16.min(self.last_viewport.height);
        // boxed() takes 2 border rows, plus 4 chrome rows around list_area.
        bx_h.saturating_sub(6).max(1) as usize
    }

    /// Mouse wheel scrolling inside the Setup Wizard (never leaks to chat behind it).
    pub(crate) fn wizard_wheel(&mut self, delta: isize) {
        let visible = self.wizard_viewport_rows();
        let Some(w) = &mut self.wizard else {
            return;
        };
        match w.step {
            WizardStep::Step1Provider => {
                let n = w.filtered_providers().len();
                if n > 0 {
                    w.sel = (w.sel as isize + delta).clamp(0, (n - 1) as isize) as usize;
                    w.off = scroll_offset_for_row(w.sel, w.off, visible, n);
                }
            }
            WizardStep::StepModel => {
                let n = w.filtered_models().len();
                if n > 0 {
                    w.model_sel =
                        (w.model_sel as isize + delta).clamp(0, (n - 1) as isize) as usize;
                    w.model_off = scroll_offset_for_row(w.model_sel, w.model_off, visible, n);
                }
            }
            WizardStep::Step2Plugins => {
                let n = w.plugin_ids.len();
                if n > 0 {
                    w.plugin_cursor =
                        (w.plugin_cursor as isize + delta).clamp(0, (n - 1) as isize) as usize;
                }
            }
            WizardStep::StepEndpoint | WizardStep::StepKey => {}
        }
    }

    /// Keys of the first-run wizard.
    pub(crate) fn handle_wizard_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let visible = self.wizard_viewport_rows();
        let Some(w) = &mut self.wizard else {
            return Vec::new();
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match w.step {
            WizardStep::Step1Provider => {
                let n = w.filtered_providers().len();
                match key.code {
                    KeyCode::Esc => {
                        if w.search.is_empty() {
                            self.wizard = None;
                            self.overlays.remove(OverlayId::Wizard);
                            return vec![AppAction::CompleteSetupWizard];
                        }
                        w.search.clear();
                        w.sel = 0;
                    }
                    KeyCode::Up => w.sel = w.sel.saturating_sub(1),
                    KeyCode::Down => w.sel = (w.sel + 1).min(n.saturating_sub(1)),
                    KeyCode::PageUp => w.sel = w.sel.saturating_sub(visible.max(1)),
                    KeyCode::PageDown => w.sel = (w.sel + visible.max(1)).min(n.saturating_sub(1)),
                    KeyCode::Backspace => {
                        w.search.pop();
                        w.sel = 0;
                    }
                    KeyCode::Enter => return self.wizard_pick_provider(w_sel_index(self)),
                    KeyCode::Char(c) if !ctrl => {
                        w.search.push(c);
                        w.sel = 0;
                    }
                    _ => {}
                }
                if let Some(w) = &mut self.wizard {
                    let n = w.filtered_providers().len();
                    w.off = scroll_offset_for_row(w.sel, w.off, visible, n);
                }
            }
            WizardStep::StepEndpoint => match key.code {
                KeyCode::Esc => {
                    w.error = None;
                    w.step = WizardStep::Step1Provider;
                }
                KeyCode::Up | KeyCode::Down => {
                    w.endpoint_field = if w.endpoint_field == 0 { 1 } else { 0 };
                }
                KeyCode::Tab => {
                    use monoharness_reason::model::catalog::Dialect;
                    w.custom_dialect = match w.custom_dialect {
                        Dialect::OpenAiChat => Dialect::MessagesApi,
                        Dialect::MessagesApi => Dialect::GenerateContentApi,
                        Dialect::GenerateContentApi => Dialect::OpenAiChat,
                    };
                }
                KeyCode::Enter => {
                    let url = w.endpoint.trim();
                    if url.is_empty() {
                        w.error =
                            Some("Enter a base URL (e.g. https://api.example.com/v1)".to_owned());
                    } else if !url.starts_with("http://") && !url.starts_with("https://") {
                        w.error =
                            Some("Endpoint URL must start with http:// or https://".to_owned());
                    } else {
                        w.error = None;
                        w.step = WizardStep::StepKey;
                        self.save_wizard_endpoint_progress();
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    if w.endpoint_field == 1 {
                        w.custom_name.clear();
                    } else {
                        w.endpoint.clear();
                    }
                    w.error = None;
                }
                KeyCode::Backspace => {
                    if w.endpoint_field == 1 {
                        w.custom_name.pop();
                    } else {
                        w.endpoint.pop();
                    }
                    w.error = None;
                }
                KeyCode::Char(c) if !ctrl && !c.is_whitespace() => {
                    if w.endpoint_field == 1 {
                        w.custom_name.push(c);
                    } else {
                        w.endpoint.push(c);
                    }
                    w.error = None;
                }
                _ => {}
            },
            WizardStep::StepKey => return self.wizard_key_step(key),
            WizardStep::StepModel => {
                let n = w.filtered_models().len();
                match key.code {
                    KeyCode::Esc => w.step = WizardStep::StepKey,
                    KeyCode::Up => w.model_sel = w.model_sel.saturating_sub(1),
                    KeyCode::Down => w.model_sel = (w.model_sel + 1).min(n.saturating_sub(1)),
                    KeyCode::PageUp => w.model_sel = w.model_sel.saturating_sub(visible.max(1)),
                    KeyCode::PageDown => {
                        w.model_sel = (w.model_sel + visible.max(1)).min(n.saturating_sub(1))
                    }
                    KeyCode::Backspace => {
                        w.model_search.pop();
                        w.model_sel = 0;
                    }
                    KeyCode::Enter => {
                        let picked = w
                            .filtered_models()
                            .get(w.model_sel)
                            .map(|m| (*m).clone())
                            .or_else(|| {
                                (!w.model_search.trim().is_empty())
                                    .then(|| w.model_search.trim().to_owned())
                            });
                        if let Some(m) = picked {
                            w.model = m;
                            w.step = WizardStep::Step2Plugins;
                            self.save_wizard_model_progress();
                            return Vec::new();
                        }
                    }
                    KeyCode::Char(c) if !ctrl => {
                        w.model_search.push(c);
                        w.model_sel = 0;
                    }
                    _ => {}
                }
                let n = w.filtered_models().len();
                w.model_off = scroll_offset_for_row(w.model_sel, w.model_off, visible, n);
            }
            WizardStep::Step2Plugins => match key.code {
                KeyCode::Up => w.plugin_cursor = w.plugin_cursor.saturating_sub(1),
                KeyCode::Down => {
                    if !w.plugin_ids.is_empty() {
                        w.plugin_cursor = (w.plugin_cursor + 1).min(w.plugin_ids.len() - 1);
                    }
                }
                KeyCode::Char(' ') => {
                    if let Some(slot) = w.plugin_enabled.get_mut(w.plugin_cursor) {
                        *slot = !*slot;
                    }
                }
                KeyCode::Left | KeyCode::BackTab => {
                    w.step = if w.provider.is_some() {
                        WizardStep::StepModel
                    } else {
                        WizardStep::Step1Provider
                    };
                }
                KeyCode::Enter => return self.finish_wizard(),
                KeyCode::Esc => {
                    self.wizard = None;
                    self.reload_config_from_disk();
                    self.overlays.remove(OverlayId::Wizard);
                    return vec![AppAction::CompleteSetupWizard];
                }
                _ => {}
            },
        }
        Vec::new()
    }

    fn wizard_pick_provider(&mut self, index: usize) -> Vec<AppAction> {
        let Some(w) = &mut self.wizard else {
            return Vec::new();
        };
        let Some(p) = w.filtered_providers().get(index).map(|p| (*p).clone()) else {
            return Vec::new();
        };
        w.provider = Some(p.id.clone());
        w.key_phase = WizardKeyPhase::Editing;
        w.api_key.clear();
        w.error = None;
        if p.id == "custom" {
            w.endpoint_field = 0;
            let q = sanitize_custom_slug(&w.search);
            if w.custom_name.is_empty() && !q.is_empty() && q != "custom" {
                w.custom_name = q;
            }
            w.step = WizardStep::StepEndpoint;
        } else {
            w.endpoint.clear();
            w.custom_name.clear();
            w.step = WizardStep::StepKey;
        }
        Vec::new()
    }

    fn wizard_key_step(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let Some(w) = &mut self.wizard else {
            return Vec::new();
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let provider = w.provider.clone().unwrap_or_default();
        let keyless = provider == "custom" || catalog::find(&provider).is_some_and(|e| e.keyless);
        match key.code {
            KeyCode::Esc => {
                w.step = if provider == "custom" {
                    WizardStep::StepEndpoint
                } else {
                    WizardStep::Step1Provider
                };
                w.api_key.clear();
                w.key_phase = WizardKeyPhase::Editing;
            }
            KeyCode::Enter => {
                if matches!(w.key_phase, WizardKeyPhase::Testing) {
                    return Vec::new();
                }
                if let WizardKeyPhase::Ok { .. } = w.key_phase {
                    w.step = WizardStep::StepModel;
                    self.save_wizard_key_progress();
                    return Vec::new();
                }
                if w.api_key.trim().is_empty() && !keyless {
                    w.key_phase =
                        WizardKeyPhase::Failed("Type or paste an API key first.".to_owned());
                    return Vec::new();
                }
                w.key_phase = WizardKeyPhase::Testing;
                let base = if provider == "custom" {
                    (!w.endpoint.trim().is_empty()).then(|| w.endpoint.trim().to_owned())
                } else {
                    w.base_override.clone()
                };
                let dialect = (provider == "custom").then_some(w.custom_dialect);
                return vec![AppAction::Settings(SettingsAction::WizardTest {
                    provider,
                    key: SecretText::new(w.api_key.trim()),
                    base_url: base,
                    dialect,
                })];
            }
            // Continue without a successful test (offline, or the provider has no listing).
            KeyCode::Char('s') if ctrl => {
                if !matches!(w.key_phase, WizardKeyPhase::Testing)
                    && (keyless || !w.api_key.trim().is_empty())
                {
                    w.models = seed_models(&provider);
                    w.step = WizardStep::StepModel;
                    self.save_wizard_key_progress();
                }
            }
            KeyCode::Char('u') if ctrl => w.api_key.clear(),
            KeyCode::Backspace => {
                if !matches!(w.key_phase, WizardKeyPhase::Testing) {
                    w.api_key.pop();
                    w.key_phase = WizardKeyPhase::Editing;
                }
            }
            KeyCode::Char(c)
                if !ctrl
                    && !c.is_whitespace()
                    && !matches!(w.key_phase, WizardKeyPhase::Testing) =>
            {
                w.api_key.push(c);
                w.key_phase = WizardKeyPhase::Editing;
            }
            _ => {}
        }
        Vec::new()
    }

    /// The connection test of the wizard finished.
    pub fn on_wizard_tested(&mut self, test: WizardTest) {
        let Some(w) = &mut self.wizard else {
            return;
        };
        if w.step != WizardStep::StepKey {
            return;
        }
        match test.result {
            Ok(models) => {
                w.key_phase = WizardKeyPhase::Ok {
                    models: models.len(),
                    latency_ms: test.latency_ms,
                };
                w.models = if models.is_empty() {
                    seed_models(w.provider.as_deref().unwrap_or_default())
                } else {
                    models
                };
                w.model_search.clear();
                w.model_sel = 0;
                w.model_off = 0;
                w.step = WizardStep::StepModel;
                self.save_wizard_key_progress();
            }
            Err(e) => {
                w.key_phase =
                    WizardKeyPhase::Failed(format!("Test failed: {e}. Ctrl+S continues anyway."));
            }
        }
    }

    /// Click on a wizard button / row.
    pub(crate) fn activate_wizard_button(&mut self, btn_idx: usize) -> Vec<AppAction> {
        let Some(w) = &mut self.wizard else {
            return Vec::new();
        };
        match w.step {
            WizardStep::Step1Provider => {
                w.sel = btn_idx;
                self.wizard_pick_provider(btn_idx)
            }
            WizardStep::StepModel => {
                if let Some(m) = w.filtered_models().get(btn_idx).map(|m| (*m).clone()) {
                    w.model = m;
                    w.step = WizardStep::Step2Plugins;
                    self.save_wizard_model_progress();
                }
                Vec::new()
            }
            WizardStep::Step2Plugins => {
                if btn_idx == 999 {
                    self.finish_wizard()
                } else if btn_idx == 998 {
                    w.step = if w.provider.is_some() {
                        WizardStep::StepModel
                    } else {
                        WizardStep::Step1Provider
                    };
                    Vec::new()
                } else if let Some(slot) = w.plugin_enabled.get_mut(btn_idx) {
                    w.plugin_cursor = btn_idx;
                    *slot = !*slot;
                    Vec::new()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    /// Persists `[providers.custom.<slug>]` immediately when leaving StepEndpoint.
    fn save_wizard_endpoint_progress(&mut self) {
        let Some(w) = self.wizard.clone() else {
            return;
        };
        if w.provider.as_deref() != Some("custom") {
            return;
        }
        let url = w.endpoint.trim().trim_end_matches('/');
        if url.is_empty() {
            return;
        }
        if !self.paths.config_path.exists() {
            let _ = monoharness_gateway::write_default_config(
                &self.paths.config_path,
                &self.gateway_cfg,
            );
        }
        let slug = resolve_custom_provider_slug(&w.custom_name, url);
        let dialect_str = match w.custom_dialect {
            catalog::Dialect::OpenAiChat => "openai_chat",
            catalog::Dialect::MessagesApi => "messages_api",
            catalog::Dialect::GenerateContentApi => "generate_content_api",
        };
        let keyless = w.api_key.trim().is_empty();
        catalog::register_custom(catalog::custom_entry(&slug, url, w.custom_dialect, keyless));
        let mut custom_tbl = json!({
            "base_url": url,
            "dialect": dialect_str,
        });
        if keyless {
            custom_tbl["keyless"] = json!(true);
        }
        let patch = json!({
            "providers": {
                "custom": {
                    slug: custom_tbl,
                }
            }
        });
        if monoharness_gateway::apply_config_patch_to_file(
            &self.paths.config_path,
            &self.paths.secrets_path,
            &patch,
        )
        .is_ok()
        {
            self.reload_config_from_disk();
        }
    }

    /// Persists the provider API key (`secrets.toml`, mode 0600) and custom provider table
    /// immediately when leaving StepKey.
    fn save_wizard_key_progress(&mut self) {
        let Some(w) = self.wizard.clone() else {
            return;
        };
        let Some(provider) = w.provider.as_deref() else {
            return;
        };
        if !self.paths.config_path.exists() {
            let _ = monoharness_gateway::write_default_config(
                &self.paths.config_path,
                &self.gateway_cfg,
            );
        }
        if provider == "custom" {
            let url = w.endpoint.trim().trim_end_matches('/');
            if url.is_empty() {
                return;
            }
            let slug = resolve_custom_provider_slug(&w.custom_name, url);
            let keyless = w.api_key.trim().is_empty();
            if !keyless {
                let _ = monoharness_gateway::write_provider_key(
                    &self.paths.secrets_path,
                    &slug,
                    w.api_key.trim(),
                );
            }
            let dialect_str = match w.custom_dialect {
                catalog::Dialect::OpenAiChat => "openai_chat",
                catalog::Dialect::MessagesApi => "messages_api",
                catalog::Dialect::GenerateContentApi => "generate_content_api",
            };
            catalog::register_custom(catalog::custom_entry(&slug, url, w.custom_dialect, keyless));
            let custom_tbl = json!({
                "base_url": url,
                "dialect": dialect_str,
                "keyless": if keyless { json!(true) } else { serde_json::Value::Null },
            });
            let patch = json!({
                "providers": { "custom": { slug.clone(): custom_tbl } },
                "model": {
                    "provider": slug,
                    "provider_options": { "base_url": serde_json::Value::Null },
                }
            });
            if monoharness_gateway::apply_config_patch_to_file(
                &self.paths.config_path,
                &self.paths.secrets_path,
                &patch,
            )
            .is_ok()
            {
                self.reload_config_from_disk();
            }
        } else {
            if !w.api_key.trim().is_empty() {
                let _ = monoharness_gateway::write_provider_key(
                    &self.paths.secrets_path,
                    provider,
                    w.api_key.trim(),
                );
            }
            let patch = json!({
                "model": {
                    "provider": provider,
                    "provider_options": { "base_url": serde_json::Value::Null },
                }
            });
            if monoharness_gateway::apply_config_patch_to_file(
                &self.paths.config_path,
                &self.paths.secrets_path,
                &patch,
            )
            .is_ok()
            {
                self.reload_config_from_disk();
            }
        }
    }

    /// Persists the selected provider + model immediately when leaving StepModel for Step2Plugins.
    fn save_wizard_model_progress(&mut self) {
        let Some(w) = self.wizard.clone() else {
            return;
        };
        let Some(provider) = w.provider.clone() else {
            return;
        };
        if self.save_wizard_provider(&w, &provider).is_ok() {
            self.reload_config_from_disk();
        }
    }

    pub(crate) fn finish_wizard(&mut self) -> Vec<AppAction> {
        let Some(mut w) = self.wizard.take() else {
            return Vec::new();
        };
        let result = match w.provider.clone() {
            Some(provider) => self.save_wizard_provider(&w, &provider),
            None => self.save_wizard_legacy(&w),
        };
        if let Err(e) = result {
            w.error = Some(e);
            self.wizard = Some(w);
            return Vec::new();
        }
        w.api_key.clear();
        for (idx, enabled) in w.plugin_enabled.iter().enumerate() {
            if *enabled
                && let Some(pid) = w.plugin_ids.get(idx)
                && let Ok(spec) =
                    install_builtin_plugin(&self.paths.config_path, &self.paths.secrets_path, pid)
            {
                self.gateway_cfg.plugins.push(spec);
            }
        }
        self.reload_config_from_disk();
        self.overlays.remove(OverlayId::Wizard);
        self.set_toast(
            "Setup saved to secrets.toml (0600) & monoharness.toml",
            false,
        );
        vec![AppAction::CompleteSetupWizard]
    }

    fn save_wizard_provider(&mut self, w: &SetupWizardState, provider: &str) -> Result<(), String> {
        if !self.paths.config_path.exists() {
            monoharness_gateway::write_default_config(&self.paths.config_path, &self.gateway_cfg)
                .map_err(|e| format!("failed to initialize config: {e}"))?;
        }
        if provider == "custom" {
            let url = w.endpoint.trim().trim_end_matches('/');
            if url.is_empty() {
                return Err("custom provider requires an endpoint URL".to_owned());
            }
            let slug = resolve_custom_provider_slug(&w.custom_name, url);
            let keyless = w.api_key.trim().is_empty();
            if !keyless {
                monoharness_gateway::write_provider_key(
                    &self.paths.secrets_path,
                    &slug,
                    w.api_key.trim(),
                )
                .map_err(|e| format!("failed to write secrets: {e}"))?;
            }
            let dialect_str = match w.custom_dialect {
                catalog::Dialect::OpenAiChat => "openai_chat",
                catalog::Dialect::MessagesApi => "messages_api",
                catalog::Dialect::GenerateContentApi => "generate_content_api",
            };
            catalog::register_custom(catalog::custom_entry(&slug, url, w.custom_dialect, keyless));
            let custom_tbl = json!({
                "base_url": url,
                "dialect": dialect_str,
                "keyless": if keyless { json!(true) } else { serde_json::Value::Null },
            });
            let patch = json!({
                "providers": {
                    "custom": {
                        slug.clone(): custom_tbl,
                    }
                },
                "model": {
                    "provider": slug,
                    "model": w.model.trim(),
                    "provider_options": { "base_url": serde_json::Value::Null },
                }
            });
            return monoharness_gateway::apply_config_patch_to_file(
                &self.paths.config_path,
                &self.paths.secrets_path,
                &patch,
            )
            .map_err(|e| e.to_string());
        }

        if !w.api_key.trim().is_empty() {
            monoharness_gateway::write_provider_key(
                &self.paths.secrets_path,
                provider,
                w.api_key.trim(),
            )
            .map_err(|e| format!("failed to write secrets: {e}"))?;
        }
        let patch = json!({ "model": {
            "provider": provider,
            "model": w.model.trim(),
            "provider_options": { "base_url": serde_json::Value::Null },
        }});
        monoharness_gateway::apply_config_patch_to_file(
            &self.paths.config_path,
            &self.paths.secrets_path,
            &patch,
        )
        .map_err(|e| e.to_string())
    }

    /// No provider was picked: only the model name is kept (the legacy endpoint/key secrets
    /// were removed; keys are stored per provider).
    fn save_wizard_legacy(&mut self, w: &SetupWizardState) -> Result<(), String> {
        if !w.model.trim().is_empty() {
            self.gateway_cfg.model.model = w.model.trim().to_owned();
            self.model_name = self.gateway_cfg.model.model.clone();
        }
        let _ = write_or_update_gateway_config(
            &self.paths.config_path,
            &self.paths.secrets_path,
            &self.gateway_cfg,
        );
        Ok(())
    }
}

fn w_sel_index(state: &TuiAppState) -> usize {
    state.wizard.as_ref().map_or(0, |w| w.sel)
}

fn sanitize_custom_slug(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    cleaned.trim_matches('-').to_owned()
}

fn resolve_custom_provider_slug(custom_name: &str, url: &str) -> String {
    let mut slug = sanitize_custom_slug(custom_name);
    if slug.is_empty() || slug == "custom" {
        slug = catalog::custom_name_from_url(url);
    }
    if catalog::entries().iter().any(|e| e.id == slug) {
        slug.push_str("-custom");
    }
    slug
}

/// Default and seed models of a catalog provider (when discovery is not possible).
#[must_use]
pub fn seed_models(provider: &str) -> Vec<String> {
    let Some(e) = catalog::find(provider) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if !e.default_model.is_empty() {
        out.push(e.default_model.clone());
    }
    for m in &e.seed_models {
        if !out.contains(m) {
            out.push(m.clone());
        }
    }
    out
}

/// Draws the wizard.
pub fn render_wizard(
    area: Rect,
    buf: &mut Buffer,
    w: &SetupWizardState,
    palette: &ThemePalette,
    hit: &mut HitRegions,
) {
    render_dimmed_backdrop(buf, area, palette);
    hit.hitmap
        .record(area, HitTarget::Backdrop(OverlayId::Wizard));
    let title = match w.step {
        WizardStep::Step1Provider => "MonoHarness Setup 1/4: Provider",
        WizardStep::StepEndpoint => "MonoHarness Setup 2/4: Endpoint (custom provider)",
        WizardStep::StepKey => "MonoHarness Setup 2/4: API key",
        WizardStep::StepModel => "MonoHarness Setup 3/4: Model",
        WizardStep::Step2Plugins => "MonoHarness Setup 4/4: Plugins",
    };
    let bx = centered(78.min(area.width), 24.min(area.height), area);
    let inner = boxed(bx, buf, title, palette);
    hit.hitmap
        .record(bx, HitTarget::OverlayBody(OverlayId::Wizard));
    if inner.width < 20 || inner.height < 8 {
        return;
    }
    let dim = Style::default().fg(palette.dim).bg(palette.modal_bg);
    let normal = Style::default().fg(palette.fg).bg(palette.modal_bg);
    let accent = Style::default()
        .fg(palette.accent)
        .bg(palette.modal_bg)
        .add_modifier(Modifier::BOLD);
    let width = inner.width.saturating_sub(2) as usize;
    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(4),
    );
    let visible = list_area.height as usize;
    match w.step {
        WizardStep::Step1Provider => {
            buf.set_string(
                inner.x + 1,
                inner.y,
                format!("Search: {}▏", w.search),
                accent,
            );
            let rows: Vec<ListRow> = w
                .filtered_providers()
                .iter()
                .map(|p| ListRow {
                    left: p.label.clone(),
                    right: if p.keyless {
                        format!("{} (no key needed)", p.id)
                    } else {
                        p.id.clone()
                    },
                    dim: false,
                })
                .collect();
            let mut hits = Vec::new();
            let off = render_list(list_area, buf, &rows, w.sel, w.off, palette, &mut hits);
            for (rect, idx) in &hits {
                hit.hitmap.record(*rect, HitTarget::ListRow(*idx));
            }
            if rows.len() > visible && list_area.width > 2 {
                let track = Rect::new(
                    list_area.x + list_area.width - 1,
                    list_area.y,
                    1,
                    list_area.height,
                );
                render_vertical_scrollbar(
                    buf,
                    track,
                    ScrollId::Wizard,
                    rows.len(),
                    visible,
                    off,
                    &mut hit.hitmap,
                    Style::default().fg(palette.separator).bg(palette.modal_bg),
                    Style::default().fg(palette.accent).bg(palette.modal_bg),
                );
            }
            hit.overlay_area = list_area;
            hit.wizard_buttons.extend(hits);
            buf.set_string(
                inner.x + 1,
                inner.y + inner.height - 1,
                "Enter choose · type to search · Esc skip setup",
                dim,
            );
        }
        WizardStep::StepEndpoint => {
            let url_active = w.endpoint_field == 0;
            let name_active = w.endpoint_field == 1;
            let url_val = if w.endpoint.is_empty() && !url_active {
                "https://api.example.com/v1".to_owned()
            } else {
                w.endpoint.clone()
            };
            let derived_name = if w.endpoint.trim().is_empty() {
                "auto from URL host".to_owned()
            } else {
                format!(
                    "auto: {}",
                    resolve_custom_provider_slug("", w.endpoint.trim())
                )
            };
            let name_val = if w.custom_name.is_empty() && !name_active {
                derived_name
            } else {
                w.custom_name.clone()
            };
            let dialect_label = match w.custom_dialect {
                catalog::Dialect::OpenAiChat => "OpenAI Chat Completions (/chat/completions)",
                catalog::Dialect::MessagesApi => "Anthropic Messages (/messages)",
                catalog::Dialect::GenerateContentApi => "Google GenerateContent (:generateContent)",
            };

            buf.set_string(
                inner.x + 1,
                inner.y + 1,
                "Base URL (paste or type, e.g. https://api.example.com/v1):",
                normal,
            );
            buf.set_string(
                inner.x + 1,
                inner.y + 2,
                format!(
                    "{} {}{}",
                    if url_active { "›" } else { " " },
                    trunc(&url_val, width.saturating_sub(4)),
                    if url_active { "▏" } else { "" }
                ),
                if url_active { accent } else { dim },
            );

            buf.set_string(
                inner.x + 1,
                inner.y + 4,
                "Provider name (optional slug for monoharness.toml):",
                normal,
            );
            buf.set_string(
                inner.x + 1,
                inner.y + 5,
                format!(
                    "{} {}{}",
                    if name_active { "›" } else { " " },
                    trunc(&name_val, width.saturating_sub(4)),
                    if name_active { "▏" } else { "" }
                ),
                if name_active { accent } else { dim },
            );

            buf.set_string(
                inner.x + 1,
                inner.y + 7,
                trunc(&format!("API dialect (Tab cycles): {dialect_label}"), width),
                normal,
            );

            if let Some(e) = &w.error {
                buf.set_string(
                    inner.x + 1,
                    inner.y + 9,
                    trunc(e, width),
                    Style::default().fg(palette.status_red).bg(palette.modal_bg),
                );
            }
            buf.set_string(
                inner.x + 1,
                inner.y + inner.height - 1,
                "Up/Down switch field · Tab dialect · Enter next · Esc back",
                dim,
            );
        }
        WizardStep::StepKey => {
            let is_custom = w.provider.as_deref() == Some("custom");
            let name = if is_custom {
                resolve_custom_provider_slug(&w.custom_name, w.endpoint.trim())
            } else {
                w.provider.clone().unwrap_or_else(|| "provider".to_owned())
            };
            let heading = if is_custom {
                format!("API key for {name} (optional — stored in secrets.toml, mode 0600):")
            } else {
                format!("API key for {name} (stored in secrets.toml, mode 0600):")
            };
            buf.set_string(inner.x + 1, inner.y + 1, trunc(&heading, width), normal);
            buf.set_string(
                inner.x + 1,
                inner.y + 3,
                format!("{}▏", w.masked_api_key()),
                accent,
            );
            let (msg, st) = match &w.key_phase {
                WizardKeyPhase::Editing => (String::new(), dim),
                WizardKeyPhase::Testing => (
                    "Testing the connection...".to_owned(),
                    Style::default()
                        .fg(palette.status_yellow)
                        .bg(palette.modal_bg),
                ),
                WizardKeyPhase::Failed(m) => (
                    m.clone(),
                    Style::default().fg(palette.status_red).bg(palette.modal_bg),
                ),
                WizardKeyPhase::Ok { models, latency_ms } => (
                    format!("Connected: {models} models, {latency_ms} ms. Enter continues."),
                    Style::default()
                        .fg(palette.status_green)
                        .bg(palette.modal_bg),
                ),
            };
            buf.set_string(inner.x + 1, inner.y + 5, trunc(&msg, width), st);
            let footer = if is_custom {
                "Enter test (blank OK if keyless) · Ctrl+S skip test · Esc back"
            } else {
                "Enter test · Ctrl+S continue without test · Esc back"
            };
            buf.set_string(inner.x + 1, inner.y + inner.height - 1, footer, dim);
        }
        WizardStep::StepModel => {
            buf.set_string(
                inner.x + 1,
                inner.y,
                format!("Model (type to search, Enter picks): {}▏", w.model_search),
                accent,
            );
            let rows: Vec<ListRow> = w
                .filtered_models()
                .iter()
                .map(|m| ListRow {
                    left: (*m).clone(),
                    right: String::new(),
                    dim: false,
                })
                .collect();
            let mut hits = Vec::new();
            let off = render_list(
                list_area,
                buf,
                &rows,
                w.model_sel,
                w.model_off,
                palette,
                &mut hits,
            );
            for (rect, idx) in &hits {
                hit.hitmap.record(*rect, HitTarget::ListRow(*idx));
            }
            if rows.len() > visible && list_area.width > 2 {
                let track = Rect::new(
                    list_area.x + list_area.width - 1,
                    list_area.y,
                    1,
                    list_area.height,
                );
                render_vertical_scrollbar(
                    buf,
                    track,
                    ScrollId::Wizard,
                    rows.len(),
                    visible,
                    off,
                    &mut hit.hitmap,
                    Style::default().fg(palette.separator).bg(palette.modal_bg),
                    Style::default().fg(palette.accent).bg(palette.modal_bg),
                );
            }
            hit.overlay_area = list_area;
            hit.wizard_buttons.extend(hits);
            buf.set_string(
                inner.x + 1,
                inner.y + inner.height - 1,
                "Enter pick (typed text is used when nothing matches) · Esc back",
                dim,
            );
        }
        WizardStep::Step2Plugins => {
            buf.set_string(
                inner.x + 1,
                inner.y,
                "Enable plugins (Space toggles, Enter finishes, Left goes back):",
                normal,
            );
            let rows: Vec<ListRow> = w
                .plugin_ids
                .iter()
                .zip(&w.plugin_enabled)
                .map(|(id, on)| ListRow {
                    left: id.clone(),
                    right: if *on {
                        "● on".to_owned()
                    } else {
                        "○ off".to_owned()
                    },
                    dim: false,
                })
                .collect();
            let mut hits = Vec::new();
            let off = render_list(
                list_area,
                buf,
                &rows,
                w.plugin_cursor,
                0,
                palette,
                &mut hits,
            );
            for (rect, idx) in &hits {
                hit.hitmap.record(*rect, HitTarget::ListRow(*idx));
            }
            if rows.len() > visible && list_area.width > 2 {
                let track = Rect::new(
                    list_area.x + list_area.width - 1,
                    list_area.y,
                    1,
                    list_area.height,
                );
                render_vertical_scrollbar(
                    buf,
                    track,
                    ScrollId::Wizard,
                    rows.len(),
                    visible,
                    off,
                    &mut hit.hitmap,
                    Style::default().fg(palette.separator).bg(palette.modal_bg),
                    Style::default().fg(palette.accent).bg(palette.modal_bg),
                );
            }
            hit.overlay_area = list_area;
            hit.wizard_buttons.extend(hits);
            if let Some(e) = &w.error {
                buf.set_string(
                    inner.x + 1,
                    inner.y + inner.height - 2,
                    trunc(e, width),
                    Style::default().fg(palette.status_red).bg(palette.modal_bg),
                );
            }
            buf.set_string(
                inner.x + 1,
                inner.y + inner.height - 1,
                "Enter finish setup · Esc skip",
                dim,
            );
        }
    }
}
