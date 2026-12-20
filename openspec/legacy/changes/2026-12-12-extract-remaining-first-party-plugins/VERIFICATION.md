# Coordinator verification commands (deferred under owner RAM pause)

Run serially, one heavy job at a time. Every cargo invocation:
`CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo ...` and tests with `-- --test-threads=1`.
Staging parent: `/home/muqsith/orca/workspaces/MonoHarness/`. Delete stale `.mono-batch2-target` if present (partial shared-target artifacts from the paused run; per-repo `target/` is used below).

## Per-repo targeted checks

```sh
# Mono-SDK (already verified in pilot round; rerun optional)
cd <staging>/Mono-SDK && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo test --workspace -- --test-threads=1

# Pilots (already verified in pilot round; metadata test is new)
cd <staging>/Mono-Telegram  && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo test -- --test-threads=1
cd <staging>/Mono-WhatsApp  && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo test -- --test-threads=1

# Mono-Workspace (+PDF merge; first build also refreshes Cargo.lock for lopdf/base64/reqwest)
cd <staging>/Mono-Workspace && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo test -- --test-threads=1
cd <staging>/Mono-Workspace && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo clippy --all-targets -- -D warnings

# New repos (first cargo test generates their Cargo.lock)
for r in Mono-WebSearch Mono-MCPBridge Mono-Voice Mono-A2ABridge Mono-ROS2Bridge Mono-SimActuator; do
  cd <staging>/$r && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo test -- --test-threads=1
  cd <staging>/$r && CARGO_BUILD_JOBS=1 flock /tmp/mono-workers-heavy-build.lock cargo clippy --all-targets -- -D warnings
done
```

## Offline discover smoke (per binary, debug build from cargo test)

```sh
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"body/discover","params":{"headers":{"idempotency_key":"smoke-1","protocol_version":{"major":1,"minor":0}}}}' \
  | timeout 10 <staging>/<repo>/target/debug/<binary> [args]
# workspace/web-search/pdf(merged)/mcp(loopback)/voice/sim/cli: no args
# a2a-bridge, ros2-bridge: --mock-in-memory
```

## B-MUST conformance (authority: MonoHarness)

```sh
MONOHARNESS_DIR=<clean MonoHarness checkout> <staging>/<repo>/scripts/conformance.sh <staging>/<repo>/target/debug/<binary>
# a2a/ros2 scripts already pass --mock-in-memory; run per repo, record pass/fail per check honestly
```

## Outstanding runtime checks (all deferred)

1. All `cargo test` above incl. new `workspace_pdf_tests` and per-repo `plugin_metadata_tests` (en+id contract).
2. Clippy `-D warnings` for Workspace/WebSearch/MCPBridge/Voice/A2ABridge/ROS2Bridge/SimActuator.
3. Offline discover smoke per binary (mock args where noted) + `MONOAGENS_PLUGIN_CONFIG`/`STATE_DIR` fixture for merged Workspace (`workspace.toml` incl. `[pdf]`, `pdf_rag_index.json` in state dir).
4. B-MUST-01..07 per repo via MonoHarness `monoagens-conformance`.
5. `Cargo.lock` generation/refresh on first build for the six new repos + Workspace PDF deps; commit locks afterwards.
6. Upstream `cargo fmt` normalization (pre-existing drift; staged CI omits fmt gate until then).
7. Live systems never exercised by design: WhatsApp pairing, web-search providers, MCP servers, A2A peers, ROS 2 DDS, audio devices.
