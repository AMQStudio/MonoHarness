#!/usr/bin/env bash
set -euo pipefail

# MonoHarness installer for Linux, macOS, and WSL2.
# Usage:
#   curl -fsSL https://amqs.net/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.sh | bash
# Options:
#   --version <tag>   Install a specific release tag (e.g. v0.1.0)
#   --from-source     Build directly from GitHub `main` using Cargo
#   --dir <path>      Install binary directory (default: ~/.local/bin)

REPO="${MONO_GITHUB_REPO:-AMQStudio/MonoHarness}"
INSTALL_DIR="${MONO_INSTALL_DIR:-$HOME/.local/bin}"
SRC_DIR="${MONO_SRC_DIR:-$HOME/.local/share/monoharness/src}"
VERSION="${MONO_VERSION:-latest}"
FROM_SOURCE="${MONO_FROM_SOURCE:-0}"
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
    --dir)
      INSTALL_DIR="${2:?missing value for --dir}"
      shift 2
      ;;
    -h|--help)
      sed -n '3,12p' "$0"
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
  ln -sf "${bin_dir}/monoharness" "${bin_dir}/monoharness"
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

install_prebuilt() {
  local target="$1"
  [[ -n "$target" ]] || return 1

  local tag="$VERSION"
  if [[ "$tag" == "latest" ]]; then
    local api_url="https://api.github.com/repos/${REPO}/releases/latest"
    tag="$(curl --proto '=https' --tlsv1.2 -fsSL --max-time 10 -H 'Accept: application/vnd.github+json' "$api_url" 2>/dev/null \
      | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
    [[ -n "$tag" ]] || return 1
  fi

  local asset="monoharness-${tag}-${target}.tar.gz"
  local base_url="https://github.com/${REPO}/releases/download/${tag}"
  local tmpdir
  tmpdir="$(mktemp -d)"
  PREBUILT_TMPDIR="$tmpdir"

  info "Downloading ${asset}..."
  if ! curl --proto '=https' --tlsv1.2 -fsSL --max-time 60 "${base_url}/${asset}" -o "${tmpdir}/${asset}" 2>/dev/null; then
    warn "No prebuilt asset ${asset} available to download."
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
  info "Installed MonoHarness ${tag} to ${INSTALL_DIR} (mono, monoharness, monoharness)."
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

  info "Building release binary (monoharness-cli)..."
  cargo build --release --manifest-path "${SRC_DIR}/Cargo.toml" -p monoharness-cli
  mkdir -p "$INSTALL_DIR"
  install -m 755 "${SRC_DIR}/target/release/monoharness" "${INSTALL_DIR}/monoharness"
  link_aliases "$INSTALL_DIR"
  info "Built & installed MonoHarness from source to ${INSTALL_DIR} (mono, monoharness, monoharness)."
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

  if [[ ":${PATH}:" != *":${INSTALL_DIR}:"* ]]; then
    echo ""
    warn "${INSTALL_DIR} is not in your PATH."
    echo "Add it to your shell profile:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
  fi
  echo ""
  info "Done! Run 'mono' (or 'monoharness') to launch the TUI, or 'mono update' anytime to upgrade."
}

main "$@"
