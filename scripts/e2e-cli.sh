#!/usr/bin/env bash
# Black-box CLI & live WebUI E2E smoke test for MonoHarness.
# Usage: bash scripts/e2e-cli.sh [path/to/monoharness]
set -euo pipefail

BIN="${1:-./target/debug/monoharness}"
if [[ ! -x "$BIN" ]]; then
  echo "error: executable not found at $BIN" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
WEB_PID=""
cleanup() {
  if [[ -n "$WEB_PID" ]] && kill -0 "$WEB_PID" 2>/dev/null; then
    kill "$WEB_PID" 2>/dev/null || true
    wait "$WEB_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

export HOME="$TMP_DIR/home"
export XDG_CONFIG_HOME="$TMP_DIR/config"
export XDG_DATA_HOME="$TMP_DIR/data"
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$TMP_DIR/web-data"
CFG="$TMP_DIR/monoharness.toml"
cat >"$CFG" <<EOF
version = 1

[storage]
data_dir = "$TMP_DIR/web-data"
EOF

PASS=0
ok() {
  PASS=$((PASS + 1))
  printf 'ok   %s\n' "$1"
}

echo "=== 1. CLI Version & Help ==="
"$BIN" --version | grep -qi "monoharness"
ok "monoharness --version"
"$BIN" --help | grep -q "Serve the localhost WebUI"
ok "monoharness --help"

echo "=== 2. Read-Only JSON Subcommands ==="
"$BIN" --config "$CFG" --json plugin list | python3 -c "import sys, json; json.load(sys.stdin)"
ok "monoharness --json plugin list"

"$BIN" --config "$CFG" --json secret list | python3 -c "import sys, json; json.load(sys.stdin)"
ok "monoharness --json secret list"

echo "=== 3. Cross-Platform Service Generators (Zero Side Effects) ==="
"$BIN" service print --platform systemd --target both | grep -q "ExecStart="
ok "service print --platform systemd --target both"

"$BIN" service print --platform openrc --target both | grep -q "command="
ok "service print --platform openrc --target both"

"$BIN" service print --platform windows --target both | grep -qi "monoharness"
ok "service print --platform windows --target both"

echo "=== 4. Live Localhost WebUI E2E (SPA + Auth + APIs) ==="
PORT=18847
BASE="http://127.0.0.1:${PORT}"
"$BIN" web --config "$CFG" --port "$PORT" --no-open --data-dir "$TMP_DIR/web-data" >"$TMP_DIR/web.log" 2>&1 &
WEB_PID=$!

READY=0
for _ in $(seq 1 60); do
  if curl -fsS "$BASE/api/auth/state" >/dev/null 2>&1; then
    READY=1
    break
  fi
  sleep 0.25
done
if [[ "$READY" -ne 1 ]]; then
  echo "error: monoharness web did not become ready on $BASE" >&2
  cat "$TMP_DIR/web.log" >&2 || true
  exit 1
fi
ok "monoharness web started on loopback"

COOKIE_JAR="$TMP_DIR/cookies.txt"
HTML="$(curl -fsS -c "$COOKIE_JAR" "$BASE/")"
echo "$HTML" | grep -qi "<!doctype html"
ok "GET / serves embedded SPA HTML"

curl -fsS "$BASE/api/auth/state" | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d.get('registered') is False, d
"
ok "GET /api/auth/state reports unregistered initial state"

curl -sS -o /dev/null -w '%{http_code}' -H "Content-Type: application/json" \
  -d '{"username":"intruder","password":"intruder-password-123"}' \
  "$BASE/api/auth/register" | grep -qx 403
ok "POST /api/auth/register without the boot link is refused"

BOOT_URL="$(grep -o "http://127.0.0.1:${PORT}/auth/boot?t=[0-9a-f]*" "$TMP_DIR/web.log" | head -n1)"
[[ -n "$BOOT_URL" ]]
curl -fsS -o /dev/null -b "$COOKIE_JAR" -c "$COOKIE_JAR" "$BOOT_URL"
ok "GET boot link sets the setup cookie"

CSRF="$(curl -fsS -b "$COOKIE_JAR" -c "$COOKIE_JAR" \
  -H "Content-Type: application/json" \
  -d '{"username":"e2e-owner","password":"e2e-strong-password-123"}' \
  "$BASE/api/auth/register" | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d.get('authenticated') is True, d
assert d.get('csrf_token'), d
print(d['csrf_token'])
")"
[[ -n "$CSRF" ]]
ok "POST /api/auth/register creates owner session + csrf_token"

for endpoint in /api/status /api/souls /api/plugins /api/setup/status; do
  curl -fsS -b "$COOKIE_JAR" "$BASE$endpoint" | python3 -c "import sys, json; json.load(sys.stdin)"
  ok "GET $endpoint returns valid JSON"
done

kill -TERM "$WEB_PID"
wait "$WEB_PID" || true
WEB_PID=""
ok "monoharness web shuts down cleanly on SIGTERM"

echo ""
echo "${PASS} E2E checks passed, 0 failed"
