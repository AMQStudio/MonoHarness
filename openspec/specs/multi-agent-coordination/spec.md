# multi-agent-coordination Specification

## Purpose
Defines deterministic protocol, Valve, Core, and A2A bridge mechanisms that prevent inter-agent ping-pong loops, multi-bot chorus flooding, multi-hop delegation cycles, and integrative-compromise expertise neglect in shared multi-party group chats while preserving `ARCHITECTURE.md` invariants.

## Requirements

### Requirement: Additive edge-attested peer metadata in protocol
The protocol SHALL support strictly additive `#[serde(default)]` `automated_peer: bool` on `ActorFacts` (translated strictly from platform/body attestation at the edge, never from natural-language text) and `peer_expertise_margin: Option<f32>` on `Percept` (bounded `[0.0, 1.0]` cosine margin computed at the edge).

#### Scenario: Legacy protocol payloads deserialize cleanly with neutral defaults
- **WHEN** an existing serialized `ActorFacts` or `Percept` JSON payload omits `automated_peer` and `peer_expertise_margin`
- **THEN** deserialization succeeds with `automated_peer = false` and `peer_expertise_margin = None`

### Requirement: Deterministic Valve `PeerLoopBrake` and A2A multi-hop cycle guard
The Valve SHALL track consecutive automated-actor turns per place (including unthreaded flat rooms without `reply_to`) from the event log, trip `ValveReasonTag::PeerLoopBrake` when `consecutive_automated_turns >= max_consecutive_automated_turns` (default `4`), reset the counter to `0` on any non-automated turn, and enforce `max_a2a_hops` (default `3`) alongside `hop_count` / `visited_agents` cycle detection in `plugin-a2a-bridge`.

#### Scenario: Flat-room bot ping-pong stops deterministically and resets when a human speaks
- **WHEN** two automated peers exchange messages in a shared room without `reply_to` links until `consecutive_automated_turns` reaches `max_consecutive_automated_turns`
- **THEN** Valve refuses or holds further autonomous automated-turn wakes with `PeerLoopBrake`, and immediately resets the counter to `0` when a non-automated actor speaks

#### Scenario: Transitive A2A delegation cycle fails closed
- **WHEN** an outbound `a2a.*` delegation exceeds `max_a2a_hops` or revisits an agent already present in `visited_agents`
- **THEN** Valve or `plugin-a2a-bridge` fails closed with `ReceiptOutcome::Refused` (`ERR_A2A_CYCLE`) without dispatching the remote task

### Requirement: Scoped peer commitment guard and seeded expertise-scaled `OpenWait` jitter
The Core harness SHALL disable unconditional `CommitmentInputs::turn_allocated` bypass when an `automated_peer` repeatedly addresses the soul after `consecutive_automated_turns >= 2` (routing the event through neural/neutral gating instead), and SHALL apply deterministic `SeededRng` per-soul jitter scaled by `(1 + 2 * peer_expertise_margin)` to `OpenWait.due_ms` in multi-participant rooms so faster or specialist peers answer first and slower bots cleanly emit `DecisionReason::Yielded`.

#### Scenario: Repeated peer-bot mention cannot force infinite wake loop
- **WHEN** an `automated_peer` addresses the soul in consecutive bot-only turns after `consecutive_automated_turns >= 2`
- **THEN** Core does not force `DecisionReason::Commitment`, allowing the gate and Valve loop brake to suppress the loop

#### Scenario: Seeded jitter and expertise margin prevent homogeneous multi-bot chorus
- **WHEN** an open question arrives in a room with multiple bots (or a higher-expertise specialist peer with `peer_expertise_margin > 0`)
- **THEN** Core deterministically spreads `OpenWait.due_ms` via `SeededRng` scaled by `peer_expertise_margin`, cancelling `OpenWait` with `DecisionReason::Yielded` when another peer replies first

### Requirement: Cross-soul delegation chain
Inter-soul delegation SHALL carry an explicit chain {tenant_id, origin_soul_id, delegator_soul_id, hop_count, visited_souls} with configurable depth bound. Exceeding depth or revisiting a soul SHALL fail closed with a recorded refusal in both soul logs. Chain elements SHALL derive from edge attestation, never from model text.

#### Scenario: Delegation cycle across souls fails closed
- **WHEN** soul A delegates to B and B delegates back toward A beyond the visited set
- **THEN** the revisiting delegation is refused, no task executes, and both souls record the refusal with full chain

#### Scenario: Depth bound stops long chains
- **WHEN** hop_count reaches the configured maximum
- **THEN** further delegation is refused ERR_SOUL_BOUND-equivalent with chain recorded

#### Scenario: Cancellation and restart outcomes are recorded, never silent
- **WHEN** a running delegation is cancelled or the gateway restarts mid-task
- **THEN** cancellation is requested without falsely claiming immediate stop, restart reconciles the task to unknown, and both soul logs record the outcome with chain provenance

