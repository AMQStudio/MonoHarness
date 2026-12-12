//! Inline interactive card renderer and key handler for Gateway's 5 generic
//! [`monoharness_gateway::InteractionKind`] primitives (`SecretInput`, `QrOrCode`, `OAuthLink`,
//! `Form`, `LiveStatus`).
//!
//! Security invariant: `SecretInput` characters are rendered masked (`•`) by default (toggleable
//! with `Ctrl+R`), submitted directly via Gateway's `interactions.submit` RPC, and never written
//! into the chat timeline or logs.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use monoharness_gateway::{InteractionKind, InteractionSession};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

use crate::core::input::{PasteTarget, TextInput};
use crate::core::overlay::WidgetOutcome;
use crate::theme::ThemePalette;

/// Outcome of handling one key event while an inline [`ActiveInteractionCard`] is focused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractionKeyOutcome {
    Ignored,
    Consumed,
    Submit { id: String, payload: Value },
    Cancel { id: String },
}

/// Live TUI state for the currently displayed [`InteractionSession`].
#[derive(Debug, Clone)]
pub struct ActiveInteractionCard {
    pub session: InteractionSession,
    pub input: TextInput,
    pub masked: bool,
    pub selected_opt: usize,
    pub selected_confirm: bool,
}

impl ActiveInteractionCard {
    /// Creates a new interactive card for `session`.
    #[must_use]
    pub fn new(session: InteractionSession) -> Self {
        let masked = matches!(session.kind, InteractionKind::SecretInput { .. });
        let default_val = match &session.kind {
            InteractionKind::Form { fields } => fields
                .first()
                .and_then(|f| f.default_value.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = TextInput::new(false).with_value(default_val);
        Self {
            session,
            input,
            masked,
            selected_opt: 0,
            selected_confirm: true,
        }
    }

    /// Updates `session` in place (preserving any text already typed by the user).
    pub fn sync_session(&mut self, next: InteractionSession) {
        if self.session.id != next.id {
            *self = Self::new(next);
            return;
        }
        self.session = next;
    }

    /// Preferred height in terminal rows for rendering this card above the composer.
    #[must_use]
    pub fn desired_height(&self, available_h: u16) -> u16 {
        let base = match &self.session.kind {
            InteractionKind::QrOrCode { qr_data, .. } => {
                if let Some(data) = qr_data
                    && let Some(rows) = render_compact_qr_lines(data)
                {
                    let want = (rows.len() as u16).saturating_add(4);
                    want.min(available_h.saturating_sub(6).max(6))
                } else {
                    4
                }
            }
            InteractionKind::SecretInput { .. }
            | InteractionKind::OAuthLink { .. }
            | InteractionKind::Form { .. }
            | InteractionKind::LiveStatus { .. } => 4,
        };
        base.min(available_h.saturating_sub(4).max(3))
    }

    /// Handles a key press when this card is active above the composer.
    pub fn handle_key(&mut self, key: KeyEvent) -> InteractionKeyOutcome {
        let id = self.session.id.clone();
        if key.code == KeyCode::Esc {
            return InteractionKeyOutcome::Cancel { id };
        }
        match &self.session.kind {
            InteractionKind::SecretInput { .. } => {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('r' | 'R'))
                {
                    self.masked = !self.masked;
                    return InteractionKeyOutcome::Consumed;
                }
                if key.code == KeyCode::Enter {
                    let val = self.input.as_str().trim().to_owned();
                    if val.is_empty() {
                        return InteractionKeyOutcome::Consumed;
                    }
                    self.input.clear();
                    return InteractionKeyOutcome::Submit {
                        id,
                        payload: json!({ "id": self.session.id, "value": val }),
                    };
                }
                if self.input.handle_key(key) == WidgetOutcome::Consumed {
                    return InteractionKeyOutcome::Consumed;
                }
                InteractionKeyOutcome::Ignored
            }
            InteractionKind::Form { fields } => {
                let Some(field) = fields.first() else {
                    return InteractionKeyOutcome::Ignored;
                };
                if !field.options.is_empty() {
                    match key.code {
                        KeyCode::Left | KeyCode::Up => {
                            self.selected_opt = self.selected_opt.saturating_sub(1);
                            return InteractionKeyOutcome::Consumed;
                        }
                        KeyCode::Right | KeyCode::Down => {
                            if self.selected_opt + 1 < field.options.len() {
                                self.selected_opt += 1;
                            }
                            return InteractionKeyOutcome::Consumed;
                        }
                        KeyCode::Enter => {
                            let chosen = field
                                .options
                                .get(self.selected_opt)
                                .cloned()
                                .unwrap_or_default();
                            return InteractionKeyOutcome::Submit {
                                id,
                                payload: json!({
                                    "id": self.session.id,
                                    "values": { field.key.clone(): chosen },
                                }),
                            };
                        }
                        _ => return InteractionKeyOutcome::Ignored,
                    }
                }
                if key.code == KeyCode::Enter {
                    let val = self.input.as_str().trim().to_owned();
                    return InteractionKeyOutcome::Submit {
                        id,
                        payload: json!({
                            "id": self.session.id,
                            "values": { field.key.clone(): val },
                        }),
                    };
                }
                if self.input.handle_key(key) == WidgetOutcome::Consumed {
                    return InteractionKeyOutcome::Consumed;
                }
                InteractionKeyOutcome::Ignored
            }
            InteractionKind::LiveStatus { can_confirm, .. } => {
                if !*can_confirm {
                    return InteractionKeyOutcome::Ignored;
                }
                match key.code {
                    KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                        self.selected_confirm = !self.selected_confirm;
                        InteractionKeyOutcome::Consumed
                    }
                    KeyCode::Char('y' | 'Y') => InteractionKeyOutcome::Submit {
                        id,
                        payload: json!({ "id": self.session.id, "confirmed": true }),
                    },
                    KeyCode::Char('n' | 'N') => InteractionKeyOutcome::Cancel { id },
                    KeyCode::Enter => {
                        if self.selected_confirm {
                            InteractionKeyOutcome::Submit {
                                id,
                                payload: json!({ "id": self.session.id, "confirmed": true }),
                            }
                        } else {
                            InteractionKeyOutcome::Cancel { id }
                        }
                    }
                    _ => InteractionKeyOutcome::Ignored,
                }
            }
            InteractionKind::QrOrCode { .. } | InteractionKind::OAuthLink { .. } => {
                InteractionKeyOutcome::Ignored
            }
        }
    }

