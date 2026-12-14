#!/usr/bin/env bash
# Local mirror of MonoHarness GitHub Actions CI workflows:
#   - .github/workflows/ci.yml
#   - .github/workflows/install-and-e2e.yml
#   - .github/workflows/desloppify.yml
#
# Usage:
#   bash scripts/ci-local.sh            # Full CI (all required GitHub Actions jobs)
#   bash scripts/ci-local.sh --fast     # Fast pre-commit checks (arch, security, rustfmt, clippy, web)
#   bash scripts/ci-local.sh --all      # Full CI + Desloppify (Web SPA & Rust)
#   bash scripts/ci-local.sh --job <id> # Single job: arch|security|quality|web|rust|conformance|e2e|desloppify

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi
export PATH="$HOME/.local/bin:$PATH"
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"

MODE="full"
SINGLE_JOB=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --fast)
      MODE="fast"
      shift
      ;;
    --full)
      MODE="full"
      shift
      ;;
    --all)
      MODE="all"
      shift
      ;;
    --job)
      if [[ $# -lt 2 ]]; then
        echo "ERROR: --job requires a job name (arch|security|quality|web|rust|conformance|e2e|desloppify)" >&2
        exit 2
      fi
      MODE="single"
      SINGLE_JOB="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "ERROR: Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

require_cmd() {
  local cmd="$1"
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "ERROR: Required CI tool not found in PATH: $cmd" >&2
    exit 1
  fi
}

step_banner() {
  printf '\n================================================================\n'
  printf '==> [ci-local] %s\n' "$1"
  printf '================================================================\n'
}

run_arch() {
  step_banner "Architecture & Abstraction Guard (DAG, unsafe, orphans & hygiene)"
  require_cmd python3
  python3 scripts/check-architecture.py
}

run_security() {
  step_banner "Security (cargo-deny, cargo-audit, zizmor & gitleaks)"
  require_cmd cargo
  require_cmd cargo-deny
  require_cmd cargo-audit
  require_cmd zizmor
  require_cmd gitleaks

  cargo deny check
  cargo audit
  zizmor --config .github/zizmor.yml --min-severity high .github/workflows/
  # Scan tracked edits, staged files, and recent commits (avoids false positives on untracked local files).
  gitleaks git --pre-commit --config .gitleaks.toml --no-banner --redact .
  gitleaks git --staged --config .gitleaks.toml --no-banner --redact .
  gitleaks git --log-opts="-n 5" --config .gitleaks.toml --no-banner --redact .
}

run_rustfmt_changed() {
  require_cmd rustfmt
  require_cmd git

  local changed
  changed="$({
    git diff --name-only --diff-filter=ACM HEAD~1 HEAD -- '*.rs' 2>/dev/null || true
    git diff --name-only --diff-filter=ACM -- '*.rs' 2>/dev/null || true
    git diff --cached --name-only --diff-filter=ACM -- '*.rs' 2>/dev/null || true
  } | sort -u)"

  if [[ -n "$changed" ]]; then
    echo "Checking rustfmt on changed Rust files:"
    while IFS= read -r file; do
      [[ -z "$file" ]] && continue
      [[ -f "$file" ]] || continue
      echo "  checking $file"
      rustfmt --edition 2024 --check < "$file"
    done <<< "$changed"
  else
    echo "No Rust files changed."
  fi
}

run_quality() {
  step_banner "Code Quality (cargo-machete, jscpd & changed-file rustfmt)"
  require_cmd cargo-machete
  require_cmd npx

  cargo machete --with-metadata || true
  if [[ "$MODE" != "fast" ]]; then
    npx --yes --ignore-scripts jscpd@4 \
      --format rust \
      --min-lines 10 \
      --min-tokens 70 \
      --ignore "**/tests/**,**/target/**,**/benches/**" \
      --reporters consoleFull \
      crates/ || true
  fi
  run_rustfmt_changed
}

run_web() {
  step_banner "Web SPA (typecheck, lint, test & build)"
  require_cmd npm

  (
    cd "$ROOT_DIR/web"
    if [[ ! -d node_modules ]]; then
      npm ci --ignore-scripts
    fi
    npm run typecheck
    npm run lint
    npm run test
    npm run build
  )
}

