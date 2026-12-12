//! /souls panel: soul registry list, switch, create/configure/delete, owner grants
//! and delegations for the selected soul. Data arrives through GovState polls
//! (souls.list / delegations.list / souls.grant_list); mutations are AppActions the
//! runtime executes through the GatewayClient trait on both transports.

use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{Value, json};

use super::{Detail, GovRequest, GovTag, Nav, Prompt, PromptFor, Row, Tone, ViewModel};
use crate::client::{DelegationTaskView, GrantView, SoulListPage, SoulSummary};
use crate::state::AppAction;

/// Which section of the panel the cursor is in (Tab cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoulsFocus {
    #[default]
    Souls,
    Tasks,
    Grants,
}

#[derive(Debug, Clone, Default)]
pub struct SoulsPanelView {
    pub souls: Vec<SoulSummary>,
    pub default_soul_id: Option<String>,
    pub tenant_id: String,
    pub delegations: Vec<DelegationTaskView>,
    pub grants: Vec<GrantView>,
    /// Set when souls.grant_list errors (older gateway): shown explicitly, never faked.
    pub grants_unavailable: bool,
    pub loaded: bool,
    pub nav_soul: Nav,
    pub nav_task: Nav,
    pub nav_grant: Nav,
    pub focus: SoulsFocus,
    pub confirm_delete: Option<String>,
    pub notice: Option<String>,
    /// Minted when a form opens; reused across retries of that form (idempotency).
    pub form_key: String,
    pub form_counter: u64,
    /// Last submitted souls/delegation action, replayable with R after approval.
    pub last_submit: Option<AppAction>,
}

impl SoulsPanelView {
    #[must_use]
    pub fn open_requests() -> Vec<GovRequest> {
        vec![
            GovRequest::new(GovTag::SoulsList, "souls.list", &json!({})),
            GovRequest::new(
                GovTag::Delegations,
                "delegations.list",
                &json!({ "limit": 50 }),
            ),
            GovRequest::new(GovTag::GrantsList, "souls.grant_list", &json!({})),
        ]
    }

    #[must_use]
    pub fn refresh_requests() -> Vec<GovRequest> {
        vec![
            GovRequest::new(GovTag::SoulsList, "souls.list", &json!({})),
            GovRequest::new(
                GovTag::Delegations,
                "delegations.list",
                &json!({ "limit": 50 }),
            ),
        ]
    }

    pub fn refresh_souls(&mut self, souls: Vec<SoulSummary>, default_soul_id: Option<String>) {
        self.souls = souls;
        self.default_soul_id = default_soul_id;
        self.loaded = true;
        self.nav_soul.clamp(self.souls.len());
    }

