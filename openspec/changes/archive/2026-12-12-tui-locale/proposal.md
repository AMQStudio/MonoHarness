# Proposal: `tui-locale`

## Why
User-facing TUI text says "gateway"/"runtime" in places. The subject is
plain "Mono" with everyday verbs, and language follows the user's
locale (`auto` default detects, `id`/`en` override, fallback English).

## What Changes
- New `crates/tui/src/locale.rs`: `LanguageSetting` (Auto|Id|En),
  `UiLocale::resolve` (LC_ALL > LC_MESSAGES > LANG), `UiStrings`
  catalog (both locales compile-complete).
- Pref `language` on `TuiPreferences` (schema-facing, Theme & Layout).
- Wiring (phase 1 sites): conv toasts/explain error, render boot hint,
  runtime attached/offline/owner-gone strings, doctor lock strings.
  Client-layer errors become plain-English Mono-subject (unlocalized).

## Impact
- Capability: `interactive-tui`. No gateway/protocol changes.
- Amendment 13 part 2 (remaining sites) not yet received; phase 1
  covers the catalog + listed batch.
