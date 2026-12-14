#!/usr/bin/env python3
"""Waist-2 (monoharness.body.v1) NDJSON stdio plugin bridging mono-workspace
capabilities (`workspace.read`, `workspace.write`, `workspace.edit`,
`workspace.glob`, `workspace.grep`, `workspace.run`) into a running Harbor
Podman/Docker container (`HARBOR_CONTAINER_ID`).

Used by `lab/scripts/run_harbor_skill_bench.py` for SkillLearnBench and
SkillEvolBench so the real MonoHarness Core/Gateway/Valve executes file and
shell actions inside the official task container.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import subprocess
import sys
import time
from typing import Any

BODY_ID = os.environ.get("HARBOR_BODY_ID", "plugin-workspace")
CONTAINER_ID = os.environ.get("HARBOR_CONTAINER_ID", "").strip()
DOCKER_BIN = os.environ.get("HARBOR_DOCKER_BIN", "docker")
DEFAULT_WORKDIR = os.environ.get("HARBOR_WORKDIR", "/root")
PLACE_ID = os.environ.get("HARBOR_PLACE_ID", "workspace:container")
MAX_OUTPUT_CHARS = 16000


def _now_ms() -> int:
    return int(time.time() * 1000)


def _decode_payload(raw_payload: Any) -> dict[str, Any]:
    if isinstance(raw_payload, list):
        text = bytes(raw_payload).decode("utf-8", errors="replace")
    elif isinstance(raw_payload, str):
        text = raw_payload
    elif isinstance(raw_payload, dict):
        return raw_payload
    else:
        text = ""
    text = text.strip()
    if not text:
        return {}
    try:
        parsed = json.loads(text)
        return parsed if isinstance(parsed, dict) else {"raw": text}
    except json.JSONDecodeError:
        return {"raw": text}


def _docker_exec(cmd: list[str], timeout_s: int = 90) -> tuple[int, str, str]:
    if not CONTAINER_ID:
        return 1, "", "HARBOR_CONTAINER_ID is not set"
    full_cmd = [DOCKER_BIN, "exec", "-w", DEFAULT_WORKDIR, CONTAINER_ID, *cmd]
    try:
        proc = subprocess.run(
            full_cmd,
            capture_output=True,
            text=True,
            timeout=timeout_s,
            check=False,
        )
        return proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired:
        return 124, "", f"command timed out after {timeout_s}s"
    except Exception as exc:  # noqa: BLE001
        return 1, "", f"docker exec error: {exc}"


def _truncate(text: str, limit: int = MAX_OUTPUT_CHARS) -> str:
    if len(text) <= limit:
        return text
    return text[:limit] + f"\n...[truncated {len(text) - limit} chars]"


def _normalize_path(path: str) -> str:
    # Harbor instructions occasionally contain Windows-style backslashes like `\root\poem.txt`.
    cleaned = path.strip().replace("\\", "/")
    if not cleaned:
        return DEFAULT_WORKDIR
    return cleaned


def _exec_workspace_capability(cap_id: str, args: dict[str, Any]) -> tuple[bool, str]:
    if cap_id == "workspace.read":
        path = _normalize_path(str(args.get("path") or args.get("file") or args.get("raw") or ""))
        rc, out, err = _docker_exec(["cat", "--", path])
        return (rc == 0), _truncate(out if rc == 0 else f"exit={rc}: {err or out}")

    if cap_id == "workspace.write":
        path = _normalize_path(str(args.get("path") or args.get("file") or ""))
        content = str(args.get("content") if "content" in args else args.get("text", ""))
        if not path:
            return False, "workspace.write requires 'path' and 'content'"
        b64 = base64.b64encode(content.encode("utf-8")).decode("ascii")
        py = (
            "import base64, pathlib, sys; "
            "p = pathlib.Path(sys.argv[1]); "
            "p.parent.mkdir(parents=True, exist_ok=True); "
            "data = base64.b64decode(sys.argv[2]); "
            "p.write_bytes(data); "
            "print(f'wrote {len(data)} bytes to {p}')"
        )
        rc, out, err = _docker_exec(["python3", "-c", py, path, b64])
        return (rc == 0), _truncate(out.strip() if rc == 0 else f"exit={rc}: {err or out}")

    if cap_id == "workspace.edit":
        path = _normalize_path(str(args.get("path") or args.get("file") or ""))
        old_str = str(args.get("old_str") or args.get("old") or args.get("target") or "")
        new_str = str(args.get("new_str") or args.get("new") or args.get("replacement") or "")
        if not path or not old_str:
            return False, "workspace.edit requires 'path', 'old_str', and 'new_str'"
        b64_old = base64.b64encode(old_str.encode("utf-8")).decode("ascii")
        b64_new = base64.b64encode(new_str.encode("utf-8")).decode("ascii")
        py = (
            "import base64, pathlib, sys; "
            "p = pathlib.Path(sys.argv[1]); "
            "old = base64.b64decode(sys.argv[2]).decode('utf-8'); "
            "new = base64.b64decode(sys.argv[3]).decode('utf-8'); "
            "txt = p.read_text(encoding='utf-8'); "
            "assert old in txt, 'target not found'; "
            "p.write_text(txt.replace(old, new, 1), encoding='utf-8'); "
            "print(f'edited {p}')"
        )
        rc, out, err = _docker_exec(["python3", "-c", py, path, b64_old, b64_new])
        return (rc == 0), _truncate(out.strip() if rc == 0 else f"exit={rc}: {err or out}")

    if cap_id == "workspace.glob":
        pattern = str(args.get("pattern") or args.get("raw") or "*")
        root = _normalize_path(str(args.get("path") or DEFAULT_WORKDIR))
        py = (
            "import pathlib, sys; "
            "r = pathlib.Path(sys.argv[1]); "
            "matches = sorted(str(p) for p in r.glob(sys.argv[2]))[:200]; "
            "print('\\n'.join(matches))"
        )
        rc, out, err = _docker_exec(["python3", "-c", py, root, pattern])
        return (rc == 0), _truncate(out if rc == 0 else f"exit={rc}: {err or out}")

    if cap_id == "workspace.grep":
        pattern = str(args.get("pattern") or args.get("query") or args.get("raw") or "")
        root = _normalize_path(str(args.get("path") or DEFAULT_WORKDIR))
        if not pattern:
            return False, "workspace.grep requires 'pattern'"
        rc, out, err = _docker_exec(["grep", "-rn", "--", pattern, root])
        if rc in (0, 1):
            return True, _truncate(out if out else "(no matches)")
        return False, _truncate(f"exit={rc}: {err or out}")

    if cap_id == "workspace.run":
        command = str(args.get("command") or args.get("cmd") or args.get("raw") or "")
        if not command:
            return False, "workspace.run requires 'command'"
        timeout_s = int(args.get("timeout_s", 90))
        rc, out, err = _docker_exec(["bash", "-lc", command], timeout_s=min(timeout_s, 180))
        combined = out + (f"\n[stderr]\n{err}" if err else "")
        return (rc == 0), _truncate(f"exit={rc}\n{combined}".strip())

    return False, f"unsupported capability: {cap_id}"


def _capabilities() -> list[dict[str, Any]]:
    specs = [
        (
            "workspace.read",
            "Read a UTF-8 file inside the task container. JSON payload: {\"path\": \"/root/file.txt\"}",
            False,
        ),
        (
            "workspace.write",
            "Create or overwrite a UTF-8 file inside the task container. JSON payload: {\"path\": \"/root/poem.txt\", \"content\": \"...\"}",
            False,
        ),
        (
            "workspace.edit",
            "Replace a substring in an existing file inside the task container. JSON payload: {\"path\": \"...\", \"old_str\": \"...\", \"new_str\": \"...\"}",
            False,
        ),
        (
            "workspace.glob",
            "Find files matching a glob pattern inside the task container. JSON payload: {\"path\": \"/root\", \"pattern\": \"**/*\"}",
            False,
        ),
        (
            "workspace.grep",
            "Search file contents inside the task container. JSON payload: {\"path\": \"/root\", \"pattern\": \"...\"}",
            False,
        ),
        (
            "workspace.run",
            "Execute a shell command inside the task container. JSON payload: {\"command\": \"ls -la /root\"}",
            True,
        ),
    ]
    out = []
    for cap_id, desc, irreversible in specs:
        out.append(
            {
                "id": cap_id,
                "description": desc,
                "places": [PLACE_ID],
                "flags": {
                    "communicative": False,
                    "identity_changing": False,
                    "irreversible": irreversible,
                    "gateway_internal": False,
                    "pin_static_core": True,
                },
                "typical_latency_ms": 50,
                "capability_schema_hash": f"sha256:harbor-{cap_id}",
            }
        )
    return out


def _send(obj: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main() -> int:
    global BODY_ID, CONTAINER_ID, DOCKER_BIN, DEFAULT_WORKDIR, PLACE_ID
    ap = argparse.ArgumentParser(description="Waist-2 container workspace plugin")
    ap.add_argument("--body-id", default=BODY_ID)
    ap.add_argument("--container", default=CONTAINER_ID)
    ap.add_argument("--docker-bin", default=DOCKER_BIN)
    ap.add_argument("--workdir", default=DEFAULT_WORKDIR)
    ap.add_argument("--place-id", default=PLACE_ID)
    args = ap.parse_args()
    BODY_ID = args.body_id
    CONTAINER_ID = args.container.strip()
    DOCKER_BIN = args.docker_bin
    DEFAULT_WORKDIR = args.workdir
    PLACE_ID = args.place_id

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        req_id = msg.get("id")
        method = msg.get("method")
        params = msg.get("params") or {}

        if method == "body/discover":
            _send(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "body_id": BODY_ID,
                        "protocol_version": {"major": 1, "minor": 0},
                        "capabilities": _capabilities(),
                        "places": [PLACE_ID],
                    },
                }
            )
        elif method == "body/heartbeat":
            _send(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {"acknowledged_at_ms": _now_ms()},
                }
            )
        elif method == "body/shutdown":
            if req_id is not None:
                _send({"jsonrpc": "2.0", "id": req_id, "result": {}})
            return 0
        elif method == "action/execute":
            action_id = params.get("action_id", "act-0")
            cap_id = params.get("capability_id", "")
            args = _decode_payload(params.get("payload"))
            ok, detail = _exec_workspace_capability(cap_id, args)
            receipt = {
                "action_id": action_id,
                "capability_id": cap_id,
                "outcome": "done" if ok else "failed",
                "detail": detail,
                "termination_reason": "normal" if ok else "error",
                "progress": 1.0 if ok else 0.0,
                "delivered_units": 1 if ok else 0,
                "timestamp_ms": _now_ms(),
            }
            if params.get("h_act") is not None:
                receipt["h_act"] = params["h_act"]
            _send(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {"accepted": True, "receipt": receipt},
                }
            )
        elif req_id is not None:
            _send(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"method not found: {method}"},
                }
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
