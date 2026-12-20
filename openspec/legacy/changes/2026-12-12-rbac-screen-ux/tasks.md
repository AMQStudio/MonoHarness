# Tasks — `rbac-screen-ux` (Amendments 7+8)

## 1. OpenSpec

- [x] 1.1 proposal.md, design.md, specs deltas (`tui-rbac-editor`, `tui-rbac-toggle-matrix`), tasks.md.
- [x] 1.2 `openspec validate rbac-screen-ux --strict` passes before code edits.

## 2. Labelling, grouping, defaults (Amendment 7)

- [x] 2.1 `RbacViewState`: `current_actor_role` + `selection_initialized` fields; `sync_from_config` takes the resolved current role (settings call site resolves via `effective_roles` on the current actor); first sync after open defaults selection to it.
- [x] 2.2 Header title becomes `editing role: {selected}` + `You: {role|unknown}` label.
- [x] 2.3 Rail grouping: Tier templates (canonical tier order) / Custom roles headings, `+ New role` in custom, legend row (`● allowed  ○ not allowed  [fb] fallback role`).

## 3. Matrix, severity, summary, chips, stacking (Amendment 8)

- [x] 3.1 `role_matrix_items`: all catalog groups with subheaders + group-master(`domain_id`) + capability rows, custom patterns last, explanatory empty-domain row; navigation via selectable predicate; rail domain selection scrolls matrix to the group.
- [x] 3.2 Inspector: no-capability contextual help in muted color; verdict colors only for evaluated capabilities. Matrix header becomes generated plain-language summary (context field wins, else name/base/approval sentence).
- [x] 3.3 `FooterChip.enabled` in hub_frame (dimmed, no hit when disabled); RBAC chip shortcut labels; Delete disabled for tier templates (+ keyboard hint toast).
- [x] 3.4 `RbacPaneFocus::Actions`: Tab cycle Rail->Matrix->Actions, Left/Right chip selection, Enter activates via existing chip-click path, selected chip highlighted.
- [x] 3.5 Narrow (<80 cols): RBAC draw splits body rail-over-matrix via explicit rects; no clipped rows at 80x24.

## 4. Verification

- [x] 4.1 Unit tests: default selection = current role (owner fixture); header contains `editing role:` + `You:`; grouping headings + legend; matrix rows present for owner+guest at 120x30 and 80x24; INFO line not red; stacked layout at narrow width; delete disabled for tiers; chip keyboard activation.
- [x] 4.2 PTY smoke extension: open RBAC at 120x30 (capture `You: owner` + editing label + filled matrix) and 80x24 (no clipped right-edge text); keep prior assertions.
- [x] 4.3 Full `monoharness-tui` test + clippy vs baselines (only pre-existing `settings_labels` failure may remain; update its expectations only for intentional new RBAC strings, justified in commit body).
- [ ] 4.4 Commit `feat(tui): redesign RBAC screen with filled matrix and clear roles` (Amendments 7+8 landed together; A8 folds into this change per its instruction). No merge/push.
