#!/usr/bin/env bash
# Refactor gate: rejects a behaviour-preserving refactor branch that steps outside
# its task. Model-agnostic — it does not trust the agent, only the diff and tests.
#
# Usage (run inside the repo/worktree that holds the refactor branch):
#   bash scripts/refactor-gate.sh --base <ref> --allow <allowlist-file> [--quick]
#
#   --base   git ref the refactor started from (e.g. the commit before the task)
#   --allow  file with one glob per line: the ONLY paths this task may touch
#            (blank lines and '#' comments ignored; bash globstar, e.g. crates/web/src/routes/**)
#   --quick  skip the full CI + e2e run (structure checks only)
#
# Checks (any failure => exit 1):
#   1. every changed/added/deleted/renamed path matches the allowlist
#   2. no test file is modified or deleted (pure renames into an allowed path are ok)
#   3. the number of test cases (Rust #[test]/#[tokio::test], TS it(/test() does not drop
#   4. no dependency changes (Cargo.toml [*dependencies*], package.json deps, lockfiles)
#   5. no e2e screenshot baseline / golden snapshot is changed or deleted
#   6. bash scripts/ci-local.sh --full and web e2e pass (unless --quick)
set -euo pipefail
shopt -s globstar extglob nullglob

BASE=""
ALLOW=""
QUICK=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --allow) ALLOW="$2"; shift 2 ;;
    --quick) QUICK=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$BASE" && -n "$ALLOW" ]] || { echo "usage: --base <ref> --allow <file> [--quick]" >&2; exit 2; }
[[ -f "$ALLOW" ]] || { echo "allowlist not found: $ALLOW" >&2; exit 2; }
git rev-parse --verify --quiet "$BASE^{commit}" >/dev/null || { echo "unknown base ref: $BASE" >&2; exit 2; }

ROOT_DIR="$(git rev-parse --show-toplevel)"
cd "$ROOT_DIR"
FAIL=0
fail() { echo "GATE FAIL: $*" >&2; FAIL=1; }

mapfile -t PATTERNS < <(grep -v '^[[:space:]]*\(#\|$\)' "$ALLOW")
[[ ${#PATTERNS[@]} -gt 0 ]] || { echo "allowlist is empty" >&2; exit 2; }

allowed() {
  local p="$1" pat
  for pat in "${PATTERNS[@]}"; do
    # shellcheck disable=SC2053
    [[ "$p" == $pat ]] && return 0
  done
  return 1
}
is_test_path() {
  case "$1" in
    */tests/*|tests/*|*/e2e/*|*.test.ts|*.test.tsx|*.spec.ts|*_test.rs|*/test_*.py) return 0 ;;
  esac
  return 1
}
is_snapshot_path() {
  case "$1" in
    *__screenshots__/*|*.snap|*/golden/*|*/fixtures/golden*) return 0 ;;
  esac
  return 1
}

# Committed + uncommitted + untracked changes relative to BASE.
mapfile -t CHANGES < <(
  {
    git diff --name-status -M "$BASE" --
    git ls-files --others --exclude-standard | sed 's/^/A\t/'
  } | sort -u
)
[[ ${#CHANGES[@]} -gt 0 ]] || { echo "no changes vs $BASE"; exit 0; }

echo "== 1/6 allowlist + 2/6 tests untouched + 5/6 snapshots untouched"
for line in "${CHANGES[@]}"; do
  IFS=$'\t' read -r status a b <<<"$line"
  case "$status" in
    R*) old="$a"; new="$b"
        allowed "$old" || fail "rename source outside allowlist: $old"
        allowed "$new" || fail "rename target outside allowlist: $new"
        if is_snapshot_path "$old"; then fail "snapshot moved: $old -> $new"; fi
        if is_test_path "$old" && [[ "${status#R}" != "100" ]]; then
          fail "test file renamed AND edited (${status}): $old -> $new"
        fi ;;
    *)  path="$a"
        allowed "$path" || fail "path outside allowlist ($status): $path"
        if is_test_path "$path" && [[ "$status" != "A" ]]; then fail "test file $status: $path"; fi
        if is_snapshot_path "$path"; then fail "snapshot/golden $status: $path"; fi ;;
  esac
done

echo "== 3/6 test-case count does not drop"
count_tests() {  # $1 = git tree-ish or "WORKTREE"
  local rs ts
  if [[ "$1" == WORKTREE ]]; then
    rs=$(git grep -c -E '#\[(tokio::)?test' -- '*.rs' 2>/dev/null | awk -F: '{s+=$NF} END{print s+0}')
    ts=$(git grep -c -E '^\s*(it|test)(\.each\([^)]*\))?\(' -- '*.test.ts' '*.test.tsx' '*.spec.ts' 2>/dev/null | awk -F: '{s+=$NF} END{print s+0}')
  else
    rs=$(git grep -c -E '#\[(tokio::)?test' "$1" -- '*.rs' 2>/dev/null | awk -F: '{s+=$NF} END{print s+0}')
    ts=$(git grep -c -E '^\s*(it|test)(\.each\([^)]*\))?\(' "$1" -- '*.test.ts' '*.test.tsx' '*.spec.ts' 2>/dev/null | awk -F: '{s+=$NF} END{print s+0}')
  fi
  echo $((rs + ts))
}
BEFORE=$(count_tests "$BASE")
AFTER=$(count_tests WORKTREE)
echo "   tests: $BEFORE -> $AFTER"
(( AFTER >= BEFORE )) || fail "test-case count dropped ($BEFORE -> $AFTER)"

echo "== 4/6 no dependency changes"
# Cargo.toml: every line inside a [*dependencies*] table (incl. target-specific ones).
cargo_deps() { awk '/^[[:space:]]*\[/{insec = ($0 ~ /dependencies/)} insec' ; }
# package.json: the four dependency maps, canonicalised.
npm_deps() {
  node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const j=s.trim()?JSON.parse(s):{};
    const o={};for(const k of ["dependencies","devDependencies","peerDependencies","optionalDependencies"])o[k]=j[k]||{};
    process.stdout.write(JSON.stringify(o,Object.keys(o).concat(...Object.values(o).map(Object.keys)).sort((a,b)=>a.localeCompare(b))))})'
}
old_file() { git show "$BASE:$1" 2>/dev/null || true; }
while IFS= read -r f; do
  [[ -n "$f" ]] || continue
  case "$f" in
    *Cargo.lock|*package-lock.json) fail "lockfile changed: $f" ;;
    *Cargo.toml)
      [[ "$(old_file "$f" | cargo_deps)" == "$(cargo_deps < "$f" 2>/dev/null || true)" ]] \
        || fail "dependency table changed: $f" ;;
    *package.json)
      [[ "$(old_file "$f" | npm_deps)" == "$( (cat "$f" 2>/dev/null || true) | npm_deps)" ]] \
        || fail "package.json dependencies changed: $f" ;;
  esac
done < <({ git diff --name-only "$BASE"; git ls-files --others --exclude-standard; } \
           | grep -E '(^|/)(Cargo\.toml|Cargo\.lock|package\.json|package-lock\.json)$' | sort -u)

if (( FAIL )); then
  echo "REFACTOR GATE: REJECTED (structure checks)" >&2
  exit 1
fi

if (( QUICK )); then
  echo "REFACTOR GATE: structure OK (--quick: CI/e2e skipped)"
  exit 0
fi

echo "== 6/6 full CI + web e2e"
TZ=UTC bash scripts/ci-local.sh --full
( cd web && E2E_SKIP_BUILD=0 npm run test:e2e )
echo "REFACTOR GATE: PASSED"
