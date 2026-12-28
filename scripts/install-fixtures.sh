#!/usr/bin/env bash
# Isolated fixture checks for scripts/install.sh fail-closed behavior.
# Benign cases only: a stubbed curl serves local fixture assets/manifests and
# stubbed git/cargo stand in for the source path. No network, no hostile input.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALLER="${SCRIPT_DIR}/install.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/home" "$WORK/stubbin" "$WORK/fixtures"
PASS=0
FAIL=0

ok()   { PASS=$((PASS + 1)); printf 'ok   %s\n' "$1"; }
bad()  { FAIL=$((FAIL + 1)); printf 'FAIL %s\n' "$1"; }

# --- fixture asset -----------------------------------------------------------
case "$(uname -s)" in
  Linux)  _os="unknown-linux-gnu" ;;
  Darwin) _os="apple-darwin" ;;
  *) echo "unsupported fixture platform: $(uname -s)" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  x86_64|amd64)   _arch="x86_64" ;;
  arm64|aarch64)  _arch="aarch64" ;;
  *) echo "unsupported fixture arch: $(uname -m)" >&2; exit 1 ;;
esac
TARGET="${_arch}-${_os}"
TAG="v1.2.3"
ASSET="monoharness-${TAG}-${TARGET}.tar.gz"
STAGE="$WORK/fixtures/monoharness-${TAG}-${TARGET}"
mkdir -p "$STAGE"
printf '#!/bin/sh\necho fixture-monoharness\n' > "$STAGE/monoharness"
chmod +x "$STAGE/monoharness"
tar -czf "$WORK/fixtures/$ASSET" -C "$WORK/fixtures" "$(basename "$STAGE")"
ASSET_SHA="$(sha256sum "$WORK/fixtures/$ASSET" | awk '{print $1}')"
OTHER_SHA="$(printf 'different-content' | sha256sum | awk '{print $1}')"

printf '%s  %s\n' "$ASSET_SHA" "$ASSET" > "$WORK/fixtures/sums-valid"
printf '%s  %s\n' "$ASSET_SHA" "monoharness-${TAG}-other-target.tar.gz" > "$WORK/fixtures/sums-missing-entry"
printf 'not-a-digest  %s\n' "$ASSET" > "$WORK/fixtures/sums-malformed"
printf '%s  %s\n' "$OTHER_SHA" "$ASSET" > "$WORK/fixtures/sums-mismatch"

# --- stubs -------------------------------------------------------------------
cat > "$WORK/stubbin/curl" <<'STUB'
#!/usr/bin/env bash
url="" out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    http*://*) url="$1"; shift ;;
    *) shift ;;
  esac
done
serve() { if [[ -n "$out" ]]; then cat "$1" > "$out"; else cat "$1"; fi; }
case "$url" in
  *api.github.com*/releases/latest)
    if [[ "${FIXTURE_CASE:-}" == "prerelease-only" || "${FIXTURE_CASE:-}" == "prerelease-mismatch" || "${FIXTURE_CASE:-}" == "drafts-only" || "${FIXTURE_CASE:-}" == "empty-releases" ]]; then
      exit 22
    fi
    printf '{"tag_name":"v1.2.3"}\n' ;;
  *api.github.com*/releases*)
    case "${FIXTURE_CASE:-}" in
      prerelease-only|prerelease-mismatch)
        printf '[{"tag_name":"v9.9.9-draft","draft":true,"prerelease":true},{"tag_name":"v1.2.3","draft":false,"prerelease":true,"assets":[{"name":"%s"}]},{"tag_name":"v1.2.2","draft":false,"prerelease":true}]\n' "${FIXTURE_ASSET_NAME:-}" ;;
      drafts-only)
        printf '[{"tag_name":"v9.9.9-draft","draft":true,"prerelease":true}]\n' ;;
      empty-releases)
        printf '[]\n' ;;
      *)
        exit 22 ;;
    esac ;;
  *SHA256SUMS.txt)
    if [[ "${FIXTURE_CASE:-}" == "missing-manifest" ]]; then exit 22; fi
    serve "$FIXTURE_SUMS" ;;
  *)
    if [[ "${FIXTURE_CASE:-}" == "asset404" ]]; then exit 22; fi
    serve "$FIXTURE_ASSET" ;;
