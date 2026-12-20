# Tasks

## 1. Tool-Act + Communicative Batch Gating (D.6)

- [x] 1.1 Detect mixed batches (pending non-communicative tool act + communicative act) in `crates/core/src/turn/step.rs` and withhold premature communicative acts with a recorded audit reason.
- [x] 1.2 Add unit/integration tests proving `[workspace.read, chat.speak]` dispatches only `workspace.read` first and delivers the grounded reply on the follow-up wake.

## 2. CLI `--with-plugins` Parity (QA-010)

- [x] 2.1 Add `--with-plugins` CLI flag to `monoagens chat` (`crates/cli/src/commands/chat.rs`) to spawn configured `kind = "capability"` plugins (excluding `kind = "adapter"`).
- [x] 2.2 Add integration test verifying `monoagens chat --with-plugins` exposes `workspace` tools to the owner while default `monoagens chat` keeps `body-cli` only.

## 3. Localized Notices, Env Secret Trimming & Line-2 `removed_ids`

- [x] 3.1 Add optional `[soul] language` config field (`"en"` | `"id"`) in `crates/gateway/src/config.rs`, register it in `config_keys.rs` and `crates/tui/src/settings_fields.rs` (+ `settings.rs`), and add localized notice templates in `crates/gateway`.
- [x] 3.2 Trim `\r`/`\n`/whitespace from environment-loaded secrets in the config/secret loader, with a unit test covering CRLF keys.
- [x] 3.3 Record sorted opaque `removed_ids: Vec<EventId>` on Line-2 `DoorVerdict` events (preserving backward-compatible `MGEV` decoding of older records) and add a privacy-audit test verifying zero stripped payload leakage.

## 4. WhatsApp Live `wa:system` Refusal & Guest Pseudonymization

- [x] 4.1 Refuse non-probe `chat.speak` targeting `wa:system` in `plugins/whatsapp` live mode (`ERR_INVALID_PLACE`) while preserving `is_delivery_probe` and `--offline` / conformance harness compatibility.
- [x] 4.2 Deterministically pseudonymize unmapped WhatsApp guest IDs (`guest_<hex16>`, domain-separated from `per_<hex32>`) before recording `events.actor`, persist a local gateway reverse-lookup map (`guest_<hex16> -> (body_id, raw_account_id)`) so `people.recent` / TUI `/people` promote and `/whoami` continue working, and add unit/integration tests covering determinism, non-collision, restart replay, and `/people` reverse-lookup.

## 5. Verification

- [x] 5.1 Run `cargo test --workspace`, `(cd plugins/whatsapp && cargo test)`, `cargo clippy --workspace -- -D warnings`, and `monoagens-conformance body --level must` on `body-whatsapp`.
