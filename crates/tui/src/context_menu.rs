//! Right-click context menu for sidebar chats (boxed popup).
//!
//! Bordered popup anchored at the click point and clamped inside the
//! viewport: title row, five actions (Export, Fork, Rename, Copy,
//! Delete-last behind a divider), footer hint. All actions operate on
//! the clicked chat through existing state-level machinery only:
//! `chat_search::export_markdown/write_export`, the clipboard action,
//! `rename_chat` + `persist_chats`, and `conv_delete_chat` behind a
//! two-step in-menu confirmation. Registered as
//! `OverlayId::ContextMenu` so existing overlay-stack, focus, and
//! hover-suppression machinery applies.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Widget};
use unicode_width::UnicodeWidthStr;

use crate::core::hitmap::HitTarget;
use crate::core::input::TextInput;
use crate::core::overlay::OverlayId;
use crate::state::{AppAction, HitRegions, TuiAppState};
use crate::theme::ThemePalette;
use crate::ui_util::fill;

/// Footer hint inside the boxed menu.
pub const MENU_FOOTER: &str = "↑↓ navigate · Enter select · Esc close";
/// Index of the destructive Delete item in Items mode.
pub const DELETE_INDEX: usize = 4;

/// Menu display mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuMode {
    /// Action list: [Export, Fork, Rename, Copy, Delete].
    Items,
    /// Two-step delete confirmation: [Delete, Cancel], Cancel preselected.
    ConfirmDelete,
    /// Inline title edit via the shared `TextInput`.
    EditTitle,
}

/// State of the open chat context menu.
#[derive(Debug, Clone)]
pub struct ChatContextMenu {
    pub chat_id: String,
    pub title: String,
    pub anchor_x: u16,
    pub anchor_y: u16,
    pub selected: usize,
    pub mode: ContextMenuMode,
    pub editor: Option<TextInput>,
}

impl ChatContextMenu {
    /// Creates a menu for `chat_id` anchored at the click point.
    #[must_use]
    pub fn new(chat_id: String, title: String, anchor_x: u16, anchor_y: u16) -> Self {
        Self {
            chat_id,
            title,
            anchor_x,
            anchor_y,
            selected: 0,
            mode: ContextMenuMode::Items,
            editor: None,
        }
    }

    /// Whether the inline rename editor is active.
    #[must_use]
    pub const fn is_editing(&self) -> bool {
        matches!(self.mode, ContextMenuMode::EditTitle)
    }

    /// Selectable item labels for the current mode (empty while editing).
    /// Items mode order: Export, Fork, Rename, Copy, Delete (last, danger).
    #[must_use]
    pub fn item_labels(&self) -> Vec<String> {
        match self.mode {
            ContextMenuMode::Items => vec![
                "Export Conversation".to_owned(),
                "Fork".to_owned(),
                "Rename".to_owned(),
                "Copy Conversation".to_owned(),
                "Delete chat".to_owned(),
            ],
            ContextMenuMode::ConfirmDelete => vec!["Delete".to_owned(), "Cancel".to_owned()],
            ContextMenuMode::EditTitle => Vec::new(),
        }
    }

    /// Text lines driving popup width sizing, per mode.
    fn content_lines(&self) -> Vec<String> {
        match self.mode {
            ContextMenuMode::Items => {
                let mut lines = vec![self.title.clone()];
                lines.extend(self.item_labels());
                lines.push(MENU_FOOTER.to_owned());
                lines
            }
            ContextMenuMode::ConfirmDelete => {
                let mut lines = vec![format!("Delete \"{}\"?", self.title)];
                lines.extend(self.item_labels());
                lines.push(MENU_FOOTER.to_owned());
                lines
            }
            ContextMenuMode::EditTitle => vec![
                self.title.clone(),
                "Rename to:".to_owned(),
                self.editor
                    .as_ref()
                    .map_or_else(String::new, |e| e.value.clone()),
                "Enter save · Esc back".to_owned(),
            ],
        }
    }

    /// Inner row of each selectable item (border excluded).
    fn item_rows(&self) -> Vec<u16> {
        match self.mode {
            // title, Export, Fork, Rename, Copy, divider, Delete, footer
            ContextMenuMode::Items => vec![1, 2, 3, 4, 6],
            // header, Delete, Cancel, footer
            ContextMenuMode::ConfirmDelete => vec![1, 2],
            ContextMenuMode::EditTitle => Vec::new(),
        }
    }
}

/// Smallest popup width (borders included).
pub const MENU_MIN_WIDTH: u16 = 18;
/// Largest popup width (borders included).
pub const MENU_MAX_WIDTH: u16 = 44;

