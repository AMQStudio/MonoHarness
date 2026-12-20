# Design: `tui-greeting-hero`

## Context

Empty-chat rendering lives in `render.rs` (`rendered_lines.is_empty()`
branch): a welcome header/subtitle/tips block with seasonal padding.
The Mono symbol (`assets/Mono_Brand_Kit/02_Logo/SVG/mono-symbol-*`,
viewBox 179x97) is a horizontal infinity-like blob: two rounded lobes
with top and bottom center notches. Flat on-dark fill is Paper
`#FAF9F6`; the gradient variant runs silver `#E5E3DE` -> `#7B7A79`;
brand board tokens already exist in `theme.rs` (CARBON/PAPER).

Amendment 10b supersedes the original glyph invention: render the
official symbol, sampled brand colors allowed as the single hard-coded
palette exception, and ship many greetings (>= 15 per bucket).

## Decisions

### D1. Glyph rendition of the official symbol

Braille 56x14 grid rasterized from the official SVG silhouette with resvg (10x supersampling, coverage threshold 0.4); constants committed, generator not in tree:
left lobe, center pinch with top/bottom notches, right lobe), encoded
as per-row bitmasks indexed by column. Each pair of sub-rows renders
as `█`/`▀`/`▄`/space — strictly 1 column per glyph. Brand color:
Paper on dark terminal backgrounds, Carbon on light ones, chosen via
the existing `is_light_color(palette.bg)` luminance check (which
already consumes the OSC-queried terminal background when present).
Flat variants are used rather than the gradient (gradient stops are
near-identical silvers; flat is the legible terminal choice).

### D2. Greeting pools and deterministic selection

`greeting.rs` (new) holds named `const` pools `PAGI`, `SIANG`,
`SORE`, `MALAM`, each >= 15 Indonesian entries, every entry <= 60
characters, Mono-voiced (warm, playful, short; no Claude-derived
lines). `bucket_for_hour` maps 4-10/11-14/15-18/else to buckets.
Selection: `index = (days_from_civil(y, m, d) ^ bucket_seed) mod len`
— stable within a day, rotates daily, zero RNG. State carries the
resolved string (`TuiAppState.greeting`), refreshed by the runtime
tick through `refresh_greeting_at(hour, y, m, d)`; production glue
reads `chrono::Local::now()` at that edge only. Render never reads
the clock.

### D3. Placement and fallbacks

The hero replaces the welcome block only when the active timeline is
empty (the existing `rendered_lines.is_empty()` branch) AND the feed
is at least 24 columns wide and 10 rows tall; otherwise the existing
welcome rendering is used unchanged. The block is vertically centered
in the feed area (logo 4 rows + 1 blank + greeting 1 row); below-the-
hero composer/status rendering is untouched, and sidebar state does
not affect centering (the feed rect already excludes the sidebar).

## Risks

- Hand-derived glyph grid is an approximation; it is covered by a
  shape test asserting the notch/pinch structure rather than pixels.
- `chrono` adds a clock dependency to the TUI crate (already present
  transitively in the workspace lockfile at 0.4.45).
