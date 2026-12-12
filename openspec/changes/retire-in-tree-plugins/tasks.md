# Tasks

## 1. Local layout restructure (Projects/Mono)

- [x] 1.1 Stop the Gortex daemon; remove the six stale Orca `mono-*` worktrees via
  `orca worktree rm` (no `--force` first, never `--delete-branch`); record any refusal
- [x] 1.2 Move `~/Projects/MonoHarness` → `~/Projects/Mono/MonoHarness` and the ten
  standalone checkouts `Mono-*` → `Mono/mono-*` (lowercase, matching GitHub names);
  delete superseded no-git staging `Mono-CLI`/`Mono-PDFReader`
- [x] 1.3 `git worktree repair` + `prune` in the new harness; hide the old Orca repo
  entry (`orca repo hide --repo path:<old>`) and register the parent
  (`orca repo add --path ~/Projects/Mono --kind folder`)
- [x] 1.4 Restart Gortex, untrack the old path, track `Mono/MonoHarness`; verify
  `gortex status`, `orca repo list`, `git status` (dirty files intact), `openspec list`

## 2. Standalone sibling-path case fixes

- [x] 2.1 In each `mono-*` plugin manifest change `../Mono-SDK/...` → `../mono-sdk/...`;
  same fix in functional docs (mono-sdk `README.md`); leave `EXTRACTION.md` history as-is
- [x] 2.2 Per repo: `cargo metadata` resolves, commit, push to AMQStudio `main`

## 3. Evidence closure for prerequisite changes

- [x] 3.1 Run Gortex post-change checks for retire-body-cli (detect/guards/tests),
  tick 4.6 with the recorded output, archive `retire-body-cli`
- [x] 3.2 Run strict clippy for merged `mono-workspace` under serial lowres, tick
  merge-pdf-into-workspace 1.3, archive `merge-pdf-into-workspace`

## 4. Harness cutover

- [x] 4.1 Root `Cargo.toml`: drop all `plugins/*` members, the `plugins/whatsapp`
  exclusion entry, and the `monoagens-body-kit` workspace dependency
- [x] 4.2 Delete the `plugins/` tree (all twelve directories)
- [x] 4.3 `plugin_presets.rs`: remove the `pdf-reader` preset; replace the
  whatsapp-only target special case with generic sibling
  `../mono-{preset-id}/target/{debug,release}` candidates; rewrite `build_hint`s to
  name sibling repos; update registry count test (10 → 9) and any `pdf-reader` references
- [x] 4.4 `cli_tests.rs`: conformance body resolution chain (env → sibling target →
  workspace target → PATH) with loud skip when absent

## 5. CI, recipes, docs

- [x] 5.1 `.github/workflows/ci.yml`: drop plugin bin builds and whatsapp manifest
  steps; keep harness + cleanroom conformance mandatory
- [x] 5.2 `justfile`: same rewiring for `clippy`, `test`, and `conformance` recipes
- [x] 5.3 `docs/messaging-bodies.md` and root `README.md`: plugin build/discovery
  instructions now reference sibling `mono-*` checkouts under `Mono/`

## 6. Verification

- [x] 6.1 `openspec validate retire-in-tree-plugins --strict`; `rg 'plugins/' Cargo.toml
  crates .github justfile` shows no build wiring (docs/history exempt)
- [x] 6.2 Serial lowres: `cargo test -p monoagens-gateway -p monoagens-cli --test-threads=1`
  green; `cargo clippy -p monoagens-gateway -p monoagens-cli --all-targets -- -D warnings` clean
- [x] 6.3 Built-binary smoke from `Mono/` layout: preset discovery finds a
  sibling-built `body-mcp-bridge`; cleanroom conformance `--level must` passes;
  with siblings absent the harness still builds and presets report not-found
- [ ] 6.4 Final state check: `ls Mono/`, harness has no `plugins/`, `orca repo list`
  shows the Mono folder repo, `gortex status` tracks the new path, GitHub HEADs match

## 8. SDK cutover (sdk/ duplicates)

- [x] 8.1 Migrate `sdk/python` + `sdk/typescript` tracked files into `mono-sdk/sdk/`;
  commit + push mono-sdk (`.venv`/caches excluded, `.gitignore` entries added)
- [x] 8.2 Delete harness `sdk/`; delete cli's unused body-sdk dep; repoint
  `cleanroom-body` to `../mono-sdk/sdk/rust`; drop sdk/rust from CI/justfile/root exclude
- [x] 8.3 Verify migrated python SDK compiles (`py_compile`) and harness builds
  against sibling body-sdk via cleanroom build in section 6

## 7. Commit and archive

- [ ] 7.1 Commit harness changes (selective, eval commit namespace) and push `main`
- [ ] 7.2 Archive `retire-in-tree-plugins` (specs sync), validate, commit and push
