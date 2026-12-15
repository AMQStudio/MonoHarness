#!/usr/bin/env bash
# Reproducible, zero-sudo VPS bootstrap for MonoHarness v0.1.0 Stage 3 benchmarks.
# Tuned for 4 vCPU / 8 GB RAM / 25+ GB disk (Rocky Linux 10 / Ubuntu 24.04 / Fedora).
set -euo pipefail

REPO_DIR="${REPO_DIR:-$HOME/MonoHarness}"
REPO_URL="${REPO_URL:-https://github.com/AMQStudio/MonoHarness.git}"
NODE_VERSION="${NODE_VERSION:-24.22.3}"
OPENCLAW_VERSION="${OPENCLAW_VERSION:-2026.12.11}"
HERMES_TAG="${HERMES_TAG:-v1.0.3}"

mkdir -p "$HOME/.local/bin" "$HOME/.local/share"
export PATH="$HOME/.local/bin:$HOME/.local/node24/bin:$PATH"

echo "=== [1/6] Podman -> docker userspace shim ==="
if ! command -v docker >/dev/null 2>&1; then
  if command -v podman >/dev/null 2>&1; then
    cat > "$HOME/.local/bin/docker" <<'SH'
#!/usr/bin/env bash
exec podman "$@"
SH
    chmod +x "$HOME/.local/bin/docker"
    echo "Installed userspace docker shim -> $(command -v podman)"
  else
    echo "WARNING: neither docker nor podman found; container benchmarks (SkillLearnBench/SkillEvolBench) will be unavailable." >&2
  fi
fi

echo "=== [2/6] Install uv (userspace Python package manager) ==="
if ! command -v uv >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -LsSf https://astral.sh/uv/install.sh | sh
fi
uv --version

echo "=== [3/6] Install Node 24 + OpenClaw ${OPENCLAW_VERSION} (userspace) ==="
if [[ ! -x "$HOME/.local/node24/bin/node" ]] || [[ "$("$HOME/.local/node24/bin/node" --version)" != "v${NODE_VERSION}" ]]; then
  ARCH="$(uname -m)"
  case "$ARCH" in
    x86_64) NODE_ARCH="x64" ;;
    aarch64|arm64) NODE_ARCH="arm64" ;;
    *) echo "Unsupported arch: $ARCH" >&2; exit 1 ;;
  esac
  TMP_TAR="$(mktemp -t node24.XXXXXX.tar.xz)"
  curl --proto '=https' --tlsv1.2 -fLsS "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${NODE_ARCH}.tar.xz" -o "$TMP_TAR"
  rm -rf "$HOME/.local/node24"
  mkdir -p "$HOME/.local/node24"
  tar -xJf "$TMP_TAR" -C "$HOME/.local/node24" --strip-components=1
  rm -f "$TMP_TAR"
fi
"$HOME/.local/node24/bin/node" --version

if ! command -v openclaw >/dev/null 2>&1; then
  "$HOME/.local/node24/bin/npm" install -g --prefix "$HOME/.local/node24" "openclaw@${OPENCLAW_VERSION}"
  cat > "$HOME/.local/bin/openclaw" <<'SH'
#!/usr/bin/env bash
export PATH="$HOME/.local/node24/bin:$PATH"
exec "$HOME/.local/node24/bin/node" "$HOME/.local/node24/bin/openclaw" "$@"
SH
  chmod +x "$HOME/.local/bin/openclaw"
fi
openclaw --version

echo "=== [4/6] Clone or update MonoHarness repo ==="
if [[ ! -d "$REPO_DIR/.git" ]]; then
  git clone --depth 1 "$REPO_URL" "$REPO_DIR"
else
  git -C "$REPO_DIR" fetch --depth 1 origin main
  git -C "$REPO_DIR" reset --hard origin/main
fi

echo "=== [5/6] Sync lab/adapters Python venv ==="
(cd "$REPO_DIR/lab/adapters" && uv sync --no-build)

echo "=== [6/6] Install Hermes Agent ${HERMES_TAG} (isolated editable venv) ==="
HERMES_DIR="$HOME/.local/share/hermes-agent"
if [[ ! -x "$HOME/.local/bin/hermes" ]]; then
  if [[ ! -d "$HERMES_DIR/.git" ]]; then
    git clone --depth 1 --branch "$HERMES_TAG" https://github.com/NousResearch/hermes-agent.git "$HERMES_DIR"
  fi
  uv venv "$HERMES_DIR/.venv" --python 3.12
  uv pip install --python "$HERMES_DIR/.venv/bin/python" -e "$HERMES_DIR"
  ln -sf "$HERMES_DIR/.venv/bin/hermes" "$HOME/.local/bin/hermes"
fi
hermes --version

echo "=== VPS bootstrap complete ==="
echo "Verify binaries:"
for b in uv openclaw hermes moltis docker; do
  printf "  %-10s %s\n" "$b" "$(command -v "$b" 2>/dev/null || echo MISSING)"
done