/// Popup size fitting `menu` content: width from the longest line plus
/// border/padding, height from the mode row layout plus borders.
#[must_use]
pub fn menu_size(menu: &ChatContextMenu) -> (u16, u16) {
    let lines = menu.content_lines();
    let max_text = lines.iter().map(|l| l.width()).max().unwrap_or(0);
    // 2 border columns + 2 padding columns (marker + space).
    let width = ((max_text + 4) as u16).clamp(MENU_MIN_WIDTH, MENU_MAX_WIDTH);
    let inner_rows = match menu.mode {
        ContextMenuMode::Items => 8,
        ContextMenuMode::ConfirmDelete => 4,
        ContextMenuMode::EditTitle => 4,
    };
    (width, inner_rows + 2)
}

/// Popup rect for `menu` inside `viewport`: anchored at the click point,
/// flipped/clamped so the whole popup stays inside (bottom-right safe).
#[must_use]
pub fn menu_rect(menu: &ChatContextMenu, viewport: Rect) -> Rect {
    let (width, height) = menu_size(menu);
    let width = width.min(viewport.width).max(1);
    let height = height.min(viewport.height).max(1);
    let max_x = viewport.x + viewport.width.saturating_sub(width);
    let max_y = viewport.y + viewport.height.saturating_sub(height);
    let x = menu.anchor_x.min(max_x).max(viewport.x);
    let y = menu.anchor_y.min(max_y).max(viewport.y);
    Rect::new(x, y, width, height)
}

/// Clickable row rects aligned with `item_labels()` (empty while editing).
#[must_use]
pub fn menu_item_rects(menu: &ChatContextMenu, viewport: Rect) -> Vec<Rect> {
    let rect = menu_rect(menu, viewport);
    let mut rects = Vec::new();
    for row in menu.item_rows() {
        if row + 1 < rect.height {
            rects.push(Rect::new(
                rect.x + 1,
                rect.y + 1 + row,
                rect.width.saturating_sub(2),
                1,
            ));
        }
    }
    rects
}

fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// Display text of the rename editor with a cursor marker at `cursor_byte`.
fn editor_display(editor: &TextInput) -> String {
    let cursor = editor.cursor_byte.min(editor.value.len());
    let mut split = cursor;
    while split > 0 && !editor.value.is_char_boundary(split) {
        split -= 1;
    }
    format!("{}▏{}", &editor.value[..split], &editor.value[split..])
}

impl TuiAppState {
    /// Opens the chat context menu for `chat_id` at (`x`, `y`).
    pub fn open_chat_context_menu(&mut self, chat_id: &str, x: u16, y: u16) {
        let title = self
            .chats
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .map_or_else(|| chat_id.to_owned(), |c| c.title.clone());
        self.context_menu = Some(ChatContextMenu::new(chat_id.to_owned(), title, x, y));
        self.sync_overlay_stack();
    }

    /// Closes the menu with no side effects; composer routing resumes as-is.
    pub fn close_chat_context_menu(&mut self) {
        self.context_menu = None;
        self.sync_overlay_stack();
    }

    /// Markdown transcript of the clicked chat (same text export writes).
    fn context_chat_markdown(&self, menu: &ChatContextMenu) -> String {
        let timeline: &[crate::state::ChatTimelineItem] = self
            .timelines
            .get(&menu.chat_id)
            .map_or(&[][..], Vec::as_slice);
        crate::chat_search::export_markdown(&menu.title, &self.gateway_cfg.soul.name, timeline)
    }

    /// Exports the clicked chat to `exports/` under the data dir.
    fn export_context_chat(&mut self, menu: &ChatContextMenu) {
        let md = self.context_chat_markdown(menu);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let target =
            crate::chat_search::export_target(&self.paths.data_dir, None, &menu.title, now);
        match crate::chat_search::write_export(&target, &md) {
            Ok(()) => self.set_toast(format!("Exported to {}", target.display()), false),
            Err(e) => self.set_toast(format!("Export failed: {e}"), true),
        }
    }

    /// Forks the clicked chat: deep copy of messages + timeline under a
    /// `"<title> (fork)"` chat. The source stays active and untouched.
    fn fork_context_chat(&mut self, menu: &ChatContextMenu) {
        let source_id = menu.chat_id.clone();
        let previous_active = self.chats.active_chat_id.clone();
        let fork_title = format!("{} (fork)", menu.title);
        let (source_messages, source_soul_id) = self
            .chats
            .chats
            .iter()
            .find(|c| c.id == source_id)
            .map_or_else(
                || (Vec::new(), None),
                |c| (c.messages.clone(), c.soul_id.clone()),
            );
        let new_id = self.chats.create_chat(Some(&fork_title)).id.clone();
        if let Some(entry) = self.chats.chats.iter_mut().find(|c| c.id == new_id) {
            entry.messages = source_messages;
            entry.soul_id = source_soul_id;
        }
        let source_timeline = self.timelines.get(&source_id).cloned().unwrap_or_default();
        self.timelines.insert(new_id, source_timeline);
        self.chats.active_chat_id = previous_active;
        self.persist_chats();
        self.set_toast(format!("Forked chat: {fork_title}"), false);
    }

