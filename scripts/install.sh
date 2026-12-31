#!/usr/bin/env bash
set -euo pipefail

# MonoHarness installer for Linux, macOS, and WSL2.
# Usage:
#   curl -fsSL https://mono.amqs.net/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/ergatiks/MonoHarness/main/scripts/install.sh | bash
# Options:
#   --version <tag>   Install a specific release tag (e.g. v0.1.0)
#   --from-source     Build directly from GitHub `main` using Cargo
#   --dir <path>      Install binary directory (default: ~/.local/bin)
#   --no-modify-path  Do not append INSTALL_DIR to your shell profile

REPO="${MONO_GITHUB_REPO:-ergatiks/MonoHarness}"
INSTALL_DIR="${MONO_INSTALL_DIR:-$HOME/.local/bin}"
SRC_DIR="${MONO_SRC_DIR:-$HOME/.local/share/monoharness/src}"
VERSION="${MONO_VERSION:-latest}"
FROM_SOURCE="${MONO_FROM_SOURCE:-0}"
NO_MODIFY_PATH="${MONO_NO_MODIFY_PATH:-0}"
# Prebuilt download dir is cleaned by this single EXIT trap. A RETURN trap
# cannot safely reference a function-local under `set -u` (locals are
# restored/unbound before it fires), so the path lives in this global.
PREBUILT_TMPDIR=""
trap 'if [[ -n "${PREBUILT_TMPDIR:-}" ]]; then rm -rf -- "${PREBUILT_TMPDIR}"; fi' EXIT

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      VERSION="${2:?missing value for --version}"
      shift 2
      ;;
    --from-source)
      FROM_SOURCE=1
      shift
      ;;
    --no-modify-path)
      NO_MODIFY_PATH=1
      shift
      ;;
    --dir)
      INSTALL_DIR="${2:?missing value for --dir}"
      shift 2
      ;;
    -h|--help)
      sed -n '3,13p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

info()  { printf '\033[1m[MonoHarness]\033[0m %s\n' "$*"; }
warn()  { printf '\033[33m[MonoHarness]\033[0m %s\n' "$*" >&2; }
error() { printf '\033[31m[MonoHarness]\033[0m %s\n' "$*" >&2; exit 1; }

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Linux)  os="unknown-linux-gnu" ;;
    Darwin) os="apple-darwin" ;;
    *)      echo ""; return 0 ;;
  esac
  case "$arch" in
    x86_64|amd64)   arch="x86_64" ;;
    arm64|aarch64)  arch="aarch64" ;;
    *)              echo ""; return 0 ;;
  esac
  echo "${arch}-${os}"
}

link_aliases() {
  local bin_dir="$1"
  ln -sf "${bin_dir}/monoharness" "${bin_dir}/mono"
}

# Appends INSTALL_DIR to the user's shell profile when it is missing from PATH
# and not already recorded there. Honors --no-modify-path (NO_MODIFY_PATH=1).
# Idempotent: a profile already mentioning INSTALL_DIR is left untouched.
ensure_path_on_profile() {
  if [[ ":${PATH}:" == *":${INSTALL_DIR}:"* ]]; then
    return 0
  fi
  if [[ "${NO_MODIFY_PATH}" == "1" ]]; then
    warn "${INSTALL_DIR} is not in your PATH (skipped profile update due to --no-modify-path)."
    echo "Add it to your shell profile:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    return 0
  fi
  local shell_name profile
  shell_name="$(basename "${SHELL:-}")"
  case "${shell_name}" in
    fish) profile="${HOME}/.config/fish/config.fish" ;;
    zsh) profile="${HOME}/.zshrc" ;;
    bash) profile="${HOME}/.bashrc" ;;
    *) profile="${HOME}/.profile" ;;
  esac
  if [[ -f "${profile}" ]] && grep -Fq -- "${INSTALL_DIR}" "${profile}"; then
    info "${INSTALL_DIR} is already recorded in ${profile}."
    return 0
  fi
  mkdir -p "$(dirname "${profile}")"
  touch "${profile}"
  {
    printf '\n# MonoHarness\n'
    if [[ "${shell_name}" == "fish" ]]; then
      printf "fish_add_path '%s'\n" "${INSTALL_DIR}"
    else
      printf 'export PATH="%s:$PATH"\n' "${INSTALL_DIR}"
    fi
  } >> "${profile}"
  info "Added ${INSTALL_DIR} to ${profile}. Restart your shell (or run: export PATH=\"${INSTALL_DIR}:\$PATH\") to use it."
}