    /// Parses a souls.list response and returns the page for app-state application.
    pub fn set_page(&mut self, v: &Value) -> Option<SoulListPage> {
        let souls: Vec<SoulSummary> = serde_json::from_value(v.get("souls")?.clone()).ok()?;
        let default_soul_id = v
            .get("default_soul_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        self.tenant_id = v
            .get("tenant_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.refresh_souls(souls.clone(), default_soul_id.clone());
        Some(SoulListPage {
            default_soul_id: default_soul_id.unwrap_or_else(|| "soul".to_owned()),
            tenant_id: self.tenant_id.clone(),
            souls,
        })
    }

    pub fn set_tasks(&mut self, v: &Value) {
        if let Ok(mut tasks) = serde_json::from_value::<Vec<DelegationTaskView>>(
            v.get("tasks").cloned().unwrap_or(Value::Null),
        ) {
            tasks.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
            self.delegations = tasks;
            self.nav_task.clamp(self.delegations.len());
        }
    }

    pub fn set_grants(&mut self, v: &Value) {
        if let Ok(grants) = serde_json::from_value::<Vec<GrantView>>(
            v.get("grants").cloned().unwrap_or(Value::Null),
        ) {
            self.grants = grants;
            self.grants_unavailable = false;
            self.nav_grant.clamp(self.grants.len());
        }
    }

    pub fn upsert_task(&mut self, task: DelegationTaskView) {
        if let Some(existing) = self
            .delegations
            .iter_mut()
            .find(|t| t.task_id == task.task_id)
        {
            *existing = task;
        } else {
            self.delegations.push(task);
        }
        self.delegations
            .sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
        self.nav_task.clamp(self.delegations.len());
    }

    /// Clears per-soul sections after a switch (registry rows and tenant grants stay).
    pub fn on_soul_switch(&mut self) {
        self.delegations.clear();
        self.nav_task = Nav::default();
        self.focus = SoulsFocus::Souls;
        self.confirm_delete = None;
        self.last_submit = None;
        self.form_key.clear();
        self.notice = None;
    }

    pub fn mint_form_key(&mut self, now_ms: u64) {
        self.form_counter += 1;
        self.form_key = format!("tui-souls-{now_ms}-{}", self.form_counter);
    }

    #[must_use]
    pub fn highlighted_soul(&self) -> Option<&SoulSummary> {
        self.souls.get(self.nav_soul.selected)
    }

    #[must_use]
    pub fn highlighted_task(&self) -> Option<&DelegationTaskView> {
        self.delegations.get(self.nav_task.selected)
    }

    #[must_use]
    pub fn highlighted_grant(&self) -> Option<&GrantView> {
        self.grants.get(self.nav_grant.selected)
    }

    pub fn cancel_confirm(&mut self) -> bool {
        self.confirm_delete.take().is_some()
    }

    pub fn scroll_by(&mut self, delta: isize, visible: usize) {
        match self.focus {
            SoulsFocus::Souls => self.nav_soul.step(delta, self.souls.len(), visible),
            SoulsFocus::Tasks => self.nav_task.step(delta, self.delegations.len(), visible),
            SoulsFocus::Grants => self.nav_grant.step(delta, self.grants.len(), visible),
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        visible: usize,
        prompt: &mut Option<Prompt>,
        detail: &mut Option<Detail>,
        selected_soul: Option<String>,
        now_ms: u64,
    ) -> Vec<AppAction> {
        if let Some(id) = self.confirm_delete.clone() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.confirm_delete = None;
                    if let Some(row) = self.souls.iter().find(|s| s.soul_id == id).cloned() {
                        let a = AppAction::DeleteSoul(crate::client::DeleteSoulParams {
                            soul_id: row.soul_id,
                            expected_epoch: row.epoch,
                            grant_id: None,
                            approval_id: None,
                        });
                        self.last_submit = Some(a.clone());
                        return vec![a];
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_delete = None;
                }
                _ => {}
            }
            return Vec::new();
        }
        match key.code {
            KeyCode::Tab => {
                self.focus = match self.focus {
                    SoulsFocus::Souls => SoulsFocus::Tasks,
                    SoulsFocus::Tasks => SoulsFocus::Grants,
                    SoulsFocus::Grants => SoulsFocus::Souls,
                };
            }
            KeyCode::Up | KeyCode::Down => {
                let d: isize = if matches!(key.code, KeyCode::Down) {
                    1
                } else {
                    -1
                };
                match self.focus {
                    SoulsFocus::Souls => self.nav_soul.step(d, self.souls.len(), visible),
                    SoulsFocus::Tasks => self.nav_task.step(d, self.delegations.len(), visible),
                    SoulsFocus::Grants => self.nav_grant.step(d, self.grants.len(), visible),
                }
            }
            KeyCode::Enter => return self.enter(detail, selected_soul.as_deref()),
            KeyCode::Char('n') if self.focus == SoulsFocus::Souls => {
                self.mint_form_key(now_ms);
                *prompt = Some(Prompt {
                    label: "New soul display name".to_owned(),
                    text: String::new(),
                    purpose: PromptFor::SoulCreateName,
                });
            }
            KeyCode::Char('c') if self.focus == SoulsFocus::Souls => {
                if let Some(row) = self.highlighted_soul().cloned() {
                    return vec![AppAction::OpenSettingsTab {
                        tab: crate::settings::SettingsTab::SoulBrain,
                        soul_id: row.soul_id,
                    }];
                }
            }
            KeyCode::Char('d') if self.focus == SoulsFocus::Souls => {
                if let Some(row) = self.highlighted_soul().cloned() {
                    if row.is_default {
                        *detail = Some(Detail {
                            title: "Souls".to_owned(),
                            lines: vec![
                                "Mono is the default soul and cannot be deleted.".to_owned(),
                                "souls.delete also refuses it (ERR_DEFAULT_UNDELETABLE)."
                                    .to_owned(),
                            ],
                            offset: 0,
                        });
                    } else {
                        self.confirm_delete = Some(row.soul_id);
                    }
                }
            }
            KeyCode::Char('g') if self.focus == SoulsFocus::Souls => {
                if let Some(row) = self.highlighted_soul().cloned() {
                    if row.is_routable() {
                        *prompt = Some(Prompt {
                            label: "Grant operations (create,configure,delete)".to_owned(),
                            text: "create,configure".to_owned(),
                            purpose: PromptFor::GrantOps { bot: row.soul_id },
                        });
                    } else {
                        *detail = Some(Detail {
                            title: "Souls".to_owned(),
                            lines: vec![format!(
                                "Soul '{}' is {} - grants need an active soul",
                                row.display_name, row.state
                            )],
                            offset: 0,
                        });
                    }
                }
            }
            KeyCode::Char('t') if self.focus == SoulsFocus::Souls => match &selected_soul {
                Some(sender) => {
                    self.mint_form_key(now_ms);
                    let target = self
                        .highlighted_soul()
                        .map(|s| s.soul_id.clone())
                        .filter(|id| id != sender)
                        .unwrap_or_default();
                    *prompt = Some(Prompt {
                        label: "Delegation target soul_id".to_owned(),
                        text: target,
                        purpose: PromptFor::DelegationTarget {
                            sender: sender.clone(),
                        },
                    });
                }
                None => {
                    *detail = Some(Detail {
                        title: "Souls".to_owned(),
                        lines: vec![
                            "No soul selected (legacy mode) - delegations need a sender soul."
                                .to_owned(),
                        ],
                        offset: 0,
                    });
                }
            },
            KeyCode::Char('x') => match self.focus {
                SoulsFocus::Tasks => {
                    if let Some(task) = self.highlighted_task().cloned()
                        && matches!(task.state.as_str(), "queued" | "dispatched" | "running")
                    {
                        let a = AppAction::CancelDelegation(task.task_id);
                        self.last_submit = Some(a.clone());
                        return vec![a];
                    }
                }
                SoulsFocus::Grants => {
                    if let Some(g) = self.highlighted_grant().cloned()
                        && !g.revoked
                    {
                        let a = AppAction::RevokeGrant(g.grant_id);
                        self.last_submit = Some(a.clone());
                        return vec![a];
                    }
                }
                SoulsFocus::Souls => {}
            },
            KeyCode::Char('R') => {
                if let Some(a) = self.last_submit.clone() {
                    return vec![a];
                }
            }
            KeyCode::Char('r') if self.focus == SoulsFocus::Souls => {
                return Self::refresh_requests()
                    .into_iter()
                    .map(AppAction::Gov)
                    .collect();
            }
            _ => {}
        }
        Vec::new()
    }

    fn enter(
        &mut self,
        detail: &mut Option<Detail>,
        selected_soul: Option<&str>,
    ) -> Vec<AppAction> {
        match self.focus {
            SoulsFocus::Souls => {
                let Some(row) = self.highlighted_soul().cloned() else {
                    return Vec::new();
                };
                if !row.is_routable() {
                    *detail = Some(Detail {
                        title: "Souls".to_owned(),
                        lines: vec![format!(
                            "Soul '{}' ({}) is {} and cannot be selected for chat",
                            row.display_name, row.soul_id, row.state
                        )],
                        offset: 0,
                    });
                    Vec::new()
                } else if selected_soul == Some(row.soul_id.as_str()) {
                    Vec::new()
                } else {
                    vec![AppAction::SwitchSoul(row.soul_id)]
                }
            }
            SoulsFocus::Tasks => {
                if let Some(task) = self.highlighted_task().cloned() {
                    *detail = Some(Detail {
                        title: format!("Delegation {}", task.task_id),
                        lines: task_detail_lines(&task),
                        offset: 0,
                    });
                }
                Vec::new()
            }
            SoulsFocus::Grants => {
                if let Some(g) = self.highlighted_grant().cloned() {
                    *detail = Some(Detail {
                        title: format!("Grant {}", g.grant_id),
                        lines: vec![
                            format!("bot {}", g.bot_soul_id),
                            format!("operations {}", g.operations.join(",")),
                            format!(
                                "max_creates {} rate/hour {}",
                                g.max_creates, g.rate_per_hour
                            ),
                            format!("expires_at_ms {}", g.expires_at_ms),
                            format!("revoked {} issued_by {}", g.revoked, g.issued_by),
                        ],
                        offset: 0,
                    });
                }
                Vec::new()
            }
        }
    }

    /// Mouse row selection: maps a view row back to its section item.
    pub fn select_row(&mut self, row_idx: usize) {
        let mut start = 0usize;
        if !self.tenant_id.is_empty() || self.default_soul_id.is_some() {
            start += 1;
        }
        if self.notice.is_some() {
            start += 1;
        }
        if let Some(id) = &self.confirm_delete
            && self.souls.iter().any(|s| &s.soul_id == id)
        {
            start += 1;
        }
        start += 1; // SOULS header
        if row_idx >= start && row_idx - start < self.souls.len() {
            self.focus = SoulsFocus::Souls;
            self.nav_soul.selected = row_idx - start;
            return;
        }
        start += self.souls.len();
        start += 1; // DELEGATIONS header
        let task_rows = if self.delegations.is_empty() {
            1
        } else {
            self.delegations.len()
        };
        if row_idx >= start && row_idx - start < task_rows {
            self.focus = SoulsFocus::Tasks;
            self.nav_task.selected =
                (row_idx - start).min(self.delegations.len().saturating_sub(1));
            return;
        }
        start += task_rows;
        start += 1; // GRANTS header
        if row_idx >= start && !self.grants_unavailable {
            self.focus = SoulsFocus::Grants;
            self.nav_grant.selected = (row_idx - start).min(self.grants.len().saturating_sub(1));
        }
    }

    #[must_use]
    pub fn view(&self, now_ms: u64, selected_soul: Option<&str>) -> ViewModel {
        let mut rows: Vec<Row> = Vec::new();
        let mut sel: Option<usize> = None;
        if !self.tenant_id.is_empty() || self.default_soul_id.is_some() {
            let def = self
                .default_soul_id
                .as_deref()
                .and_then(|d| self.souls.iter().find(|s| s.soul_id == d))
                .map(|s| s.display_name.as_str())
                .unwrap_or("-");
            rows.push(Row::new(
                format!("Tenant {} - default {}", self.tenant_id, def),
                Tone::Head,
            ));
        }
        if let Some(notice) = &self.notice {
            rows.push(Row::new(format!("! {notice}"), Tone::Warn));
        }
        if let Some(id) = &self.confirm_delete
            && let Some(row) = self.souls.iter().find(|s| s.soul_id == *id)
        {
            rows.push(Row::new(
                format!(
                    "Delete soul '{}' ({})? y confirm, n/Esc cancel",
                    row.display_name, row.soul_id
                ),
                Tone::Bad,
            ));
        }
        rows.push(Row::new("SOULS", Tone::Head));
        let souls_start = rows.len();
        for (i, s) in self.souls.iter().enumerate() {
            let is_sel = selected_soul == Some(s.soul_id.as_str());
            if self.focus == SoulsFocus::Souls && i == self.nav_soul.selected {
                sel = Some(souls_start + i);
            }
            let marker = if is_sel { ">" } else { " " };
            let mono = if s.is_default { " [Mono default]" } else { "" };
            let state = if s.is_routable() {
                String::new()
            } else {
                format!(" [{}]", s.state)
            };
            let tone = if !s.is_routable() {
                Tone::Bad
            } else if is_sel {
                Tone::Good
            } else {
                Tone::Normal
            };
            rows.push(Row::new(
                format!(
                    "{marker} {:<20} {:<16} epoch {} by {}{mono}{state}",
                    s.display_name, s.soul_id, s.epoch, s.created_by
                ),
                tone,
            ));
        }
        rows.push(Row::new("DELEGATIONS (selected soul)", Tone::Head));
        let tasks_start = rows.len();
        if self.delegations.is_empty() {
            rows.push(Row::new("  none", Tone::Dim));
        }
        for (i, t) in self.delegations.iter().enumerate() {
            if self.focus == SoulsFocus::Tasks && i == self.nav_task.selected {
                sel = Some(tasks_start + i);
            }
            let tone = match t.state.as_str() {
                "succeeded" => Tone::Good,
                "failed" | "cancelled" => Tone::Bad,
                "unknown" => Tone::Warn,
                _ => Tone::Normal,
            };
            rows.push(Row::new(
                format!(
                    "  {} {} -> {} [{}] hop {}{}",
                    t.task_id,
                    t.sender_soul_id,
                    t.receiver_soul_id,
                    t.state,
                    t.hop_count,
                    if t.routable { " routable" } else { " queued" }
                ),
                tone,
            ));
        }
        rows.push(Row::new("GRANTS", Tone::Head));
        let grants_start = rows.len();
        if self.grants_unavailable {
            rows.push(Row::new(
                "  grant list unavailable on this gateway".to_owned(),
                Tone::Warn,
            ));
        } else {
            if self.grants.is_empty() {
                rows.push(Row::new("  none", Tone::Dim));
            }
            for (i, g) in self.grants.iter().enumerate() {
                if self.focus == SoulsFocus::Grants && i == self.nav_grant.selected {
                    sel = Some(grants_start + i);
                }
                let expired = g.expires_at_ms != 0 && g.expires_at_ms >= now_ms;
                let suffix = if g.revoked {
                    " revoked"
                } else if expired {
                    " expired"
                } else {
                    ""
                };
                rows.push(Row::new(
                    format!(
                        "  {} for {} [{}] expires {}{suffix}",
                        g.grant_id,
                        g.bot_soul_id,
                        g.operations.join(","),
                        crate::views::age_label(now_ms, g.expires_at_ms)
                    ),
                    if g.revoked || expired {
                        Tone::Dim
                    } else {
                        Tone::Normal
                    },
                ));
            }
        }
        let (footer, empty) = if !self.loaded {
            ("Loading souls…".to_owned(), "Loading…".to_owned())
        } else {
            (
                "Enter switch/detail · n new · c configure · d delete · g grant · t delegate · Tab section · x cancel/revoke · R retry · r refresh · Esc close"
                    .to_owned(),
                "No souls registered.".to_owned(),
            )
        };
        ViewModel {
            title: "Souls".to_owned(),
            header: format!(
                "{} souls · {} delegations",
                self.souls.len(),
                self.delegations.len()
            ),
            rows,
            selected: sel,
            offset: 0,
            footer,
            empty,
        }
    }
}

fn task_detail_lines(task: &DelegationTaskView) -> Vec<String> {
    let mut lines = vec![
        format!("{} -> {}", task.sender_soul_id, task.receiver_soul_id),
        format!("state {} · hop {}", task.state, task.hop_count),
        format!("visited {}", task.visited_souls.join(" -> ")),
        format!("requester {} · tenant {}", task.requester, task.tenant_id),
    ];
    if let Some(g) = &task.grant_id {
        lines.push(format!("grant {g}"));
    }
    if let Some(a) = &task.approval_id {
        lines.push(format!("approval {a}"));
    }
    if let Some(parent) = &task.reply_to_task_id {
        lines.push(format!("reply_to {parent}"));
    }
    if task.cancel_requested {
        lines.push("cancel requested".to_owned());
    }
    if !task.routable {
        lines.push("queued: not yet routable to the target soul".to_owned());
    }
    if let Some(text) = &task.message_text {
        lines.push(format!("message: {text}"));
    }
    if let Some(r) = &task.result_summary {
        lines.push(format!("result: {r}"));
    }
    if let Some(code) = task.error_code() {
        lines.push(format!(
            "error {code}: {}",
            task.error_message().unwrap_or_default()
        ));
    }
    lines
}
