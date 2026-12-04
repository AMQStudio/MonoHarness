# Design: Codebase Modularization, Concurrency Hygiene & Spec Consolidation

## 1. Guiding Principle: Incremental Structural Refactor (No Rewrite)
Do not rewrite MonoAgens or alter its clean crate dependency DAG (`core -> protocol`, `plugins -> body-kit/body-sdk`). Refactor strictly inside existing crate boundaries in small, independently verifiable PRs so every existing test acts as a regression harness.

## 2. God-File Decomposition Map

| Current Monolith | LOC | Target Split | Invariant Preserved |
|---|---:|---|---|
| `crates/core/src/state/mod.rs` (`apply_event` 1,258L) | 2,941 | `state/{mod,apply_percept,apply_actions,apply_sleep,apply_governance}.rs` | Bit-identical `CoreState` projection and replay hashes |
| `crates/core/src/event.rs` (`encode/decode_opt_detail` 1,670L) | 4,322 | `event/{mod,types,codec_percept,codec_turn,codec_governance}.rs` | Bit-identical `MGEV` wire encoding (`EventRecord::encode_bytes` / `decode_bytes`) |
| `crates/core/src/state/snapshot.rs` | 3,077 | `state/snapshot/{mod,core,books,neural}.rs` | Bit-identical snapshot versions & round-trip |
| `crates/core/src/turn/step.rs` | 3,848 | `turn/{step,inbound,wake,actions,receipts}.rs` | Identical single-loop turn ordering & record-first |
| `crates/gateway/src/config.rs` (`parse_config_document` 786L) | 2,181 | `config/{mod,model,embed,valve,plugins,people,migrate}.rs` | Identical TOML parsing, error messages, and version migration |

Target soft ceiling for new/refactored functions: **<= 150 lines**; target file ceiling: **<= 800 lines** (excluding tests).

## 3. Non-Poisoning Locks & Bounded Channels
- **Locks:** Audit the 265 runtime `.unwrap()`/`.expect()` sites (mostly `std::sync::Mutex::lock().expect(...)`). Introduce a tiny helper (or `parking_lot::Mutex` if approved under `cargo-deny` licenses) so lock acquisition never triggers cascading panic-on-poison across unrelated gateway tasks.
- **Channels:** Replace `mpsc::unbounded_channel` in `crates/gateway/src/waist2.rs:791`, `crates/gateway/src/runtime.rs:727`, `crates/gateway/src/cues.rs:78`, and `plugins/telegram/src/main.rs:206-207` with `mpsc::channel(DEFAULT_QUEUE_CAP)` (e.g. `256` or `1024`) with structured backpressure diagnostics on saturation.

## 4. OpenSpec Consolidation Strategy (53 -> ~8 Domain Specs)
Group existing specs by architectural domain with a redirect index (`openspec/specs/INDEX.md`) so every historical spec name maps clearly to its consolidated domain spec:
1. `core-loop-and-memory` (merges `slim-core-harness`, `context-chronological-recall-and-hygiene`, `neural-controller`, `neural-training-pipeline`, `proactive-group-embed-s1`, `v3-synaptic-active-inference`)
2. `valve-rbac-and-approvals` (merges `hitl-governance`, `rbac-default-deny-and-discovery`, `guest-access`, `guest-dm-converse`)
3. `gateway-runtime-and-config` (merges `gateway-multi-body-daemon`, `config-reload`, `runtime-hotfixes`, `people-editor`, `adapter-identity-stability`, `adapter-readiness`)
4. `providers-and-embedders` (merges `model-picker-login`, `model-provider-catalog`, `model-purposes-and-usage`, `provider-config-cleanup`, `provider-key-scope`)
5. `plugins-and-messaging` (merges `capability-plugins-port`, `messaging-bodies-telegram-whatsapp`, `unified-plugins-rbac-approvals`, `multi-agent-coordination`)
6. `cli-and-tui` (merges `cli-interactive-chat`, `cli-plugin-lifecycle-and-ux`, and the 16 `tui-*` specs)
7. `lab-evaluation` (merges `lab-e2e-conversation-samples`, `lab-live-eval-hygiene`, `multiday-chat-lab`)

## 5. Workspace Cognitive Surface (Optional Follow-Up)
Document in root `README.md` / `AGENTS.md` the runtime core crate set (`protocol`, `core`, `store`, `valve`, `reason`, `gateway`, `cli`) vs evaluation (`lab`) vs UI (`tui`) vs experimental plugins (`ros2-bridge`, `a2a-bridge`, `sim-actuator`), and evaluate moving `lab` and experimental bridges into an excluded Cargo workspace (like `plugins/whatsapp` already is) once active `lab-*` changes conclude.
