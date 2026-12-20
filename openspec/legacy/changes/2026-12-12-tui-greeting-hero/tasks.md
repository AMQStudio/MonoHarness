# Tasks — `tui-greeting-hero` (Amendment 10 + 10b)

## 1. OpenSpec

- [x] 1.1 proposal.md, design.md (brand-kit provenance, sampled hex), specs delta (`interactive-tui`), tasks.md.
- [x] 1.2 `openspec validate tui-greeting-hero --strict` passes before code edits.

## 2. Greeting engine + logo data

- [x] 2.1 `greeting.rs`: bucket mapping, >=15-entry pools per bucket (<=60 chars each, no Claude lines), date-hash selection, `refresh_greeting_at` state injection; unit tests for boundaries/determinism/pool sizes.
- [x] 2.2 Symbol glyph grid (16x4 half-blocks from official silhouette) + brand Paper/Carbon constants; shape test (notch/pinch structure, 1-cell glyphs only).

## 3. Rendering integration

- [x] 3.1 Hero in the empty-timeline branch of `render_main_pane` (centered, luminance-chosen brand color), width/height thresholds with welcome fallback; runtime tick refreshes `state.greeting` via chrono local time at the edge.
- [x] 3.2 Tests: hero only when timeline empty, hidden below thresholds, gone after first message, offline welcome preserved when hero inapplicable.

## 4. Verification

- [x] 4.1 Full `monoharness-tui` test + clippy vs baselines (only pre-existing `settings_labels` failure).
- [x] 4.2 PTY smoke: fresh boot capture shows logo+greeting centered; send first message -> hero gone. Keep all prior assertions.
- [x] 4.3 Commit `feat(tui): centered Mono greeting hero for new chats`. No merge/push.