esac
STUB

cat > "$WORK/stubbin/git" <<'STUB'
#!/usr/bin/env bash
printf 'git %s\n' "$*" >> "$FIXTURE_LOG"
exit 0
STUB

cat > "$WORK/stubbin/cargo" <<'STUB'
#!/usr/bin/env bash
printf 'cargo %s\n' "$*" >> "$FIXTURE_LOG"
manifest=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --manifest-path) manifest="$2"; shift 2 ;;
    *) shift ;;
  esac
done
dest="$(dirname "$manifest")/target/release"
mkdir -p "$dest"
printf '#!/bin/sh\necho source-monoharness\n' > "$dest/monoharness"
chmod +x "$dest/monoharness"
STUB
chmod +x "$WORK/stubbin/"*

# --- runner ------------------------------------------------------------------
# run_case <name> <fixture-case> <sums-file> [installer args...]
run_case() {
  local name="$1" fcase="$2" sums="$3"; shift 3
  local dir="$WORK/cases/$name"
  mkdir -p "$dir/install" "$dir/src/.git" "$dir/home"
  : > "$dir/log"
  env -u MONO_VERSION -u MONO_FROM_SOURCE -u MONO_NO_MODIFY_PATH \
    PATH="$WORK/stubbin:$PATH" HOME="$dir/home" SHELL="${RUN_SHELL:-/bin/bash}" \
    MONO_INSTALL_DIR="$dir/install" MONO_SRC_DIR="$dir/src" \
    FIXTURE_CASE="$fcase" FIXTURE_ASSET="$WORK/fixtures/$ASSET" \
    FIXTURE_ASSET_NAME="$ASSET" \
    FIXTURE_SUMS="$sums" FIXTURE_LOG="$dir/log" \
    bash "$INSTALLER" "$@" > "$dir/out" 2>&1
  RC=$?
  DIR="$dir"
}

expect_installed_prebuilt() {
  local name="$1"
  if [[ $RC -eq 0 && -x "$DIR/install/monoharness" ]] && ! grep -q '^cargo' "$DIR/log"; then
    ok "$name"
  else
    bad "$name (rc=$RC)"; sed 's/^/    /' "$DIR/out"
  fi
}

expect_installed_source() {
  local name="$1"
  if [[ $RC -eq 0 && -x "$DIR/install/monoharness" ]] && grep -q '^cargo' "$DIR/log"; then
    ok "$name"
  else
    bad "$name (rc=$RC)"; sed 's/^/    /' "$DIR/out"
  fi
}

expect_integrity_abort() {
  local name="$1"
  if [[ $RC -ne 0 && ! -e "$DIR/install/monoharness" ]] && ! grep -qE '^(cargo|git)' "$DIR/log" \
     && grep -q 'Integrity check failed' "$DIR/out"; then
    ok "$name"
  else
    bad "$name (rc=$RC)"; sed 's/^/    /' "$DIR/out"; sed 's/^/    log: /' "$DIR/log"
  fi
}

# latest-tag resolution + valid checksum installs prebuilt
run_case valid-latest valid "$WORK/fixtures/sums-valid"
expect_installed_prebuilt "valid checksum via latest installs prebuilt, no source build"

# explicit pinned version + valid checksum
run_case valid-pinned valid "$WORK/fixtures/sums-valid" --version "$TAG"
expect_installed_prebuilt "valid checksum for pinned version installs prebuilt"

# fail-closed integrity cases: abort, install nothing, never fall back to source
run_case missing-manifest missing-manifest "$WORK/fixtures/sums-valid" --version "$TAG"
expect_integrity_abort "missing SHA256SUMS manifests aborts without source fallback"

run_case missing-entry valid "$WORK/fixtures/sums-missing-entry" --version "$TAG"
expect_integrity_abort "missing checksum entry aborts without source fallback"

run_case malformed valid "$WORK/fixtures/sums-malformed" --version "$TAG"
expect_integrity_abort "malformed checksum entry aborts without source fallback"

run_case mismatch valid "$WORK/fixtures/sums-mismatch" --version "$TAG"
expect_integrity_abort "mismatched checksum aborts without source fallback"

