#!/usr/bin/env bash
# Local mirror of MonoHarness GitHub Actions CI workflows:
#   - .github/workflows/ci.yml
#   - .github/workflows/install-and-e2e.yml
#   - .github/workflows/desloppify.yml
#
# Usage:
#   bash scripts/ci-local.sh            # Full CI (all required GitHub Actions jobs)
#   bash scripts/ci-local.sh --fast     # Fast pre-commit checks (arch, security, rustfmt, web TZ=UTC + Sonar guard, clippy)
#   bash scripts/ci-local.sh --all      # Full CI + Desloppify (Web SPA & Rust)
#   bash scripts/ci-local.sh --parity   # Full CI + MonoSaaS Production-Parity Playwright E2E
#   bash scripts/ci-local.sh --deep     # State-machine proptest + mutation tests + combinatorial/chaos
#   bash scripts/ci-local.sh --release  # Full CI + OpenSpec strict + Production-Parity + strict report gate
#   bash scripts/ci-local.sh --job <id> # Single job: arch|line-budget|security|quality|web|rust|conformance|eval|e2e|desloppify|parity|deep|release|sonar|codeql
#   bash scripts/ci-local.sh --sonar    # Also run sonar-scanner when installed and SONAR_TOKEN is set
#   bash scripts/ci-local.sh --codeql   # Also run codeql CLI analysis when installed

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
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"

