# Design: Web waiting status, concierge tooltip, inherited model label

## Context

Diagnosis at base commit `9bd261d0`:

- The web store creates a pending assistant placeholder on send and already
  handles `reasoning`, `tool_call`, `tool_result`, `delta`, `error`, and
  `done` events; cancel aborts the stream and the `finally` block clears
  `pending`. `ThinkingTimeline` renders a ticking headline ("Thinking 3s")
  plus `ContinuumLoader` while running.
- Provider SSE folders in `crates/reason/src/model/sse.rs` forward only
  visible text; provider reasoning deltas are dropped and the gateway draft
  preview is scoped to the TUI place. Publishing raw provider reasoning to
  the web is a contract decision for a separate change; this change limits
  itself to presenting the existing waiting state and the existing
  reasoning channel.
- `FooterButton` renders every `hint` as a `kbd` chip. Short hints are
  shortcuts ("Ctrl+K"); the concierge hint is a full sentence, so it wraps
  inside the narrow chip (the reported screenshot).
- `/api/providers` already returns `current: { provider, model }`; the web
  client discards `current.model`, the store turns the first listed model
  into `composerModel`, and `ModelSelect` labels its empty option
  "Auto" unconditionally.

## Decisions

### Waiting status presentation (`ThinkingTimeline`)

- `ContinuumLoader` dots grow (6px → 8px) with a stronger opacity pulse;
  transform/opacity only, still disabled under reduced motion.
- While running, the headline uses foreground color/weight instead of muted;
  one line, unchanged layout, no reserved-space shifts.
- Add a visually hidden `role="status"` region announcing only the phase
  word (thinking/searching/tool name), never the ticking seconds, so screen
  readers are not spammed every 500 ms tick.
- While running, if reasoning text is present and the user has not toggled
  the disclosure, auto-open it so live reasoning on the existing channel is
  visible; on completion the existing auto-collapse applies unless the user
  toggled.
- The expand/collapse animation duration is 0 under reduced motion.

### Sidebar footer hints (`FooterButton` + i18n)

- Hints up to roughly a shortcut's length stay `kbd` chips.
- Longer hints render a tooltip bubble attached to the button: absolutely
  positioned to the right of the button (sidebar edge side), sans-serif
  caption text, bounded width (`w-56`), surface/border/shadow tokens,
  `pointer-events-none`, visible on `group-hover` and `group-focus-visible`.
  The button's accessible name includes the hint text and
  `aria-describedby` points at the bubble; the native `title` is dropped for
  long hints to avoid a duplicate delayed tooltip.
- Concierge copy shortened in both locales, confirmation kept:
  - EN: "Set up Mono in chat — Mono confirms with you before making changes."
  - ID: "Atur Mono lewat chat — Mono meminta konfirmasi Anda sebelum mengubah apa pun."

### Inherited model (`types`/`client`/`store`/`ChatCanvas`/`ProviderBrand`)

- `ProviderInfo.current_model?: string` added; `listProviders` attaches
  `current.model` to the provider whose id matches `current.provider`.
- `loadProviders` no longer auto-selects the first model; `composerModel`
  starts and stays empty (inherit) unless the user explicitly picks one.
- `ChatCanvas` computes `inheritedModel = activeSoul?.model ||
  currentProvider.current_model` and passes it to `ModelSelect`.
- `ModelSelect` labels its empty option with the formatted inherited model
  (name, sublabel = model id, brand logo from the model id) while keeping
  value `""`, so sending still omits the override; the control's
  `aria-label` names the effective selection. Explicit choices behave as
  today and still win.

## Risks

- Auto-open reasoning while running could feel noisy for long reasoning;
  mitigated by the existing one-tap collapse (user toggle is respected for
  the rest of the turn) and completion auto-collapse.
- Tooltip bubble overflow inside the narrow collapsed sidebar: positioned to
  the right with bounded width and high z-index; the sidebar container must
  not clip it (verify visually in browser evidence).
- Store change alters first-run composer state from "first model" to
  inherit; that is the intended fix (native runtime applies its configured
  default when no override is sent, per `sendMessage` already passing
  `model: composerModel || undefined`).
