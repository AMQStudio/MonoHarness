# Proposal

## Why

Operators running `monoharness serve` as an always-on Gateway daemon for Telegram, WhatsApp, and background plugins currently have to author OS-specific service definitions (systemd user units, OpenRC init scripts, or Windows Task Scheduler entries) manually. Manual unit files frequently omit `Restart=on-failure`, pass unquoted `--config` paths, or drift from binary installation locations.

## What Changes

Add a first-class `service` subcommand to `monoharness-cli` (`mono service` / `monoharness service`) supporting four actions across three service managers:

- **Subcommands**: `install`, `uninstall`, `status`, and `print`.
- **Platforms**: `--platform auto|systemd|openrc|windows` with deterministic OS/init auto-detection (`auto` default).
- **Flags**: `--name <service-name>` (default `monoharness`), `--dry-run`, plus global `--config <path>` (forwarded to `serve --config`) and `--json`.
- **Platform Targets**:
  - **systemd** (`--user`): `~/.config/systemd/user/<name>.service` with `ExecStart=<bin> serve ...`, `Restart=on-failure`, `RestartSec=5`, `WantedBy=default.target`, plus `systemctl --user daemon-reload` and `systemctl --user enable --now <name>.service`.
  - **OpenRC**: `#!/sbin/openrc-run` service script with `command`, `command_args="serve ..."`, `command_background=true`, `pidfile`, and `depend() { need net; }`, plus `rc-update` / `rc-service` lifecycle commands.
  - **Windows**: Task Scheduler at-logon registration (`schtasks /Create ... /SC ONLOGON` / PowerShell `Register-ScheduledTask` script in `print`) and removal (`schtasks /Delete`).

## Capabilities

### New Capabilities
- `cli-service-manager`: Cross-platform service unit generation, installation, removal, and status reporting (`mono service <install|uninstall|status|print>`) for systemd (`--user`), OpenRC, and Windows Task Scheduler.

### Modified Capabilities
- None. Existing `serve` and `cli-plugin-lifecycle-and-ux` requirements remain unchanged; `mono service` wraps `monoharness serve`.

## Impact

- **CLI crate (`crates/cli/`)**: Adds `crates/cli/src/commands/service.rs`, registers `pub mod service;` in `crates/cli/src/commands/mod.rs`, and adds `Commands::Service(ServiceArgs)` in `crates/cli/src/lib.rs`.
- **Zero runtime side-effects in tests**: Service file I/O and process execution use an injected context/runner seam so unit tests verify unit rendering, path/argument quoting, `--dry-run`, `--json`, and uninstall flows without mutating the host system.
