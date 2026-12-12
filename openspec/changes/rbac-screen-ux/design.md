# Design: `rbac-screen-ux`

## Context

`RbacViewState` (views/rbac/mod.rs) renders into the shared `HubFrame`
(rail + main + inspector + footer chips). Today: header title is
`RBAC Access Control — role: {selected}`; `selected_role` defaults to
`"guest"`; the matrix pane lists only the currently selected domain's
group (`role_matrix_items`); the inspector verdict for "no capability
selected" evaluates as not-allowed and renders red; footer chips are
cryptic (`Toggle`, `+ Role`, `Del Role` always danger-styled); at
80 cols the fixed 28-col rail squeezes the matrix until text clips.

Amendments 7 (labelling/grouping/default) and 8 (filled matrix,
severity, summary, chips, stacking, focus cycle) are implemented as
one change; A8's "Actions" focus stage is added on top of A7's items.

## Decisions

### D1. Current-actor role resolution (single source)

`RbacViewState` gains `current_actor_role: Option<String>` and
`selection_initialized: bool`, set from `sync_from_config` extended
with the resolved current role. The settings call site (the only
caller) resolves it from `TuiAppState`'s current actor
(`lab_session.current_actor`, which defaults to the owner actor)
through `RbacConfig::effective_roles(actor)`: first explicit role if
any, else the fallback role if the actor has none, else `None`
(`You: unknown`). This mirrors how settings/policy views already
resolve actor roles from `actor_roles` and never invents a role.

### D2. Opening default = current actor role (once per open)

`sync_from_config(..., current_role)` on the first sync after a reset
of `selection_initialized` sets `selected_role` to the current role
when it exists in `rbac.roles`; otherwise the existing
guest/fallback/first-role chain applies. The settings open path
resets `selection_initialized` so each opening re-defaults, while
in-session role switching is never overridden by later syncs.

### D3. Grouped rail: tier templates vs custom roles

A role is a tier template iff its name equals its base tier name
(`guest/member/trusted/admin/owner`, case-insensitive). Rail order:
`Tier templates` heading, tier roles in canonical tier order, `Custom
roles` heading, remaining roles alphabetically, `+ New role`, then
`DOMAINS` as today. Unknown `[fb]` marker explained by a legend row
appended to the rail: `● allow ○ deny [fb] fallback` (fits the 28-col rail)
(glyphs match the matrix/domain glyphs actually rendered). Headings
reuse the existing non-selectable heading row kind, so keyboard
navigation (`move_idx` skipping headings) is unchanged.

### D4. Filled matrix: all domains, custom last

`role_matrix_items` now walks every catalog group in order: group
subheader row (non-selectable), group-master row (suppressed while a
filter is active, as today), then capability rows with live
allow/deny state; a group with no capabilities contributes an
explanatory row. Custom patterns (allow/deny lines + add-pattern)
form the final section. With a filter active, only matching
capabilities (and their group headers) render. Matrix navigation
switches from `step_idx` to `move_idx` with a selectable-row
predicate (capability/group-master/custom rows), so headers are
skipped. Selecting a domain in the rail scrolls the matrix to that
group's first selectable row instead of filtering to it. Toggle
semantics are unchanged: group-master row carries its domain id
(`RoleMatrixRow::GroupMaster(String)`), capability rows carry their
entry, custom rows behave as today.

### D5. Severity colors and plain-language summary

Inspector: with no capability selected, `insp2` becomes contextual
help (`{Role} — pick a domain, then Space toggles a capability`, with
a fallback-specific first sentence for the fallback role) rendered in
muted color; verdict colors (red refuse / amber hold / green allow)
apply only when a capability is actually evaluated. Matrix header
becomes a generated plain-language sentence: the role's `context`
text when set, else composed from name/base/approval (fallback role
gets the "actors without an explicit role act as …" sentence; strict
approval gets the "sensitive actions wait for the owner" clause).
The old `Role: | Base: | Approval:` facts remain inside the sentence.

### D6. Footer chips: labels, disabled state, focus stage

`FooterChip` gains `enabled: bool` (hub_frame renders disabled chips
dimmed and does not record their hit region; all existing
constructors default enabled). RBAC chips get shortcut labels with
existing keys unchanged. Delete-role chip is disabled for tier
templates (and the Delete *key* on a tier role shows the hint toast
"Tier templates can't be deleted" instead of arming confirmation);
danger styling only when enabled. `RbacPaneFocus` gains
`Actions`: Tab cycles Rail -> Matrix -> Actions -> Rail, Left/Right
move the chip selection, Enter/Space activates via the existing
`handle_chip_click` path; the selected chip renders active.

### D7. Narrow stacking (< 80 cols screen width)

Below 80 columns the RBAC draw passes `rail_width: 0` to the hub frame
and splits the body vertically itself: rail rows on top (capped at
40% of body height), matrix below, inspector pinned at bottom as
today. `render_panes_and_inspector` already takes explicit rail/main
rects, so wide terminals keep the side-by-side layout untouched.
Matrix rows already clip measured (never overflow) via `clip_text`;
stacking gives them the full width.

## Risks

- The pre-existing `settings_labels::two_tier...` failure renders RBAC
  screens; if new labels/grouping change its expected screen text,
  update it only for the intentional new strings and say so in the
  commit body (per Amendment 8), otherwise leave baseline untouched.
- `selection_initialized` reset must happen on every screen open or
  the default-selection rule silently stops applying.
