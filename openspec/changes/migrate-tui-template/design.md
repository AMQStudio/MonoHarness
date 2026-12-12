# Design: `migrate-tui-template`

## Context

`crates/tui` (~36k LOC) renders with Ratatui into a `Buffer`, recording
hit geometry (`HitRegions`/`HitMap`) that the mouse handlers in `state.rs`
consume. The sidebar is a 30-column push split gated by
`state.sidebar_visible(width)` (`SidebarMode::{Closed` default`, Open, Auto}`,
`MIN_SIDEBAR_COLS = 80`); `Ctrl+B` toggles it via the rebindable action table
(`ui.sidebar`). The runtime loop (`runtime.rs`) polls crossterm events on a
thread, draws on `needs_redraw || effects.is_running() || state.is_busy()`,
and ticks housekeeping every 80 ms. The default theme is
`ThemePreset::Terminal` (ANSI + `Color::Reset` canvas) selected in
`/settings -> Appearance`.

A3S-Lab/TUI (`a3s-tui` 0.2.0, upstream commit
`02c94d35edd0d9a5a7415d36161a1970a70b577d`) is a TEA framework: `ElementModel`
+ Taffy flexbox elements + its own `Grid`/`Color` render types, crossterm
0.28 events, plus pure modules `animation` (`Transition`, `Easing`,
`FrameAnimation`) and `terminal_profile` (env/tty detection, no OSC color
query). Context7 has no `a3s-tui` entry; the published crates.io source was
read to confirm the API.

## License gate (Phase 0, resolved)

- Upstream has **no `LICENSE` file** in the git tree or the crates.io package;
  GitHub's license API returns `null`/404.
- Three consistent MIT declarations exist: `Cargo.toml` `license = "MIT"`,
  crates.io `version.license = "MIT"` for 0.2.0, and the README MIT badge
  (linking the missing file).
- Owner decision (option A): **dependency-only use** of crates.io
  `a3s-tui = "=0.2.0"` — no source copied or vendored into this Apache-2.0
  repo — with this caveat recorded here. `deny.toml` already allows `MIT`;
  `cargo deny check licenses` must pass, otherwise stop and report.
- Consumption: `default-features = false` (no comrak/syntect markdown stack);
  only `a3s_tui::animation::{Transition, Easing}` and
  `a3s_tui::terminal_profile::TerminalProfile` are used. a3s-tui's crossterm
  0.28 coexists with the crate's crossterm 0.29; no a3s crossterm types cross
  the boundary.

## Goals / Non-Goals

**Goals:**
- Smooth sidebar: `Ctrl+Left` (plus existing `Ctrl+B`) pinned toggle, left-edge
  hover overlay reveal, eased ~160 ms frame-stepped width transitions,
  resize-safe, composer text/cursor/focus never disturbed.
- Terminal-following default theme via a bounded OSC 10/11 startup query with
  `COLORFGBG` and ANSI-preset fallbacks; no new config surface.
- Preserve every existing behavior and the gateway socket protocol; changes
  confined to `crates/tui` + `Cargo.lock`.

**Non-Goals:**
- Rewriting all views (settings 8-tab, wizard, governance, catalog, log,
  pairing) as a3s-tui TEA element trees. Those surfaces are pinned by the
  `tui-*` specs and contract tests around Ratatui `Buffer` + recorded hit
  geometry; a big-bang element rewrite would put preserved behavior at risk
  for no user-visible gain in this change. The rendering *internals* adopted
  here are the sidebar layout/animation and the theme resolution — the two
  surfaces this change exists to fix. A full TEA migration can be proposed
  separately once the sidebar/theme seams are stable.
- A theme override setting for the OSC query (follow-terminal is the default;
  existing presets remain the override surface).
- Changes to gateway/CLI APIs or any crate outside `crates/tui`.

## Decisions

### D1. Sidebar animation state lives on `TuiAppState`, driven by a3s `Transition`

New `crates/tui/src/sidebar_anim.rs`: `SidebarAnimator` wraps
`a3s_tui::animation::Transition` over a 0.0–1.0 "openness" fraction plus a
target (pinned-open fraction from prefs/visibility, or hover). `show()`/
`hide()` call `animate_to(target, duration, Easing::EaseOut)`; duration comes
from `MotionMode` (Full 160 ms, Reduced 80 ms, Off = `set` instantly).
`tick()` advances the transition; `width_cols(target_width)` =
`round(fraction * target_width)` clamped to `[0, target_width]`.

The animator is advanced from the runtime loop: a dedicated 16 ms frame tick
in the `select!` (separate from the 80 ms housekeeping tick so toast/interaction
cadence is unchanged) calls `state.tick_sidebar_animation()`, which ticks the
transition and requests redraw while animating. The draw condition gains
`|| state.sidebar_animating()`. Rendering stays a pure function of state:
`render_to_buffer` computes the sidebar width from the current fraction, so
headless `TestBackend` tests are deterministic (fraction is whatever the last
tick set; tests use `set`/completed transitions).

