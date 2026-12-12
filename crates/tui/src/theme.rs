//! Theme presets (`Terminal`, `Mono Dark`, `Mono Light`, `Titanium`, `Slate`, `Terracotta`, `Light`)
//! aligned with the official Mono warm monochrome brand palette and `NO_COLOR` support.

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

/// Visual theme preset selectable in `/settings -> Appearance` and persisted in `tui.toml`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// # Terminal (Native)
    /// Match your terminal's native background and calm monochrome ANSI accents
    #[default]
    Terminal,
    /// # Mono Dark (Carbon)
    /// Official Mono warm monochrome dark palette (Carbon #111111, Graphite #41413E, Silver #BBB8B0, Paper #FAF9F6)
    MonoDark,
    /// # Mono Light (Paper)
    /// Official Mono warm monochrome light palette (Paper #FAF9F6, Ivory #E7E5DD, Silver #BBB8B0, Carbon #111111)
    MonoLight,
    /// # Titanium (Dark)
    /// Dark titanium palette
    Titanium,
    /// # Slate (Cool Dark)
    /// Cool monochrome dark slate palette
    Slate,
    /// # Terracotta (Warm Dark)
    /// Warm dark terracotta palette
    Terracotta,
    /// # Light (Classic)
    /// High-contrast classic light palette
    Light,
}

impl ThemePreset {
    /// All available presets in cycle order.
    pub const ALL: [Self; 7] = [
        Self::Terminal,
        Self::MonoDark,
        Self::MonoLight,
        Self::Titanium,
        Self::Slate,
        Self::Terracotta,
        Self::Light,
    ];

    /// Display label for UI menus and previews.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal (Native)",
            Self::MonoDark => "Mono Dark (Carbon)",
            Self::MonoLight => "Mono Light (Paper)",
            Self::Titanium => "Titanium (Dark)",
            Self::Slate => "Slate (Cool Dark)",
            Self::Terracotta => "Terracotta (Warm Dark)",
            Self::Light => "Light (Classic)",
        }
    }

    /// Canonical identifier stored in `tui.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::MonoDark => "mono_dark",
            Self::MonoLight => "mono_light",
            Self::Titanium => "titanium",
            Self::Slate => "slate",
            Self::Terracotta => "terracotta",
            Self::Light => "light",
        }
    }

    /// Cycles to the next preset.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Terminal => Self::MonoDark,
            Self::MonoDark => Self::MonoLight,
            Self::MonoLight => Self::Titanium,
            Self::Titanium => Self::Slate,
            Self::Slate => Self::Terracotta,
            Self::Terracotta => Self::Light,
            Self::Light => Self::Terminal,
        }
    }
}

/// Returns `true` when the `NO_COLOR` environment variable is set to a non-empty value.
#[must_use]
pub fn no_color_active() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

/// Resolved color palette for rendering the TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub no_color: bool,
    pub bg: Color,
    pub fg: Color,
    pub dim: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub bubble_bg: Color,
    pub bubble_fg: Color,
    pub sidebar_bg: Color,
    pub status_bg: Color,
    pub modal_bg: Color,
    pub selection_bg: Color,
    pub separator: Color,
    pub status_green: Color,
    pub status_yellow: Color,
    pub status_red: Color,
    pub lab_badge_bg: Color,
    pub lab_badge_fg: Color,
    pub approval_bar: Color,
    pub shimmer_hi: Color,
    pub shimmer_lo: Color,
}

impl ThemePalette {
    /// Builds a palette for `preset` honoring the process `NO_COLOR` environment variable.
    #[must_use]
    pub fn for_preset(preset: ThemePreset) -> Self {
        Self::for_preset_with_no_color(preset, no_color_active())
    }

    /// Builds a palette for `preset`; for `Terminal`, terminal-reported
    /// fg/bg override `bg`/`fg` (other tokens stay ANSI). Honors `NO_COLOR`.
    #[must_use]
    pub fn for_preset_with_terminal(
        preset: ThemePreset,
        terminal: Option<crate::terminal_theme::TerminalColors>,
    ) -> Self {
        Self::for_preset_with_terminal_and_no_color(preset, terminal, no_color_active())
    }