    /// Activates item `index` of the current mode.
    fn activate_context_menu_item(&mut self, index: usize) -> Vec<AppAction> {
        let Some(menu) = self.context_menu.clone() else {
            return Vec::new();
        };
        match menu.mode {
            ContextMenuMode::Items => match index {
                0 => {
                    self.close_chat_context_menu();
                    self.export_context_chat(&menu);
                }
                1 => {
                    self.close_chat_context_menu();
                    self.fork_context_chat(&menu);
                }
                2 => {
                    if let Some(m) = &mut self.context_menu {
                        m.mode = ContextMenuMode::EditTitle;
                        m.editor = Some(TextInput::new(false).with_value(menu.title.clone()));
                    }
                }
                3 => {
                    let md = self.context_chat_markdown(&menu);
                    self.close_chat_context_menu();
                    self.set_toast("Copied conversation to clipboard", false);
                    return vec![AppAction::CopyToClipboard(md)];
                }
                _ => {
                    if let Some(m) = &mut self.context_menu {
                        m.mode = ContextMenuMode::ConfirmDelete;
                        m.selected = 1;
                    }
                }
            },
            ContextMenuMode::ConfirmDelete => match index {
                0 => {
                    let id = menu.chat_id.clone();
                    self.close_chat_context_menu();
                    self.conv_delete_chat(&id);
                }
                _ => self.close_chat_context_menu(),
            },
            ContextMenuMode::EditTitle => {}
        }
        Vec::new()
    }

    /// Commits the inline rename through the store path used by `/rename`.
    fn commit_context_rename(&mut self) -> Vec<AppAction> {
        let Some(menu) = self.context_menu.clone() else {
            return Vec::new();
        };
        let value = menu
            .editor
            .as_ref()
            .map_or_else(String::new, |e| e.value.clone());
        let trimmed = value.trim().to_owned();
        self.close_chat_context_menu();
        if !trimmed.is_empty() && self.chats.rename_chat(&menu.chat_id, &trimmed) {
            self.persist_chats();
            self.set_toast(format!("Renamed & locked chat: {trimmed}"), false);
        }
        Vec::new()
    }
}

