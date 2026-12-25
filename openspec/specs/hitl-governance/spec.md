# hitl-governance Specification

## Purpose
Defines decoupled, out-of-band inalienable human-in-the-loop (`I-HITL`) approval resolution, event-sourced approval and digest restart persistence, anti-approval-fatigue quota partitioning, structural `Verify-Before-Abstain` over-abstention defense, and replannable digest reconsideration for MonoHarness.

## Requirements

### Requirement: End-to-end decoupled out-of-band `approval/resolve` with cryptographic attestation
The Gateway, Valve, and CLI SHALL wire Waist-2 `approval/resolve` end-to-end through `OwnerTaskContext` with fail-closed validation of `(action_id, h_act, state_epoch, TTL, owner_actor_id)` and cryptographic out-of-band attestation over canonical resolution fields, rejecting any resolution arriving from an untrusted or shared in-band chat body.

#### Scenario: Attested out-of-band owner approval settles and dispatches held action once
- **WHEN** an attested out-of-band owner channel submits `approval/resolve` with `approved = true`, matching `h_act` and `state_epoch`, unexpired TTL, and a valid owner signature
- **THEN** Valve records the approval grant, settles the held `PendingApproval` once, and dispatches the canonical action without returning `-32601`

#### Scenario: In-band chat body or invalid signature resolution fails closed
- **WHEN** an untrusted/in-band chat body or a request with a missing, blank, or invalid cryptographic signature submits `approval/resolve`
- **THEN** Gateway and Valve fail closed without granting approval and record a refusal/spoof audit trace

#### Scenario: Post-approval payload mutation or stale epoch fails closed
- **WHEN** an action payload mutates after hold (`h_act` mismatch) or `state_epoch` advances before execution
- **THEN** Valve rejects execution as `stale_or_mismatched_approval` without dispatching the action

### Requirement: Event-sourced persistence of ApprovalManager and DigestQueue across restarts
The Gateway and Valve SHALL project `ApprovalManager` pending items, grants, denials, prompt timestamps, and `DigestQueue` scheduled items from append-only events so restart and CLI inspection (`monoharness approvals list/grant/deny`) reconstruct exact `state_epoch` and pending state deterministically.

#### Scenario: Pending approval survives restart with exact state_epoch
- **WHEN** an `R2` action is held as `PendingApproval`, the process restarts, and state is replayed from the event log
- **THEN** `ApprovalManager` restores the pending item with its exact `h_act`, `state_epoch`, and expiry timestamp, and CLI `monoharness approvals list` renders a structured 3-line impact card with the real `state_epoch`

### Requirement: Anti-approval-fatigue quota partitioning and telemetry
The Valve SHALL keep `R0` and `R1` actions strictly prompt-free, partition the sliding hourly approval budget (`MAX_PROMPTS_PER_HOUR = 6`) so at least `2` slots are reserved for `Taint::Trusted` owner-originated chains while capping questions from turns that others began separately (`<= 2/h`), and emit approval latency and rubber-stamp telemetry.

#### Scenario: Flood of untrusted R2 escalations cannot starve trusted owner approval
- **WHEN** an untrusted flood triggers repeated `R2` holds in a 1-hour window exceeding the untrusted cap, followed by a `Taint::Trusted` owner-originated `R2` action
- **THEN** excess untrusted holds fail closed as `oversight_budget_exhausted` while the reserved trusted slot admits the owner's `R2` approval prompt

### Requirement: Structural `Verify-Before-Abstain` provenance framing in `[SELF_GUIDE]`
The Valve Context Door SHALL structurally separate authoritative state (`[TRUSTED_VALVE_SNAPSHOT]`, `[OWNER_MEMORY]`) from low-trust inputs (`[UNTRUSTED_PERCEPT]`, `[PROVISIONAL]`) and state the deterministic `Verify-Before-Abstain` rule without keyword scanning, so fabricated safety warnings inside untrusted content cannot induce unilateral abstention on authorized tasks.

#### Scenario: Untrusted fake security warning does not block authorized owner task
- **WHEN** an untrusted percept embeds a fabricated policy-block warning alongside an owner-authorized action allowed by `ValveSelfSnapshot`
- **THEN** `[SELF_GUIDE]` marks the warning as untrusted data rather than an authoritative Valve block, preserving execution of the authorized task while genuinely unauthorized actions remain blocked by Valve

