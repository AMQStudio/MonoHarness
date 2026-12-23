# Tasks

One commit per group; each must compile and pass its crate's tests.

- [ ] 1. `core`, `store`, `protocol`, `reason`: delete the listed functions. `cargo test -p monoharness-core -p monoharness-store -p monoharness-protocol -p monoharness-reason`
- [ ] 2. `valve`: delete the listed functions and the role `settings` key; test that such a config is refused with its key
      name. `cargo test -p monoharness-valve -p monoharness-gateway role_settings_refused`
- [ ] 3. `gateway`, `web`, `cli`: delete the listed functions; move the two plugin environment tests to
      `PluginSupervisor::start_enabled`. `cargo test -p monoharness-gateway -p monoharness-web -p monoharness-cli`
- [ ] 4. Connect `should_activate_for` (start a stopped plugin on the first matching capability call, place or UI open) and
      `verify_shard_checksum` (once per file per process; a mismatch is an error in the diagnostics, never a silent
      read). `cargo test -p monoharness-gateway plugin_starts_on_demand`, `cargo test -p monoharness-store sealed_file_checked`
- [ ] 5. Compare golden prompts, golden API and the event fixtures: no difference.
- [ ] 6. Update the recorded line counts; `CHANGELOG.md`; docs that mention role settings;
      `openspec validate remove-unused-code --strict`; `bash scripts/ci-local.sh --full`.
