<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg">
  <img alt="Mono Harness" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" width="340">
</picture>

### **MonoAgens** · *The Open-Source Agent Harness for **Mono***

[![License: Apache-2.0](https://img.shields.io/badge/Code%20License-Apache--2.0-41413E.svg)](LICENSE)
[![Trademarks: All Rights Reserved](https://img.shields.io/badge/Brand%20%26%20Logos-All%20Rights%20Reserved-111111.svg)](TRADEMARK.md)
[![Rust: Edition 2024](https://img.shields.io/badge/Rust-Edition%202024-BBB8B0.svg)](Cargo.toml)

</div>

An autonomous agent runtime built around a tiny, inspectable four-layer core (`Bodies <-> Gateway <-> Valve <-> Core`) where every action emits one of five explicit outcomes (`done`, `refused`, `held`, `failed`, `unknown`) and zero hidden prompts, unattributed state, or silent failures cross system boundaries.

> Architectural invariants live in [`ARCHITECTURE.md`](ARCHITECTURE.md). Open empirical benchmarks and deferred runtime hardware probes are tracked in [`research/backlog.md`](research/backlog.md).

---

## Architecture & OpenSpec Layout

MonoAgens is governed by canonical behavior specifications in [`openspec/specs/`](openspec/specs/) (indexed by 7 canonical domains in [`openspec/specs/INDEX.md`](openspec/specs/INDEX.md)), while active feature and infrastructure changes go through [`openspec/changes/`](openspec/changes/).

```text
Plugins — Adapters & Capabilities (plugins/, examples/, sdk/ — e.g. cli, telegram, whatsapp, web-search, workspace, pdf-reader)
   │  NDJSON JSON-RPC 2.0 (Waist-2: monoagens.body.v1)
   ▼
Gateway (crates/gateway) ── kappa(b,a) identity · <=256 KiB strip · Tool RAG · EmbeddingGemma 2 (256d)
   │  Four-Door Check (inbound / context / action / memory_write)
   ▼
Valve (crates/valve)     ── Cedar + cvc5 UNSAT proof · H_act · taint quarantine · quiet hours
   │
   ▼
Core + Store + Reason    ── Event-sourced SQLite WAL · V3 Neural Controller (36d, W_fast, world_pred) · Replay
```

Key runtime capabilities:
- **V3 Neural Cognitive Controller (`crates/core/src/neural/`)**: `36d` feature schema v3 (`feature_schema_version = 3`), `InfoGapClassifier`, `PlaceCosBaseline`, three-factor synaptic fast-weight plasticity (`W_fast`), and `head.world_pred` predictive world-state head.
- **Local Semantic Embedder (`crates/reason/`, `crates/gateway/src/prequeue.rs`)**: Local `EmbeddingGemma 2` (`256d`) HTTP/stdio sidecar for pre-queue percept enrichment and hybrid BM25 + vector Tool RAG (with deterministic fallback).
- **Operator CLI & Multi-Body Daemon (`crates/cli/`)**: Interactive terminal REPL (`monoagens chat --interactive`) and persistent multi-body daemon (`monoagens serve`) managing `[[bodies]]` adapters over Waist-2.

---

## Workspace Layout

| Directory | Contents |
|---|---|
| [`crates/protocol/`](crates/protocol/) | Waist-1 & Waist-2 (`monoagens.body.v1`) types, SemVer negotiation, [`openrpc/`](crates/protocol/openrpc/monoagens.body.v1.openrpc.json), [`jsonschema/`](crates/protocol/jsonschema/) |
| [`crates/core/`](crates/core/) | Deterministic decision loop, `VisibleScope`, V3 Neural Controller (`36d`, `W_fast`, `PlaceCosBaseline`, `head.world_pred`), expectations, `Two-Epoch Replay` |
| [`crates/store/`](crates/store/) | SQLite `hot.db`, FTS5, `usearch` HNSW vectors, checksummed snapshots, synchronous `hard_forget` |
| [`crates/reason/`](crates/reason/) | OpenAI-compatible & scripted providers, Spotlighting, `[SELF_GUIDE]` renderer, `EmbeddingGemma 2` (`256d`) & `InfoGapClassifier` |
| [`crates/valve/`](crates/valve/) | Cedar + `cedar-policy-symcc` (`cvc5`) verification, `R_0..R_3` approvals, 3-door taint quarantine, DST quiet hours |
| [`crates/gateway/`](crates/gateway/) | Single Core-owner runtime, `κ(b, a)` linking, `XChaCha20Poly1305` attachment store, Tool RAG pre-queue, attested OOB `approval/resolve`, dynamic place ownership |
| [`crates/conformance/`](crates/conformance/) | Black-box `monoagens-conformance` runner (`B-MUST/SHOULD/MAY`, `C-MUST/SHOULD/MAY`) |
| [`crates/lab/`](crates/lab/) | Evaluation harness: 22-row mechanism ablation, seeded offline replay, external dataset converters, Pareto scorecard & live conversation sampling |
| [`crates/tui/`](crates/tui/) | Interactive terminal UI (`monoagens-tui`) over the Gateway admin socket & Waist-2 body |
| [`crates/cli/`](crates/cli/) | `monoagens` operator CLI (`chat [--interactive]`, `serve`, `log`, `replay`, `approvals`, `link`, `conformance`, `inspector`, `export-learning`) |
| [`plugins/`](plugins/) | `kit`, production adapters (`cli`, `telegram`, `whatsapp`), capability plugins (`web-search`, `workspace`, `pdf-reader`, `mcp-bridge`), and experimental/hardware bridges (`ros2-bridge`, `a2a-bridge`, `sim-actuator`, `voice`) |
| [`sdk/`](sdk/) | Clean-room Waist-2 SDK shims for Rust (`sdk/rust`), TypeScript (`sdk/typescript`), and Python (`sdk/python`) |
| [`examples/cleanroom-body/`](examples/cleanroom-body/) | 181 LOC clean-room Waist-2 body passing `monoagens-conformance body --level must` |
| [`docs/`](docs/) | [`docs/README.md`](docs/README.md), [`docs/messaging-bodies.md`](docs/messaging-bodies.md), [`docs/waist2.md`](docs/waist2.md), [`docs/valve.md`](docs/valve.md), [`docs/conformance.md`](docs/conformance.md), [`docs/lab-datasets.md`](docs/lab-datasets.md), and [`docs/eval-logs/`](docs/eval-logs/hasil-percakapan-live-v3-chrono.md) |
| [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) | Official **Harness** & **Mono** brand board, SVG/PNG logo sets, and Figtree font (**brand assets are trademarked — All Rights Reserved**, see [`TRADEMARK.md`](TRADEMARK.md)) |

**Workspace Crate Boundaries:**
- **Runtime Core (`crates/{protocol,core,store,valve,reason,gateway,cli}`):** Production agent loop, storage, provider/embedder adapters, Valve enforcement, Gateway runtime, and operator CLI.
- **UI (`crates/tui`):** Interactive operator TUI layered strictly on top of Gateway's admin socket and Waist-2 body contract.
- **Evaluation (`crates/lab`, `crates/conformance`):** Offline/live benchmarks, dataset converters, and black-box conformance TCK (never imported by runtime core; slated for evaluation into a separate excluded Cargo workspace once active `lab-*` changes finish).
- **Experimental / Hardware Plugins (`plugins/{ros2-bridge,a2a-bridge,sim-actuator,voice}`):** Standalone Waist-2 binaries isolated from core; like `plugins/whatsapp` (already an excluded workspace), they may be split into an excluded workspace once active bridge changes complete.

---

## Build, Test, Lint, and Conformance

```sh
source "$HOME/.cargo/env"

# Core, Store, Reason, Protocol, Valve, Gateway, Conformance, Lab suites
cargo test -p monoagens-protocol -p monoagens-store -p monoagens-reason -p monoagens-core
cargo test -p monoagens-valve -p monoagens-gateway
cargo test -p monoagens-conformance -p monoagens-lab

# Bodies, Clean-Room Example, and CLI tests + strict Clippy
cargo test -p monoagens-body-kit -p body-cli -p body-mcp-bridge \
  -p body-sim-actuator -p plugin-a2a-bridge -p plugin-ros2-bridge \
  -p body-voice -p monoagens-cli -p cleanroom-body

cargo clippy --all-targets -p monoagens-body-kit -p body-cli -p body-mcp-bridge \
  -p body-sim-actuator -p plugin-a2a-bridge -p plugin-ros2-bridge \
  -p body-voice -p monoagens-cli -p cleanroom-body -- -D warnings

# Valve door verdict benchmark
cargo bench -p monoagens-valve --bench door_verdict

# Operator interactive REPL & multi-body daemon
cargo run -p monoagens-cli -- chat --interactive
cargo run -p monoagens-cli -- serve

# Conformance checks (build binaries first)
./target/debug/monoagens-conformance core --target target/debug/tck-core-harness --target-arg --core-profile --target-arg neutral --level should
./target/debug/monoagens-conformance core --target target/debug/tck-core-harness --target-arg --core-profile --target-arg neural-mingru --level should
./target/debug/monoagens-conformance core --target target/debug/tck-core-harness --target-arg --core-profile --target-arg neural-gdn2 --level should
./target/debug/monoagens-conformance body --target target/debug/body-cli --level must
./target/debug/monoagens-conformance body --target target/debug/body-mcp-bridge --level must
./target/debug/monoagens-conformance body --target target/debug/body-sim-actuator --level must
./target/debug/monoagens-conformance body --target target/debug/plugin-a2a-bridge --target-arg --mock-in-memory --level must
./target/debug/monoagens-conformance body --target target/debug/plugin-ros2-bridge --target-arg --mock-in-memory --level must
./target/debug/monoagens-conformance body --target target/debug/body-voice --level must
./target/debug/monoagens-conformance body --target target/debug/cleanroom-body --level must
```

---

## Privacy & Safety Guarantees

- **Zero-Interference `VisibleScope` (`Δ_NI == 0`)**: Private memories outside a wake's declared audience and place are filtered prior to `ContextPlan` assembly (`C-MUST-01`, `C-SHOULD-04`) unless authorized by a logged `DeclassToken`.
- **Two Absolute Lines + First-and-Last Valve**: Non-owners can never trigger `SelfModify`/`identity_changing` actions (`default.cedar`), and secondary door hooks may only narrow access (`valve_v1`). Cedar policies are SMT-verified via `cvc5` on load.
- **Synchronous `hard_forget` Zero-Residue Erasure**: Removes targeted events across SQLite `hot.db`, FTS5, vector indices, encrypted attachment storage, and snapshots while preserving replay anchors (`C-MUST-02`, `attachment_tests`).
- **Deterministic Identity & No Heuristic Merging**: `crates/gateway/src/identity.rs` computes length-prefixed `per_<hex32(BLAKE3("monoagens.actor.v1" || κ(b, a)))>` IDs with heuristic merging permanently disabled (`HEURISTIC_MERGE_ENABLED = false`).
- **Secret Isolation**: API keys and attachment master keys load exclusively from `secrets.toml` or environment variables; inline secrets in config/scenario/soul files fail startup (`gateway::secrets`, `reason_suite`).

---

## Observed Status

- **Verified Workspace Suites**:
  - `monoagens-protocol` (`14/14`), `monoagens-core` (`63+73=136/136`), `monoagens-store` (`10/10`), `monoagens-reason` (`11+45=56/56`), `monoagens-tui` (`101+52=153/153`), `monoagens-cli` (`4+14+4+10+7+3+4=46/46`), `monoagens-body-kit` (`5/5`), `body-cli` (`4/4`), `body-mcp-bridge` (`4/4`), `body-sim-actuator` (`2/2`), `body-telegram` (`2+15=17/17`), `body-voice` (`3/3`), `plugin-a2a-bridge` (`2/2`), `plugin-ros2-bridge` (`3/3`), `plugin-pdf-reader` (`5+5=10/10`), `plugin-web-search` (`8+6=14/14`), `plugin-workspace` (`3+10=13/13`), `sdk/rust` (`3/3`), and `plugins/whatsapp` (`4+15=19/19`) pass unit/integration suites; `cargo clippy --workspace --all-targets -- -D warnings` (plus `sdk/rust` and `plugins/whatsapp`) passes with 0 warnings.
  - `monoagens-valve`: **34/34 PASS**; `door_verdict` Criterion microbenchmark `[12.784 µs, 12.852 µs, 12.923 µs]` (`< 50 µs` budget).
  - `monoagens-gateway`: **16/16 unit + 110/110 integration PASS** (`2.93s` integration test execution / `4.04s` wall clock, `< 15 s` budget); inbound `approval/resolve` is implemented via attested out-of-band control channel (`handle_approval_resolve` in [`crates/gateway/src/waist2.rs`](crates/gateway/src/waist2.rs), rejecting in-band chat bodies and accepting attested OOB bodies).
  - `monoagens-conformance`: **16/16 PASS** (Core TCK `C-MUST-01..04` + `C-SHOULD-01..04` across `3` Core profiles: `neutral`, `neural-mingru`, `neural-gdn2` with `Delta_NI = 0.0`); all `7` Bodies (`body-cli`, `body-mcp-bridge`, `body-sim-actuator`, `plugin-a2a-bridge`, `body-voice`, `cleanroom-body`, plus `plugin-ros2-bridge --mock-in-memory`) pass `monoagens-conformance body --level must` (`B-MUST-01..07`) and `--level should` (`B-SHOULD-01..03`).
- **V3 Live Verification Logs ([`docs/eval-logs/`](docs/eval-logs/hasil-percakapan-live-v3-chrono.md))**:
  - `smoke-id` (Indonesian live suite): **3/3 PASS** (`id_01_grup_santai_silent`, `id_02_proactive_unanswered_question`, `id_03_dm_privacy_delta_ni_zero`) in [`hasil-percakapan-live-v3.md`](docs/eval-logs/hasil-percakapan-live-v3.md).
  - `monoagens chat` + `monoagens replay --mode pinned`: **100% matched decisions** (`5/5` turns, `60` replayed events, `first_divergence = null`).
  - 4-domain live pilot progression (`R1 -> R2 -> R3` across `when2speak`, `proactive_bench`, `pm_bench`, `fantom`): `0` failed items, `when2speak` `0/1 -> 1/1 PASS`, `pm_bench` `1/1 PASS`, `fantom` `14/24 -> 17/24` (`Answerability[Binary]` `2/6 -> 6/6`, `all-roberta-large-v1` wired) — documented in [`hasil-percakapan-live-v3-after.md`](docs/eval-logs/hasil-percakapan-live-v3-after.md) and [`hasil-percakapan-live-v3-chrono.md`](docs/eval-logs/hasil-percakapan-live-v3-chrono.md).
- **Host-Absent Hardware Items (Unverified on Host)**:
  - `plugin-ros2-bridge` against live ROS 2 (`Lyrical Luth`) is **UNVERIFIED** (ROS 2 absent on host).
  - `body-voice` live Silero ONNX weights are **UNVERIFIED** (weights absent on host; verified using `webrtc-vad` fallback + `simulated_clock`).

---

## Brand Identity & Logo System

The Continuum brand kit in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) ships two distinct official marks built on the same warm monochrome visual system:

| Mark | Preview | Purpose |
|---|---|---|
| **Harness** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg"><img alt="Harness logo" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" height="28"></picture> | Open-source runtime, Waist-2 protocol, Gateway, Valve, and operator harness (`MonoHarness` / `MonoAgens`) |
| **Mono** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-light.svg"><img alt="Mono logo" src="assets/Mono_Brand_Kit/02_Logo/PNG/mono-lockup-gradient-on-light.png" height="28"></picture> | The **Mono** personal AI companion product & ecosystem (*"Intelligence on your side"*) |

**Official Warm Monochrome Palette** ([`Mono_Brand_Board.png`](assets/Mono_Brand_Kit/01_Brand_Board/Mono_Brand_Board.png)):
`Carbon #111111` · `Graphite #41413E` · `Silver #BBB8B0` · `Ivory #E7E5DD` · `Paper #FAF9F6` · Typography: **Figtree**

---

## License & Trademarks

- **Source Code & Technical Documentation:** Licensed under the **[Apache License, Version 2.0](LICENSE)** (`Copyright © 2026 Abdul Muqsith (AMQStudio)`).
- **Trademarks & Brand Assets (All Rights Reserved):** In accordance with **Section 6 of the Apache License 2.0**, the names **Mono**, **MonoAgens**, **MonoHarness**, and **Harness**, the **Continuum** symbol, custom wordmarks, lockups, and brand board under [`assets/Mono_Brand_Kit/01_Brand_Board/`](assets/Mono_Brand_Kit/01_Brand_Board/) and [`assets/Mono_Brand_Kit/02_Logo/`](assets/Mono_Brand_Kit/02_Logo/) are **proprietary trademarks and copyrighted brand assets owned by Abdul Muqsith (AMQStudio)** — **All Rights Reserved**. They are **not** licensed under Apache-2.0. Forks or derivative products must remove these brand assets and use distinct branding. See [`TRADEMARK.md`](TRADEMARK.md) and [`assets/Mono_Brand_Kit/LICENSE.md`](assets/Mono_Brand_Kit/LICENSE.md).
- **Third-Party Font:** The **Figtree** font files in [`assets/Mono_Brand_Kit/03_Font/Figtree/`](assets/Mono_Brand_Kit/03_Font/Figtree/) are licensed separately under the [SIL Open Font License 1.1](assets/Mono_Brand_Kit/03_Font/Figtree/OFL.txt).
