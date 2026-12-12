set shell := ["bash", "-euo", "pipefail", "-c"]

export CARGO_BUILD_JOBS := env("CARGO_BUILD_JOBS", "4")
export CARGO_PROFILE_TEST_DEBUG := env("CARGO_PROFILE_TEST_DEBUG", "0")

# Show available recipes
default:
    @just --list

# Format check (CI-safe)
fmt-check:
    cargo fmt --all -- --check

# Format all workspace crates
fmt:
    cargo fmt --all

# Strict clippy across the harness workspace (plugins/SDKs live in sibling mono-* repos)
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Run all workspace tests with cargo-nextest (falls back to cargo test if unavailable)
test:
    if command -v cargo-nextest >/dev/null 2>&1; then \
        cargo nextest run --workspace; \
    else \
        cargo test --workspace; \
    fi

# Run tests for a single crate (e.g. `just test-crate monoharness-valve`)
test-crate crate:
    if command -v cargo-nextest >/dev/null 2>&1; then \
        cargo nextest run -p {{crate}}; \
    else \
        cargo test -p {{crate}}; \
    fi

# Low-resource cargo: serial jobs + no incremental for this invocation only.
# Optional shared compiler cache: MONO_LOWRES_SCCACHE=1 just lowres test
lowres *args:
    MONO_LOWRES_JOBS="${MONO_LOWRES_JOBS:-1}" bash scripts/lowres-cargo.sh {{args}}
# Run Phase-3 Waist-2 Body & Core conformance matrix
conformance:
    cargo build --bin monoharness-conformance --bin tck-core-harness
    cargo build --manifest-path examples/cleanroom-body/Cargo.toml
    for profile in neutral neural-mingru neural-gdn2; do \
        ./target/debug/monoharness-conformance core \
            --target ./target/debug/tck-core-harness \
            --target-arg --core-profile --target-arg "$profile" \
            --level should >/dev/null; \
    done
    ./target/debug/monoharness-conformance body --target ./target/debug/cleanroom-body --level should >/dev/null
    for pair in "mono-mcp-bridge body-mcp-bridge" "mono-sim-actuator body-sim-actuator" "mono-voice body-voice"; do \
        set -- $pair; \
        target="../$1/target/debug/$2"; \
        if [[ -f "$target" ]]; then \
            ./target/debug/monoharness-conformance body --target "$target" --level should >/dev/null; \
        else \
            echo "SKIP conformance $2: build sibling $1 first"; \
        fi; \
    done
    for pair in "mono-a2a-bridge plugin-a2a-bridge" "mono-ros2-bridge plugin-ros2-bridge"; do \
        set -- $pair; \
        target="../$1/target/debug/$2"; \
        if [[ -f "$target" ]]; then \
            ./target/debug/monoharness-conformance body --target "$target" \
                --target-arg --mock-in-memory --level should >/dev/null; \
        else \
            echo "SKIP conformance $2 (mock): build sibling $1 first"; \
        fi; \
    done
    @echo "Conformance matrix PASS (3/3 Cores x cleanroom + available sibling Bodies)"

# Valve Criterion microbenchmark (< 50 us budget)
bench-valve:
    CRITERION_HOME=target/criterion cargo bench -p monoharness-valve --bench door_verdict

# Supply-chain audit (advisories, licenses, bans, sources)
deny:
    cargo deny -L error check

# Secret scan via gitleaks (respecting .gitleaks.toml)
leaks:
    gitleaks dir --config .gitleaks.toml --no-banner --redact .

# Detect unused dependencies across the workspace
machete:
    cargo machete

# Full security check suite
sec: deny leaks

# Line/region coverage for security-critical crates (valve, core, protocol)
cov-critical:
    cargo llvm-cov --summary-only -p monoharness-valve -p monoharness-protocol -p monoharness-core

# Detailed coverage for a single crate (e.g. `just cov-crate monoharness-valve`)
cov-crate crate:
    cargo llvm-cov --summary-only -p {{crate}}

# Validate OpenSpec canonical specs
openspec-validate:
    openspec validate --specs

# List configured cargo-fuzz targets
fuzz-list:
    cd fuzz && cargo fuzz list

# Run a fuzz target for `seconds` (requires nightly toolchain: `rustup toolchain install nightly`)
fuzz target seconds="30":
    cd fuzz && cargo +nightly fuzz run {{target}} -- -max_total_time={{seconds}}

# Local CI-equivalent check
ci: clippy deny leaks openspec-validate test
