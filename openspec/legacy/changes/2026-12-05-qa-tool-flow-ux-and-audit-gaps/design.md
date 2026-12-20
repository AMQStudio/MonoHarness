# Design: QA Tool-Flow Gating, UX Localization & Audit Hygiene

## 1. Tool-Act + Communicative Batch Gating (D.6)
- **Problem:** Models occasionally emit `[act(workspace.read), act(chat.speak("Here is the file..."))]` in one turn before `workspace.read` executes.
- **Design:**
  - In `crates/core/src/turn/step.rs` (thought act dispatch), detect when a `Thought` contains at least one non-communicative act (`!d.flags.communicative`) AND at least one communicative act (`d.flags.communicative`).
  - Dispatch only the non-communicative tool act(s); withhold the premature communicative act(s) with a recorded `Withheld` / `Decision` audit reason (`premature_speak_with_pending_tool`) so the follow-up wake triggered by the non-communicative tool receipt emits a grounded reply.
  - Pure conversational batches (only communicative acts) and tool-only batches are unaffected.

## 2. CLI `--with-plugins` Parity (QA-010)
- `monoagens chat` keeps fast `body-cli`-only boot by default (avoiding slow plugin startup in simple batch prompts), and adds `--with-plugins` to connect configured `kind = "capability"` plugins from `monoagens.toml` via `GatewayRuntime` (never starting messaging adapters like WhatsApp/Telegram during `chat`).

## 3. Localized Notices & Env Secret Trimming
- Add optional `[soul] language = "id" | "en"` (default `"en"`) in `GatewayConfig` (`crates/gateway/src/config.rs`), and register the key in `crates/gateway/src/config_keys.rs` (`CONFIG_KEYS`) and `crates/tui/src/settings_fields.rs` (+ `settings.rs`) so config/TUI coverage tests remain green.
- Maintain a compact static template table in `crates/gateway` for `failure_notice`, `guest_refused`, and `budget_exhausted` in `en` and `id` (with clean fallback to `en`).
- In `crates/gateway/src/config.rs` (and secret loaders reading `std::env::var`), call `.trim()` on environment-sourced secret strings before storing in `SecretsStore` or building HTTP headers/URLs.

## 4. Line-2 Door Verdict `removed_ids` Audit
- `DoorDecision::Strip` already carries `removed_ids: Vec<EventId>`; extend `EventDetail::DoorVerdict` additively with `removed_ids: Vec<EventId>` (sorted, deduplicated opaque IDs).
- Preserve backward-compatible `MGEV` binary decoding in `crates/core/src/event.rs` so pre-existing `DoorVerdict` records decode cleanly with `removed_ids = []`.
- Never include payload text, actor names, or audience members of stripped items inside `DoorVerdict` so the audit log itself cannot leak private metadata.

## 5. WhatsApp Guest Pseudonymization (Local Gateway Mapping) & `wa:system` Refusal
- **KISS pseudonymization (zero new config knobs):** When an unmapped WhatsApp sender (`wa:user:...`, not matched by `[[person]]` or active link) sends a percept, Gateway identity resolution (`crates/gateway/src/identity.rs` + `crates/gateway/src/waist2.rs`) derives a deterministic `guest_<hex16(BLAKE3("monoagens.guest.v1" || κ(b, a)))>` actor ID (domain-separated from `per_<hex32>`) before recording into `events.actor` / Core / LLM prompts.
- **Preserving `/people` Promote & `/whoami`:** Gateway records the reverse mapping `guest_<hex16> -> (body_id, raw_account_id)` in a local gateway state file (outside `hot.db`, alongside identity state). `people.recent` (`crates/gateway/src/governance/mod.rs`) resolves `guest_<hex16>` back to `(body_id, raw_account_id)` so TUI `/people` still displays the pickable account and writes the real `account_id` into `[[person]]` on promote; direct slash commands (`/whoami`) answer the sender directly with their own account ID without hitting the model or persisting it into `events.actor`.
- **Live `wa:system` refusal:** In `plugins/whatsapp/src/body.rs`, keep `is_delivery_probe` and `--offline` / conformance probe behavior intact, and reject non-probe `chat.speak` targeted at `wa:system` with `ReceiptOutcome::Refused` (`ERR_INVALID_PLACE`) when running in `--live` mode.
