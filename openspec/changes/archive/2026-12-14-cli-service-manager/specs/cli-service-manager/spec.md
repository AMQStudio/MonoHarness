# cli-service-manager Specification

## Purpose

Defines the cross-platform `monoharness service` (`mono service`) CLI command for generating, installing, uninstalling, and inspecting OS background service definitions wrapping `monoharness serve`.

## ADDED Requirements

### Requirement: Service Subcommand Surface and Global Options
The `monoharness` CLI SHALL provide a `service` subcommand with `install`, `uninstall`, `status`, and `print` actions, accepting `--platform <auto|systemd|openrc|windows>` (default `auto`), `--dry-run`, `--name <service-name>` (default `monoharness`), and inherited global `--config <path>` and `--json` flags.

#### Scenario: Printing a service definition has zero side effects
- **WHEN** the operator runs `monoharness service print --platform systemd --name my-mono`
- **THEN** the command prints the complete systemd unit file to stdout without writing files or invoking `systemctl`, and exits `0`.

#### Scenario: Invalid service names are rejected
- **WHEN** the operator passes `--name ../evil` or `--name "bad name"`
- **THEN** the command exits non-zero before touching any file or running any external command.

### Requirement: Systemd User Service Generation and Lifecycle
For `--platform systemd`, the CLI SHALL generate a user unit targeting `<config_dir>/systemd/user/<name>.service` with `ExecStart` invoking `<bin> serve` (forwarding `--config <path>` when set), `Restart=on-failure`, `RestartSec=5`, and `WantedBy=default.target`.

#### Scenario: Installing and uninstalling a systemd user unit
- **WHEN** the operator runs `monoharness service install --platform systemd`
- **THEN** the unit file is written under `<config_dir>/systemd/user/` and `systemctl --user daemon-reload` followed by `systemctl --user enable --now <name>.service` are executed (skipped when `--dry-run` is passed).
- **WHEN** the operator runs `monoharness service uninstall --platform systemd`
- **THEN** `systemctl --user disable --now <name>.service` is invoked, the unit file is removed, and `systemctl --user daemon-reload` is invoked (skipped when `--dry-run` is passed).

### Requirement: OpenRC Service Script Generation and Lifecycle
For `--platform openrc`, the CLI SHALL generate an executable `#!/sbin/openrc-run` script defining `command`, `command_args` starting with `serve` (forwarding `--config <path>` when set), `command_background=true`, `pidfile`, and `depend() { need net; }`.

#### Scenario: Printing and installing an OpenRC script with `--dry-run`
- **WHEN** the operator runs `monoharness service install --platform openrc --dry-run`
- **THEN** the generated OpenRC script and planned `rc-update` / `rc-service` commands are reported without creating files or executing OpenRC binaries.

### Requirement: Windows Task Scheduler Generation and Lifecycle
For `--platform windows`, the CLI SHALL generate an at-logon Task Scheduler registration running `<bin> serve` (forwarding `--config <path>` when set), emitting a valid PowerShell `Register-ScheduledTask` / `schtasks` script on `print`, executing `schtasks /Create` on `install`, `schtasks /Delete` on `uninstall`, and `schtasks /Query` on `status`.

#### Scenario: Windows `--json` output and dry-run
- **WHEN** the operator runs `monoharness --json service install --platform windows --dry-run`
- **THEN** stdout contains valid JSON with `platform: "windows"`, `dry_run: true`, the target task name, and the exact commands/script without invoking `schtasks`.
