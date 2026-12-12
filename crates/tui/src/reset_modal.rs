//! `/reset` memory-erasure modal: scope selection (All / Your Data /
//! a person), server-resolved inventory counts, and typed confirmation.
//! Execution is one atomic gateway `memory.forget` admin call; scope
//! definitions are coordinator-locked (see
//! `openspec/changes/tui-reset-command/design.md`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::core::input::TextInput;
use crate::state::{AppAction, TuiAppState};
use crate::theme::ThemePalette;
use crate::ui_util::boxed;

/// Async work the modal asks the runtime to perform against the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResetAction {
    /// Load All + Your Data inventories and the persons list.
    Load,
    /// Load one person's inventory (entering its confirm stage).
    LoadPerson(String),
    /// Execute the forget for the confirmed scope.
    Forget {
        scope: String,
        person_id: Option<String>,
        confirmation: String,
    },
}

/// Runtime responses routed back into modal state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResetEvent {
    Loaded(ResetLoadData),
    PersonInventory {
        actor_id: String,
        events: u64,
        actors: u64,
    },
    Forged {
        scope: String,
        result: Result<ResetForgetReport, String>,
    },
}

/// Payload of a completed `memory.forget` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetForgetReport {
    pub erased_events: u64,
    pub epoch: u64,
}

/// One row of the persons submenu (from `people.list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetPersonRow {
    pub actor_id: String,
    pub name: String,
    pub is_owner: bool,
}

/// Loaded inventories + persons for the Scopes stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResetLoadData {
    pub all_events: Option<u64>,
    pub yours_events: Option<u64>,
    pub persons: Vec<ResetPersonRow>,
    pub error: Option<String>,
}

/// Modal stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetStage {
    Scopes,
    Persons,
    Confirm,
}

/// Scope indices in display order.
pub const SCOPE_ALL: usize = 0;
pub const SCOPE_YOURS: usize = 1;
pub const SCOPE_PERSON: usize = 2;

/// State of the `/reset` modal.
#[derive(Debug, Clone)]
pub struct ResetModalState {
    pub stage: ResetStage,
    pub selected_scope: usize,
    pub selected_person: usize,
    pub persons: Vec<ResetPersonRow>,
    pub all_events: Option<u64>,
    pub yours_events: Option<u64>,
    pub person_events: Option<u64>,
    pub person_actors: u64,
    pub typed: TextInput,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl Default for ResetModalState {
    fn default() -> Self {
        Self {
            stage: ResetStage::Scopes,
            selected_scope: SCOPE_YOURS,
            selected_person: 0,
            persons: Vec::new(),
            all_events: None,
            yours_events: None,
            person_events: None,
            person_actors: 0,
            typed: TextInput::new(false),
            loading: true,
            busy: false,
            error: None,
        }
    }
}

impl ResetModalState {
    /// Scope key sent to the gateway for the current selection.
    #[must_use]
    pub fn scope_key(&self) -> &'static str {
        match self.stage {
            ResetStage::Confirm => match self.selected_scope {
                SCOPE_ALL => "all",
                SCOPE_PERSON => "person",
                _ => "yours",
            },
            _ => match self.selected_scope {
                SCOPE_ALL => "all",
                SCOPE_PERSON => "person",
                _ => "yours",
            },
        }
    }

    /// Currently selected person row, if any.
    #[must_use]
    pub fn selected_person_row(&self) -> Option<&ResetPersonRow> {
        self.persons.get(self.selected_person)
    }

    /// Exact string the user must type for the current scope (mirrors
    /// the gateway's server-side expectation).
    #[must_use]
    pub fn required_confirmation(&self) -> Option<String> {
        match self.scope_key() {
            "all" => Some("RESET".to_owned()),
            "yours" => Some("YOUR DATA".to_owned()),
            "person" => self.selected_person_row().map(|p| p.name.clone()),
            _ => None,
        }
    }

    /// Whether the typed text currently authorizes the Reset button.
    #[must_use]
    pub fn can_submit(&self) -> bool {
        !self.busy
            && self
                .required_confirmation()
                .is_some_and(|required| self.typed.value.trim() == required.trim())
    }

    pub const fn is_confirm(&self) -> bool {
        matches!(self.stage, ResetStage::Confirm)
    }
}

