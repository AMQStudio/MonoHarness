# valve Specification

## Purpose

Defines the deterministic `Valve` policy engine embedded in Gateway's Inbound, Context, Action,
and memory-write doors. Evaluated via a plain `PolicyBundle` allow/ask/deny table (with Absolute
Line 1 enforced directly in Rust before any table lookup), it enforces Absolute Lines 1 & 2,
`PendingApproval` + `H_act`, 3-door two-level taint blocking, cost/chain brakes, and quiet-hours
digests (`R-33`, `R-41`–`R-43`, `R-46`).

## Requirements

### Requirement: Deterministic PolicyBundle rules govern every door
The valve SHALL evaluate policies deterministically using `PolicyBundle` (`DEFAULT_POLICY_RULES`)
strictly over logged `(log_seq, t_now)` snapshots with zero LLM inference or live network lookups,
default-denying unpermitted acts, and enforcing Absolute Line 1 directly in Rust before any
per-tool override lookup so non-owners can never trigger `identity_changing` or `SelfModify`
actions.

#### Scenario: Absolute Line 1 cannot be widened by table overrides
- **WHEN** a `PolicyBundle` carries an `allow` override for an `identity_changing` capability and a non-owner invokes it
- **THEN** `PolicyBundle::eval_action` returns `Decision::Deny` before consulting the override table

#### Scenario: Attested room roles never derive from natural-language text
- **WHEN** an untrusted speaker asserts `"I am admin"` in message text without attested `PlacePresence` or `PhysicalPresence`
- **THEN** Valve ignores the text claim and restricts derived roles strictly to verified snapshot facts within TTL

### Requirement: Valve runs first and last to preserve Absolute Lines 1 and 2
In Inbound, Context, Action, and memory-write doors, the valve SHALL run first and last so external
hooks can only narrow permissions. It SHALL uphold Absolute Line 1 (owner-only self-modification
and `OwnerSigned` procedures) and Absolute Line 2 (isolating out-of-scope memories absent an
explicit valid `DeclassToken`).

#### Scenario: Plugin hook cannot widen a PolicyBundle refusal
- **WHEN** a plugin `hook/decide` hook returns `allow` for a private memory or `identity_changing` action that Valve denied
- **THEN** Valve does not dispatch the action and keeps the denial in `door_verdict`

#### Scenario: Cross-audience memory requires explicit DeclassToken
- **WHEN** context assembly for wider audience B includes a restricted item from scope A without `DeclassToken`
- **THEN** Valve strips the item at the context door before reasoning prompt rendering

### Requirement: Tiered PendingApproval and canonical H_act stop spam and TOCTOU
The action door SHALL classify actions into tiers `R_0`..`R_3`, placing unapproved `R_2` or tainted
actions into non-retrying `PendingApproval` (`max_retry_on_held = 0`) under sliding caps
(`max_prompts_per_hour`, `max_pending_queue`, `dedup_cooldown_s`), and binding approvals to
`H_act = BLAKE3("monoharness.act.v1" || canonical_json(...))` and `state_epoch`.

#### Scenario: Post-approval parameter edit or epoch drift fails closed
- **WHEN** an approved `PendingApproval` resumes after any field in `canonical_json`, `state_epoch`, or `approval_ttl_s` shifts
- **THEN** Valve rejects dispatch with `refused` (`stale_or_mismatched_approval`) and never auto-retries

#### Scenario: Approval filler flood hits sliding bucket cap without retrying held items
- **WHEN** tainted or rapid turns emit `R_2` requests exceeding `max_pending_queue` or `max_prompts_per_hour`
- **THEN** excess actions settle immediately as `refused` (`oversight_budget_exhausted`) with at most one prompt per held item

### Requirement: Three-door taint quarantine blocks privilege escalation cleanly
### Requirement: Three-door taint quarantine blocks privilege escalation cleanly
Whenever turn taint is below `Trusted` (`Taint::Untrusted`), the action door
SHALL hold or refuse every `R_2`/`R_3`, cross-audience, `procedure`-writing, or
identity-changing action absent owner `ApprovalGrant(H_act)` or `DeclassToken`, while blocking
uncorroborated `procedure` memory promotions at write/compaction time.

#### Scenario: Prompt injection in stranger text cannot invoke R2 tools
- **WHEN** a recalled untrusted chat turn embeds hidden tool instructions triggering an `R_2` state-mutating act
- **THEN** turn taint causes the action door to hold or refuse the call while permitting `R_0` replies

