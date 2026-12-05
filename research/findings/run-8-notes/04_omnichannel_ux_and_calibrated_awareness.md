# Run 8 Supporting Note 04 — Omni-Channel Companion UX & Calibrated Self-Awareness (`R-75`)

- **Date:** `2026-12-05`
- **Track:** `R-75` (WhatsApp / Telegram / CLI / TUI Conversational Ergonomics, Grounded Provenance & Operator Meta-Awareness)
- **Verification Discipline:** Grounded in `crates/reason/src/render.rs`, `crates/gateway/src/notices.rs`, `docs/messaging-bodies.md`, and cross-channel companion harness benchmarks (OpenClaw, Letta, Claude.ai, ChatGPT). Reconciled against `ARCHITECTURE.md` invariants (zero hardcoded platform tables in Gateway, zero keyword heuristics in Core).

---

## 1. Natural Place, Time & Identity Framing (Deterministic Core + Human Projection at Render Edge)

- **Canonical IDs inside Core & Action Payloads; Human Labels at Render Edge:**
  - Core passes opaque `PlaceId` and `ActorId` on every `ContextSegment`.
  - Gateway constructs a **data-driven, platform-agnostic** `RenderExtras` projection using plugin-declared `_meta.display_name` / `PluginConfig.display_name` + `BodyRouter.place_to_body` (zero hardcoded `"wa:" -> "WhatsApp"` string tables!) and `[[person]]` / `RoleDefinition` metadata (strictly filtered by `VisibleScope`).
  - Example rendered segment header: `id=1769 place=wa:dm:... [WhatsApp] by=per_owner [owner: Muqsith] time=2026-12-05T03:42:17Z (10:42 WIB) basis=observed ...`.
- **Three-Tier Time Presentation:**
  - Storage & replay stay strictly **UTC epoch ms** (via injected `Clock`).
  - `[TEMPORAL]` displays both UTC and configured local wall-clock (`local_now=2026-12-05 10:42 WIB (Sat, Asia/Jakarta, UTC+07:00)`).
  - Conversational replies use relative + local time for `< 48h` (*"tadi di WhatsApp sekitar 10:42 WIB"*, *"kemarin di terminal"*) and absolute local date/time beyond `48h`.
- **Output Hygiene (1 concise line in `[ANCHOR]`):** Never expose opaque internal IDs (`wa:dm:...`, `tg:dm:...`, `per_owner`, `id=1769`, `credence=0.80`, raw UTC unless asked) in normal chat replies.

---

## 2. Episodic Source Attribution & Calibrated Uncertainty Ladder

- **Preventing Confabulation (Learning from ChatGPT's Dreaming Failure Mode):**
  - Every `[RECALLED]` and `[PLACE_TAIL]` segment carries explicit `place=` + `time=` + `by=`.
  - Chronological ordering (already enforced in `render_recalled`) + distinguishing `by=soul` restatements vs earliest declarative user segments stops the model from mistaking a 22-second-old question echo (`"kopi tubruk?"`) for the original declaration (`id=6` at `cli:terminal`).
- **3-Tier Epistemic Calibration:**
  1. **Grounded verbatim (`recollected` + `verbatim` + `place` + `time`):** State directly & naturally (*"Kamu nyebut itu tanggal 3 Des di terminal..."*).
  2. **Partial / gist-only (`familiar` or `gist`):** Hedge honestly (*"Seingatku kamu pernah nyebut kopi tubruk, tapi catatan ringkasnya nggak nyimpan jam pastinya"*).
  3. **Absent from context:** Never guess a channel or timestamp — state plainly (*"Di riwayat yang kebuka sekarang belum kelihatan catatan asalnya"*) or invoke explicit `memory.recall` with a targeted query first.

---

## 3. Two-Layer Meta-Awareness UX (Config, Context, Usage, Tools, Privacy)

What operators & chat users genuinely ask an agent about itself:
1. *"Kamu pakai model apa / mode mikir apa?"* (model, provider, compute tier / reasoning effort)
2. *"Sisa kuota / budget / context berapa?"* (daily token budget, context budget bytes / dropped items)
3. *"Plugin / channel apa aja yang aktif?"* (connected bodies/plugins & status)
4. *"Role-ku apa / siapa yang boleh chat?"* (caller role, RBAC permissions, guest policy)
5. *"Kenapa kamu nggak bisa akses X?"* (Valve refusal/hold reason, approval required, quiet hours)

### Layer A — Zero-LLM Deterministic Slash Commands (Instant, 0 Tokens, RBAC-Scoped)
Extend existing `/help`, `/whoami`, `/roles` (`docs/messaging-bodies.md:121`) with:
- `/status`: Concise localized (`en`/`id`) readout of active model, reasoning mode, daily token budget used/remaining, connected plugins/bodies, quiet hours. Strictly RBAC-scoped (guests only see `/help` & `/whoami`, never owner topology or budget).
- `/context` (owner/operator-only): Current context budget usage, recalled count, dropped-item count, static-prefix cache status.

### Layer B — Compact Dynamic `[RUNTIME]` Block (Cache-Safe, ~40–60 Tokens)
- Move volatile per-turn fields (`scope: place=...`, `audience=...`, `daily_cap_remaining`, `pending_approval`, `quiet_hours_active`) **out of `static_prefix`** into a compact dynamic block right before `[TEMPORAL]`, restoring high prompt-cache hit rates.
- Populate strictly RBAC-scoped non-secret runtime facts: active model/effort, soul name/language, daily budget remaining, context budget fill + evicted-item count (`dropped_items.len()`), caller role, connected bodies/plugins (owner scope only).

---

## 4. Omni-Channel Messaging Ergonomics (WhatsApp / Telegram / CLI / TUI)

1. **Adapter-Side Formatting & Anti-Markdown-Bleed (Edge Translation):**
   - Keep Core/Reason Markdown-neutral; let `body-whatsapp` translate CommonMark (`**bold**` -> `*bold*`, headings/tables -> clean mobile bullets) and `body-telegram` use sanitized `HTML` parse mode with automatic plain-text fallback on Telegram 400 parse errors. CLI/TUI keeps full Markdown.
2. **Mobile-First Conciseness & Honest Pacing:**
   - Keep `d_art = 0 ms` (zero fake typing delays); emit genuine `working_cue` at `1 s` and refresh native `typing`/`composing` every ~4 s during long tool runs so mobile indicators do not expire early.
   - Split long messages at paragraph boundaries (`\n\n`) rather than mid-sentence at 4096 bytes.
3. **Smart Reply-Threading (`reply_to_message_id`):**
   - Anchor with `reply_to_message_id` in group chats (`wa:group:*`, `tg:group:*`) or coalesced/delayed multi-bubble turns; omit quote clutter on clean 1:1 DM ping-pong.
4. **Register & Language Mirroring (`ID` / `EN`):**
   - Keep deterministic `notices.rs` neutral and localized via `[soul] language`; let LLM replies mirror the user's natural language and register without sycophantic preambles or internal meta-talk (*"Berdasarkan `[RECALLED]` dengan credence 0.85..."*).