# Returns 0 only when SHA256SUMS.txt has a well-formed entry for the asset and
# it matches the downloaded file. Any other outcome is an integrity failure
# (return 2): missing entry, malformed digest, no hashing tool, or mismatch.
# SHA256SUMS.txt is unsigned, so this is integrity checking over TLS only --
# not signature or provenance verification.
verify_sha256() {
  local file="$1" sums_file="$2" name="$3"
  local expected actual
  expected="$(awk -v f="$name" '$2 == f || $2 == ("*" f) { print $1; exit }' "$sums_file")"
  if [[ -z "$expected" ]]; then
    warn "Integrity check failed: no checksum entry for ${name} in SHA256SUMS.txt. Aborting; refusing to install an unverified prebuilt artifact."
    return 2
  fi
  if ! [[ "$expected" =~ ^[0-9a-fA-F]{64}$ ]]; then
    warn "Integrity check failed: malformed checksum entry for ${name} in SHA256SUMS.txt. Aborting; refusing to install an unverified prebuilt artifact."
    return 2
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  else
    warn "Integrity check failed: neither sha256sum nor shasum found, cannot verify ${name}. Aborting."
    return 2
  fi
  if [[ "${actual,,}" != "${expected,,}" ]]; then
    warn "Integrity check failed: SHA256 mismatch for ${name} (expected ${expected}, got ${actual}). Aborting."
    return 2
  fi
  info "Checksum verified (${name})."
  return 0
}