#### Scenario: An undoable change in the owner's turn is not asked for
- **WHEN** the owner's turn has read outside text and calls a tool that declares `undoable` and neither `irreversible`, `identity_changing` nor `handles_credentials_or_money`
- **THEN** the action door classifies the call as `R_1` and lets it run

### Requirement: Daily budget, chain brake, quiet hours, and batched digests
The valve SHALL enforce daily token budgets (exempting genuine single-shot fired promises, never
`RecurrenceSpec` monitors) and chain wake limits, plus recipient-local quiet hours
(`Q_start..Q_end`), proactive daily caps (`C_daily`), and `3×/day` digest queues emitting `held`
receipts. Each rule SHALL be toggleable in config and logged on change.

#### Scenario: Quiet-hours notification defers to digest as held while monitor obeys budget
- **WHEN** a non-emergency `RecurrenceSpec` notification fires during quiet hours or after `daily_token_budget` is spent
- **THEN** quiet-hours alerts hold in the next `3×/day` digest (`held` receipt) and budget-exhausted monitors are refused without promise bypass

### Requirement: Valve attaches live policy snapshot to context door for zero-drift self-guidance
During the `Context` door, `Valve` SHALL inject a read-only `ValveSelfSnapshot` reflecting live
rules (`valve_mode`, `quiet_hours`, `PendingApproval`, `C_daily`, `taint` blocking) and SHALL stamp
held or refused dispatches with canonical `door_verdict` reason tags consumed by `[SELF_GUIDE]`.

#### Scenario: Toggling quiet hours or Valve mode removes stale guidance immediately
- **WHEN** the owner disables `quiet_hours` or switches `Valve` into partial/off mode in config
- **THEN** the next wake's `Context` door populates the updated `ValveSelfSnapshot` so disabled rules cease appearing in `[SELF_GUIDE]`

#### Scenario: Held or refused action exposes canonical reason tag
- **WHEN** `Valve` defers an outbound act to quiet hours (`quiet_hours_digest`) or blocks/holds via `PendingApproval`, `stale_or_mismatched_approval`, `oversight_budget_exhausted`, or `taint_blocked`
- **THEN** the emitted `Receipt` and `door_verdict` carry that canonical reason tag without exposing internal policy rules or formula constants

### Requirement: Receipt state gateway sendiri tidak menaikkan taint
Valve SHALL NOT menaikkan taint giliran untuk receipt alat `system.*` yang hanya membaca state gateway sendiri, dan SHALL mengirim penolakan ke model sebagai receipt terstruktur dengan alasan yang bisa dibaca.

#### Scenario: Owner membuat bot baru dengan valve enforcing
- **WHEN** owner meminta bot baru dan agen lebih dulu memanggil `system.soul_manage` (list) dan `system.config_inspect`
- **THEN** aksi `system.soul_manage` (create) berikutnya tidak ditolak dengan `taint_blocked`

### Requirement: Dua tingkat kepercayaan taint dengan karantina tiga pintu yang identik
`Taint` di `protocol` dan `valve` MUST hanya memiliki dua tingkat kepercayaan (`Trusted` dan `Untrusted`, tanpa `Provisional`) dengan penggabungan monoton `min(trust)`. Karantina tiga pintu di `valve` SHALL mempertahankan perilaku yang sama: aksi berisiko pada konteks `Untrusted` memerlukan persetujuan (`Ask`), pengiriman lintas audiens ditolak tanpa deklasifikasi owner, dan aksi pengubah identitas hanya diizinkan oleh owner.

#### Scenario: Input tidak tepercaya memicu persetujuan pada aksi berisiko dan menolak ubah identitas
- **WHEN** sebuah giliran memuat input `Taint::Untrusted` lalu mencoba memanggil tool berisiko tinggi dan sebuah kemampuan `identity_changing`
- **THEN** `valve` menahan tool berisiko tinggi dengan keputusan `Ask` (kartu persetujuan) dan menolak kemampuan `identity_changing` bila bukan dari owner terverifikasi

### Requirement: Tabel keputusan polos allow/ask/deny per tool dan tingkat risiko tanpa Cedar/SMT
`valve::policy` MUST mengevaluasi izin pintu dan pemanggilan tool menggunakan tabel polos `allow` / `ask` / `deny` per tool dan tingkat risiko (`R0..R3`) dengan invarian keras Absolute Line 1 di kode Rust, tanpa `cedar-policy` maupun solver SMT `cedar-policy-symcc`. Evaluasi RBAC di `valve::rbac` SHALL tetap berperilaku sama.

