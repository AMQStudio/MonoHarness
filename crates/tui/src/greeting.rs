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

/// Brand Paper (flat on-dark fill, sampled from the brand kit).
pub const BRAND_PAPER: (u8, u8, u8) = (0xFA, 0xF9, 0xF6);
/// Brand Carbon (flat on-light fill, sampled from the brand kit).
pub const BRAND_CARBON: (u8, u8, u8) = (0x11, 0x11, 0x11);

/// Braille cells (56x14, 2x4 dots each) rasterized from the
/// official brand-kit SVG silhouette (`mono-symbol-flat-on-dark.svg`)
/// with resvg at 10x supersampling, coverage threshold 0.4. Width-
/// height aspect preserved; each cell is exactly 1 terminal column.
pub const SYMBOL_BRAILLE: [u32; 784] = [
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x28C0, 0x28E0, 0x28E4, 0x28F4, 0x28F6,
    0x28F6, 0x28F6, 0x28E4, 0x28E4, 0x28C0, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2880, 0x28E0, 0x28E4, 0x28F4, 0x28F6,
    0x28F6, 0x28F6, 0x28E4, 0x28C4, 0x2840, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x28E0, 0x28F4, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28E6, 0x28C4, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2880, 0x28E4, 0x28FE, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28F7, 0x28C4, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x28E0, 0x28FE, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28F7, 0x28C4, 0x2800, 0x2800, 0x2800, 0x2800, 0x28C0, 0x28F4, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28F7,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x28E0, 0x28FE, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28F7, 0x28C4,
    0x28E0, 0x28FE, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x28F4, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2880, 0x28FE, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x28FC, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x28B8, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x283F, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x281F, 0x2801, 0x2800, 0x2800,
    0x2839, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x287F, 0x280B, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2808, 0x283B, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x28B9, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x287F, 0x280B, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2808, 0x283B, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x28BB, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x287F, 0x280B, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2808, 0x283B, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x287F,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2819, 0x283F,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x287F, 0x281F, 0x2809, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2819, 0x283B, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF,
    0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x28FF, 0x287F, 0x280B, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2809, 0x2819, 0x281B,
    0x280B, 0x2809, 0x2801, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800, 0x2800,
    0x2800, 0x2800, 0x2800, 0x2809, 0x2819, 0x281B, 0x283B, 0x283F, 0x283F, 0x281F, 0x281B, 0x280B,
    0x2801, 0x2800, 0x2800, 0x2800,
];

/// Symbol width in terminal columns.
pub const SYMBOL_COLS: usize = 56;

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

/// The greeting pool for a bucket.
#[must_use]
pub const fn pool_for(bucket: DayBucket) -> &'static [&'static str] {
    match bucket {
        DayBucket::Pagi => PAGI,
        DayBucket::Siang => SIANG,
        DayBucket::Sore => SORE,
        DayBucket::Malam => MALAM,
    }
}

/// Deterministic greeting for `bucket` on a calendar date: the same
/// Deterministic greeting for `bucket` on a calendar date: the same
/// phrase all day within the bucket, rotating daily. No RNG.
#[must_use]
pub fn greeting_for(bucket: DayBucket, year: i64, month: u32, day: u32) -> &'static str {
    let pool = pool_for(bucket);
    let days = days_from_civil(year, month, day).max(0) as u64;
    let seed = days ^ (bucket as u64).wrapping_mul(0x2545_F491_4F6C_DD1D);
    let mixed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    pool[(mixed % pool.len() as u64) as usize]
}

/// Indonesian morning greetings (04:00-10:59).
pub const PAGI: &[&str] = &[
    "Pagi! Tidurmu nyenyak semalam?",
    "Sudah sarapan belum?",
    "Pagi, kamu kelihatan siap menghadapi dunia hari ini.",
    "Sepagi ini? Ada sesuatu yang menarik?",
    "Selamat pagi! Semoga hari ini lebih baik dari kemarin.",
    "Baru bangun atau belum tidur?",
    "Pagi! Apa yang pertama kali terlintas di pikiranmu?",
    "Sudah siap menghadapi hari ini?",
    "Pagi. Jangan lupa menikmati harimu juga.",
    "Hei, senang bertemu denganmu pagi ini.",
    "Ada yang kamu nantikan hari ini?",
    "Pagi! Masih mengantuk, ya?",
    "Hari baru lagi. Cepat juga, ya?",
    "Pagi! Semoga kamu punya cukup energi hari ini.",
    "Apa kabar? Kita mulai hari ini dengan apa?",
    "Pagi. Tidak harus produktif setiap saat, kok.",
];