run_clippy() {
  step_banner "Rust Clippy (workspace --all-targets -D warnings)"
  require_cmd cargo
  cargo clippy --workspace --all-targets -- -D warnings
}

run_rust_tests() {
  step_banner "Rust Tests (cargo-nextest workspace + monoharness-lab --lib)"
  require_cmd cargo-nextest
  require_cmd cvc5

  cargo nextest run --workspace --exclude monoharness-lab
  cargo nextest run -p monoharness-lab --lib
}

run_conformance() {
  step_banner "Phase-3 Waist-2 Conformance Matrix"
  require_cmd cargo

  cargo build --locked --bin monoharness-conformance --bin tck-core-harness
  if [[ ! -d "$ROOT_DIR/../mono-sdk" ]]; then
    echo "ERROR: ../mono-sdk not found (required by examples/cleanroom-body)." >&2
    exit 1
  fi
  cargo build --locked --manifest-path examples/cleanroom-body/Cargo.toml --target-dir target
  ./target/debug/monoharness-conformance core \
    --target ./target/debug/tck-core-harness \
    --target-arg --core-profile --target-arg neutral \
    --level should
  ./target/debug/monoharness-conformance body \
    --target ./target/debug/cleanroom-body \
    --level should
}

run_e2e() {
  step_banner "Install & CLI E2E (install-fixtures + live WebUI CLI E2E)"
  require_cmd bash
  require_cmd cargo
  require_cmd cvc5

  bash -n scripts/install.sh
  bash -n scripts/e2e-cli.sh
  bash -n scripts/ci-local.sh
  bash scripts/install-fixtures.sh

  cargo build --locked -p monoharness-cli
  bash scripts/e2e-cli.sh ./target/debug/monoharness
}

run_desloppify() {
  step_banner "Desloppify Mechanical Health (Web SPA + Rust Runtime)"
  local desloppify_py="${DESLOPPIFY_PYTHON:-$HOME/.local/share/desloppify-venv/bin/python}"
  if [[ ! -x "$desloppify_py" ]]; then
    desloppify_py="$(command -v python3)"
  fi

  local had_state=0
  if [[ -d "$ROOT_DIR/.desloppify" ]]; then
    had_state=1
  fi

  "$desloppify_py" scripts/run-desloppify.py --lang typescript scan --path web/src --profile ci --no-badge
  "$desloppify_py" scripts/run-desloppify.py status --json
  "$desloppify_py" scripts/run-desloppify.py --lang rust scan --path crates --profile ci --no-badge
  "$desloppify_py" scripts/run-desloppify.py status --json

  if [[ "$had_state" -eq 0 && -d "$ROOT_DIR/.desloppify" ]]; then
    rm -rf "$ROOT_DIR/.desloppify"
  fi
}

case "$MODE" in
  fast)
    run_arch
    run_security
    run_rustfmt_changed
    run_web
    run_clippy
    ;;
  full)
    run_arch
    run_security
    run_quality
    run_web
    run_clippy
    run_rust_tests
    run_conformance
    run_e2e
    ;;
  all)
    run_arch
    run_security
    run_quality
    run_web
    run_clippy
    run_rust_tests
    run_conformance
    run_e2e
    run_desloppify
    ;;
  single)
    case "$SINGLE_JOB" in
      arch) run_arch ;;
      security) run_security ;;
      quality) run_quality ;;
      web) run_web ;;
      rust)
        run_clippy
        run_rust_tests
        ;;
      conformance) run_conformance ;;
      e2e) run_e2e ;;
      desloppify) run_desloppify ;;
      *)
        echo "ERROR: Unknown job: $SINGLE_JOB (expected: arch|security|quality|web|rust|conformance|e2e|desloppify)" >&2
        exit 2
        ;;
    esac
    ;;
  *)
    echo "ERROR: Invalid mode: $MODE" >&2
    exit 2
    ;;
esac

printf '\n✅ [ci-local] Mode "%s" passed completely.\n' "$MODE"
