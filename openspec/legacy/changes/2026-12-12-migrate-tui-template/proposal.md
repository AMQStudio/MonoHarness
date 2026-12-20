# Proposal: `migrate-tui-template`

## Why

The `crates/tui` sidebar currently appears/disappears discontinuously, has no
pointer-edge reveal, and its default `Terminal` theme relies on `Color::Reset`
without ever asking the terminal what its foreground/background actually are.
The A3S-Lab TUI framework (TEA + Taffy flexbox, incremental rendering,
`Transition`/`Easing` animation) is the template for the smooth sidebar UX this
change delivers: frame-stepped sidebar transitions, hover edge-reveal as an
overlay, and a terminal-following default palette — without changing any
user-visible chat, composer, attachment, approval, settings, pairing, or log
behavior.

## What Changes

- **Adopt `a3s-tui = "=0.2.0"` as a normal crates.io dependency** of
  `monoharness-tui` (pinned exactly; no upstream source is vendored or copied
  into this repository). Its `animation::Transition`/`Easing` drives the
  sidebar width animation and its `terminal_profile` detection gates the
  terminal-color query. Pinned upstream commit:
  `02c94d35edd0d9a5a7415d36161a1970a70b577d` (`v0.2.0`).
- **Sidebar toggle:** `Ctrl+Left` toggles the pinned sidebar in addition to the
  existing `Ctrl+B`; toggling never loses composer text/cursor or keyboard
  focus. Default visibility is unchanged (`SidebarMode::Closed`).
- **Edge reveal:** moving the pointer into the leftmost 2 columns auto-reveals
  the sidebar as an overlay while unpinned; moving away hides it again.
  Hover reveal never steals keyboard focus and is suppressed while a modal
  overlay is open.
- **Smooth animation:** pinned sidebar width and hover overlay width transition
  with easing over ~160 ms (Full motion), frame-stepped from the runtime loop;
  `Reduced` shortens it and `Off` snaps instantly. Pinned = push layout,
  hover = overlay layout (see design).
- **Terminal-following default theme:** at startup the TUI queries terminal
  foreground/background via OSC 10/11 (100 ms timeout, `COLORFGBG` then the
  ANSI `Terminal` preset as fallbacks). When a color is answered, the default
  `Terminal` palette takes its `bg`/`fg` from the terminal itself; every other
  token stays ANSI. No new config key; existing `/settings -> Appearance`
  presets are untouched.
- **Preservation:** serve-socket hosting (`mono tui` boots serve), composer,
  attachments (including the PDF/workspace plugin gate message), plugin
  sidebar content/status dots, approvals, settings, pairing, and the log
  overlay keep their current behavior and gateway protocol. No changes
  outside `crates/tui` (plus `Cargo.lock`).

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `interactive-tui`: sidebar toggle gains `Ctrl+Left`; sidebar open/close is
  animated; the default `Terminal` theme follows queried terminal colors with
  defined fallbacks.
- `tui-mouse-and-scrolling`: pointer edge (leftmost 2 columns) hover-reveals
  the unpinned sidebar as an overlay without stealing keyboard focus, and is
  suppressed under modal overlays.

## Impact

- **Crates:** `crates/tui` only (`Cargo.toml` gains pinned `a3s-tui`, `Cargo.lock`
  gains its dependency closure). `cargo-deny` (`deny.toml` allows `MIT`) must
  accept `a3s-tui`; if it denies the crate the change stops rather than
  working around policy.
- **License caveat (recorded):** upstream declares MIT in `Cargo.toml`, the
  crates.io `0.2.0` metadata, and its README badge, but ships no `LICENSE`
  text file in git or in the crates.io package. Consumption is therefore
  dependency-only: no upstream code is copied or vendored into this Apache-2.0
  repository. Owner decision recorded at implementation time (option A).
- **Behavior risks:** `Ctrl+Left` previously moved the composer cursor left;
  it now toggles the sidebar (plain `Left` still moves). Hover overlay covers
  the left 30 columns of the chat while revealed; keyboard input remains
  routed to the composer throughout.