MODE="full"
SINGLE_JOB=""
WITH_SONAR=0
WITH_CODEQL=0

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
    --parity)
      MODE="parity"
      shift
      ;;
    --deep)
      MODE="deep"
      shift
      ;;
    --release)
      MODE="release"
      shift
      ;;
    --sonar)
      WITH_SONAR=1
      shift
      ;;
    --codeql)
      WITH_CODEQL=1
      shift
      ;;
    --job)
      if [[ $# -lt 2 ]]; then
        echo "ERROR: --job requires a job name (arch|security|quality|web|rust|conformance|e2e|desloppify|sonar|codeql)" >&2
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

run_line_budget() {
  step_banner "Production Line Count Report (non-blocking, crates/*/src and web/src)"
  require_cmd python3
  python3 -m unittest scripts/test_line_budget.py
  python3 scripts/check-line-budget.py
}

run_eval_gates() {
  step_banner "Offline Eval Gates (privacy, recall, speak/silent, cost)"
  require_cmd cargo
  cargo build --locked --bin monoharness-conformance --bin tck-core-harness
  "$TARGET_DIR/debug/monoharness-conformance" eval \
    --core-target "$TARGET_DIR/debug/tck-core-harness"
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

run_sonar_static_guard() {
  step_banner "Sonar-Equivalent Static Guard (offline Web SPA & duplication)"
  require_cmd python3
  python3 - "$ROOT_DIR/web/src" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
errors: list[str] = []
for path in sorted(root.rglob("*.ts*")):
    if path.name.endswith(".test.ts") or path.name.endswith(".test.tsx"):
        continue
    text = path.read_text(encoding="utf-8")
    rel = path.relative_to(root.parent.parent)
    if re.search(r'addEventListener\(\s*["\']message["\']', text) and ".origin" not in text:
        errors.append(f"{rel}: S2819 message event listener missing event.origin check")
    if re.search(r'new\s+Promise\s*\(\s*async\b', text):
        errors.append(f"{rel}: S4324/Reliability async Promise executor")
    if re.search(r'\.sort\(\s*\)', text):
        errors.append(f"{rel}: S2871 comparator-less .sort() call")

if errors:
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    sys.exit(1)
print("Static guard passed (0 S2819 / async Promise / comparator-less .sort issues in web/src).")
PY
  if command -v jscpd >/dev/null 2>&1; then
    jscpd --min-lines 10 --min-tokens 70 --ignore "**/target/**,**/*.test.*,**/dist/**" --reporters consoleFull "$ROOT_DIR/web/src" || true
  fi
}

run_quality() {
  step_banner "Code Quality (cargo-machete, jscpd & changed-file rustfmt)"
  require_cmd cargo-machete
  require_cmd npx

  cargo machete --with-metadata || true
  run_sonar_static_guard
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
  step_banner "Web SPA (typecheck, lint, TZ=UTC test, build & Playwright UI harness)"
  require_cmd npm

  run_sonar_static_guard
  (
    cd "$ROOT_DIR/web"
    if [[ ! -d node_modules ]]; then
      npm ci --ignore-scripts
    fi
    npm run typecheck
    npm run lint
    TZ=UTC npm run test
    npm run build
    # Deterministic real-browser UI harness (tape-replayed backend, no LLM), run in the
    # pinned Playwright image (web/scripts/e2e.sh) so screenshots match CI. Reuses dist/.
    if command -v podman >/dev/null 2>&1 || command -v docker >/dev/null 2>&1; then
      # A free loopback port per run, so parallel worktrees never test each other's server.
      e2e_port="${E2E_PORT:-$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')}"
      E2E_SKIP_BUILD=1 E2E_OUT_DIR=dist E2E_PORT="$e2e_port" TZ=UTC npm run test:e2e -- --reporter=line
    else
      echo "SKIP web e2e: podman or docker not installed (the GitHub Web E2E job still runs it)"
    fi
  )
}

run_clippy() {
  step_banner "Rust Clippy (workspace --all-targets -D warnings)"
  require_cmd cargo
  cargo clippy --workspace --all-targets -- -D warnings
}

run_rust_tests() {
  step_banner "Rust Tests (cargo-nextest workspace)"
  require_cmd cargo-nextest
  require_cmd cvc5

  cargo nextest run --workspace
}

run_conformance() {
  step_banner "Phase-3 Waist-2 Conformance Matrix"
  require_cmd cargo

  cargo build --locked --bin monoharness-conformance --bin tck-core-harness
  if [[ ! -d "$ROOT_DIR/../mono-sdk" ]]; then
    echo "ERROR: ../mono-sdk not found (required by examples/cleanroom-body)." >&2
    exit 1
  fi
  cargo build --locked --manifest-path examples/cleanroom-body/Cargo.toml --target-dir "$TARGET_DIR"
  "$TARGET_DIR/debug/monoharness-conformance" core \
    --target "$TARGET_DIR/debug/tck-core-harness" \
    --target-arg --core-profile --target-arg neutral \
    --level should
  "$TARGET_DIR/debug/monoharness-conformance" body \
    --target "$TARGET_DIR/debug/cleanroom-body" \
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
  if command -v pwsh >/dev/null 2>&1; then
    pwsh -NoProfile -NonInteractive -File scripts/install-fixtures.ps1
  elif command -v powershell.exe >/dev/null 2>&1; then
    local win_script
    win_script="$(wslpath -w "$PWD/scripts/install-fixtures.ps1")"
    powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$win_script" < /dev/null
  else
    echo "SKIP: scripts/install-fixtures.ps1 (no pwsh or powershell.exe found)"
  fi

  cargo build --locked -p monoharness-cli
  bash scripts/e2e-cli.sh "$TARGET_DIR/debug/monoharness"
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

run_sonar() {
  step_banner "SonarCloud Scanner (opt-in --sonar)"
  if ! command -v sonar-scanner >/dev/null 2>&1; then
    echo "Skipping sonar-scanner: binary not installed."
    return 0
  fi
  if [[ -z "${SONAR_TOKEN:-}" ]]; then
    echo "Skipping sonar-scanner: SONAR_TOKEN is not set."
    return 0
  fi
  sonar-scanner
}

run_codeql() {
  step_banner "CodeQL Local Analysis (opt-in --codeql)"
  if ! command -v codeql >/dev/null 2>&1; then
    echo "Skipping codeql: CLI not installed."
    return 0
  fi
  local db_dir
  db_dir="$(mktemp -d "${TMPDIR:-/tmp}/monoharness-codeql-XXXXXX")"
  trap 'rm -rf "$db_dir"' RETURN
  codeql database create "$db_dir" --language=rust,javascript-typescript,python --source-root="$ROOT_DIR"
  codeql database analyze "$db_dir" --format=sarif-latest --output="$db_dir/results.sarif"
}

run_parity() {
  step_banner "Production-Parity Gate (MonoSaaS frozen + contracts + Podman + Playwright)"
  local saas_dir="$ROOT_DIR/../MonoSaaS"
  if [[ ! -f "$saas_dir/scripts/ci-local.sh" ]]; then
    echo "ERROR: ../MonoSaaS/scripts/ci-local.sh not found for --parity." >&2
    exit 1
  fi
  bash "$saas_dir/scripts/ci-local.sh" --parity
}

run_deep() {
  step_banner "Deep Verification (proptest + cargo-mutants + MonoSaaS combinatorial/chaos)"
  require_cmd cargo
  cargo test -p monoharness-web --test it turn_state_machine_proptest
  if [[ -x "$ROOT_DIR/qa/mutation/run-mutants.sh" ]]; then
    if command -v cargo-mutants >/dev/null 2>&1 || [[ "${CI_RUN_MUTANTS:-0}" == "1" ]]; then
      bash "$ROOT_DIR/qa/mutation/run-mutants.sh"
    else
      echo "[ci-local] Skipping cargo-mutants (not installed; set CI_RUN_MUTANTS=1 or install cargo-mutants)."
    fi
  fi
  local saas_dir="$ROOT_DIR/../MonoSaaS"
  if [[ -f "$saas_dir/scripts/ci-local.sh" ]]; then
    bash "$saas_dir/scripts/ci-local.sh" --deep
  fi
}

run_release() {
  step_banner "Release Gate (MonoHarness full + OpenSpec strict + MonoSaaS --release)"
  run_arch
  run_security
  run_quality
  run_web
  run_clippy
  run_rust_tests
  run_conformance
  run_e2e
  if command -v openspec >/dev/null 2>&1; then
    openspec validate --specs --strict
  else
    npm exec --yes --ignore-scripts --package=@fission-ai/openspec@2.2.0 -- openspec validate --specs --strict --no-interactive
  fi
  local saas_dir="$ROOT_DIR/../MonoSaaS"
  if [[ -f "$saas_dir/scripts/ci-local.sh" ]]; then
    bash "$saas_dir/scripts/ci-local.sh" --release
  fi
}

case "$MODE" in
  fast)
    run_arch
    run_line_budget
    run_security
    run_rustfmt_changed
    run_web
    run_clippy
    ;;
  full)
    run_arch
    run_line_budget
    run_security
    run_quality
    run_web
    run_clippy
    run_rust_tests
    run_conformance
    run_eval_gates
    run_e2e
    ;;
  all)
    run_arch
    run_line_budget
    run_security
    run_quality
    run_web
    run_clippy
    run_rust_tests
    run_conformance
    run_eval_gates
    run_e2e
    run_desloppify
    ;;
  parity)
    run_arch
    run_line_budget
    run_security
    run_quality
    run_web
    run_clippy
    run_rust_tests
    run_conformance
    run_eval_gates
    run_e2e
    run_parity
    ;;
  deep)
    run_deep
    ;;
  release)
    run_release
    ;;
  single)
    case "$SINGLE_JOB" in
      arch) run_arch ;;
      line-budget) run_line_budget ;;
      security) run_security ;;
      quality) run_quality ;;
      web) run_web ;;
      rust)
        run_clippy
        run_rust_tests
        ;;
      conformance) run_conformance ;;
      eval) run_eval_gates ;;
      e2e) run_e2e ;;
      desloppify) run_desloppify ;;
      parity) run_parity ;;
      deep) run_deep ;;
      release) run_release ;;
      sonar) run_sonar ;;
      codeql) run_codeql ;;
      *)
        echo "ERROR: Unknown job: $SINGLE_JOB (expected: arch|line-budget|security|quality|web|rust|conformance|eval|e2e|desloppify|sonar|codeql)" >&2
        exit 2
        ;;
    esac
    ;;
  *)
    echo "ERROR: Invalid mode: $MODE" >&2
    exit 2
    ;;
esac

if [[ "$WITH_SONAR" -eq 1 && "$SINGLE_JOB" != "sonar" ]]; then
  run_sonar
fi
if [[ "$WITH_CODEQL" -eq 1 && "$SINGLE_JOB" != "codeql" ]]; then
  run_codeql
fi

printf '\n✅ [ci-local] Mode "%s" passed completely.\n' "$MODE"