    /// Deterministic variant of [`Self::for_preset_with_terminal`].
    #[must_use]
    pub fn for_preset_with_terminal_and_no_color(
        preset: ThemePreset,
        terminal: Option<crate::terminal_theme::TerminalColors>,
        no_color: bool,
    ) -> Self {
        let mut palette = Self::for_preset_with_no_color(preset, no_color);

        if palette.no_color || preset != ThemePreset::Terminal {
            return palette;
        }
        if let Some(colors) = terminal {
            if let Some(bg) = colors.background {
                palette.bg = bg;
                if crate::terminal_theme::is_light_color(bg) {
                    palette.dim = Color::DarkGray;
                    palette.muted = Color::DarkGray;
                    palette.separator = Color::Gray;
                }
            }
            if let Some(fg) = colors.foreground {
                palette.fg = fg;
            }
        }
        palette
    }

    /// Builds a palette for `preset` with an explicit `no_color` flag (deterministic in tests).
    #[must_use]
    pub const fn for_preset_with_no_color(preset: ThemePreset, no_color: bool) -> Self {
        if no_color {
            return Self {
                no_color: true,
                bg: Color::Reset,
                fg: Color::Reset,
                dim: Color::Reset,
                muted: Color::Reset,
                accent: Color::Reset,
                accent_fg: Color::Reset,
                bubble_bg: Color::Reset,
                bubble_fg: Color::Reset,
                sidebar_bg: Color::Reset,
                status_bg: Color::Reset,
                modal_bg: Color::Reset,
                selection_bg: Color::Reset,
                separator: Color::Reset,
                status_green: Color::Reset,
                status_yellow: Color::Reset,
                status_red: Color::Reset,
                lab_badge_bg: Color::Reset,
                lab_badge_fg: Color::Reset,
                approval_bar: Color::Reset,
                shimmer_hi: Color::Reset,
                shimmer_lo: Color::Reset,
            };
        }

        // Official Mono warm monochrome brand tokens (`assets/Mono_Brand_Kit/01_Brand_Board`):
        // Carbon #111111 · Graphite #41413E · Silver #BBB8B0 · Ivory #E7E5DD · Paper #FAF9F6
        const CARBON: Color = Color::Rgb(0x11, 0x11, 0x11);
        const GRAPHITE: Color = Color::Rgb(0x41, 0x41, 0x3E);
        const SILVER: Color = Color::Rgb(0xBB, 0xB8, 0xB0);
        const IVORY: Color = Color::Rgb(0xE7, 0xE5, 0xDD);
        const PAPER: Color = Color::Rgb(0xFA, 0xF9, 0xF6);

        match preset {
            ThemePreset::Terminal => Self {
                no_color: false,
                bg: Color::Reset,
                fg: Color::Reset,
                dim: Color::DarkGray,
                muted: Color::Gray,
                accent: Color::White,
                accent_fg: Color::Black,
                bubble_bg: Color::DarkGray,
                bubble_fg: Color::White,
                sidebar_bg: Color::Reset,
                status_bg: Color::Reset,
                modal_bg: Color::Reset,
                selection_bg: Color::DarkGray,
                separator: Color::DarkGray,
                status_green: Color::Green,
                status_yellow: Color::Yellow,
                status_red: Color::Red,
                lab_badge_bg: Color::DarkGray,
                lab_badge_fg: Color::White,
                approval_bar: Color::Yellow,
                shimmer_hi: Color::White,
                shimmer_lo: Color::Gray,
            },
            ThemePreset::MonoDark => Self {
                no_color: false,
                bg: CARBON,
                fg: PAPER,
                dim: Color::Rgb(0x73, 0x71, 0x6B),
                muted: SILVER,
                accent: IVORY,
                accent_fg: CARBON,
                bubble_bg: Color::Rgb(0x23, 0x23, 0x21),
                bubble_fg: PAPER,
                sidebar_bg: Color::Rgb(0x17, 0x17, 0x16),
                status_bg: Color::Rgb(0x1D, 0x1D, 0x1B),
                modal_bg: Color::Rgb(0x1B, 0x1B, 0x19),
                selection_bg: GRAPHITE,
                separator: GRAPHITE,
                status_green: Color::Rgb(0x86, 0xC5, 0x94),
                status_yellow: Color::Rgb(0xE5, 0xC0, 0x7B),
                status_red: Color::Rgb(0xE0, 0x6C, 0x75),
                lab_badge_bg: GRAPHITE,
                lab_badge_fg: PAPER,
                approval_bar: IVORY,
                shimmer_hi: PAPER,
                shimmer_lo: SILVER,
            },
            ThemePreset::MonoLight => Self {
                no_color: false,
                bg: PAPER,
                fg: CARBON,
                dim: Color::Rgb(0x7B, 0x79, 0x73),
                muted: GRAPHITE,
                accent: CARBON,
                accent_fg: PAPER,
                bubble_bg: IVORY,
                bubble_fg: CARBON,
                sidebar_bg: Color::Rgb(0xF2, 0xF0, 0xEA),
                status_bg: IVORY,
                modal_bg: PAPER,
                selection_bg: IVORY,
                separator: SILVER,
                status_green: Color::Rgb(0x22, 0x78, 0x3E),
                status_yellow: Color::Rgb(0xA1, 0x62, 0x07),
                status_red: Color::Rgb(0xB9, 0x1C, 0x1C),
                lab_badge_bg: GRAPHITE,
                lab_badge_fg: PAPER,
                approval_bar: GRAPHITE,
                shimmer_hi: CARBON,
                shimmer_lo: SILVER,
            },
            ThemePreset::Titanium => Self {
                no_color: false,
                bg: Color::Rgb(15, 17, 23),
                fg: Color::Rgb(226, 232, 240),
                dim: Color::Rgb(100, 116, 139),
                muted: Color::Rgb(148, 163, 184),
                accent: Color::Rgb(56, 189, 248),
                accent_fg: Color::Rgb(15, 23, 42),
                bubble_bg: Color::Rgb(30, 35, 48),
                bubble_fg: Color::Rgb(241, 245, 249),
                sidebar_bg: Color::Rgb(18, 21, 29),
                status_bg: Color::Rgb(21, 25, 34),
                modal_bg: Color::Rgb(22, 26, 36),
                selection_bg: Color::Rgb(38, 49, 68),
                separator: Color::Rgb(51, 65, 85),
                status_green: Color::Green,
                status_yellow: Color::Yellow,
                status_red: Color::Red,
                lab_badge_bg: Color::Rgb(180, 83, 9),
                lab_badge_fg: Color::Rgb(254, 243, 199),
                approval_bar: Color::Rgb(250, 204, 21),
                shimmer_hi: Color::Rgb(125, 211, 252),
                shimmer_lo: Color::Rgb(56, 189, 248),
            },
            ThemePreset::Slate => Self {
                no_color: false,
                bg: Color::Rgb(18, 19, 22),
                fg: Color::Rgb(229, 231, 235),
                dim: Color::Rgb(107, 114, 128),
                muted: Color::Rgb(156, 163, 175),
                accent: Color::Rgb(203, 213, 225),
                accent_fg: Color::Rgb(17, 24, 39),
                bubble_bg: Color::Rgb(39, 42, 48),
                bubble_fg: Color::Rgb(243, 244, 246),
                sidebar_bg: Color::Rgb(22, 24, 28),
                status_bg: Color::Rgb(26, 28, 33),
                modal_bg: Color::Rgb(26, 28, 33),
                selection_bg: Color::Rgb(55, 65, 81),
                separator: Color::Rgb(63, 68, 78),
                status_green: Color::Green,
                status_yellow: Color::Yellow,
                status_red: Color::Red,
                lab_badge_bg: Color::Rgb(75, 85, 99),
                lab_badge_fg: Color::Rgb(249, 250, 251),
                approval_bar: Color::Rgb(229, 231, 235),
                shimmer_hi: Color::Rgb(243, 244, 246),
                shimmer_lo: Color::Rgb(156, 163, 175),
            },
            ThemePreset::Terracotta => Self {
                no_color: false,
                bg: Color::Rgb(23, 19, 18),
                fg: Color::Rgb(242, 233, 228),
                dim: Color::Rgb(140, 122, 114),
                muted: Color::Rgb(182, 163, 154),
                accent: Color::Rgb(224, 122, 95),
                accent_fg: Color::Rgb(23, 19, 18),
                bubble_bg: Color::Rgb(46, 36, 33),
                bubble_fg: Color::Rgb(250, 242, 238),
                sidebar_bg: Color::Rgb(28, 22, 20),
                status_bg: Color::Rgb(32, 26, 24),
                modal_bg: Color::Rgb(33, 27, 24),
                selection_bg: Color::Rgb(68, 49, 43),
                separator: Color::Rgb(79, 61, 55),
                status_green: Color::Green,
                status_yellow: Color::Yellow,
                status_red: Color::Red,
                lab_badge_bg: Color::Rgb(154, 52, 18),
                lab_badge_fg: Color::Rgb(255, 237, 213),
                approval_bar: Color::Rgb(245, 158, 11),
                shimmer_hi: Color::Rgb(244, 162, 97),
                shimmer_lo: Color::Rgb(224, 122, 95),
            },
            ThemePreset::Light => Self {
                no_color: false,
                bg: Color::Rgb(248, 250, 252),
                fg: Color::Rgb(15, 23, 42),
                dim: Color::Rgb(100, 116, 139),
                muted: Color::Rgb(71, 85, 105),
                accent: Color::Rgb(2, 132, 199),
                accent_fg: Color::Rgb(248, 250, 252),
                bubble_bg: Color::Rgb(226, 232, 240),
                bubble_fg: Color::Rgb(15, 23, 42),
                sidebar_bg: Color::Rgb(241, 245, 249),
                status_bg: Color::Rgb(226, 232, 240),
                modal_bg: Color::Rgb(255, 255, 255),
                selection_bg: Color::Rgb(186, 230, 253),
                separator: Color::Rgb(203, 213, 225),
                status_green: Color::Green,
                status_yellow: Color::Yellow,
                status_red: Color::Red,
                lab_badge_bg: Color::Rgb(217, 119, 6),
                lab_badge_fg: Color::Rgb(255, 255, 255),
                approval_bar: Color::Rgb(217, 119, 6),
                shimmer_hi: Color::Rgb(14, 165, 233),
                shimmer_lo: Color::Rgb(2, 132, 199),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_dark_and_light_match_brand_board_hex_tokens() {
        let dark = ThemePalette::for_preset_with_no_color(ThemePreset::MonoDark, false);
        assert_eq!(dark.bg, Color::Rgb(0x11, 0x11, 0x11)); // Carbon #111111
        assert_eq!(dark.fg, Color::Rgb(0xFA, 0xF9, 0xF6)); // Paper #FAF9F6
        assert_eq!(dark.muted, Color::Rgb(0xBB, 0xB8, 0xB0)); // Silver #BBB8B0
        assert_eq!(dark.accent, Color::Rgb(0xE7, 0xE5, 0xDD)); // Ivory #E7E5DD
        assert_eq!(dark.selection_bg, Color::Rgb(0x41, 0x41, 0x3E)); // Graphite #41413E

        let light = ThemePalette::for_preset_with_no_color(ThemePreset::MonoLight, false);
        assert_eq!(light.bg, Color::Rgb(0xFA, 0xF9, 0xF6)); // Paper #FAF9F6
        assert_eq!(light.fg, Color::Rgb(0x11, 0x11, 0x11)); // Carbon #111111
        assert_eq!(light.bubble_bg, Color::Rgb(0xE7, 0xE5, 0xDD)); // Ivory #E7E5DD
        assert_eq!(light.muted, Color::Rgb(0x41, 0x41, 0x3E)); // Graphite #41413E
        assert_eq!(light.separator, Color::Rgb(0xBB, 0xB8, 0xB0)); // Silver #BBB8B0

        // Cycle covers every variant cleanly.
        let mut cur = ThemePreset::ALL[0];
        for expected in ThemePreset::ALL {
            assert_eq!(cur, expected);
            cur = cur.next();
        }
        assert_eq!(cur, ThemePreset::ALL[0]);
    }
}
