# Proposal: `tui-greeting-hero`

## Why

A fresh chat opens on a bare welcome block. Owner wants a distinctly-Mono
centered hero on empty new chats: the official brand symbol rendered in
terminal glyphs, over an Indonesian time-of-day greeting in Mono's own
voice — with many rotating variants, never a Claude copy.

## What Changes

- **Hero on empty chats only:** when the active chat has no timeline
  items, the feed area shows a vertically centered block: the official
  Mono symbol (brand-kit `02_Logo` flat variant) approximated with
  1-cell-wide braille glyphs (56x14), then one greeting line. The hero
  disappears completely once the first message exists and never shows
  on reopened non-empty chats. Below the documented width/height
  thresholds the existing welcome block renders instead of clipping.
- **Brand colors:** the mark uses the one allowed hard-coded brand
  palette exception — Paper `#FAF9F6` on dark terminals, Carbon
  `#111111` on light terminals (chosen by terminal bg luminance from
  the existing theme detection). All surrounding text follows the
  terminal theme. No PNG/SVG data is embedded; the rendition is glyph
  geometry in code derived from the official mark's shape.
- **Greeting engine:** deterministic local-time buckets
  (pagi 04:00-10:59, siang 11:00-14:59, sore 15:00-18:59,
  malam 19:00-03:59) with at least 15 Indonesian greetings per bucket
  (each <= 60 chars), selected by calendar-date hash — same phrase all
  day, no RNG, no flicker. The clock is injected into state
  (`refresh_greeting_at(hour, date)`), never read ambiently in render.
- **Motion:** static; no entrance animation in this change.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `interactive-tui`: empty-chat welcome gains the centered logo+greeting
  hero (welcome block remains the narrow/fallback rendering).

## Impact

- **Crates:** `crates/tui` only, plus a `chrono` dependency (already in
  the lockfile transitively) for local-time reading at the runtime
  edge. Brand-kit assets are referenced as provenance only; no binary
  asset data enters the TUI binary.
