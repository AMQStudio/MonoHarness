# Design: QA Tool-Flow Gating, UX Localization & Audit Hygiene

## 1. Tool-Act + Communicative Batch Gating (D.6)
- **Problem:** Models occasionally emit `[act(workspace.read), act(chat.speak("Here is the file..."))]` in one turn before `workspace.read` executes.
- **Design:**
  - In `crates/core/src/turn/step.rs` (thought act dispatch), detect when a `Thought` contains at least one non-communicative act AND at least one communicative act.
  - Dispatch only the non-communicative tool act(s); withhold the premature communicative act(s) with a recorded `Withheld` / `Decision` audit reason (`premature_speak_with_pending_tool`) so the follow-up wake triggered by the tool receipt emits a grounded reply.
  - Make the communicative check use the generic capability flag (paired with `qa-memory-vector-and-runtime-hardening` QA-003) once approved, or existing communicative classification in the interim.

## 2. CLI `--with-plugins` Parity (QA-010)
- `monoagens chat` keeps fast `body-cli`-only boot by default (avoiding slow plugin startup in simple batch prompts), and adds `--with-plugins` to connect configured `kind = "capability"` plugins from `monoagens.toml` via `GatewayRuntime` (never starting messaging adapters like WhatsApp/Telegram during `chat`).

## 3. Localized Notices & Env Secret Trimming
- Add optional `[soul] language = "id" | "en"` (default `"en"`, or inferred from configured locale) in `GatewayConfig`.
- Maintain a compact static template table in `crates/gateway` for `failure_notice`, `guest_refused`, and `budget_exhausted` in `en` and `id` (with clean fallback to `en`).
- In `crates/gateway/src/config.rs` (or `crates/cli` secret loader), call `.trim()` on environment-sourced secret strings before storing in `SecretsStore`.

## 4. Line-2 Door Verdict `removed_ids` Audit
- Extend `DoorDecision::Strip` / `EventDetail::DoorVerdict` additively with `removed_ids: Vec<EventId>` (sorted, deduplicated opaque IDs).
- Never include payload text, actor names, or audience members of stripped items inside `DoorVerdict` so the audit log itself cannot leak private metadata.

## 5. WhatsApp Guest Pseudonymization & `wa:system` Refusal
- When `body-whatsapp` receives a message from an account not mapped to any `[[person]]`, Gateway identity resolution (`crates/gateway/src/identity.rs`) derives a deterministic `guest_<blake3 hex16>` actor ID for the event log while preserving the adapter's reply `place` routing map inside the adapter/gateway session table.
- In `plugins/whatsapp`, reject `chat.speak` targeted at `wa:system` with `ReceiptOutcome::Refused` (`ERR_INVALID_PLACE`) when running in `--live` mode.
