#!/usr/bin/env bash
# Runs the Playwright replay suite in the pinned official Playwright image, so screenshot
# baselines render with the same fonts on every machine and on CI. Inside that image (CI job
# or this script's own container) it runs Playwright directly.
set -euo pipefail
IMAGE="mcr.microsoft.com/playwright:v1.66.0-noble"   # keep in sync with @playwright/test
cd "$(dirname "$0")/.."

if [[ -n "${E2E_IN_CONTAINER:-}" ]]; then
  exec npx playwright test "$@"
fi

engine="$(command -v podman || command -v docker || true)"
if [[ -z "$engine" ]]; then
  echo "e2e: podman or docker is required (screenshots must render in $IMAGE)" >&2
  exit 1
fi

repo="$(git rev-parse --show-toplevel)"
exec "$engine" run --rm --ipc=host --init \
  -v "$repo:$repo" -w "$repo/web" \
  -e E2E_IN_CONTAINER=1 -e CI -e TZ=UTC \
  -e E2E_SKIP_BUILD -e E2E_OUT_DIR -e E2E_PORT \
  "$IMAGE" bash scripts/e2e.sh "$@"
