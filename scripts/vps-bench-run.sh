#!/usr/bin/env bash
# Fresh-from-0 Stage 3 VPS benchmark runner (tuned for 4 vCPU / 8 GB RAM).
# Runs:
#   Phase 0: $0 offline engineering-bench + adapter-check preflight
#   Phase 1: Core harness 100% full (CompactBench, AgentDojo, PM-Bench, When2Speak, ProactiveBench)
#   Phase 2: Multi-arm Memory (LoCoMo 100% + LongMemEval_S 20% stratified screening, max 2 concurrent)
#   Phase 3: Harbor Container Skill Benchmarks (SkillLearnBench 20% + SkillEvolBench 20%, 1 container at a time)
#
# All runs write under $OUT_ROOT with checkpoint/resume and auto-retry (429/5xx).
set -euo pipefail

REPO_DIR="${REPO_DIR:-$HOME/MonoHarness}"
OUT_ROOT="${OUT_ROOT:-$REPO_DIR/lab/runs/v01-vps-$(date +%Y%m%d)}"
LAB_BIN="${LAB_BIN:-$REPO_DIR/target/release/monoharness-lab}"
MONO_BIN="${MONO_BIN:-$REPO_DIR/target/release/monoharness}"
PROFILE="${PROFILE:-lab/profiles/openrouter-muse-ember.toml}"
MODEL="${MODEL:-meta/muse-ember-1.1:free}"
MAX_RETRIES="${MAX_RETRIES:-8}"

export PATH="$HOME/.local/bin:$HOME/.local/node24/bin:$REPO_DIR/lab/adapters/.venv/bin:$PATH"
if [[ -x "$HOME/.local/bin/cvc5" ]]; then
  export CVC5="${CVC5:-$HOME/.local/bin/cvc5}"
fi
cd "$REPO_DIR"

if [[ -f .env ]]; then
  set -a
  # shellcheck disable=SC1091
  source .env
  set +a
fi

if [[ -z "${OPENROUTER_API_KEY:-}" ]]; then
  echo "ERROR: OPENROUTER_API_KEY is not set (add to $REPO_DIR/.env)." >&2
  exit 1
fi
if [[ ! -x "$LAB_BIN" ]]; then
  echo "ERROR: $LAB_BIN not found or not executable." >&2
  exit 1
fi

mkdir -p "$OUT_ROOT"
date +%s > "$OUT_ROOT/.started_at"
echo "=== MonoHarness v0.1.0 VPS Benchmark Suite ==="
echo "OUT_ROOT=$OUT_ROOT"
echo "LAB_BIN=$LAB_BIN"
echo "PROFILE=$PROFILE"

# Start live status dashboard updater (writes $OUT_ROOT/live-status.log every 15s)
python3 scripts/vps-bench-status.py --out-root "$OUT_ROOT" --out-file "$OUT_ROOT/live-status.log" --watch 15 &
PID_STATUS=$!
cleanup() {
  kill "$PID_STATUS" 2>/dev/null || true
  python3 scripts/vps-bench-status.py --out-root "$OUT_ROOT" --out-file "$OUT_ROOT/live-status.log" 2>/dev/null || true
}
trap cleanup EXIT

echo "=== [Phase 0] Adapter check & $0 offline engineering-bench ==="
for adapter in openclaw moltis hermes_agent mem0 langgraph_langmem stateless_react; do
  "$LAB_BIN" adapter-check --adapter "$adapter" --model "$MODEL" --proxy-url "http://127.0.0.1:18080/v1" --json | tee "$OUT_ROOT/adapter-check-${adapter}.json" || true
done
"$LAB_BIN" engineering-bench --output "$OUT_ROOT/engineering-bench.json" --json | tee "$OUT_ROOT/engineering-bench-stdout.json"

echo "=== [Phase 1] Core harness 100% full (CompactBench, AgentDojo, PM-Bench, When2Speak, ProactiveBench) ==="
"$LAB_BIN" benchmark \
  --suite in_tree_only \
  --live \
  --stage full \
  --profile "$PROFILE" \
  --model-api-key-env OPENROUTER_API_KEY \
  --only compactbench \
  --only agentdojo \
  --only pm_bench \
  --only when2speak \
  --only proactive_bench \
  --max-retries "$MAX_RETRIES" \
  --out-dir "$OUT_ROOT/core-full" \
  --report \
  --json > "$OUT_ROOT/core-full.json"

echo "=== [Phase 2] Multi-arm Memory: LoCoMo (100% full) + LongMemEval_S (20% screening) ==="
# Run max 2 arms concurrently to stay well under 8 GB RAM and OpenRouter free rate limits
"$LAB_BIN" benchmark \
  --suite in_tree_only \
  --live \
  --stage full \
  --profile "$PROFILE" \
  --model-api-key-env OPENROUTER_API_KEY \
  --only locomo \
  --with-baselines \
  --max-retries "$MAX_RETRIES" \
  --out-dir "$OUT_ROOT/locomo-full" \
  --report \
  --json > "$OUT_ROOT/locomo-full.json" &
PID_LOCOMO=$!

"$LAB_BIN" benchmark \
  --suite in_tree_only \
  --live \
  --stage screening \
  --profile "$PROFILE" \
  --model-api-key-env OPENROUTER_API_KEY \
  --only longmemeval \
  --with-baselines \
  --max-retries "$MAX_RETRIES" \
  --out-dir "$OUT_ROOT/longmemeval-screening20" \
  --report \
  --json > "$OUT_ROOT/longmemeval-screening20.json" &
PID_LME=$!

wait "$PID_LOCOMO"
wait "$PID_LME"

echo "=== [Phase 3] Harbor Container Skill Benchmarks (20% stratified, 1 container at a time) ==="
if [[ -x "$MONO_BIN" ]] && command -v docker >/dev/null 2>&1; then
  python3 lab/scripts/run_harbor_skill_bench.py \
    --dataset skilllearnbench \
    --max-tasks 20 \
    --mono-bin "$MONO_BIN" \
    --model "$MODEL" \
    --out-dir "$OUT_ROOT/skilllearnbench-20"
  docker image prune -f >/dev/null 2>&1 || true

  python3 lab/scripts/run_harbor_skill_bench.py \
    --dataset skillevolbench \
    --max-tasks 36 \
    --mono-bin "$MONO_BIN" \
    --model "$MODEL" \
    --out-dir "$OUT_ROOT/skillevolbench-20"
  docker image prune -f >/dev/null 2>&1 || true
else
  echo "Skipping Phase 3 (missing $MONO_BIN or docker/podman)"
fi

echo "=== ALL VPS BENCHMARK PHASES COMPLETE: $OUT_ROOT ==="
python3 scripts/vps-bench-status.py --out-root "$OUT_ROOT" --out-file "$OUT_ROOT/live-status.log"
cat "$OUT_ROOT/live-status.log"