Resize safety: the fraction is width-independent; on `Event::Resize` the
fraction is kept and the pixel width re-derives from the new viewport (and
snap-completes if the sidebar becomes ineligible, e.g. width below
`MIN_SIDEBAR_COLS` forces fraction 0).

Below 4 px wide the sidebar is not drawn (avoids a 1–3 column sliver of
clipped glyphs mid-animation); the main pane always keeps
`Constraint::Min(20)`.

### D2. Pinned = push, hover = overlay

- **Pinned** (`SidebarMode::Open`, or `Auto` at `>= 120` cols): today's push
  layout, but the sidebar column is the animated width `0..=30` and the main
  pane takes the remainder. The composer therefore glides continuously —
  it never jumps discretely — and its text/cursor are untouched (layout only).
- **Hover** (unpinned, pointer in the leftmost 2 columns): overlay layout.
  The main pane keeps the full width (chat and composer do not reflow), and
  the sidebar is drawn on top of the left `animated_width` columns after the
  main pane, recording the same hit regions. Moving the pointer to
  `column >= SIDEBAR_WIDTH + 2` hides it (animated reverse). Hover is
  suppressed while any blocking overlay is open (modal isolation spec) and
  when the viewport is below `MIN_SIDEBAR_COLS`.

Rationale: hover is transient and pointer-driven; pushing on every edge
crossing would reflow the chat under the user's cursor. Pinned is durable
user intent, so the existing push contract (and every spec/test written
against it) is preserved, merely animated.

Default visibility is unchanged: `SidebarMode::Closed` remains the default
(starts hidden), per `interactive-tui`. `Ctrl+Left` is added beside `Ctrl+B`
as a hard-coded alias in `global_key` (both call the same toggle); plain
`Left` in the composer is unchanged, `Ctrl+Left` no longer moves the cursor.

### D3. Hover never steals keyboard focus

Hover state is render-only (`hover_revealed: bool` on the animator side of
state): it changes the fraction target and nothing else. No `FocusScope`,
composer, or overlay-stack mutation happens on pointer motion. Mouse events
continue through the existing `handle_mouse_event` dispatch; `Moved` events
only update the hover flag (and request redraw when the flag/animation
changes). Clicks/wheel inside the hovered sidebar hit the recorded sidebar
regions exactly as when pinned; clicks elsewhere behave as today.

### D4. Theme follows terminal: bounded OSC 10/11 query + fallbacks

New `crates/tui/src/terminal_theme.rs`:

1. Gate: `a3s_tui::terminal_profile::TerminalProfile::detect()` must report a
   terminal stdout; `NO_COLOR` short-circuits to the existing preset path.
2. Query (unix, before the event thread spawns and before raw mode): write
   `ESC ] 10 ; ? BEL` and `ESC ] 11 ; ? BEL` to stdout, poll stdin for up to
   100 ms total using a temporary raw termios (rustix `termios`+`poll`),
   parse `rgb:RR/GG/BB` replies (1–4 hex digits per component, OSC … ST/BEL
   terminated), restore termios. Any failure/timeout/partial reply → `None`
   per color.
3. Fallback per missing color: `COLORFGBG` (`fg;bg` ANSI indices, xterm
   convention) mapped through the 16-color ANSI table; then the built-in
   `Terminal` preset (`Color::Reset` + ANSI named colors).

Resolution: `ThemePalette::for_preset_with_terminal(preset, queried)` starts
from `for_preset(preset)` and, only for `ThemePreset::Terminal`, overrides
`bg` with the queried background and `fg` with the queried foreground.
All other tokens remain the ANSI `Terminal` palette — nothing is hard-coded
RGB. Luminance of the queried `bg` picks `DarkGray` vs `Gray` for
`dim`/`muted`/`separator` so secondary text stays legible on light
terminals (the only luminance-derived choice; the colors themselves are
ANSI).

`TuiAppState` gains `terminal_colors: Option` carrying `foreground`/`background` as `(u8, u8, u8)`, defaulting to
`None`; `render_to_buffer` resolves the palette through it. The startup
query runs once in `runtime.rs`; tests construct states directly and never
touch a tty.

### D5. Hint text

Composer/status hints that say `Ctrl+B sidebar` gain `Ctrl+Left` where space
allows; the action-table help entry keeps `ctrl+b` as the rebindable primary
and `Ctrl_Left` is documented as a fixed alias alongside it.

## Risks

- **Full TEA rewrite deferred** (see Non-Goals): the framework's element
  renderer is not adopted for chat/settings surfaces in this change.
- a3s-tui pulls crossterm 0.28 + taffy 0.7 alongside crossterm 0.29/ratatui;
  binary size grows, types stay separated.
- OSC replies inside tmux/screen may be swallowed (multiplexer passthrough);
  the 100 ms bound + fallbacks keep startup latency bounded and behavior
  identical to today when unanswered.
- `Transition` is `Instant`-based: unit tests assert target/width mapping
  and completion after real elapsed time, not frame-by-frame determinism.