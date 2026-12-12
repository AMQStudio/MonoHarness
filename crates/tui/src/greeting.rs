//! Empty-chat hero: Mono symbol glyphs + deterministic Indonesian
//! time-of-day greetings.
//!
//! The symbol rendition derives from the official brand-kit mark
//! (`assets/Mono_Brand_Kit/02_Logo/SVG/mono-symbol-flat-*`, viewBox
//! 179x97: a horizontal infinity-like blob with top/bottom center
//! notches). It is redrawn here as 1-cell braille geometry (56x14 cells,
//! rasterized from the official SVG); no
//! brand-kit file data is embedded in the binary. Brand colors are
//! the single sanctioned hard-coded palette exception (brand
//! identity): Paper `#FAF9F6` on dark terminals, Carbon `#111111` on
//! light ones, sampled from the brand board / flat variants.

use ratatui::style::Color;

use crate::locale::UiLocale;

/// Brand Paper (flat on-dark fill, sampled from the brand kit).
pub const BRAND_PAPER: (u8, u8, u8) = (0xFA, 0xF9, 0xF6);
/// Brand Carbon (flat on-light fill, sampled from the brand kit).
pub const BRAND_CARBON: (u8, u8, u8) = (0x11, 0x11, 0x11);

/// Braille cells (16x4, 2x4 dots each) rasterized from the official
/// brand-kit PNG silhouette (`mono-symbol-flat-on-dark.png`): the alpha
/// bounding box is scaled to fit a padded 28x12-dot inner box centered
/// in the 32x16 dot grid (outer frame always blank — no edge clipping
/// on any side), coverage threshold 0.4. Aspect preserved; each cell is
/// exactly 1 terminal column. The small mark sits beside the greeting
/// (see [`hero_lines`]) instead of dominating the empty chat.
pub const SYMBOL_BRAILLE: [u32; 64] = [
    0x2800, 0x2800, 0x2800, 0x2880, 0x28e0, 0x28e4, 0x28e4, 0x2840, 0x2800, 0x2880, 0x28e4, 0x28e4, 0x28c0, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x28e0, 0x28ff, 0x28ff, 0x28ff, 0x28ff, 0x28ff, 0x28fe, 0x28ff, 0x28ff, 0x28ff, 0x28ff, 0x2846, 0x2800, 0x2800,
    0x2800, 0x2800, 0x28ff, 0x28ff, 0x28ff, 0x28ff, 0x280f, 0x2819, 0x28bf, 0x28ff, 0x28ff, 0x28ff, 0x28ff, 0x2807, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2808, 0x281b, 0x280b, 0x2800, 0x2800, 0x2800, 0x2800, 0x2809, 0x281b, 0x281b, 0x2809, 0x2800, 0x2800, 0x2800,
];
/// Symbol width in terminal columns.
pub const SYMBOL_COLS: usize = 16;

/// One glyph row of the symbol: braille cells rasterized from the
/// official SVG silhouette (see [`SYMBOL_BRAILLE`]).
#[must_use]
pub fn symbol_glyph_row(row: usize) -> String {
    SYMBOL_BRAILLE[row * SYMBOL_COLS..(row + 1) * SYMBOL_COLS]
        .iter()
        .filter_map(|&cp| char::from_u32(cp))
        .collect()
}

/// Brand color for the symbol on the given background.
#[must_use]
pub fn brand_color(bg: Color) -> Color {
    let (r, g, b) = if crate::terminal_theme::is_light_color(bg) {
        BRAND_CARBON
    } else {
        BRAND_PAPER
    };
    Color::Rgb(r, g, b)
}

/// Local-hour greeting bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayBucket {
    Pagi,
    Siang,
    Sore,
    Malam,
}

impl DayBucket {
    /// All buckets in calendar order.
    pub const ALL: [Self; 4] = [Self::Pagi, Self::Siang, Self::Sore, Self::Malam];
}

/// Maps a local hour (0-23) to its greeting bucket.
#[must_use]
pub const fn bucket_for_hour(hour: u32) -> DayBucket {
    match hour {
        4..=10 => DayBucket::Pagi,
        11..=14 => DayBucket::Siang,
        15..=18 => DayBucket::Sore,
        _ => DayBucket::Malam,
    }
}

/// Days since civil 1970-01-01 (Howard Hinnant's algorithm).
#[must_use]
pub const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Locale-file key segment for a bucket.
fn bucket_key(bucket: DayBucket) -> &'static str {
    match bucket {
        DayBucket::Pagi => "pagi",
        DayBucket::Siang => "siang",
        DayBucket::Sore => "sore",
        DayBucket::Malam => "malam",
    }
}

