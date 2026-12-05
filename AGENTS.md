# AGENTS.md

`openspec/specs/` is the source of truth for behavior. Every feature or behavior change goes
through a change in `openspec/changes/`. Never implement unapproved work or broad unrelated
refactors.

## OpenSpec

- `openspec list`
- `openspec validate <change-name> --strict`
- `openspec archive <change-name>`
- Domain index: `openspec/specs/INDEX.md` (maps all 53 specs into 7 canonical domains)

## Workspace Boundaries

- **Runtime core crates**: `crates/{protocol,core,store,valve,reason,gateway,cli}` + production plugins (`plugins/{kit,cli,telegram,whatsapp,web-search,workspace,pdf-reader,soul-tuning,mcp-bridge}`). Keep runtime changes minimal and strictly within these crates.
- **Interactive UI**: `crates/tui` (terminal operator interface consuming Gateway admin socket / Waist-2 body).
- **Evaluation & conformance**: `crates/lab` and `crates/conformance` (ablation, dataset converters, black-box TCK; excluded from runtime dependency DAG — candidate for separate excluded Cargo workspace once active `lab-*` changes conclude).
- **Experimental / hardware plugins**: `plugins/{ros2-bridge,a2a-bridge,sim-actuator,voice}` (isolated Waist-2 binaries; candidate for excluded workspace alongside `plugins/whatsapp` once active bridge changes finish).

## Commands

- One test: `cargo test -p monoagens-core <test_name>`
- Lint: `cargo clippy --workspace -- -D warnings`

## Dependencies & Documentation

- Always target the **latest stable release** of Rust (`rustup` stable, Edition 2024), TypeScript/Python runtimes, and Cargo/npm/PyPI dependencies pinned in lockfiles (`Cargo.lock`, `uv.lock`, `package-lock.json`) rather than freezing stale patch versions in specs.
- Query the **`context7`** MCP (`resolve-library-id` -> `query-docs`) for up-to-date official documentation and APIs before implementing code, SDK adapters, or external benchmark wrappers (`cedar-policy`, `cedar-policy-symcc`, `rusqlite`, `usearch`, `hnsw_rs`, `ort`, `jsonrpsee`, `schemars`, `proptest`, `criterion`, `mem0`, `letta-client`, `langgraph`, `graphiti`, etc.).

## Gotchas

- Load Rust toolchain with `source "$HOME/.cargo/env"` before running `cargo` commands.
- Only the owner changes the invariants in `ARCHITECTURE.md`.
- Never read `lab/scenarios/sealed/`.
- Live Lab runs call a paid model. Run them only when asked.

## CodeGraph

This repository is indexed locally with **CodeGraph** (`.codegraph/`).

- Use **`codegraph_explore`** (MCP) first when surveying an area, tracing call flows, or inspecting symbols and blast radius before editing. It returns verbatim on-disk source, callers, and related tests in a single call.
- CLI helpers when needed: `codegraph impact <symbol>`, `codegraph callers <symbol>`, `codegraph affected`, `codegraph sync`, `codegraph status`.