/// Parses a `memory.inventory` response (`{events, actors}`).
#[must_use]
pub fn parse_inventory_response(value: &serde_json::Value) -> (Option<u64>, Option<u64>) {
    let events = value.get("events").and_then(serde_json::Value::as_u64);
    let actors = value.get("actors").and_then(serde_json::Value::as_u64);
    (events, actors)
}

/// Parses `people.list` into submenu rows (name falls back to actor id).
#[must_use]
pub fn parse_people_response(value: &serde_json::Value) -> Vec<ResetPersonRow> {
    let Some(persons) = value
        .get("configured_persons")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    persons
        .iter()
        .filter_map(|p| {
            let actor_id = p.get("actor_id")?.as_str()?.to_owned();
            let name = p
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| actor_id.clone(), str::to_owned);
            Some(ResetPersonRow {
                actor_id,
                name,
                is_owner: p
                    .get("is_owner")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// Parses a successful `memory.forget` response.
#[must_use]
pub fn parse_forget_response(value: &serde_json::Value) -> ResetForgetReport {
    ResetForgetReport {
        erased_events: value
            .get("erased_events")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        epoch: value
            .get("epoch")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    }
}

impl TuiAppState {
    /// Opens the reset modal (Scopes stage, loading inventories).
    pub fn open_reset_modal(&mut self) {
        self.reset_modal = Some(ResetModalState {
            error: self
                .gateway_offline
                .then(|| "Mono is not running — reset is unavailable offline".to_owned()),
            loading: !self.gateway_offline,
            ..ResetModalState::default()
        });
        self.sync_overlay_stack();
    }

    /// Closes the modal with no side effects.
    pub fn close_reset_modal(&mut self) {
        self.reset_modal = None;
        self.sync_overlay_stack();
    }

    /// Applies the initial inventory/persons load.
    pub fn apply_reset_loaded(&mut self, data: ResetLoadData) {
        if let Some(m) = &mut self.reset_modal {
            m.loading = false;
            m.all_events = data.all_events;
            m.yours_events = data.yours_events;
            m.persons = data.persons;
            m.error = data.error.or_else(|| m.error.clone());
            m.selected_person = m.selected_person.min(m.persons.len().saturating_sub(1));
        }
        self.sync_overlay_stack();
    }

    /// Applies one person's inventory load.
    pub fn apply_reset_person_inventory(&mut self, actor_id: &str, events: u64, actors: u64) {
        if let Some(m) = &mut self.reset_modal
            && m.selected_person_row()
                .is_some_and(|p| p.actor_id == actor_id)
        {
            m.person_events = Some(events);
            m.person_actors = actors;
        }
    }

    /// Applies a forget outcome: success clears local chats for
    /// All/Your Data and closes; failure keeps the modal with the error.
    pub fn apply_reset_forged(&mut self, scope: &str, result: Result<ResetForgetReport, String>) {
        match result {
            Ok(report) => {
                let clears_local = matches!(scope, "all" | "yours");
                self.close_reset_modal();
                if clears_local {
                    self.clear_local_chats();
                }
                self.set_toast(
                    format!(
                        "Memory erased: {} events (epoch {})",
                        report.erased_events, report.epoch
                    ),
                    false,
                );
            }
            Err(message) => {
                if let Some(m) = &mut self.reset_modal {
                    m.busy = false;
                    m.error = Some(message);
                }
            }
        }
    }

    /// Clears all local chats back to a single fresh chat (post-wipe).
    pub fn clear_local_chats(&mut self) {
        self.chats = crate::config::LocalChatStore::default();
        self.timelines.clear();
        self.timelines
            .entry(self.chats.active_chat_id.clone())
            .or_default();
        self.chat_scroll = 0;
        self.auto_scroll = true;
        self.persist_chats();
    }
}

fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

impl TuiAppState {
    fn reset_enter_confirm(&mut self) -> Vec<AppAction> {
        let mut actions = Vec::new();
        if let Some(m) = &mut self.reset_modal {
            m.stage = ResetStage::Confirm;
            m.typed = TextInput::new(false);
            m.error = None;
            if m.selected_scope == SCOPE_PERSON
                && let Some(row) = m.selected_person_row().cloned()
            {
                m.person_events = None;
                actions.push(AppAction::Reset(ResetAction::LoadPerson(row.actor_id)));
            }
        }
        self.sync_overlay_stack();
        actions
    }

    fn reset_submit(&mut self) -> Vec<AppAction> {
        let Some(m) = &mut self.reset_modal else {
            return Vec::new();
        };
        if !m.can_submit() {
            return Vec::new();
        }
        m.busy = true;
        vec![AppAction::Reset(ResetAction::Forget {
            scope: m.scope_key().to_owned(),
            person_id: m.selected_person_row().map(|p| p.actor_id.clone()),
            confirmation: m.typed.value.trim().to_owned(),
        })]
    }

    /// Keyboard for the open reset modal. `Some` = consumed.
    pub fn handle_reset_key(&mut self, key: KeyEvent) -> Option<Vec<AppAction>> {
        let modal = self.reset_modal.clone()?;
        match modal.stage {
            ResetStage::Scopes => match key.code {
                KeyCode::Esc => self.close_reset_modal(),
                KeyCode::Up => {
                    if let Some(m) = &mut self.reset_modal {
                        m.selected_scope = m.selected_scope.saturating_sub(1);
                    }
                }
                KeyCode::Down => {
                    if let Some(m) = &mut self.reset_modal {
                        m.selected_scope = (m.selected_scope + 1).min(2);
                    }
                }
                KeyCode::Enter => {
                    if modal.selected_scope == SCOPE_PERSON {
                        if let Some(m) = &mut self.reset_modal {
                            m.stage = ResetStage::Persons;
                        }
                        self.sync_overlay_stack();
                    } else {
                        return Some(self.reset_enter_confirm());
                    }
                }
                _ => {}
            },
            ResetStage::Persons => match key.code {
                KeyCode::Esc => {
                    if let Some(m) = &mut self.reset_modal {
                        m.stage = ResetStage::Scopes;
                    }
                    self.sync_overlay_stack();
                }
                KeyCode::Up => {
                    if let Some(m) = &mut self.reset_modal {
                        m.selected_person = m.selected_person.saturating_sub(1);
                    }
                }
                KeyCode::Down => {
                    if let Some(m) = &mut self.reset_modal {
                        m.selected_person =
                            (m.selected_person + 1).min(m.persons.len().saturating_sub(1));
                    }
                }
                KeyCode::Enter => return Some(self.reset_enter_confirm()),
                _ => {}
            },
            ResetStage::Confirm => match key.code {
                KeyCode::Esc => self.close_reset_modal(),
                KeyCode::Enter => return Some(self.reset_submit()),
                KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(vec![AppAction::PasteFromClipboard]);
                }
                _ => {
                    if let Some(m) = &mut self.reset_modal {
                        let _ = m.typed.handle_key(key);
                    }
                }
            },
        }
        Some(Vec::new())
    }

    /// Pointer for the open reset modal. `Some` = consumed. Outside
    /// clicks are swallowed (destructive surface: only Esc/Cancel close).
    pub fn handle_reset_mouse(
        &mut self,
        mouse: MouseEvent,
        viewport: Rect,
    ) -> Option<Vec<AppAction>> {
        let modal = self.reset_modal.clone()?;
        let (x, y) = (mouse.column, mouse.row);
        let layout = reset_layout(viewport, &modal);
        match mouse.kind {
            MouseEventKind::Moved => {
                if modal.is_confirm() {
                    return Some(Vec::new());
                }
                if let Some(index) = layout.rows.iter().position(|r| rect_contains(*r, x, y))
                    && let Some(m) = &mut self.reset_modal
                {
                    match m.stage {
                        ResetStage::Scopes => m.selected_scope = index,
                        ResetStage::Persons => m.selected_person = index,
                        ResetStage::Confirm => {}
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if modal.is_confirm() {
                    if rect_contains(layout.reset_button, x, y) {
                        return Some(self.reset_submit());
                    }
                    if rect_contains(layout.cancel_button, x, y) {
                        self.close_reset_modal();
                    }
                    return Some(Vec::new());
                }
                if let Some(index) = layout.rows.iter().position(|r| rect_contains(*r, x, y)) {
                    if let Some(m) = &mut self.reset_modal {
                        match m.stage {
                            ResetStage::Scopes => m.selected_scope = index,
                            ResetStage::Persons => m.selected_person = index,
                            ResetStage::Confirm => {}
                        }
                    }
                    return Some(match modal.stage {
                        ResetStage::Scopes if index == SCOPE_PERSON => {
                            if let Some(m) = &mut self.reset_modal {
                                m.stage = ResetStage::Persons;
                            }
                            self.sync_overlay_stack();
                            Vec::new()
                        }
                        ResetStage::Scopes => self.reset_enter_confirm(),
                        ResetStage::Persons => self.reset_enter_confirm(),
                        ResetStage::Confirm => Vec::new(),
                    });
                }
            }
            _ => {}
        }
        Some(Vec::new())
    }
}

/// Geometry of the reset popup for one frame.
pub struct ResetLayout {
    pub box_rect: Rect,
    /// Selectable rows (scopes or persons) in display order.
    pub rows: Vec<Rect>,
    pub input_rect: Rect,
    pub reset_button: Rect,
    pub cancel_button: Rect,
}

/// Computes the centered popup geometry from the modal stage.
#[must_use]
pub fn reset_layout(area: Rect, modal: &ResetModalState) -> ResetLayout {
    let width = 68u16.min(area.width.saturating_sub(4)).max(20);
    let inner_rows: u16 = match modal.stage {
        ResetStage::Scopes => 9,
        ResetStage::Persons => 12,
        ResetStage::Confirm => 12,
    };
    let height = (inner_rows + 2).min(area.height.saturating_sub(2)).max(6);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let box_rect = Rect::new(x, y, width, height);
    let inner_x = x + 1;
    let inner_w = width.saturating_sub(2);
    let row = |i: u16| Rect::new(inner_x, y + 1 + i, inner_w, 1);
    let (rows, input_rect, reset_button, cancel_button) = match modal.stage {
        ResetStage::Scopes => (
            vec![row(2), row(3), row(4)],
            row(6),
            Rect::default(),
            Rect::default(),
        ),
        ResetStage::Persons => (
            (0..modal.persons.len().min(8) as u16)
                .map(|i| row(2 + i))
                .collect(),
            row(11),
            Rect::default(),
            Rect::default(),
        ),
        ResetStage::Confirm => (
            Vec::new(),
            row(7),
            Rect::new(inner_x + 1, y + 1 + 9, 10, 1),
            Rect::new(inner_x + 14, y + 1 + 9, 11, 1),
        ),
    };
    ResetLayout {
        box_rect,
        rows,
        input_rect,
        reset_button,
        cancel_button,
    }
}

fn editor_display(editor: &TextInput) -> String {
    let cursor = editor.cursor_byte.min(editor.value.len());
    let mut split = cursor;
    while split > 0 && !editor.value.is_char_boundary(split) {
        split -= 1;
    }
    format!("{}▏{}", &editor.value[..split], &editor.value[split..])
}

fn count_text(count: Option<u64>) -> String {
    count.map_or_else(|| "…".to_owned(), |n| format!("{n} events"))
}

/// Renders the reset modal centered in `area`.
pub fn render_reset_modal(
    area: Rect,
    buf: &mut Buffer,
    modal: &ResetModalState,
    palette: &ThemePalette,
    local_chats: usize,
) {
    let layout = reset_layout(area, modal);
    let inner = boxed(layout.box_rect, buf, "Reset memory", palette);
    let inner_w = usize::from(inner.width);
    let put = |buf: &mut Buffer, row: u16, text: String, style: Style| {
        if row < inner.height {
            let clipped: String = text.chars().take(inner_w).collect();
            buf.set_line(
                inner.x,
                inner.y + row,
                &Line::from(Span::styled(clipped, style)),
                inner.width,
            );
        }
    };
    let dim = Style::default().fg(palette.dim).bg(palette.modal_bg);
    let plain = Style::default().fg(palette.fg).bg(palette.modal_bg);
    let bold = plain.add_modifier(Modifier::BOLD);
    let selected_style = Style::default()
        .fg(palette.accent_fg)
        .bg(palette.selection_bg);
    let error_style = Style::default().fg(palette.status_red).bg(palette.modal_bg);
    let marked = |selected: bool, text: String| -> (String, Style) {
        if selected {
            (format!("❯ {text}"), selected_style)
        } else {
            (format!("  {text}"), plain)
        }
    };

    match modal.stage {
        ResetStage::Scopes => {
            put(
                buf,
                0,
                "What should Mono forget? Erasure is permanent.".to_owned(),
                dim,
            );
            let scopes = [
                format!("All — {}", count_text(modal.all_events)),
                format!("Your Data — {}", count_text(modal.yours_events)),
                "A person's data — choose who".to_owned(),
            ];
            for (index, label) in scopes.iter().enumerate() {
                let (text, style) = marked(modal.selected_scope == index, label.clone());
                put(buf, 2 + index as u16, text, style);
            }
            if modal.loading {
                put(buf, 6, "Loading inventory…".to_owned(), dim);
            } else if let Some(e) = &modal.error {
                put(buf, 6, e.clone(), error_style);
            }
            put(
                buf,
                8,
                "↑↓ navigate · Enter select · Esc close".to_owned(),
                dim,
            );
        }
        ResetStage::Persons => {
            put(buf, 0, "Whose data should be forgotten?".to_owned(), dim);
            if modal.persons.is_empty() {
                put(buf, 2, "No persons configured.".to_owned(), dim);
            } else {
                for (index, person) in modal.persons.iter().take(8).enumerate() {
                    let you = if person.is_owner { " (you)" } else { "" };
                    let label = format!("{} ({}){}", person.name, person.actor_id, you);
                    let (text, style) = marked(modal.selected_person == index, label);
                    put(buf, 2 + index as u16, text, style);
                }
            }
            if let Some(e) = &modal.error {
                put(buf, 10, e.clone(), error_style);
            }
            put(
                buf,
                11,
                "↑↓ navigate · Enter select · Esc back".to_owned(),
                dim,
            );
        }
        ResetStage::Confirm => {
            let (sentence, required) = match modal.scope_key() {
                "all" => (
                    "ALL of Mono's memory will be permanently erased.".to_owned(),
                    "RESET".to_owned(),
                ),
                "person" => (
                    format!(
                        "All data for {} will be permanently erased.",
                        modal.selected_person_row().map_or("?", |p| p.name.as_str())
                    ),
                    modal.required_confirmation().unwrap_or_default(),
                ),
                _ => (
                    "All data for your linked identities will be permanently erased.".to_owned(),
                    "YOUR DATA".to_owned(),
                ),
            };
            put(buf, 0, sentence, bold);
            let (events, actors) = match modal.scope_key() {
                "all" => (modal.all_events, None),
                "person" => (modal.person_events, Some(modal.person_actors)),
                _ => (modal.yours_events, None),
            };
            let counts = match (events, actors) {
                (Some(n), Some(a)) => format!("{n} events · {a} actor(s)"),
                (Some(n), None) => format!("{n} events"),
                _ => "loading inventory…".to_owned(),
            };
            put(buf, 2, counts, plain);
            let local_line = if modal.scope_key() == "person" {
                "Local chat history is not affected.".to_owned()
            } else {
                format!("{local_chats} local chat(s) will also be cleared.")
            };
            put(buf, 3, local_line, dim);
            put(buf, 5, format!("Type \"{required}\" to confirm:"), plain);
            put(buf, 7, editor_display(&modal.typed), plain);
            if let Some(e) = &modal.error {
                put(buf, 8, e.clone(), error_style);
            }
            let reset_style = if modal.can_submit() {
                Style::default()
                    .fg(palette.status_red)
                    .bg(palette.modal_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim
            };
            put(buf, 9, " [ Reset ]   [ Cancel ]".to_owned(), plain);
            // Re-style the Reset label cell run when submittable.
            if modal.can_submit() {
                let label = " [ Reset ]";
                buf.set_line(
                    layout.reset_button.x,
                    layout.reset_button.y,
                    &Line::from(Span::styled(label, reset_style)),
                    layout.reset_button.width,
                );
            }
            let _ = layout.input_rect;
            put(
                buf,
                11,
                "Esc cancel · Enter confirm when typed".to_owned(),
                dim,
            );
        }
    }
}