/// Deterministic greeting for `bucket` on a calendar date in `locale`:
/// the same phrase all day within the bucket, rotating daily. No RNG.
/// The pool comes from the resolved locale map (`greeting_<bucket>_<i>`
/// keys, English fallback per key).
#[must_use]
pub fn greeting_for(
    locale: &UiLocale,
    config_dir: Option<&std::path::Path>,
    bucket: DayBucket,
    year: i64,
    month: u32,
    day: u32,
) -> String {
    let pool = crate::locale::greeting_pool(locale, config_dir, bucket_key(bucket));
    if pool.is_empty() {
        return "Mono".to_owned();
    }
    let days = days_from_civil(year, month, day).max(0) as u64;
    let seed = days ^ (bucket as u64).wrapping_mul(0x2545_F491_4F6C_DD1D);
    let mixed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    pool[(mixed % pool.len() as u64) as usize].clone()
}

/// Minimum feed width for the hero (below this the welcome block renders).
pub const HERO_MIN_WIDTH: u16 = 60;
/// Minimum feed height for the hero.
pub const HERO_MIN_HEIGHT: u16 = 10;

/// Whether the hero may render for this feed size + greeting state.
#[must_use]
pub fn hero_visible(greeting: &str, feed_width: u16, feed_height: u16) -> bool {
    !greeting.is_empty() && feed_width >= HERO_MIN_WIDTH && feed_height >= HERO_MIN_HEIGHT
}

/// Hero lines: small symbol beside the plain greeting when it fits,
/// otherwise stacked and centered.
#[must_use]
pub fn hero_lines(
    greeting: &str,
    content_w: usize,
    area_height: u16,
    palette: &crate::theme::ThemePalette,
) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::Style;
    use ratatui::text::{Line, Span};
    let brand = Style::default().fg(brand_color(palette.bg));
    let text_style = Style::default()
        .fg(palette.accent)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let logo_rows = SYMBOL_BRAILLE.len() / SYMBOL_COLS;
    let plain_w = unicode_width::UnicodeWidthStr::width(greeting);
    let fits_side = SYMBOL_COLS + 2 + plain_w <= content_w;
    let block_rows = if fits_side { logo_rows } else { logo_rows + 2 };
    let top_pad = usize::from(area_height).saturating_sub(block_rows) / 2;
    let mut lines = Vec::new();
    for _ in 0..top_pad {
        lines.push(Line::default());
    }
    if fits_side {
        let start_pad = content_w.saturating_sub(SYMBOL_COLS + 2 + plain_w) / 2;
        for row in 0..logo_rows {
            let mut spans = vec![Span::styled(
                format!("{}{}", " ".repeat(start_pad), symbol_glyph_row(row)),
                brand,
            )];
            if row == 1 {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(greeting.to_owned(), text_style));
            }
            lines.push(Line::from(spans));
        }
    } else {
        let logo_pad = content_w.saturating_sub(SYMBOL_COLS) / 2;
        for row in 0..logo_rows {
            let text = format!("{}{}", " ".repeat(logo_pad), symbol_glyph_row(row));
            lines.push(Line::from(Span::styled(text, brand)));
        }
        lines.push(Line::default());
        let pad = content_w.saturating_sub(plain_w) / 2;
        let text = format!("{}{}", " ".repeat(pad), greeting);
        lines.push(Line::from(Span::styled(text, text_style)));
    }
    lines
}

impl crate::state::TuiAppState {
    /// Injects a deterministic greeting (clock edge; render stays pure).
    pub fn refresh_greeting_at(&mut self, hour: u32, year: i64, month: u32, day: u32) {
        let locale = UiLocale::resolve_from_env(&self.prefs.language);
        let config_dir = crate::config::config_dir_from_path(&self.paths.config_path);
        self.greeting = greeting_for(
            &locale,
            Some(&config_dir),
            bucket_for_hour(hour),
            year,
            month,
            day,
        );
        self.greeting_seed = days_from_civil(year, month, day).max(0) as u64;
    }