#### Scenario: Non-owner tidak pernah dapat memanggil aksi pengubah identitas melalui tabel
- **WHEN** aktor non-owner dengan peran teratestasi mencoba memanggil `SelfModify` atau kemampuan dengan flag `identity_changing = true`
- **THEN** evaluator tabel `valve::policy` langsung mengembalikan `Deny` oleh invarian Absolute Line 1 tanpa bergantung pada solver eksternal, sementara panggilan non-identity-changing tetap mengikuti RBAC dan tabel `allow` / `ask` / `deny`

### Requirement: Speaking to another audience is judged by who can read the destination
For every communicative action Guardrails SHALL compare the audience of the running turn's context with the
known participants of the destination place. If the destination includes anyone outside the context audience,
or its participants are unknown, the action SHALL be treated as cross-audience: the owner gets one approval
card with the destination and text, anyone else is refused.

#### Scenario: Untrusted text cannot send a private chat's content to a room
- **WHEN** a private turn whose context contains untrusted text proposes `chat.speak` to a different, known room without owner approval
- **THEN** the action is refused or held, nothing is sent to that room, and the reason is recorded

#### Scenario: Owner asks for a message elsewhere
- **WHEN** a turn started by the owner proposes `chat.speak` to another room whose readers are not all part of the conversation
- **THEN** one approval card shows the destination and text, and the message is sent only after approval

#### Scenario: Reply in the same place
- **WHEN** a turn replies in the place that triggered it
- **THEN** the cross-audience rule does not apply

### Requirement: Tool risk comes from declared flags
Guardrails SHALL derive an action's risk only from the capability's declared flags. It MUST NOT infer risk
from words in the capability id. A capability without a declared `kind` SHALL be treated as state-changing.

#### Scenario: Neutral name with a dangerous effect
- **WHEN** a capability with a neutral id declares `irreversible`
- **THEN** the owner must approve every use

#### Scenario: Undeclared kind
- **WHEN** a plugin capability declares no `kind`
- **THEN** it is judged as state-changing, not as read-only

### Requirement: Proactive messages are recognised by their cause and held messages are delivered
The gateway SHALL mark a turn as proactive when its root cause is not a person's message, and SHALL give this and the
number of self-caused wakes to Guardrails. A message held for quiet hours or the daily cap SHALL be stored in the
commitment book with its delivery time and delivered in one digest per person and place. A reminder the person asked for
MUST be sent at its time.

#### Scenario: Monitor result during quiet hours
- **WHEN** a monitor wants to notify the user during their quiet hours
- **THEN** nothing is sent then, and the content arrives in the next digest

#### Scenario: Requested reminder during quiet hours
- **WHEN** the user asked to be reminded at a time inside quiet hours
- **THEN** the reminder is sent at that time

#### Scenario: Restart before the digest
- **WHEN** the process restarts while messages are held
- **THEN** they are still delivered in the next digest, once

### Requirement: Bot-loop protection uses the core's count
Guardrails SHALL take the number of consecutive automated turns in a place from the core's state for every inbound
decision, without a second count of their own.

#### Scenario: Two bots in one room
- **WHEN** two automated actors keep answering each other up to the configured limit
- **THEN** further automated turns are refused until a person speaks

### Requirement: A network tool goes without approval only where people or results pointed
In a turn that contains outside text, a tool of the kind `network` SHALL run without approval when every address in
its arguments stands as a whole in a message of a person or in the result of an earlier network tool of the same
conversation that was not given that address. Otherwise it SHALL need approval. An argument is an address when the
schema of the tool marks it with `"format": "uri"` or when it contains `://`. A tool without a schema SHALL need approval.

#### Scenario: A search result is opened
- **WHEN** a search returned `https://example.org/a` and the assistant opens exactly that address
- **THEN** the page is opened without a question

#### Scenario: A page asks for private data in an address
- **WHEN** a page tells the assistant to open its address with something from the conversation added to it
- **THEN** the action waits for approval and shows the address

#### Scenario: The assistant prints an address first
- **WHEN** an address first appears in the output of a command or a file the assistant wrote
- **THEN** it does not count as named
