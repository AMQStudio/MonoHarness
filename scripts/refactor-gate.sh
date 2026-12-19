#!/usr/bin/env bash
# Refactor gate: rejects a behaviour-preserving refactor branch that steps outside
# its task. Model-agnostic — it does not trust the agent, only the diff and tests.
#
# Usage (run inside the repo/worktree that holds the refactor branch):
#   bash scripts/refactor-gate.sh --base <ref> --allow <allowlist-file> [--allow-deps <file>] [--quick]
#
#   --base   git ref the refactor started from (e.g. the commit before the task)
#   --allow  file with one glob per line: the ONLY paths this task may touch
#            (blank lines and '#' comments ignored; bash globstar, e.g. crates/web/src/routes/**)
#   --allow-deps  file with one dependency-name glob per line (e.g. @radix-ui/*, serde) that this
#            task may ADD or bump; lockfile changes are then accepted. Removing a dependency is
#            always allowed. Without this flag no dependency may be added or changed.
#   --quick  skip the full CI + e2e run (structure checks only)
#   --tests  test-refactor mode (T-tasks): test files MAY change, but production code may not:
#            every changed Rust src file must be identical above its #[cfg(test)] tail and every
#            other non-test path must be unchanged. Checks 3 and 5-7 still apply.
#
# Checks (any failure => exit 1):
#   1. every changed/added/deleted/renamed path matches the allowlist
#   2. no test file is modified or deleted (pure renames into an allowed path are ok)
#   3. the number of test cases (Rust #[test]/#[tokio::test], TS it(/test() does not drop
#   4. no dependency changes (Cargo.toml [*dependencies*], package.json deps, lockfiles),
#      except additions/bumps named in --allow-deps and removals
#   5. no e2e screenshot baseline / golden snapshot is changed or deleted
#   6. LOC budget: production lines (Rust crates/*/src minus crates/lab and #[cfg(test)] tails;
#      web/src *.ts/*.tsx minus tests/test-utils) must not grow vs BASE
#   7. bash scripts/ci-local.sh --full and web e2e pass (unless --quick)
set -euo pipefail
shopt -s globstar extglob nullglob

BASE=""
ALLOW=""
ALLOW_DEPS=""
TESTS_MODE=0
QUICK=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --allow) ALLOW="$2"; shift 2 ;;
    --allow-deps) ALLOW_DEPS="$2"; shift 2 ;;
    --quick) QUICK=1; shift ;;
    --tests) TESTS_MODE=1; shift ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$BASE" && -n "$ALLOW" ]] || { echo "usage: --base <ref> --allow <file> [--quick]" >&2; exit 2; }
[[ -f "$ALLOW" ]] || { echo "allowlist not found: $ALLOW" >&2; exit 2; }
[[ -z "$ALLOW_DEPS" || -f "$ALLOW_DEPS" ]] || { echo "dependency allowlist not found: $ALLOW_DEPS" >&2; exit 2; }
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
    */tests/*|tests/*|*/test-utils/*|*/e2e/*|*.test.ts|*.test.tsx|*.spec.ts|*_test.rs|*/test_*.py) return 0 ;;
  esac
  return 1
}
is_snapshot_path() {
  case "$1" in
    *__screenshots__/*|*.snap|*/golden/*|*/fixtures/golden*) return 0 ;;
  esac
  return 1
}

# --tests mode: a non-test path counts as unchanged when its production part (everything above a
# Rust #[cfg(test)] tail; the whole file otherwise) is byte-identical to BASE.
prod_unchanged() {
  local f="$1" cut='/^[[:space:]]*#\[cfg\(test\)\]/{exit} {print}'
  [[ -f "$f" ]] && git cat-file -e "$BASE:$f" 2>/dev/null || return 1
  if [[ "$f" == *.rs ]]; then
    diff -q <(git show "$BASE:$f" | awk "$cut") <(awk "$cut" "$f") >/dev/null
  else
    git diff --quiet "$BASE" -- "$f"
  fi
}

