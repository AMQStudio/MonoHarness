# Proposal: QA Tool-Flow Gating, UX Localization & Audit Hygiene

## Why

Live E2E QA (2026-12-03 -> 2026-12-04; `QA-REPORT.md` §3 and `qa-agent/QA-FULL-REPORT.md`) identified six remaining behavior, UX, and privacy-audit gaps not covered by `qa-memory-vector-and-runtime-hardening`:

1. **Premature `chat.speak` alongside pending tool acts (D.6):** In a single `Thought` batch, the model can emit both a non-communicative tool act (e.g. `workspace.read`) and a communicative `chat.speak` act that claims or fabricates results before any tool receipt exists.
2. **CLI batch mode lacks capability plugins (QA-010):** `monoagens chat --message` (`crates/cli/src/commands/chat.rs:742-773`) connects only `body-cli` and never spawns configured capability plugins (`workspace`, `pdf-reader`, `web-search`, `soul-tuning`), causing CLI batch tool tests to see only `chat.speak`.
3. **English-only failure and guest notices:** Gateway-generated failure/guest notices are hardcoded in English even when the soul and user converse in Indonesian (or another configured language).
4. **Line-2 door verdict omits `removed_ids`:** When the context door strips private or unauthorized items, the recorded `DoorVerdict` does not list the stripped `EventId`s, reducing auditability during post-hoc privacy review.
5. **Unmapped WhatsApp guest phone numbers & `wa:system` ack:** Unregistered WhatsApp senders are stored as raw phone-number strings (`wa:user:628...`) in `events.actor`, and `body-whatsapp` still acks `chat.speak` addressed to non-conversation `wa:system` as `Done` (a conformance-probe artifact).
6. **Env secret CRLF sensitivity:** Reading API keys/tokens from `.env` files saved with Windows CRLF endings on WSL leaves a trailing `\r`, causing opaque HTTP 502/auth errors unless an external shell wrapper strips `\r`.

## What Changes

- **Tool-Act Batch Gating (`context-chronological-recall-and-hygiene`):** When a single `Thought` batch contains both non-communicative tool act(s) and communicative act(s), Core SHALL defer or gate the communicative act(s) until tool receipts arrive and follow-up reasoning produces a grounded reply (preserving single-turn tool-only batches and pure conversational batches).
- **CLI Capability Plugin Option (`cli-interactive-chat`):** Add `--with-plugins` to `monoagens chat` to optionally connect configured capability plugins from `monoagens.toml`, and clearly document default `body-cli`-only behavior in `--help`.
- **Localized Notices & Env Secret Trimming (`runtime-hotfixes`):**
  - Localize gateway-emitted failure/guest notices using the soul's configured language (or matched user locale), defaulting to English when unspecified.
  - Trim leading/trailing ASCII whitespace (`\r`, `\n`, spaces) on secrets loaded from environment variables.
  - Include `removed_ids: Vec<EventId>` (IDs only, never stripped payload content) in Line-2 `DoorVerdict` audit payloads.
- **WhatsApp Privacy & System-Place Hygiene (`messaging-bodies-telegram-whatsapp`):**
  - Pseudonymize unmapped WhatsApp guest actor IDs deterministically before persisting into `events.actor` (while retaining adapter-local reply routing).
  - Refuse `chat.speak` directed at non-conversation place `wa:system` in live mode (keeping conformance probe behavior strictly scoped to probe mode if needed).

## Impact

- **Crates / plugins affected:** `crates/core` (thought batch gating & `DoorVerdict` detail), `crates/valve` (context door verdict recording), `crates/gateway` (notice templates, env secret loading, guest actor mapping), `crates/cli` (`chat --with-plugins`), `plugins/whatsapp` (`wa:system` refusal & guest pseudonymization).
- **Privacy & compatibility:** `DoorVerdict.removed_ids` stores opaque `EventId` numbers only (zero content leakage); binary event format remains backward-compatible via additive versioning.
