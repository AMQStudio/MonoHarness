//! Startup terminal-color discovery for the default `Terminal` theme.
//! OSC 10/11 query (100 ms bound), then `COLORFGBG`, then ANSI preset.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use ratatui::style::Color;

/// Colors reported by the terminal (OSC) or `COLORFGBG` env.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalColors {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
}

impl TerminalColors {
    fn merged(self, fallback: Self) -> Self {
        Self {
            foreground: self.foreground.or(fallback.foreground),
            background: self.background.or(fallback.background),
        }
    }

    fn is_empty(&self) -> bool {
        self.foreground.is_none() && self.background.is_none()
    }
}

/// Parses an OSC 10/11 reply body like `rgb:rr/gg/bb` (1–4 hex digits each).
fn parse_rgb_component(text: &str) -> Option<u8> {
    let value = u32::from_str_radix(text, 16).ok()?;
    let max = (1u32 << (4 * text.len())) - 1;
    if max == 0 {
        return None;
    }
    Some(((value * 255 + max / 2) / max) as u8)
}

fn parse_osc_rgb(body: &str) -> Option<(u8, u8, u8)> {
    let rgb = body
        .strip_prefix("rgb:")
        .or_else(|| body.strip_prefix("RGB:"))?;
    let mut parts = rgb.split('/');
    let r = parse_rgb_component(parts.next()?)?;
    let g = parse_rgb_component(parts.next()?)?;
    let b = parse_rgb_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((r, g, b))
}

/// Extracts OSC 10 (fg) / 11 (bg) colors from raw terminal reply bytes.
#[must_use]
pub fn parse_osc_replies(bytes: &[u8]) -> TerminalColors {
    let text = String::from_utf8_lossy(bytes);
    let mut colors = TerminalColors::default();
    for (marker, slot) in [
        ("]10;", &mut colors.foreground),
        ("]11;", &mut colors.background),
    ] {
        if let Some(start) = text.find(marker) {
            let rest = &text[start + marker.len()..];
            let end = rest.find(['\u{7}', '\u{1b}']).unwrap_or(rest.len());
            if let Some((r, g, b)) = parse_osc_rgb(rest[..end].trim()) {
                *slot = Some(Color::Rgb(r, g, b));
            }
        }
    }
    colors
}

/// Parses xterm `COLORFGBG` (`fg;bg` ANSI indices) into indexed colors.
#[must_use]
pub fn parse_colorfgbg(value: &str) -> TerminalColors {
    let mut fields = value.split(';');
    let fg = fields
        .next()
        .and_then(|f| f.trim().parse::<u8>().ok())
        .filter(|v| *v <= 15);
    let bg = fields
        .next()
        .and_then(|f| f.trim().parse::<u8>().ok())
        .filter(|v| *v <= 15);
    TerminalColors {
        foreground: fg.map(Color::Indexed),
        background: bg.map(Color::Indexed),
    }
}

/// Standard xterm 16-color RGB values, for luminance of indexed colors.
const ANSI16: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (128, 0, 0),
    (0, 128, 0),
    (128, 128, 0),
    (0, 0, 128),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (0, 0, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn luminance(r: u8, g: u8, b: u8) -> f64 {
    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
}

/// Whether `color` is a light color (unknown colors count as dark).
#[must_use]
pub fn is_light_color(color: Color) -> bool {
    let (r, g, b) = match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) if i < 16 => ANSI16[usize::from(i)],
        _ => return false,
    };
    luminance(r, g, b) > 0.5
}

/// Discovers terminal fg/bg: OSC query first, `COLORFGBG` per missing color.
#[must_use]
pub fn query_terminal_colors() -> Option<TerminalColors> {
    let env = std::env::var("COLORFGBG")
        .map_or_else(|_| TerminalColors::default(), |v| parse_colorfgbg(&v));
    let osc = query_osc_colors();
    let merged = osc.merged(env);
    if merged.is_empty() {
        None
    } else {
        Some(merged)
    }
}

#[cfg(unix)]
fn query_osc_colors() -> TerminalColors {
    use std::os::fd::AsFd;
    if !a3s_tui::terminal_profile::TerminalProfile::detect().stdout_is_terminal() {
        return TerminalColors::default();
    }
    let mut stdout = std::io::stdout().lock();
    if stdout.write_all(b"\x1b]10;?\x07\x1b]11;?\x07").is_err() || stdout.flush().is_err() {
        return TerminalColors::default();
    }
    drop(stdout);
    let stdin = std::io::stdin();
    let fd = stdin.as_fd();
    let saved = rustix::termios::tcgetattr(fd).ok();
    if let Some(original) = &saved {
        let mut raw = original.clone();
        raw.make_raw();
        raw.special_codes[rustix::termios::SpecialCodeIndex::VMIN] = 0;
        raw.special_codes[rustix::termios::SpecialCodeIndex::VTIME] = 1;
        let _ = rustix::termios::tcsetattr(fd, rustix::termios::OptionalActions::Now, &raw);
    }
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut buf = [0u8; 256];
    let mut bytes: Vec<u8> = Vec::new();
    let mut locked = stdin.lock();
    loop {
        match locked.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                let parsed = parse_osc_replies(&bytes);
                if parsed.foreground.is_some() && parsed.background.is_some() {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(locked);
    if let Some(original) = &saved {
        let _ = rustix::termios::tcsetattr(fd, rustix::termios::OptionalActions::Now, original);
    }
    parse_osc_replies(&bytes)
}

#[cfg(not(unix))]
fn query_osc_colors() -> TerminalColors {
    TerminalColors::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_osc_replies_with_bel_and_st_terminators() {
        let bytes = b"\x1b]10;rgb:ff/ff/ff\x07\x1b]11;rgb:0000/0000/0000\x1b\\";
        let colors = parse_osc_replies(bytes);
        assert_eq!(colors.foreground, Some(Color::Rgb(255, 255, 255)));
        assert_eq!(colors.background, Some(Color::Rgb(0, 0, 0)));
    }

    #[test]
    fn parses_short_and_long_hex_components() {
        assert_eq!(parse_osc_rgb("rgb:f/0/8"), Some((255, 0, 136)));
        assert_eq!(parse_osc_rgb("rgb:ffff/0000/8080"), Some((255, 0, 128)));
        assert_eq!(parse_osc_rgb("rgb:ff/ff"), None);
        assert_eq!(parse_osc_rgb("ff/ff/ff"), None);
    }

    #[test]
    fn parses_colorfgbg_and_rejects_out_of_range() {
        let colors = parse_colorfgbg("15;0");
        assert_eq!(colors.foreground, Some(Color::Indexed(15)));
        assert_eq!(colors.background, Some(Color::Indexed(0)));
        let bad = parse_colorfgbg("99;0");
        assert_eq!(bad.foreground, None);
        assert_eq!(bad.background, Some(Color::Indexed(0)));
    }

    #[test]
    fn luminance_detects_light_and_dark() {
        assert!(is_light_color(Color::Rgb(250, 249, 246)));
        assert!(!is_light_color(Color::Rgb(17, 17, 17)));
        assert!(is_light_color(Color::Indexed(15)));
        assert!(!is_light_color(Color::Indexed(0)));
        assert!(!is_light_color(Color::Reset));
    }
}