# Committed + uncommitted + untracked changes relative to BASE.
mapfile -t CHANGES < <(
  {
    git diff --name-status -M "$BASE" --
    git ls-files --others --exclude-standard | sed 's/^/A\t/'
  } | sort -u
)
[[ ${#CHANGES[@]} -gt 0 ]] || { echo "no changes vs $BASE"; exit 0; }

echo "== 1/7 allowlist + 2/7 tests untouched + 5/7 snapshots untouched"
for line in "${CHANGES[@]}"; do
  IFS=$'\t' read -r status a b <<<"$line"
  case "$status" in
    R*) old="$a"; new="$b"
        allowed "$old" || fail "rename source outside allowlist: $old"
        allowed "$new" || fail "rename target outside allowlist: $new"
        if is_snapshot_path "$old"; then fail "snapshot moved: $old -> $new"; fi
        if (( TESTS_MODE )) && ! is_test_path "$old"; then fail "production file renamed in --tests mode: $old"; fi
        if (( ! TESTS_MODE )) && is_test_path "$old" && [[ "${status#R}" != "100" ]]; then
          fail "test file renamed AND edited (${status}): $old -> $new"
        fi ;;
    *)  path="$a"
        allowed "$path" || fail "path outside allowlist ($status): $path"
        if (( TESTS_MODE )); then
          if ! is_test_path "$path" && ! prod_unchanged "$path"; then fail "production code changed in --tests mode: $path"; fi
        elif is_test_path "$path" && [[ "$status" != "A" ]]; then fail "test file $status: $path"; fi
        if is_snapshot_path "$path"; then fail "snapshot/golden $status: $path"; fi ;;
  esac
done

echo "== 3/7 test-case count does not drop"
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

echo "== 4/7 dependency changes limited to --allow-deps"
DEP_PATTERNS=()
if [[ -n "$ALLOW_DEPS" ]]; then
  mapfile -t DEP_PATTERNS < <(grep -v '^[[:space:]]*\(#\|$\)' "$ALLOW_DEPS")
fi
dep_allowed() {
  local n="$1" pat
  for pat in "${DEP_PATTERNS[@]}"; do
    # shellcheck disable=SC2053
    [[ "$n" == $pat ]] && return 0
  done
  return 1
}
# Cargo.toml: "name<TAB>spec" for every entry inside a [*dependencies*] table.
cargo_deps() {
  awk '/^[[:space:]]*\[/{insec = ($0 ~ /dependencies/); next}
       insec && /^[[:space:]]*[A-Za-z0-9_-]+[[:space:]]*=/ {
         line=$0; name=line; sub(/[[:space:]]*=.*/, "", name); gsub(/^[[:space:]]+/, "", name)
         spec=line; sub(/^[^=]*=[[:space:]]*/, "", spec); print name "\t" spec }' | sort
}
# package.json: "name<TAB>version" across the four dependency maps.
npm_deps() {
  node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const j=s.trim()?JSON.parse(s):{};
    const out=[];for(const k of ["dependencies","devDependencies","peerDependencies","optionalDependencies"])
      for(const [n,v] of Object.entries(j[k]||{}))out.push(k+":"+n+"\t"+v);
    out.sort((a,b)=>a.localeCompare(b));process.stdout.write(out.join("\n")+(out.length?"\n":""))})'
}
old_file() { git show "$BASE:$1" 2>/dev/null || true; }
# Lines present only in the new list = added or bumped entries; check each name.
check_dep_diff() {  # $1 = file, $2 = old list, $3 = new list
  local entry name
  while IFS= read -r entry; do
    [[ -n "$entry" ]] || continue
    name="${entry%%$'\t'*}"; name="${name#*:}"
    dep_allowed "$name" || fail "dependency added/changed outside --allow-deps in $1: $name"
  done < <(LC_ALL=C comm -13 <(printf '%s\n' "$2" | LC_ALL=C sort -u) <(printf '%s\n' "$3" | LC_ALL=C sort -u))
}
while IFS= read -r f; do
  [[ -n "$f" ]] || continue
  case "$f" in
    *Cargo.lock|*package-lock.json)
      (( ${#DEP_PATTERNS[@]} > 0 )) || fail "lockfile changed: $f" ;;
    *Cargo.toml)
      check_dep_diff "$f" "$(old_file "$f" | cargo_deps)" "$( (cat "$f" 2>/dev/null || true) | cargo_deps)" ;;
    *package.json)
      check_dep_diff "$f" "$(old_file "$f" | npm_deps)" "$( (cat "$f" 2>/dev/null || true) | npm_deps)" ;;
  esac
done < <({ git diff --name-only "$BASE"; git ls-files --others --exclude-standard; } \
           | grep -E '(^|/)(Cargo\.toml|Cargo\.lock|package\.json|package-lock\.json)$' | sort -u)

echo "== 6/7 LOC budget (production lines must not grow)"
# Prints production line count for a tree-ish, or the working tree when $1 = WORKTREE.
prod_loc() {
  local ref="$1" f total=0 n
  local -a files
  if [[ "$ref" == WORKTREE ]]; then
    mapfile -t files < <({ git ls-files; git ls-files --others --exclude-standard; } | sort -u)
  else
    mapfile -t files < <(git ls-tree -r --name-only "$ref")
  fi
  for f in "${files[@]}"; do
    case "$f" in
      crates/lab/*) continue ;;
      crates/*/src/*.rs) ;;
      web/src/*.test.ts|web/src/*.test.tsx|web/src/test-utils/*) continue ;;
      web/src/*.ts|web/src/*.tsx) ;;
      *) continue ;;
    esac
    if [[ "$ref" == WORKTREE ]]; then
      [[ -f "$f" ]] || continue
      n=$(awk '/^[[:space:]]*#\[cfg\(test\)\]/{exit} {c++} END{print c+0}' "$f")
    else
      n=$(git show "$ref:$f" | awk '/^[[:space:]]*#\[cfg\(test\)\]/{exit} {c++} END{print c+0}')
    fi
    total=$((total + n))
  done
  echo "$total"
}
LOC_BEFORE=$(prod_loc "$BASE")
LOC_AFTER=$(prod_loc WORKTREE)
echo "   production LOC: $LOC_BEFORE -> $LOC_AFTER ($((LOC_AFTER - LOC_BEFORE)))"
(( LOC_AFTER <= LOC_BEFORE )) || fail "production LOC grew ($LOC_BEFORE -> $LOC_AFTER)"

if (( FAIL )); then
  echo "REFACTOR GATE: REJECTED (structure checks)" >&2
  exit 1
fi

if (( QUICK )); then
  echo "REFACTOR GATE: structure OK (--quick: CI/e2e skipped)"
  exit 0
fi

echo "== 7/7 full CI + web e2e"
TZ=UTC bash scripts/ci-local.sh --full
( cd web && E2E_SKIP_BUILD=0 npm run test:e2e )
echo "REFACTOR GATE: PASSED"
