# adapter-readiness Specification

## Purpose

Defines readiness checks and fail-closed startup guards so unconfigured or unready adapter plugins report missing setup prerequisites instead of starting.

## Requirements

### Requirement: Adapters Report Whether They Are Ready to Run
A plugin MAY provide a readiness check as a `status --json` subcommand of its own binary that prints `{"ready": bool, "needs": [..], "detail": ".."}` where each `needs` item is `pairing` or `secret:<ENV_NAME>`; plugins without it are judged by the secrets their arguments name (`--token-env NAME`, `--*-env=NAME`). The gateway SHALL stay platform-neutral: it only runs the check and reads the result.

#### Scenario: WhatsApp not paired
- **WHEN** the WhatsApp plugin has no paired session and its readiness check is run
- **THEN** it reports `ready: false` with `needs: ["pairing"]` without opening a network connection.

### Requirement: Unready Adapters Cannot Be Started or Enabled
The gateway SHALL NOT start a plugin whose readiness check reports not ready (autostart, Start, Restart, or `config.apply` enabling it); the plugin's state SHALL be `NeedsSetup` with the missing items, shown in the sidebar and plugin page as "needs pairing" or "needs <ENV_NAME>" with the action that fixes it (Pair device, or set the secret). Turning "Enable on startup" on SHALL be refused with that reason until the plugin is ready.

#### Scenario: Telegram without a token
- **WHEN** `telegram` is configured with `--token-env TELEGRAM_BOT_TOKEN`, the secret is not set, and the owner presses Start
- **THEN** no process is spawned, the state is "needs TELEGRAM_BOT_TOKEN", and the page offers to set the secret.

#### Scenario: Becomes ready after pairing
- **WHEN** pairing finishes successfully for an enabled adapter in `NeedsSetup`
- **THEN** the readiness check passes and the gateway starts it without restarting MonoHarness.

### Requirement: The Settings of a Plugin Are Known Before It Is Linked
`status --json` SHALL give the plugin's `config_schema`. Installing a plugin SHALL tell the assistant these settings before anything is linked, and the name and logo of a plugin SHALL stay known while it does not run.

#### Scenario: A private number
- **WHEN** the owner asks for WhatsApp that only reads, and the plugin is installed
- **THEN** the answer of the installation lists `read_only`, and the assistant sets it before the number is linked.

### Requirement: The Owner Learns That a Connected App Is Lost
When an adapter that worked ends and then needs its setup again, or fails so often that it is no longer started, the gateway SHALL write to the owner in the chat of the assistant it belongs to, once, without a model call, with the words that connect it again. A plugin that the owner stopped, or that never worked, SHALL cause no message.

#### Scenario: The phone removes the device
- **WHEN** the owner removes the linked device in WhatsApp on the phone
- **THEN** the plugin removes its session and ends, and the owner reads that WhatsApp is disconnected and what to say to connect it again.
