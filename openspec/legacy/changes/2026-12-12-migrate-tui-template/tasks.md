# Tasks — `migrate-tui-template`

## 1. Phase 0 — license/stack gate

- [x] 1.1 Inspect A3S-Lab/TUI upstream (README, Cargo.toml, git tree, crates.io 0.2.0): no LICENSE text file; MIT declared in Cargo.toml, crates.io metadata, and README badge. Pinned upstream commit `02c94d35edd0d9a5a7415d36161a1970a70b577d`.
- [x] 1.2 Owner decision via orchestration ask: dependency-only use of crates.io `a3s-tui = "=0.2.0"`, no vendoring/copying; caveat recorded in design.md.

## 2. Phase 1 — OpenSpec change

- [x] 2.1 Create proposal.md, design.md, specs deltas (`interactive-tui`, `tui-mouse-and-scrolling`), and this tasks.md under `openspec/changes/migrate-tui-template/`.
- [x] 2.2 `openspec validate migrate-tui-template --strict` passes before implementation edits.

## 3. Baseline

- [x] 3.1 Record pre-migration `bash scripts/lowres-cargo.sh test -p monoharness-tui` baseline, including the known pre-existing `tui_attach::plugin_autostarts_logs_stderr_and_recovers_after_a_crash` failure.

## 4. Phase 3 — implementation (crates/tui only)

- [x] 4.1 Add pinned `a3s-tui = "=0.2.0"` (no default features) to `crates/tui/Cargo.toml`; `cargo deny check licenses` accepts it (MIT already allowed) or stop and report.
- [x] 4.2 New `sidebar_anim.rs` on a3s `Transition`/`Easing`: 160 ms Full / 80 ms Reduced / instant Off, fraction→width mapping, resize-safe.
- [x] 4.3 Wire state: pinned toggle via `Ctrl+Left` alias (keep `Ctrl+B`), hover flag from pointer motion (left-edge reveal, away hides, suppressed under modals, never touches focus), runtime 16 ms frame tick advances animation and forces redraw while animating.
- [x] 4.4 Render: pinned = animated push layout; hover = animated overlay drawn after the main pane with identical hit regions; preserve all other surfaces (composer/attachments gate, plugins, approvals, settings, pairing, log).
- [x] 4.5 New `terminal_theme.rs`: a3s `TerminalProfile`-gated OSC 10/11 query (100 ms, temp raw termios via rustix), `COLORFGBG` fallback, parser + mapping unit tests; `ThemePalette::for_preset_with_terminal` overrides only `Terminal` preset `bg`/`fg` from queried values, other tokens ANSI.

## 5. Verification

- [x] 5.1 `bash scripts/lowres-cargo.sh test -p monoharness-tui` passes with no regressions vs baseline (known `tui_attach` failure compared explicitly).
- [x] 5.2 `bash scripts/lowres-cargo.sh clippy -p monoharness-tui --all-targets -- -D warnings` clean.
- [x] 5.3 PTY smoke (script/tmux capture): toggle animation frames, edge hover reveal/hide, hidden state restoring composer content/cursor; captures saved under `crates/tui/` test artifacts.
- [x] 5.4 Commit on worker branch (`docs(openspec): propose migrate-tui-template`, then `feat(tui): migrate rendering to A3S-Lab template with smooth sidebar`); no merge/push. — DONE by worker (`5147185c`, `f0162f22`); coordinator merged to main (`63d382d7`) and re-verified (65 passed, 1 pre-existing `settings_labels` failure unchanged from baseline).
