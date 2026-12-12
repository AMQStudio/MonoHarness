# Proposal: `rbac-screen-ux`

## Why

Owner screenshots of Settings > RBAC show three compounding confusions:
the header shows the role being *edited* (`role: guest`) while the user is
actually `owner`; the right matrix pane can be an empty void with an
INFO verdict rendered in red like an error; and the roles list mixes tier
templates with custom roles (plus an unexplained `[fb]` marker and
clipped matrix text at narrow widths). Amendments 7 and 8 fix labelling,
grouping, filled-matrix, severity-color, and narrow-layout issues
together.

## What Changes

- **Two-part header:** `RBAC Access Control — editing role: {selected}`
  plus a distinct `You: {current actor role}` label (resolved from
  `actor_roles` for the current identity; `You: unknown` when
  unresolvable, never guessed).
- **Default selection:** opening the screen selects the current actor's
  role when resolvable, falling back to the existing guest/fallback
  default only when unresolvable.
- **Grouped role list:** `Tier templates` and `Custom roles` section
  headers (tier template = role whose name matches its base tier),
  `+ New role` stays in the custom section, and a legend line explains
  `[fb]`, `● allowed`, `○ not allowed`.
- **Filled matrix pane:** selecting a role immediately lists its
  capabilities grouped by domain (subheaders retained, custom patterns
  last), each row showing allow/deny state; empty domains get an
  explanatory line. No blank right pane in any state.
- **Honest severity:** INFO/help text uses muted styling, never red;
  red only for actual refusals, amber for holds.
- **Plain-language role summary:** one generated sentence per role under
  the pane header (from `context` if set, else from name/base/approval).
- **Action row clarity:** shortcut-labelled chips (`[Space] Toggle`,
  `[+] New role`, `[Base]`, `[Approval]`, `[/] Filter`,
  `[Del] Delete role`, `[Esc] Close` — existing keys preserved),
  Delete visibly disabled for tier templates with an explanatory hint;
  danger styling only on enabled destructive actions.
- **Narrow widths:** below 80 columns the layout stacks (rail on top,
  matrix below) instead of clipping; no horizontal clipping at 80x24.
- **Navigation:** Tab cycles Rail (Roles+Domains) -> Matrix -> Actions
  with a visible focus indicator; Esc closes from anywhere; existing
  keybindings preserved.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `tui-rbac-editor`: You-vs-editing header, opening default selection,
  grouped role list with legend, tier-template delete protection.
- `tui-rbac-toggle-matrix`: all-domain filled matrix, severity colors,
  plain-language summary, stacked narrow layout, chip labels/focus cycle.

## Impact

- **Crates:** `crates/tui` only (`views/rbac/*`, `widgets/hub_frame`
  FooterChip enabled state, one settings sync call-site threading the
  current actor role). No RBAC data semantics, patch formats, or
  gateway behavior change.