/// Indonesian afternoon greetings (11:00-14:59).
pub const SIANG: &[&str] = &[
    "Sudah makan siang belum?",
    "Hei, bagaimana harimu sejauh ini?",
    "Sibuk sekali hari ini?",
    "Siang! Semuanya berjalan sesuai rencana?",
    "Tidak istirahat dulu?",
    "Ada sesuatu yang mengganggu pikiranmu?",
    "Siang! Senang kamu mampir.",
    "Bagaimana energimu hari ini?",
    "Lagi serius atau cuma ingin ngobrol?",
    "Hei, jangan lupa minum air.",
    "Ada kejadian menarik hari ini?",
    "Sudah separuh hari. Masih semangat?",
    "Siang! Kamu sedang mengerjakan apa?",
    "Ada kabar baik yang ingin kamu ceritakan?",
    "Hari ini terasa panjang atau justru terlalu cepat?",
    "Hei! Apa yang membawamu ke sini?",
];

/// Indonesian late afternoon greetings (15:00-18:59).
pub const SORE: &[&str] = &[
    "Sudah sore saja. Bagaimana harimu?",
    "Capek nggak hari ini?",
    "Sore! Ada cerita yang ingin kamu bagikan?",
    "Hei, sudah sempat istirahat?",
    "Hari ini menyenangkan atau melelahkan?",
    "Sore! Apa yang masih kamu pikirkan?",
    "Ada rencana menarik nanti malam?",
    "Waktu berjalan cepat sekali, ya?",
    "Sore. Semoga hari ini memperlakukanmu dengan baik.",
    "Sudah melakukan sesuatu yang kamu sukai hari ini?",
    "Hei, bagaimana keadaanmu sekarang?",
    "Sore! Masih sibuk rupanya?",
    "Ada sesuatu yang membuatmu tersenyum hari ini?",
    "Sudah hampir malam. Mau ngobrol sebentar?",
    "Sore! Jangan terlalu keras pada dirimu sendiri.",
    "Kalau boleh tahu, apa bagian terbaik dari harimu?",
];

/// Indonesian evening greetings (19:00-03:59).
pub const MALAM: &[&str] = &[
    "Belum istirahat?",
    "Malam! Masih banyak yang dipikirkan?",
    "Sudah malam. Kamu nggak capek?",
    "Hei, bagaimana harimu tadi?",
    "Belum mengantuk, rupanya.",
    "Ada yang membuatmu sulit tidur?",
    "Malam-malam begini biasanya banyak ide muncul, ya?",
    "Hari yang panjang?",
    "Ada sesuatu yang ingin kamu ceritakan sebelum tidur?",
    "Hei, masih terjaga?",
    "Malam. Apa yang sedang memenuhi pikiranmu?",
    "Lagi mengejar sesuatu atau sekadar menikmati malam?",
    "Besok masih ada waktu, lho.",
    "Malam! Kamu datang membawa pertanyaan apa kali ini?",
    "Sudah cukup beristirahat hari ini?",
    "Entah kenapa, malam selalu punya ruang untuk berpikir.",
];

/// Minimum feed width for the hero (below this the welcome block renders).
pub const HERO_MIN_WIDTH: u16 = 60;
/// Minimum feed height for the hero.
pub const HERO_MIN_HEIGHT: u16 = 16;

/// Whether the hero may render for this feed size + greeting state.
#[must_use]
pub fn hero_visible(greeting: &str, feed_width: u16, feed_height: u16) -> bool {
    !greeting.is_empty() && feed_width >= HERO_MIN_WIDTH && feed_height >= HERO_MIN_HEIGHT
}

/// Rows occupied by the hero block (glyphs + blank + greeting + chips).
#[must_use]
pub const fn hero_block_rows(chips_len: usize) -> usize {
    16 + chips_len
}

/// First rendered row of the chip lines within the hero block.
#[must_use]
pub fn hero_chip_first_row(area_height: u16, chips_len: usize) -> usize {
    let top_pad = usize::from(area_height).saturating_sub(hero_block_rows(chips_len)) / 2;
    top_pad + 16
}