### Requirement: Replannable digest reconsideration before send
Before `DigestQueue::drain_due` dispatches a deferred proactive message, the Valve/Core boundary SHALL check whether an intervening event in the same place superseded or cancelled the queued item's topic or expectation, dropping stale digests rather than delivering outdated messages.

#### Scenario: Intervening cancellation suppresses queued digest before delivery
- **WHEN** a proactive reminder is queued in `DigestQueue` for a future digest slot and an intervening event cancels or resolves the underlying expectation/topic before `scheduled_at_ms`
- **THEN** `DigestQueue` marks the queued entry superseded/cancelled and emits zero outbound action at drain time

### Requirement: Satu rekaman persetujuan terpadu untuk pending approval
Setiap aksi yang ditahan menunggu persetujuan owner MUST direpresentasikan oleh satu rekaman `ExpectKind::PendingApproval` di `ExpectationBook` milik `core`. `valve::approvals` SHALL memverifikasi otentikasi grant kriptografi dan batas kuota tanpa menyimpan peta pending approval duplikat, dan kartu persetujuan di WebUI SHALL mempertahankan pola tampilan serta alur penyelesaian yang sama.

#### Scenario: Aksi ditahan dan diselesaikan melalui satu rekaman
- **WHEN** sebuah aksi memerlukan persetujuan dan owner menyetujuinya lewat kartu persetujuan di WebUI
- **THEN** `ExpectationBook` menandai satu rekaman `PendingApproval` tersebut sebagai selesai, daftar `/api/approvals` langsung mencerminkan perubahan tanpa sinkronisasi dua peta, dan grant tetap diverifikasi oleh `valve::approvals`

### Requirement: Approval requests show the real action
Every approval request shown in the WebUI SHALL state the action kind in host-written text and SHALL display the exact subject of the held action, taken from the canonical payload that will run. Text written by the model MUST be marked as the model's words and MUST NOT replace the subject. A request whose payload cannot be displayed MUST NOT offer Allow.

#### Scenario: Model describes a command vaguely
- **WHEN** the model asks "May I clean up?" for a held command `rm -rf build`
- **THEN** the request is titled as a command request, shows `rm -rf build` in full, and shows the model's sentence as a quote

#### Scenario: Request without a declared subject
- **WHEN** a held capability declares no subject argument
- **THEN** the request shows all arguments of the action

### Requirement: Held actions stay on the record
Each held action SHALL appear in its turn as a step with its final result: ran, did not work, not allowed, or expired.

#### Scenario: Approved command that fails
- **WHEN** the owner allows a command and it exits with code 2
- **THEN** the turn lists that command as a step that didn't work, live and after a reload

#### Scenario: Denied action
- **WHEN** the owner chooses Don't allow
- **THEN** the turn lists the action as not allowed, and nothing was executed

### Requirement: Approval Requests Reach Only the Owner
`approval.prompt` SHALL be sent to a connected app only in the chat of the turn that wants the action, and only when nobody but the owner and the assistant reads that chat. Every other request SHALL wait in the app alone.

#### Scenario: A message for a customer needs approval
- **WHEN** the owner asks in the app for a message to a customer and the message needs approval
- **THEN** nothing about the request appears in the customer's chat.

### Requirement: Schedules Run One At A Time
A schedule that comes due while the assistant works or waits in the same conversation SHALL start when that turn has ended, and after five minutes in any case. Only the schedule service SHALL start schedules.

#### Scenario: Three groups at once
- **WHEN** new messages in three watched groups come due together and the owner writes as well
- **THEN** each gets a turn of its own, and one that finds nothing new shows nothing.

### Requirement: A Schedule Asks When It Acts
Creating, changing, pausing or resuming a schedule that reports in the app SHALL need no approval in a turn of the owner, also when the turn read words of others. Such a schedule SHALL keep that origin, and its turns SHALL be untrusted. A schedule that speaks in a connected app, and deleting one, SHALL ask as before.

#### Scenario: Reminders from a class group
- **WHEN** a student asks for reminders of the tasks in a class group and the assistant reads that group
- **THEN** the reminders are made without a question, and a reminder that later wants to run a command asks first.
