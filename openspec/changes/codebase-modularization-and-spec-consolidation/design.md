# Design: Codebase Modularization, Concurrency Hygiene & Spec Consolidation

## 1. Guiding Principle: Incremental Structural Refactor (No Rewrite)
Do not rewrite MonoAgens or alter its clean crate dependency DAG (`core -> protocol`, `plugins -> body-kit/body-sdk`). Refactor strictly inside existing crate boundaries in small, independently verifiable PRs so every existing test acts as a regression harness.

## 2. God-File Decomposition Map

| Current Monolith | LOC | Target Split | Invariant Preserved |
|---|---:|---|---|
| `crates/core/src/state/mod.rs` (`apply_event` 1,258L) | 2,961 | `state/{mod,apply_percept,apply_actions,apply_sleep,apply_governance}.rs` | Bit-identical `CoreState` projection and replay hashes |
| `crates/core/src/event.rs` (`encode/decode_opt_detail`) | 4,518 | `event/{mod,types,codec_percept,codec_turn,codec_governance}.rs` | Bit-identical `MGEV` wire encoding (`EventRecord::encode_bytes` / `decode_bytes`) |
| `crates/core/src/state/snapshot.rs` | 3,085 | `state/snapshot/{mod,core,books,neural}.rs` | Bit-identical snapshot versions & round-trip |
| `crates/core/src/turn/step.rs` | 3,852 | `turn/{step,inbound,wake,actions,receipts}.rs` | Identical single-loop turn ordering & record-first |
| `crates/gateway/src/config.rs` (`parse_config_document`) | 2,219 | `config/{mod,model,embed,valve,plugins,people,migrate}.rs` | Identical TOML parsing, error messages, and version migration |

`crates/core/src/turn/context_emit.rs` (2,145 LOC) is explicitly deferred to a follow-up refactor so this change stays bounded and reviewable.

Target **soft ceiling** for refactored business/handler functions: **<= 150 lines**; target file ceiling: **<= 800 lines** (excluding tests). Pure thin `match` dispatchers that only delegate each `EventKind` / `EventDetail` variant to a per-domain helper are exempt from artificial splitting.

## 3. Non-Poisoning Locks & Deadlock-Free Bounded Channels
- **Locks (zero new dependencies):** `parking_lot` is not present in the workspace. Introduce a small shared helper module in `crates/gateway` providing `lock_unpoisoned`, `read_unpoisoned`, and `write_unpoisoned` that recover from `PoisonError::into_inner()` while emitting a structured error diagnostic once per recovery. Migrate the 104 runtime `.lock()/.read()/.write().expect/unwrap()` sites across `crates/gateway/src/` to these helpers so a single task panic never cascades across unrelated gateway tasks.
- **Channels & Anti-Deadlock Backpressure Policy:** Replace `mpsc::unbounded_channel` with `mpsc::channel(cap)` using explicit per-channel policies so bounded capacity can never deadlock bidirectional stdio or locked paths:
  - **Never** call `.send().await` while holding a `std::sync::Mutex`/`RwLock` or inside a bidirectional stdio reader task (where the gateway waits for a plugin to drain stdin while the plugin blocks writing stdout).
  - `crates/gateway/src/waist2.rs:805` (`outbound_tx`, `cap = 256`–`512`): use `try_send`; on `TrySendError::Full`, emit structured error/warning diagnostics and return an explicit channel-saturated error (or mark the slow body degraded) rather than blocking the reader loop.
  - `plugins/telegram/src/main.rs:206-207` (`stdout_tx`, `req_tx`, `cap = 256`): use `try_send` with stderr saturation logging so bidirectional NDJSON I/O cannot deadlock.
  - `crates/gateway/src/runtime.rs:768` (`usage_tx`), `crates/gateway/src/cues.rs:78`, `crates/gateway/src/admin.rs:180`, `crates/gateway/src/preview.rs:462` (`cap = 256`–`512`): non-blocking `try_send` with structured saturation warning (telemetry/cues/preview/admin fan-out must never stall core turns).
  - `crates/gateway/src/runtime.rs:798` (`control_tx`, `cap = 256`): `try_send` from synchronous/locked callers with structured error propagation (or `send().await` strictly outside any lock for async admin callers).

## 4. Two-Phase OpenSpec Consolidation Strategy (53 Specs -> 7 Canonical Domains + Reserved 8th)
Renaming or deleting existing directories under `openspec/specs/` while other active changes (`qa-tool-flow-ux-and-audit-gaps`, `cross-adapter-agent-audience`, `waist-valve-and-bodies`, `lab-*`) still target legacy spec names would break `openspec archive` / spec sync. Therefore consolidation runs in two phases:

- **Phase A (this change — non-breaking):**
  1. Archive already-completed active changes (`messaging-tool-rag-and-ux-fixes`, `gemini-provider-and-chat-fixes`, plus `cross-adapter-agent-audience` if its live verification task completes).
  2. Create `openspec/specs/INDEX.md` indexing all **53** existing specs under the **7** canonical domains below (exact complete partition: `6 + 4 + 6 + 5 + 4 + 25 + 3 = 53`):
     1. `core-loop-and-memory` (6): `slim-core-harness`, `context-chronological-recall-and-hygiene`, `neural-controller`, `neural-training-pipeline`, `proactive-group-embed-s1`, `v3-synaptic-active-inference`
     2. `valve-rbac-and-approvals` (4): `hitl-governance`, `rbac-default-deny-and-discovery`, `guest-access`, `guest-dm-converse`
     3. `gateway-runtime-and-config` (6): `gateway-multi-body-daemon`, `config-reload`, `runtime-hotfixes`, `people-editor`, `adapter-identity-stability`, `adapter-readiness`
     4. `providers-and-embedders` (5): `model-picker-login`, `model-provider-catalog`, `model-purposes-and-usage`, `provider-config-cleanup`, `provider-key-scope`
     5. `plugins-and-messaging` (4): `capability-plugins-port`, `messaging-bodies-telegram-whatsapp`, `unified-plugins-rbac-approvals`, `multi-agent-coordination`
     6. `cli-and-tui` (25): `cli-interactive-chat`, `cli-plugin-lifecycle-and-ux`, `interactive-tui`, and all **22** `tui-*` specs (`tui-activity-feed` through `tui-verification-harness`)
     7. `lab-evaluation` (3): `lab-e2e-conversation-samples`, `lab-live-eval-hygiene`, `multiday-chat-lab`
- **Phase B (separate follow-up change after remaining active changes archive):** Physically merge the 53 spec directories into the canonical domain specs (adding an 8th domain `protocol-and-waist2` once `waist-valve-and-bodies` syncs `waist2-protocol`, `bodies`, `conformance-tck`, `valve`, `gateway`, `cli`, and folding `benchmark-*`/`memory-comparison` into `lab-evaluation`) with zero dropped `SHALL` requirements.

## 5. Workspace Cognitive Surface (Optional Follow-Up)
Document in root `README.md` / `AGENTS.md` the runtime core crate set (`protocol`, `core`, `store`, `valve`, `reason`, `gateway`, `cli`) vs evaluation (`lab`) vs UI (`tui`) vs experimental plugins (`ros2-bridge`, `a2a-bridge`, `sim-actuator`), and evaluate moving `lab` and experimental bridges into an excluded Cargo workspace (like `plugins/whatsapp` already is) once active `lab-*` changes conclude.
