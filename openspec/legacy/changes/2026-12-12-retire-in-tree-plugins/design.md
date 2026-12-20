# Design

## Context

Extraction is done and published: ten standalone repos under AMQStudio (lowercase
`mono-*` names; `MonoHarness` keeps its capitalisation), each clean, tested, and
B-MUST 7/7 recorded. What remains duplicated is the harness tree itself: `plugins/`
holds pre-extraction copies that are still workspace members, still built by harness
CI, and already stale (`plugins/workspace` + `plugins/pdf-reader` vs the merged
standalone `mono-workspace`). Locally those checkouts sit in Orca's worktree area
(`~/.orca/workspaces/MonoHarness/Mono-*`), while the harness lives at
`~/Projects/MonoHarness` — sibling-relative SDK paths therefore only resolve inside
the Orca area.

Key facts established by inspection:

- No harness crate depends on `monoagens-body-kit`; only the in-tree plugins do
  (via `workspace = true`). Removing `plugins/` removes the kit dependency whole.
- Presets already resolve binaries by file name (`current_exe` dir → workspace
  `target/` → PATH, with a whatsapp-only special case). Production install via
  marketplace/catalog is unaffected by source location.
- `cli_tests` conformance step expects `body-mcp-bridge` beside the test binary
  (built by the old workspace). After cutover that binary is external.
- Orca has no repo path-move command (`repo set` patches visibility only). The
  supported equivalent is `repo hide` (old, by path) + `repo add --kind folder`
  (new parent). Stale Orca worktrees are removed with `worktree rm` (branch refs
  preserved unless `--delete-branch`, which we do not pass).
- Gortex tracks repos by absolute path (`track`/`untrack`); its daemon is also the
  machine's main RAM consumer (~7 GiB), so the move doubles as the RAM reset.

## Decisions

**D1 — Order: layout → evidence → archive → cutover → verify.**
The folder move comes first because the cutover's sibling discovery and the
standalone manifests' `../mono-sdk` paths only resolve in the parent layout.
Evidence closure (retire-body-cli 4.6 Gortex run; merge-pdf 1.3 clippy) runs at the
new location on a freshly restarted Gortex, and both changes archive before the
preset-count delta (10 → 9) lands, so no two active changes edit the same
requirement text concurrently.

**D2 — Folder move is a scripted, resumable local operation, not a repo change.**
`Projects/Mono/` will contain `MonoHarness` plus lowercase sibling dirs matching
GitHub names (`mono-sdk`, `mono-workspace`, …). Steps: stop Gortex daemon; remove
the six stale Orca `mono-*` worktrees; `git worktree prune` (drops the prunable
`/tmp/qa-baseline`); move directories; delete superseded no-git staging
(`Mono-CLI`, `Mono-PDFReader` — recoverable from git history); hide the old Orca
repo entry and add the folder repo; restart Gortex and re-track; verify
`git status` (user's dirty telegram file rides along — same inode tree), `orca
repo list`, `gortex status`, `openspec list` from the new path. The script lives
outside the moved trees (`/tmp`) and logs each step so an interrupted run resumes
by re-entry, not by hand.

**D3 — Presets: delete `pdf-reader`, keep the other nine ids/binaries.**
`plugin-pdf-reader` as a preset pointed at the pre-merge binary; the merged
`plugin-workspace` serves the PDF capability (lopdf-backed, `[pdf]` config). The
marketplace catalog only ever listed telegram/whatsapp, so catalog cross-validation
is untouched. Registry test count and any test referencing the `pdf-reader` preset
id are updated in the same edit. `build_hint` strings stop pretending
`cargo build -p <plugin>` works inside the harness and instead name the sibling
repository to build.

**D4 — Discovery gains one candidate class, nothing else.**
After workspace-target candidates, probe
`{harness_root}/../mono-{preset-id}/target/{debug,release}/{binary}` for every
preset, replacing the whatsapp-only `plugins/whatsapp/target` special case (the
generic sibling rule covers whatsapp). Order and fail-soft semantics unchanged;
PATH remains last. This makes the documented parent layout work with zero PATH or
copy steps, and is a no-op when siblings are absent.

**D5 — Harness CI and justfile build harness binaries only.**
Remove plugin `--bin` builds and the whatsapp manifest steps from
`.github/workflows/ci.yml` and the `conformance` recipe in `justfile`. Standalone
repos carry their own CI (staged during extraction). The conformance recipe, when
run in the parent layout, additionally smoke-runs sibling-built binaries that
exist; absence is reported, not fatal, for the external ones. Harness-native
`cleanroom-body` conformance stays mandatory.

**D6 — `cli_tests` conformance body resolves externally, skips loudly.**
Resolution chain: `MONOAGENS_TEST_BODY_BIN` env → sibling
`../mono-mcp-bridge/target/{debug,release}/body-mcp-bridge` (relative to harness
root) → workspace `target/` copy → PATH. If none exists, the conformance sub-step
prints an explicit skip notice and the inspector/link assertions still run. This
keeps local parent-layout runs meaningful and harness-only runs (and CI) green
without pretending coverage that did not execute.

**D7 — Standalone manifests get case-only path fixes.**
Renaming sibling dirs to lowercase breaks `../Mono-SDK/...` on a case-sensitive
filesystem. Each plugin `Cargo.toml` (2 lines each) is updated to `../mono-sdk/...`;
functional docs (mono-sdk `README.md`) likewise. `EXTRACTION.md` provenance files
keep their historical extraction-time paths. Each repo commits and pushes its own
fix to AMQStudio.

**D8 — Explicit non-goals (amended mid-flight by owner directive: delete all duplicates).**
`sdk/` is now in scope: `sdk/rust` src is identical in `mono-sdk` (only the
manifest differs — workspace membership and protocol path), `crates/cli`'s
body-sdk dependency is unused (compiler warning) and is deleted outright, and
`cleanroom-body` (whose only protocol surface is body-sdk's own types) repoints
to `../mono-sdk/sdk/rust` and is excluded from the harness workspace with its
own `[workspace]` table: a single lockfile cannot hold both
`crates/protocol` and `mono-sdk/protocol` (package collision), so the harness
workspace keeps zero mono-sdk dependencies. `sdk/python` + `sdk/typescript` existed only in-tree,
so they migrate into `mono-sdk/sdk/` (tracked files only, caches excluded)
before the harness tree is deleted. `examples/cleanroom-body` itself stays
(harness-native conformance example, not a plugin); no preset id/binary renames
beyond pdf-reader removal; no version bumps.

## Risks

- **Session/Agent continuity during the move.** The executing agent's cwd and Orca
  terminal are bound to the old path. Kernel cwd follows the renamed inode, and
  the script outside the tree plus per-step logging makes any interruption
  resumable; Orca worktree removal targets only the six stale worker worktrees,
  never the main checkout.
- **Orca worktree removal refusals** (dirty worktree, archive hooks). Mitigation:
  try without `--force`; on refusal, record and continue — `git worktree repair`
  from the new location re-links any survivor, and leftovers are reported, not
  hidden.
- **RAM during verification builds.** Gortex restart frees ~7 GiB; verification
  still runs serially via `just lowres` (jobs=1) in the documented order
  (openspec → gateway/cli tests → clippy → smokes), one heavy job at a time.
- **Preset-count ripple.** Removing `pdf-reader` touches registry tests and
  possibly serve/plugin tests that enumerate presets; implementation greps for
  `pdf-reader` and `10` preset assumptions before editing, updating assertions to
  the new contract rather than weakening them.