### Requirement: Default-deny sharing with provenance
Souls SHALL share no places, visibility, or linked actors by default. Sharing SHALL exist only where the human owner explicitly configures shared places or links. Inter-soul percepts SHALL record origin soul, delegation chain, automated_peer attestation, and taint in the receiving soul log; trust segments SHALL NOT classify peer-originated content as soul-originated.

#### Scenario: Unshared souls cannot see each other
- **WHEN** soul A acts in a place not shared with soul B
- **THEN** B receives no percept, recall, or commitment from that act

#### Scenario: Shared place preserves provenance
- **WHEN** soul A addresses soul B in an owner-configured shared place
- **THEN** B records the percept attributed to A with chain and attestation, applies loop brakes, and answers under its own Valve/RBAC

### Requirement: Setiap tugas delegasi dan pekerjaan latar ditutup dengan TaskReport terstruktur
Setiap tugas delegasi antar-soul dan pekerjaan latar MUST diakhiri dengan satu `TaskReport` terstruktur yang memuat `status`, `result`, `artifacts`, `decisions`, `remaining_work_or_risks`, `lessons`, dan `event_refs`. `TaskReport` normal SHALL ditulis di dalam konteks kerja tugas yang sama tanpa panggilan model ringkasan terpisah, dan peminta tugas MUST hanya menerima `TaskReport` tersebut tanpa transkrip penuh.

#### Scenario: Delegasi antar-soul selesai dan hanya mengirim TaskReport ke peminta
- **WHEN** sebuah soul penerima menyelesaikan tugas delegasi yang melibatkan beberapa pemanggilan tool dan menghasilkan artefak
- **THEN** soul penerima menulis `TaskReport` terstruktur di konteks yang sama, dan soul pengirim hanya menerima `TaskReport` beserta `event_refs` tanpa transkrip penuh langkah internal

### Requirement: Fallback TaskReport deterministik dari log tanpa panggilan model
Ketika tugas delegasi atau pekerjaan latar tidak dapat selesai secara normal karena konteks penuh, anggaran habis, timeout, atau crash, runtime MUST menyusun fallback `TaskReport` secara deterministik dari log event tanpa memanggil model, dengan `status = "incomplete"`, daftar pemanggilan tool terakhir, artefak yang sudah tercatat, dan `event_refs`.

#### Scenario: Tugas berhenti karena anggaran habis menghasilkan fallback TaskReport
- **WHEN** sebuah pekerjaan latar atau delegasi terhenti di tengah jalan karena batas anggaran atau crash sebelum model menulis laporan
- **THEN** runtime membangun fallback `TaskReport` dari log event tanpa memanggil model dengan `status = "incomplete"`, artefak yang sudah tercatat, pemanggilan tool terakhir, dan `event_refs` yang valid

### Requirement: Group channels and assistant pairs
The gateway SHALL persist multi-assistant channel records (`web:ch-<id>`) and read-only assistant pairs (`web:pair-<a>+<b>`, sorted ids) atomically in `channels.json`. A person's message in a channel SHALL be recorded once in every member's log and start turns only for addressed members; unaddressed members SHALL produce no gate decision or jitter.

#### Scenario: Unaddressed channel member stays silent with zero model calls
- **WHEN** a person sends a message calling only one member of a multi-member channel
- **THEN** every member records the message once, only the addressed member calls the model, and unaddressed members emit no gate decision

### Requirement: Deterministic and director-backed channel routing
The gateway SHALL resolve channel recipients in priority order (`to`, `@Name`/`@all`/start/comma, single member, reply, last asking) without a model call before invoking the stateless `ModelPurpose::Classify` director. Redirecting a message (`POST /api/messages/{id}/route`) SHALL stop and retract the wrong assistant's output from both the conversation view and future prompts.

#### Scenario: Autonomous peer exchanges terminate with one summary
- **WHEN** assistants exchange messages via structured envelopes with `needs_reply: true`
- **THEN** the harness ends the exchange on duplicate utterance, cost/answer limits, or finished progress and asks the main assistant to summarize without requiring a user continue action

### Requirement: Scoped peer contact with reuse
Assistants SHALL contact peers through `assistant.ask` and `assistant.hand_over` over the delegation queue, refusing with `peers_off` when disabled on either assistant and reusing still-valid durable answers from the pair log before waking the target.

#### Scenario: A question that was answered before
- **WHEN** an assistant asks a peer something that the pair log already answers and the answer is still valid
- **THEN** it gets that answer with its date and the peer makes no model call

#### Scenario: Contact is turned off
- **WHEN** either assistant has contact with others turned off
- **THEN** the call is refused with `peers_off`

### Requirement: Unified action registry and non-light proposals
Every settable `config_schema` key and domain management action SHALL have a risk-classified entry in `action_registry`. Non-`Light` proposals SHALL remain `open` regardless of approval mode until approved by the owner, and supplied secrets SHALL go directly to the secret store without entering logs, prompts, or messages.

#### Scenario: An assistant proposes a deletion
- **WHEN** an assistant that is always approved asks to delete another assistant
- **THEN** a card shows the consequence and nothing is deleted until the owner applies it

#### Scenario: A small change
- **WHEN** an assistant changes its own colour
- **THEN** the change applies at once and the card offers to undo it