    /// Pastes text into an active `SecretInput` or text `Form` card.
    pub fn paste_text(&mut self, raw: &str) -> bool {
        if matches!(
            self.session.kind,
            InteractionKind::SecretInput { .. } | InteractionKind::Form { .. }
        ) {
            self.input.paste_text(raw);
            return true;
        }
        false
    }

    /// Renders this inline interactive card into `area`.
    pub fn render(&self, area: Rect, buf: &mut Buffer, palette: &ThemePalette) {
        if area.width < 8 || area.height < 2 {
            return;
        }
        let bar_style = Style::default().fg(palette.accent);
        let max_w = area.width.saturating_sub(2);
        let text_budget = area.width.saturating_sub(5) as usize;

        // Row 0: title
        let title_line = Line::from(vec![
            Span::styled("▎ ", bar_style),
            Span::styled(
                truncate_line(&self.session.title, text_budget),
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        buf.set_line(area.x + 1, area.y, &title_line, max_w);

        // Row 1: prompt / subtitle
        let prompt_text = if self.session.prompt.is_empty() {
            match &self.session.kind {
                InteractionKind::SecretInput { key, .. } => {
                    format!("Enter {key} (saved masked to secrets.toml, never sent to LLM)")
                }
                InteractionKind::QrOrCode { .. } => {
                    "Scan QR or enter pairing code on your device".to_owned()
                }
                InteractionKind::OAuthLink { .. } => {
                    "Open the authorization URL below to continue".to_owned()
                }
                InteractionKind::Form { fields } => {
                    fields.first().map(|f| f.label.clone()).unwrap_or_default()
                }
                InteractionKind::LiveStatus { message, .. } => message.clone(),
            }
        } else {
            self.session.prompt.clone()
        };
        if area.height >= 2 {
            let line = Line::from(vec![
                Span::styled("▎ ", bar_style),
                Span::styled(
                    truncate_line(&prompt_text, text_budget),
                    Style::default().fg(palette.muted),
                ),
            ]);
            buf.set_line(area.x + 1, area.y + 1, &line, max_w);
        }

        if area.height < 3 {
            return;
        }

        match &self.session.kind {
            InteractionKind::SecretInput { .. } => {
                let display = if self.masked {
                    "•".repeat(self.input.as_str().chars().count())
                } else {
                    self.input.as_str().to_owned()
                };
                let line = Line::from(vec![
                    Span::styled("▎ ", bar_style),
                    Span::styled("Secret: ", Style::default().fg(palette.accent)),
                    Span::styled(
                        format!(
                            "{}▏",
                            truncate_line(&display, text_budget.saturating_sub(10))
                        ),
                        Style::default().fg(palette.fg),
                    ),
                ]);
                buf.set_line(area.x + 1, area.y + 2, &line, max_w);
                if area.height >= 4 {
                    let hint = Line::from(vec![
                        Span::styled("▎ ", bar_style),
                        Span::styled(
                            "Enter save securely · Ctrl+R reveal/hide · Esc cancel",
                            Style::default().fg(palette.dim),
                        ),
                    ]);
                    buf.set_line(area.x + 1, area.y + 3, &hint, max_w);
                }
            }
            InteractionKind::QrOrCode {
                qr_data,
                code,
                expires_in_secs,
            } => {
                let mut y = area.y + 2;
                let max_y = area.y + area.height.saturating_sub(1);
                if let Some(c) = code {
                    let exp = expires_in_secs
                        .map(|s| format!(" (expires ~{s}s)"))
                        .unwrap_or_default();
                    let line = Line::from(vec![
                        Span::styled("▎ ", bar_style),
                        Span::styled("Code: ", Style::default().fg(palette.muted)),
                        Span::styled(
                            format!(" {c} "),
                            Style::default()
                                .fg(palette.accent_fg)
                                .bg(palette.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(exp, Style::default().fg(palette.dim)),
                    ]);
                    buf.set_line(area.x + 1, y, &line, max_w);
                    y += 1;
                }
                if let Some(data) = qr_data
                    && let Some(qr_lines) = render_compact_qr_lines(data)
                {
                    let qr_style = if palette.no_color {
                        Style::default()
                    } else {
                        Style::default().fg(Color::Black).bg(Color::White)
                    };
                    for qline in qr_lines {
                        if y >= max_y {
                            break;
                        }
                        let line = Line::from(vec![
                            Span::styled("▎ ", bar_style),
                            Span::styled(qline, qr_style),
                        ]);
                        buf.set_line(area.x + 1, y, &line, max_w);
                        y += 1;
                    }
                }
                let footer_y = area.y + area.height - 1;
                let hint = Line::from(vec![
                    Span::styled("▎ ", bar_style),
                    Span::styled(
                        "Waiting for device confirmation… · Esc cancel",
                        Style::default().fg(palette.dim),
                    ),
                ]);
                buf.set_line(area.x + 1, footer_y, &hint, max_w);
            }
            InteractionKind::OAuthLink { url, code } => {
                let code_part = code
                    .as_deref()
                    .map(|c| format!("  [code: {c}]"))
                    .unwrap_or_default();
                let line = Line::from(vec![
                    Span::styled("▎ ", bar_style),
                    Span::styled(
                        truncate_line(&format!("{url}{code_part}"), text_budget),
                        Style::default()
                            .fg(palette.accent)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                ]);
                buf.set_line(area.x + 1, area.y + 2, &line, max_w);
                if area.height >= 4 {
                    let hint = Line::from(vec![
                        Span::styled("▎ ", bar_style),
                        Span::styled(
                            "Open URL in browser to authorize · Esc cancel",
                            Style::default().fg(palette.dim),
                        ),
                    ]);
                    buf.set_line(area.x + 1, area.y + 3, &hint, max_w);
                }
            }
            InteractionKind::Form { fields } => {
                if let Some(field) = fields.first() {
                    if !field.options.is_empty() {
                        let mut spans = vec![Span::styled("▎ ", bar_style)];
                        for (idx, opt) in field.options.iter().enumerate() {
                            let st = if idx == self.selected_opt {
                                Style::default()
                                    .bg(palette.accent)
                                    .fg(palette.accent_fg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(palette.fg)
                            };
                            spans.push(Span::styled(format!(" {opt} "), st));
                            spans.push(Span::raw(" "));
                        }
                        buf.set_line(area.x + 1, area.y + 2, &Line::from(spans), max_w);
                    } else {
                        let line = Line::from(vec![
                            Span::styled("▎ ", bar_style),
                            Span::styled(
                                format!("{}: ", field.label),
                                Style::default().fg(palette.accent),
                            ),
                            Span::styled(
                                format!(
                                    "{}▏",
                                    truncate_line(
                                        self.input.as_str(),
                                        text_budget.saturating_sub(12)
                                    )
                                ),
                                Style::default().fg(palette.fg),
                            ),
                        ]);
                        buf.set_line(area.x + 1, area.y + 2, &line, max_w);
                    }
                }
                if area.height >= 4 {
                    let hint = Line::from(vec![
                        Span::styled("▎ ", bar_style),
                        Span::styled(
                            "←/→ choose · Enter submit · Esc cancel",
                            Style::default().fg(palette.dim),
                        ),
                    ]);
                    buf.set_line(area.x + 1, area.y + 3, &hint, max_w);
                }
            }
            InteractionKind::LiveStatus {
                message,
                progress_pct,
                can_confirm,
            } => {
                let bar = if let Some(pct) = progress_pct {
                    let filled = (usize::from(*pct) * 16) / 100;
                    format!(
                        "[{}{}] {pct}%  ",
                        "█".repeat(filled),
                        "░".repeat(16 - filled)
                    )
                } else {
                    String::new()
                };
                let line = Line::from(vec![
                    Span::styled("▎ ", bar_style),
                    Span::styled(
                        truncate_line(&format!("{bar}{message}"), text_budget),
                        Style::default().fg(palette.fg),
                    ),
                ]);
                buf.set_line(area.x + 1, area.y + 2, &line, max_w);
                if area.height >= 4 {
                    let footer = if *can_confirm {
                        let ok_st = if self.selected_confirm {
                            Style::default()
                                .bg(palette.status_green)
                                .fg(palette.accent_fg)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(palette.status_green)
                        };
                        let no_st = if !self.selected_confirm {
                            Style::default()
                                .bg(palette.status_red)
                                .fg(palette.accent_fg)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(palette.status_red)
                        };
                        Line::from(vec![
                            Span::styled("▎ ", bar_style),
                            Span::styled(" [ Confirm ] ", ok_st),
                            Span::raw("  "),
                            Span::styled(" [ Cancel ] ", no_st),
                        ])
                    } else {
                        Line::from(vec![
                            Span::styled("▎ ", bar_style),
                            Span::styled(
                                "In progress… · Esc cancel",
                                Style::default().fg(palette.dim),
                            ),
                        ])
                    };
                    buf.set_line(area.x + 1, area.y + 3, &footer, max_w);
                }
            }
        }
    }
}

/// Encodes `data` into compact half-block (`▀▄█ `) Unicode QR lines with a 1-cell quiet zone.
#[must_use]
pub fn render_compact_qr_lines(data: &str) -> Option<Vec<String>> {
    let qr = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let w = qr.width();
    let colors = qr.to_colors();
    let is_dark = |x: isize, y: isize| -> bool {
        if x < 0 || y < 0 || x >= w as isize || y >= w as isize {
            return false;
        }
        colors[y as usize * w + x as usize] == qrcode::Color::Dark
    };
    let mut lines = Vec::new();
    let mut y = -1isize;
    while y <= w as isize {
        let mut row = String::with_capacity(w + 2);
        for x in -1..=(w as isize) {
            let top = is_dark(x, y);
            let bot = is_dark(x, y + 1);
            let ch = match (top, bot) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            row.push(ch);
        }
        lines.push(row);
        y += 2;
    }
    Some(lines)
}

fn truncate_line(text: &str, max_cols: usize) -> String {
    if text.width() <= max_cols {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let budget = max_cols.saturating_sub(1);
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}
