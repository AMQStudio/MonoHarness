#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT_DIR"

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
  cat <<'EOF'
Usage: qa/mutation/run-mutants.sh [--dry-run] [cargo-mutants args...]

Runs cargo-mutants scoped to critical MonoHarness security and turn state-machine modules:
  - crates/valve/src/approvals.rs
  - crates/web/src/turn_registry.rs
  - crates/web/src/auth.rs
  - crates/gateway/src/souls.rs
EOF
  exit 0
fi

DRY_RUN=0
EXTRA_ARGS=()
for arg in "$@"; do
  if [[ "$arg" == "--dry-run" ]]; then
    DRY_RUN=1
  else
    EXTRA_ARGS+=("$arg")
  fi
done

if ! command -v cargo-mutants >/dev/null 2>&1; then
  cat >&2 <<'EOF'
[mutation] ERROR: cargo-mutants is not installed.
[mutation] Install it with:
  cargo install --locked cargo-mutants
[mutation] Or via cargo-binstall:
  cargo binstall cargo-mutants
EOF
  exit 1
fi

OUT_DIR="${MUTANTS_OUT_DIR:-$ROOT_DIR/target/mutants.out}"
mkdir -p "$OUT_DIR"

CMD=(
  cargo mutants
  --output "$OUT_DIR"
  -f crates/valve/src/approvals.rs
  -f crates/web/src/turn_registry.rs
  -f crates/web/src/auth.rs
  -f crates/gateway/src/souls.rs
  --no-times
)

if [[ ${#EXTRA_ARGS[@]} -gt 0 ]]; then
  CMD+=("${EXTRA_ARGS[@]}")
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  CMD+=(--list)
fi

echo "[mutation] Running: ${CMD[*]}"
exec "${CMD[@]}"
