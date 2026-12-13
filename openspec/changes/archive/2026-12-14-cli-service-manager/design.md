# Design

## Context

`monoharness serve` runs the Gateway daemon and supervises configured plugins in the foreground until `SIGINT`/`SIGTERM`. Users deploying MonoHarness on personal Linux desktops/servers (systemd or OpenRC) or Windows workstations need a reproducible, single-command way to register, inspect, and remove the background service.

## Goals / Non-Goals

**Goals:**
- Provide `mono service <install|uninstall|status|print>` with `--platform auto|systemd|openrc|windows`, `--dry-run`, `--name <service-name>` (default `monoharness`), and inherited global `--config` and `--json` flags.
- Generate safe, properly escaped service definitions for systemd (`--user`), OpenRC (`openrc-run`), and Windows Task Scheduler (`schtasks` / PowerShell).
- Never mutate host files or invoke system service binaries when `--dry-run` or `print` is used, or during unit tests.

**Non-Goals:**
- Managing individual plugin sub-services separately (`PluginSupervisor` inside `monoharness serve` already manages enabled plugins).
- Privilege escalation (`sudo` / UAC) inside the CLI; user-scoped services are preferred when non-root.

## Decisions

### 1. Platform Auto-Detection (`auto`)
When `--platform auto` is selected:
- On Windows targets, resolve to `windows`.
- On Linux/Unix targets, inspect environment/system markers: if OpenRC markers (`/sbin/openrc-run` or `/run/openrc`) exist and systemd runtime (`/run/systemd/system`) does not, resolve to `openrc`; otherwise resolve to `systemd`.
- Abstract filesystem/marker probes behind a testable `ServiceEnv` struct so unit tests cover all detection branches deterministically.

### 2. Safe Name & Argument Escaping
- Validate `--name` to allow only `1..=64` ASCII alphanumeric, `-`, `_`, or `.` characters (rejecting `/` , `\`, `..`, whitespace, and control characters) to prevent path traversal and command injection.
- Use platform-specific argument quoting:
  - **systemd**: quote `ExecStart` tokens containing spaces, quotes, or backslashes per `systemd.syntax(7)` rules.
  - **OpenRC**: escape `command` and `command_args` cleanly inside POSIX double quotes.
  - **Windows / PowerShell**: single-quote PowerShell literals (`'` -> `''`) and quote `schtasks /TR` command strings safely.

### 3. Testable Runner Seam
All filesystem roots (`home_dir`, `config_dir`, `system_init_dir`) and external command invocations (`systemctl`, `rc-update`, `rc-service`, `schtasks`) flow through a `ServiceContext` + `CommandRunner` trait, keeping production behavior direct while letting unit tests assert exact generated files, command arguments, `--dry-run` no-ops, and `--json` payloads offline.
