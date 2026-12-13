# Tasks — `cli-service-manager`

## 1. OpenSpec & CLI Wiring

- [x] 1.1 Create `openspec/changes/cli-service-manager/` (`proposal.md`, `design.md`, `tasks.md`, `specs/cli-service-manager/spec.md`) and pass `openspec validate cli-service-manager --strict`.
- [x] 1.2 Add `Commands::Service(ServiceArgs)` and `ServiceSubcommand::{Install, Uninstall, Status, Print}` with `--platform`, `--dry-run`, `--name` in `crates/cli/src/lib.rs`, and export `pub mod service;` in `crates/cli/src/commands/mod.rs`.

## 2. Service Generators & Lifecycle Execution (`crates/cli/src/commands/service.rs`)

- [x] 2.1 Implement service name validation, argument quoting/escaping helpers, and deterministic `auto` platform detection (`systemd`, `openrc`, `windows`).
- [x] 2.2 Implement `systemd` (`--user`), `openrc`, and `windows` (`schtasks` / PowerShell) unit/script generators and `install`, `uninstall`, `status`, `print` handlers with `--dry-run` and `--json` support.
- [x] 2.3 Add comprehensive offline unit tests covering all three platforms, quoting/escaping, `--dry-run`, `--json`, invalid names, and `install`/`uninstall`/`status`/`print` flows via mocked runner/filesystem context.
- [x] 2.4 Verify `cargo test -p monoharness-cli service` and `cargo clippy -p monoharness-cli -- -D warnings` pass cleanly.