# asset absent (404 before any integrity check): documented source fallback
run_case asset404 asset404 "$WORK/fixtures/sums-valid" --version "$TAG"
expect_installed_source "missing prebuilt asset falls back to explicit source path"

# explicit --from-source bypasses prebuilt entirely
run_case from-source mismatch "$WORK/fixtures/sums-mismatch" --from-source
expect_installed_source "--from-source builds from source regardless of fixtures"

expect_path_recorded() {
  local name="$1" profile="$2"
  if [[ $RC -eq 0 && -x "$DIR/install/monoharness" && -f "$profile" ]] \
     && grep -Fq -- "$DIR/install" "$profile" \
     && grep -q 'launch the WebUI' "$DIR/out" && ! grep -q 'launch the TUI' "$DIR/out"; then
    ok "$name"
  else
    bad "$name (rc=$RC)"; sed 's/^/    /' "$DIR/out"; sed 's/^/    profile: /' "$profile" 2>/dev/null || true
  fi
}

expect_path_not_recorded() {
  local name="$1" profile="$2"
  if [[ $RC -eq 0 && -x "$DIR/install/monoharness" ]] \
     && { [[ ! -f "$profile" ]] || ! grep -Fq -- "$DIR/install" "$profile"; }; then
    ok "$name"
  else
    bad "$name (rc=$RC)"; sed 's/^/    /' "$DIR/out"
  fi
}

# auto-PATH: bash profile gains INSTALL_DIR, WebUI launch message replaces TUI
RUN_SHELL=/bin/bash run_case auto-path-bash valid "$WORK/fixtures/sums-valid" --version "$TAG"
expect_path_recorded "bash auto-PATH appends INSTALL_DIR to .bashrc and announces WebUI" "$DIR/home/.bashrc"

# auto-PATH idempotency: re-running the same case must not duplicate the entry
RUN_SHELL=/bin/bash run_case auto-path-bash valid "$WORK/fixtures/sums-valid" --version "$TAG"
path_count="$(grep -Fc -- "$DIR/install" "$DIR/home/.bashrc")"
if [[ $RC -eq 0 && "$path_count" == "1" ]]; then
  ok "bash auto-PATH is idempotent on re-run (single entry)"
else
  bad "bash auto-PATH idempotency (rc=$RC count=$path_count)"; sed 's/^/    /' "$DIR/home/.bashrc" 2>/dev/null || true
fi

# auto-PATH: fish config gains fish_add_path entry
RUN_SHELL=/usr/bin/fish run_case auto-path-fish valid "$WORK/fixtures/sums-valid" --version "$TAG"
expect_path_recorded "fish auto-PATH appends INSTALL_DIR to config.fish" "$DIR/home/.config/fish/config.fish"

# --no-modify-path: profile left untouched
RUN_SHELL=/bin/bash run_case no-modify-path valid "$WORK/fixtures/sums-valid" --version "$TAG" --no-modify-path
expect_path_not_recorded "--no-modify-path leaves bash profile untouched" "$DIR/home/.bashrc"

# pre-release fallback when /releases/latest returns 404 (skips drafts, notes pre-release, verifies SHA256)
run_case prerelease-only prerelease-only "$WORK/fixtures/sums-valid"
if [[ $RC -eq 0 && -x "$DIR/install/monoharness" ]] && ! grep -q '^cargo' "$DIR/log" \
   && grep -q 'installing newest pre-release v1.2.3' "$DIR/out"; then
  ok "pre-release fallback skips drafts, announces pre-release, installs verified prebuilt"
else
  bad "pre-release fallback (rc=$RC)"; sed 's/^/    /' "$DIR/out"
fi

# pre-release fallback keeps fail-closed checksum enforcement (no source fallback)
run_case prerelease-mismatch prerelease-mismatch "$WORK/fixtures/sums-mismatch"
expect_integrity_abort "pre-release fallback aborts on SHA256 mismatch without source fallback"

# drafts-only or empty /releases falls back cleanly to source build
run_case drafts-only drafts-only "$WORK/fixtures/sums-valid"
expect_installed_source "draft-only releases are ignored and fall back to source"

run_case empty-releases empty-releases "$WORK/fixtures/sums-valid"
expect_installed_source "empty /releases falls back to source"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