    /// Refreshes the greeting from local time (runtime tick edge only).
    pub fn refresh_greeting(&mut self) {
        use chrono::Datelike;
        use chrono::Timelike;
        let now = chrono::Local::now();
        self.refresh_greeting_at(now.hour(), now.year() as i64, now.month(), now.day());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_boundaries() {
        assert_eq!(bucket_for_hour(3), DayBucket::Malam);
        assert_eq!(bucket_for_hour(4), DayBucket::Pagi);
        assert_eq!(bucket_for_hour(10), DayBucket::Pagi);
        assert_eq!(bucket_for_hour(11), DayBucket::Siang);
        assert_eq!(bucket_for_hour(14), DayBucket::Siang);
        assert_eq!(bucket_for_hour(15), DayBucket::Sore);
        assert_eq!(bucket_for_hour(18), DayBucket::Sore);
        assert_eq!(bucket_for_hour(19), DayBucket::Malam);
        assert_eq!(bucket_for_hour(0), DayBucket::Malam);
        assert_eq!(bucket_for_hour(23), DayBucket::Malam);
    }

    #[test]
    fn pools_are_large_short_and_original() {
        for locale in [UiLocale::id(), UiLocale::en()] {
            for bucket in DayBucket::ALL {
                let pool = crate::locale::greeting_pool(&locale, None, bucket_key(bucket));
                assert!(
                    pool.len() >= 15,
                    "{locale:?} {bucket:?} pool too small: {}",
                    pool.len()
                );
                for line in &pool {
                    assert!(
                        line.chars().count() <= 60,
                        "too long ({locale:?} {bucket:?}): {line}"
                    );
                    let lower = line.to_lowercase();
                    assert!(!lower.contains("how are things"), "banned signature phrase in {line}");
                    assert!(!lower.contains("how can i help"), "banned signature phrase in {line}");
                }
            }
        }
        let mut all: Vec<String> = [UiLocale::id(), UiLocale::en()]
            .iter()
            .flat_map(|locale| {
                DayBucket::ALL
                    .iter()
                    .flat_map(move |b| crate::locale::greeting_pool(locale, None, bucket_key(*b)))
            })
            .collect();
        let total = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), total, "pools contain duplicates");
    }

    #[test]
    fn selection_is_deterministic_and_rotates_daily() {
        let id = UiLocale::id();
        let a = greeting_for(&id, None, DayBucket::Pagi, 2026, 12, 12);
        assert_eq!(a, greeting_for(&id, None, DayBucket::Pagi, 2026, 12, 12));
        assert!(crate::locale::greeting_pool(&id, None, "pagi").contains(&a));
        let en = greeting_for(&UiLocale::en(), None, DayBucket::Pagi, 2026, 12, 12);
        assert_ne!(a, en, "locales select from different pools");
        // Unknown locale without a file falls back to the English pool.
        assert_eq!(
            en,
            greeting_for(&UiLocale::new("zh"), None, DayBucket::Pagi, 2026, 12, 12)
        );
        let varied: std::collections::BTreeSet<String> = (1..=28)
            .map(|d| greeting_for(&id, None, DayBucket::Siang, 2026, 12, d))
            .collect();
        assert!(varied.len() > 8, "daily rotation should vary: {varied:?}");
    }

    #[test]
    fn symbol_grid_has_notches_and_middle_band() {
        assert_eq!(SYMBOL_COLS, 16);
        assert_eq!(SYMBOL_BRAILLE.len(), 4 * SYMBOL_COLS);
        let top: Vec<char> = symbol_glyph_row(0).chars().collect();
        assert_eq!(top.len(), SYMBOL_COLS);
        // Padded fit: side frame columns are always blank (no edge clipping).
        for col in [0usize, 1, SYMBOL_COLS - 2, SYMBOL_COLS - 1] {
            assert!(
                (0..4).all(|r| SYMBOL_BRAILLE[r * SYMBOL_COLS + col] == 0x2800),
                "frame col {col} must be blank"
            );
        }
        // Top notch: center cell blank in the first glyph row.
        assert_eq!(SYMBOL_BRAILLE[8], 0x2800, "top notch open at col 8");
        // Middle rows are filled through the center pinch.
        assert_ne!(
            SYMBOL_BRAILLE[SYMBOL_COLS + 8],
            0x2800,
            "middle band filled at center"
        );
        assert_ne!(
            SYMBOL_BRAILLE[2 * SYMBOL_COLS + 9],
            0x2800,
            "middle band filled at center"
        );
        // Both lobes present in first/last filled rows (the brand mark
        // arcs are not pixel-symmetric, so this is structural, not exact).
        for row in [0usize, 3] {
            let cells = &SYMBOL_BRAILLE[row * SYMBOL_COLS..(row + 1) * SYMBOL_COLS];
            let left = cells[..SYMBOL_COLS / 2]
                .iter()
                .filter(|c| **c != 0x2800)
                .count();
            let right = cells[SYMBOL_COLS / 2..]
                .iter()
                .filter(|c| **c != 0x2800)
                .count();
            assert!(left >= 2, "left lobe present in row {row}");
            assert!(right >= 2, "right lobe present in row {row}");
        }
    }
}