# Prints "<tag>\t<prerelease>" for the newest non-draft release from a GitHub
# /releases JSON array (prefers stable releases over pre-releases).
pick_release_from_list() {
  local json="$1"
  if command -v jq >/dev/null 2>&1; then
    printf '%s' "$json" | jq -r '
      [.[] | select((.draft // false) == false and ((.tag_name // "") | length > 0))]
      | (map(select((.prerelease // false) == false)) + map(select((.prerelease // false) == true)))
      | if length > 0 then "\(.[0].tag_name)\t\(.[0].prerelease // false)" else "" end
    ' 2>/dev/null || true
    return 0
  fi
  if command -v python3 >/dev/null 2>&1; then
    printf '%s' "$json" | python3 -c '
import json, sys
try:
    items = json.load(sys.stdin)
except Exception:
    sys.exit(0)
if not isinstance(items, list):
    sys.exit(0)
live = [r for r in items if isinstance(r, dict) and not r.get("draft") and r.get("tag_name")]
ordered = [r for r in live if not r.get("prerelease")] + [r for r in live if r.get("prerelease")]
if ordered:
    r = ordered[0]
    print(r["tag_name"] + "\t" + ("true" if r.get("prerelease") else "false"))
' 2>/dev/null || true
    return 0
  fi
  printf '%s' "$json" | awk '
    function flush_field() {
      if (match(buf, /"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"/)) {
        s = substr(buf, RSTART, RLENGTH)
        sub(/^"tag_name"[[:space:]]*:[[:space:]]*"/, "", s); sub(/"$/, "", s)
        tag = s
      } else if (match(buf, /"draft"[[:space:]]*:[[:space:]]*(true|false)/)) {
        s = substr(buf, RSTART, RLENGTH)
        sub(/^"draft"[[:space:]]*:[[:space:]]*/, "", s)
        draft = s
      } else if (match(buf, /"prerelease"[[:space:]]*:[[:space:]]*(true|false)/)) {
        s = substr(buf, RSTART, RLENGTH)
        sub(/^"prerelease"[[:space:]]*:[[:space:]]*/, "", s)
        pre = s
      }
      buf = ""
    }
    {
      for (i = 1; i <= length($0); i++) {
        c = substr($0, i, 1)
        if (in_str) {
          if (depth == 1) buf = buf c
          if (esc) { esc = 0 }
          else if (c == "\\") { esc = 1 }
          else if (c == "\"") { in_str = 0 }
          continue
        }
        if (c == "\"") { in_str = 1; if (depth == 1) buf = buf c; continue }
        if (c == "{") {
          depth++
          if (depth == 1) { buf = ""; tag = ""; draft = "false"; pre = "false" }
          continue
        }
        if (c == "}") {
          if (depth == 1) {
            flush_field()
            if (draft != "true" && tag != "") {
              if (pre != "true" && stable == "") stable = tag
              if (pre == "true" && first_pre == "") first_pre = tag
            }
          }
          depth--
          continue
        }
        if (depth == 1) {
          if (c == ",") { flush_field() }
          else { buf = buf c }
        }
      }
      if (depth == 1) flush_field()
    }
    END {
      if (stable != "") printf "%s\tfalse\n", stable
      else if (first_pre != "") printf "%s\ttrue\n", first_pre
    }
  '
}

install_prebuilt() {
  local target="$1"
  [[ -n "$target" ]] || return 1

  local tag="$VERSION"
  if [[ "$tag" == "latest" ]]; then
    local api_url="https://api.github.com/repos/${REPO}/releases/latest"
    tag="$(curl --proto '=https' --tlsv1.2 -fsSL --max-time 10 -H 'Accept: application/vnd.github+json' "$api_url" 2>/dev/null \
      | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
    if [[ -z "$tag" ]]; then
      local list_url="https://api.github.com/repos/${REPO}/releases?per_page=20"
      local list_json picked is_pre
      list_json="$(curl --proto '=https' --tlsv1.2 -fsSL --max-time 10 -H 'Accept: application/vnd.github+json' "$list_url" 2>/dev/null || true)"
      if [[ -n "$list_json" ]]; then
        picked="$(pick_release_from_list "$list_json")"
        IFS=$'\t' read -r tag is_pre <<< "$picked"
        if [[ -n "$tag" && "$is_pre" == "true" ]]; then
          warn "No stable release published yet; installing newest pre-release ${tag}."
        fi
      fi
    fi
    [[ -n "$tag" ]] || return 1
  fi

  local asset="monoharness-${tag}-${target}.tar.gz"
  local base_url="https://github.com/${REPO}/releases/download/${tag}"
  local tmpdir
  tmpdir="$(mktemp -d)"
  PREBUILT_TMPDIR="$tmpdir"

  info "Downloading ${asset}..."
  local dl_rc=0
  curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 15 --speed-limit 1024 --speed-time 60 "${base_url}/${asset}" -o "${tmpdir}/${asset}" 2>/dev/null || dl_rc=$?
  if [[ "$dl_rc" -ne 0 ]]; then
    if [[ "$dl_rc" -eq 22 ]]; then
      warn "No prebuilt asset ${asset} available to download."
    else
      warn "Download of ${asset} was interrupted (curl exit ${dl_rc}). Running the command again may help."
    fi
    return 1
  fi

  # Fail closed: after a successful asset download, a missing checksum
  # manifest is an integrity failure (return 2), never a skipped check and
  # never a reason to fall back to a source build.
  if ! curl --proto '=https' --tlsv1.2 -fsSL --max-time 15 "${base_url}/SHA256SUMS.txt" -o "${tmpdir}/SHA256SUMS.txt" 2>/dev/null; then
    warn "Integrity check failed: could not download SHA256SUMS.txt for ${tag}. Aborting; refusing to install an unverified prebuilt artifact."
    return 2
  fi
  verify_sha256 "${tmpdir}/${asset}" "${tmpdir}/SHA256SUMS.txt" "$asset" || return 2

  tar -xzf "${tmpdir}/${asset}" -C "$tmpdir"
  local bin_path
  bin_path="$(find "$tmpdir" -maxdepth 3 -type f -name 'monoharness' | head -n 1 || true)"
  [[ -n "$bin_path" ]] || return 1

  mkdir -p "$INSTALL_DIR"
  install -m 755 "$bin_path" "${INSTALL_DIR}/monoharness"
  link_aliases "$INSTALL_DIR"
  info "Installed MonoHarness ${tag} to ${INSTALL_DIR} (mono, monoharness)."
  return 0
}

install_from_source() {
  command -v git >/dev/null 2>&1 || error "git is required to build from source."
  if [[ -f "$HOME/.cargo/env" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
  fi
  if ! command -v cargo >/dev/null 2>&1; then
    error "Rust toolchain (cargo) not found. Install Rust first: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  fi

  mkdir -p "$(dirname "$SRC_DIR")"
  if [[ -d "${SRC_DIR}/.git" ]]; then
    info "Updating source checkout in ${SRC_DIR}..."
    git -C "$SRC_DIR" fetch --depth 1 origin main
    git -C "$SRC_DIR" checkout -q origin/main
  else
    info "Cloning https://github.com/${REPO}.git into ${SRC_DIR}..."
    git clone --depth 1 "https://github.com/${REPO}.git" "$SRC_DIR"
  fi

  if [[ -d "${SRC_DIR}/web" ]]; then
    if command -v node >/dev/null 2>&1 && command -v npm >/dev/null 2>&1; then
      info "Building WebUI SPA (web/)..."
      (cd "${SRC_DIR}/web" && npm ci --ignore-scripts && npm run build)
    else
      warn "node/npm not found; WebUI will embed the placeholder page. Install Node.js and run: cd ${SRC_DIR}/web && npm ci --ignore-scripts && npm run build"
    fi
  fi

  info "Building release binary (monoharness-cli)..."
  cargo build --release --manifest-path "${SRC_DIR}/Cargo.toml" -p monoharness-cli
  mkdir -p "$INSTALL_DIR"
  install -m 755 "${SRC_DIR}/target/release/monoharness" "${INSTALL_DIR}/monoharness"
  link_aliases "$INSTALL_DIR"
  info "Built & installed MonoHarness from source to ${INSTALL_DIR} (mono, monoharness)."
}

main() {
  local target rc
  target="$(detect_target)"

  if [[ "$FROM_SOURCE" == "1" ]]; then
    install_from_source
  else
    # Tri-state: 0 = installed, 2 = integrity failure (abort, no source
    # fallback), anything else = no prebuilt available (source fallback).
    rc=0
    install_prebuilt "$target" || rc=$?
    case "$rc" in
      0) ;;
      2)
        warn "Prebuilt install aborted due to an integrity check failure (see above). Not falling back to a source build."
        warn "If you intended to build from source, re-run with --from-source."
        exit 2
        ;;
      *)
        warn "No prebuilt release found for '${target:-unknown}' (${VERSION}); falling back to source build."
        install_from_source
        ;;
    esac
  fi

  echo ""
  ensure_path_on_profile
  echo ""
  info "Done! Run 'mono' (or 'monoharness') to launch the WebUI, or 'mono update' anytime to upgrade."
}

main "$@"