impl TuiAppState {
    /// Keyboard for the open menu. `Some` = consumed (menu was open).
    pub fn handle_context_menu_key(&mut self, key: KeyEvent) -> Option<Vec<AppAction>> {
        let menu = self.context_menu.clone()?;
        match menu.mode {
            ContextMenuMode::EditTitle => match key.code {
                KeyCode::Esc => {
                    if let Some(m) = &mut self.context_menu {
                        m.mode = ContextMenuMode::Items;
                        m.editor = None;
                        m.selected = 2;
                    }
                }
                KeyCode::Enter => return Some(self.commit_context_rename()),
                KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(vec![AppAction::PasteFromClipboard]);
                }
                _ => {
                    if let Some(m) = &mut self.context_menu
                        && let Some(editor) = &mut m.editor
                    {
                        let _ = editor.handle_key(key);
                    }
                }
            },
            ContextMenuMode::Items | ContextMenuMode::ConfirmDelete => {
                let count = menu.item_labels().len();
                match key.code {
                    KeyCode::Esc => self.close_chat_context_menu(),
                    KeyCode::Up => {
                        if let Some(m) = &mut self.context_menu {
                            m.selected = m.selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Down => {
                        if let Some(m) = &mut self.context_menu {
                            m.selected = (m.selected + 1).min(count.saturating_sub(1));
                        }
                    }
                    KeyCode::Enter => {
                        let selected = menu.selected.min(count.saturating_sub(1));
                        return Some(self.activate_context_menu_item(selected));
                    }
                    _ => {}
                }
            }
        }
        Some(Vec::new())
    }

    /// Pointer for the open menu. `Some` = consumed (menu was open).
    pub fn handle_context_menu_mouse(
        &mut self,
        mouse: MouseEvent,
        viewport: Rect,
    ) -> Option<Vec<AppAction>> {
        let menu = self.context_menu.clone()?;
        let (x, y) = (mouse.column, mouse.row);
        let item_rects = menu_item_rects(&menu, viewport);
        match mouse.kind {
            MouseEventKind::Moved => {
                if let Some(index) = item_rects.iter().position(|r| rect_contains(*r, x, y))
                    && let Some(m) = &mut self.context_menu
                {
                    m.selected = index;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(index) = item_rects.iter().position(|r| rect_contains(*r, x, y)) {
                    if let Some(m) = &mut self.context_menu {
                        m.selected = index;
                    }
                    return Some(self.activate_context_menu_item(index));
                }
                if !rect_contains(menu_rect(&menu, viewport), x, y) {
                    self.close_chat_context_menu();
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if !rect_contains(menu_rect(&menu, viewport), x, y) {
                    self.close_chat_context_menu();
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.close_chat_context_menu();
            }
            _ => {}
        }
        Some(Vec::new())
    }
}

/// Renders the boxed popup for `menu` inside `area`, recording item hit rows.
pub fn render_context_menu(
    area: Rect,
    buf: &mut Buffer,
    menu: &ChatContextMenu,
    palette: &ThemePalette,
    hit: &mut HitRegions,
) {
    let rect = menu_rect(menu, area);
    if rect.width < 2 || rect.height < 2 {
        return;
    }
    Clear.render(rect, buf);
    fill(buf, rect, palette.modal_bg, palette.fg);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette.accent));
    let inner = block.inner(rect);
    block.render(rect, buf);
    hit.hitmap
        .record(rect, HitTarget::OverlayBody(OverlayId::ContextMenu));

    let dim = Style::default().fg(palette.dim).bg(palette.modal_bg);
    let title_style = Style::default()
        .fg(palette.fg)
        .bg(palette.modal_bg)
        .add_modifier(Modifier::BOLD);

    match menu.mode {
        ContextMenuMode::EditTitle => {
            put_menu_line(buf, inner, 0, menu.title.clone(), title_style);
            put_menu_line(buf, inner, 1, "Rename to:".to_owned(), dim);
            let display = menu
                .editor
                .as_ref()
                .map_or_else(String::new, editor_display);
            put_menu_line(
                buf,
                inner,
                2,
                display,
                Style::default().fg(palette.fg).bg(palette.modal_bg),
            );
            put_menu_line(buf, inner, 3, "Enter save · Esc back".to_owned(), dim);
        }
        ContextMenuMode::ConfirmDelete => {
            put_menu_line(
                buf,
                inner,
                0,
                format!("Delete \"{}\"?", menu.title),
                title_style,
            );
            for (index, (label, item_rect)) in menu
                .item_labels()
                .into_iter()
                .zip(menu_item_rects(menu, area))
                .enumerate()
            {
                render_menu_item(
                    buf,
                    inner,
                    1 + index as u16,
                    &label,
                    index == menu.selected,
                    index == 0,
                    palette,
                );
                hit.hitmap.record(item_rect, HitTarget::ListRow(index));
            }
            put_menu_line(buf, inner, 3, MENU_FOOTER.to_owned(), dim);
        }
        ContextMenuMode::Items => {
            put_menu_line(buf, inner, 0, menu.title.clone(), title_style);
            for (index, (label, item_rect)) in menu
                .item_labels()
                .into_iter()
                .zip(menu_item_rects(menu, area))
                .enumerate()
            {
                let row = menu.item_rows()[index];
                render_menu_item(
                    buf,
                    inner,
                    row,
                    &label,
                    index == menu.selected,
                    index == DELETE_INDEX,
                    palette,
                );
                hit.hitmap.record(item_rect, HitTarget::ListRow(index));
            }
            let divider: String = "─".repeat(usize::from(inner.width));
            put_menu_line(
                buf,
                inner,
                5,
                divider,
                Style::default().fg(palette.separator).bg(palette.modal_bg),
            );
            put_menu_line(buf, inner, 7, MENU_FOOTER.to_owned(), dim);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_menu_item(
    buf: &mut Buffer,
    inner: Rect,
    row: u16,
    label: &str,
    selected: bool,
    danger: bool,
    palette: &ThemePalette,
) {
    if row >= inner.height {
        return;
    }
    let (fg, bg) = if selected {
        (palette.accent_fg, palette.selection_bg)
    } else if danger {
        (palette.status_red, palette.modal_bg)
    } else {
        (palette.fg, palette.modal_bg)
    };
    let marker = if selected { "❯" } else { " " };
    let text = format!("{marker} {label}");
    let style = Style::default().fg(fg).bg(bg);
    let width = inner.width;
    let clipped: String = text.chars().take(usize::from(width)).collect();
    buf.set_line(
        inner.x,
        inner.y + row,
        &Line::from(Span::styled(clipped, style)),
        width,
    );
}
fn put_menu_line(buf: &mut Buffer, inner: Rect, row: u16, text: String, style: Style) {
    if row < inner.height {
        let clipped: String = text.chars().take(usize::from(inner.width)).collect();
        buf.set_line(
            inner.x,
            inner.y + row,
            &Line::from(Span::styled(clipped, style)),
            inner.width,
        );
    }
}