/// Hero lines: vertically centered symbol + greeting + concierge chips
/// (one `[n] label` line per chip) within `area_height`.
#[must_use]
pub fn hero_lines(
    greeting: &str,
    chips: &[String],
    content_w: usize,
    area_height: u16,
    palette: &crate::theme::ThemePalette,
) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::Style;
    use ratatui::text::{Line, Span};
    let block_rows = hero_block_rows(chips.len());
    let top_pad = usize::from(area_height).saturating_sub(block_rows) / 2;
    let mut lines = Vec::new();
    for _ in 0..top_pad {
        lines.push(Line::default());
    }
    let brand = Style::default().fg(brand_color(palette.bg));
    let sym_pad = content_w.saturating_sub(SYMBOL_COLS) / 2;
    for pair in 0..14 {
        let text = format!("{}{}", " ".repeat(sym_pad), symbol_glyph_row(pair));
        lines.push(Line::from(Span::styled(text, brand)));
    }
    lines.push(Line::default());
    let text_w = unicode_width::UnicodeWidthStr::width(greeting);
    let greet_pad = content_w.saturating_sub(text_w) / 2;
    let style = Style::default()
        .fg(palette.accent)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let text = format!("{}{}", " ".repeat(greet_pad), greeting);
    lines.push(Line::from(Span::styled(text, style)));
    for (idx, label) in chips.iter().enumerate() {
        let chip_text = format!("[{}] {}", idx + 1, label);
        let chip_w = unicode_width::UnicodeWidthStr::width(chip_text.as_str());
        let chip_pad = content_w.saturating_sub(chip_w) / 2;
        lines.push(Line::from(vec![
            Span::styled(" ".repeat(chip_pad), Style::default()),
            Span::styled(
                format!("[{}] ", idx + 1),
                Style::default().fg(palette.accent),
            ),
            Span::styled(
                truncate_width(label, content_w.saturating_sub(chip_pad + 3)),
                Style::default().fg(palette.fg),
            ),
        ]));
    }
    lines
}

/// Truncates `s` to at most `max_w` terminal columns.
fn truncate_width(s: &str, max_w: usize) -> String {
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > max_w {
            break;
        }
        w += cw;
        out.push(ch);
    }
    out
}

impl crate::state::TuiAppState {
    /// Injects a deterministic greeting (clock edge; render stays pure).
    pub fn refresh_greeting_at(&mut self, hour: u32, year: i64, month: u32, day: u32) {
        self.greeting = greeting_for(bucket_for_hour(hour), year, month, day).to_owned();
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
    fn pools_are_large_short_and_claude_free() {
        for bucket in DayBucket::ALL {
            let pool = pool_for(bucket);
            assert!(
                pool.len() >= 15,
                "{bucket:?} pool too small: {}",
                pool.len()
            );
            for line in pool {
                assert!(line.chars().count() <= 60, "too long ({bucket:?}): {line}");
                let lower = line.to_lowercase();
                assert!(!lower.contains("how are things"), "Claude-ism in {line}");
                assert!(!lower.contains("how can i help"), "Claude-ism in {line}");
            }
        }
        let mut all: Vec<&str> = DayBucket::ALL
            .iter()
            .flat_map(|b| pool_for(*b).iter().copied())
            .collect();
        let total = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), total, "pools contain duplicates");
    }

    #[test]
    fn selection_is_deterministic_and_rotates_daily() {
        let a = greeting_for(DayBucket::Pagi, 2026, 12, 12);
        assert_eq!(a, greeting_for(DayBucket::Pagi, 2026, 12, 12));
        assert!(pool_for(DayBucket::Pagi).contains(&a));
        let varied: std::collections::BTreeSet<&str> = (1..=28)
            .map(|d| greeting_for(DayBucket::Siang, 2026, 12, d))
            .collect();
        assert!(varied.len() > 8, "daily rotation should vary: {varied:?}");
    }

    #[test]
    fn symbol_grid_has_notches_and_middle_band() {
        assert_eq!(SYMBOL_COLS, 56);
        assert_eq!(SYMBOL_BRAILLE.len(), 14 * SYMBOL_COLS);
        let top: Vec<char> = symbol_glyph_row(0).chars().collect();
        assert_eq!(top.len(), SYMBOL_COLS);
        // Top notch: center cells blank in the first glyph row.
        assert_eq!(SYMBOL_BRAILLE[33], 0x2800, "top notch open at col 33");
        assert_eq!(SYMBOL_BRAILLE[34], 0x2800, "top notch open at col 34");
        // Middle rows are filled through the center pinch.
        assert_ne!(
            SYMBOL_BRAILLE[7 * SYMBOL_COLS + 28],
            0x2800,
            "middle band filled at center"
        );
        assert_ne!(
            SYMBOL_BRAILLE[6 * SYMBOL_COLS + 27],
            0x2800,
            "middle band filled at center"
        );
        // Both lobes present in top and bottom rows (the brand SVG arcs
        // are not pixel-symmetric, so this is structural, not exact).
        for row in [0usize, 13] {
            let cells = &SYMBOL_BRAILLE[row * SYMBOL_COLS..(row + 1) * SYMBOL_COLS];
            let left = cells[..SYMBOL_COLS / 2]
                .iter()
                .filter(|c| **c != 0x2800)
                .count();
            let right = cells[SYMBOL_COLS / 2..]
                .iter()
                .filter(|c| **c != 0x2800)
                .count();
            assert!(left >= 3, "left lobe present in row {row}");
            assert!(right >= 3, "right lobe present in row {row}");
        }
    }
}
