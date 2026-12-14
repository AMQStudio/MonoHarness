"""Out-of-process OpenClaw adapter (openclaw/openclaw, full authentic harness).

Official integration (Context7 /openclaw/openclaw docs): the real `openclaw`
CLI runs in an isolated OPENCLAW_HOME / OPENCLAW_STATE_DIR /
OPENCLAW_CONFIG_PATH sandbox with an official-schema openclaw.json
(`models.providers` openai-completions custom provider pointing at the Lab
metering proxy, `agents.defaults` model primary + workspace). Only the
shared experimental controls are normalized across arms (same model,
provider endpoint, generation settings, timeout/retry budgets); every
other upstream feature stays at its official recommended default.
Turns execute headless via `openclaw agent --local --session-id ... --json`
(the documented embedded execution path). When the `openclaw` binary is
not installed, configuration fails closed with an explicit reason instead
of fabricating scores.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from typing import Any, Dict, Optional

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import (
    MemoryProtocol,
    TransientUpstreamError,
    call_with_retry,
    format_concise_answer_prompt,
    format_turn_line,
    run_ndjson_loop,
)

ENV_OPENCLAW_BIN = "OPENCLAW_BIN"
ENV_PROXY_KEY = "LAB_PROXY_API_KEY"
PROVIDER_ID = "lab"
TRANSIENT_MARKERS = ("429", "rate limit", "rate_limit", "overloaded", "502", "503", "504", "timeout")


def resolve_binary() -> Optional[str]:
    return os.environ.get(ENV_OPENCLAW_BIN) or shutil.which("openclaw")


def probe_version(binary: str) -> Optional[str]:
    try:
        proc = subprocess.run(
            [binary, "--version"],
            capture_output=True,
            text=True,
            timeout=30,
            stdin=subprocess.DEVNULL,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if proc.returncode != 0:
        return None
    lines = (proc.stdout or proc.stderr).strip().splitlines()
    return lines[0].strip() if lines else None


def session_slug(conversation_id: str) -> str:
    slug = re.sub(r"[^A-Za-z0-9_-]+", "-", conversation_id or "default").strip("-")
    return (slug or "default")[:80]


def provider_model_id(model: str) -> str:
    return f"{PROVIDER_ID}/{model}"


def build_openclaw_config(model: str, proxy_url: str, workspace: str) -> Dict[str, Any]:
    """Official openclaw.json schema: custom provider + agent defaults.

    The provider credential is an env interpolation (`${LAB_PROXY_API_KEY}`)
    per official multi-gateway docs, never a literal key in the file. No
    upstream feature is disabled: memory, tools, compaction and skills all
    keep their official recommended defaults.
    """
    return {
        "models": {
            "providers": {
                PROVIDER_ID: {
                    "api": "openai-completions",
                    "baseUrl": proxy_url,
                    "apiKey": "${LAB_PROXY_API_KEY}",
                    "models": [{"id": model, "name": model}],
                }
            }
        },
        "agents": {
            "defaults": {
                "model": {"primary": provider_model_id(model)},
                "workspace": workspace,
            }
        },
        "gateway": {"mode": "local"},
    }


def extract_text(payload: Any) -> Optional[str]:
    """Best-effort answer text extraction from `openclaw agent --json` output."""
    if isinstance(payload, str):
        return payload.strip() or None
    if isinstance(payload, list):
        for item in payload:
            text = extract_text(item)
            if text:
                return text
        return None
    if isinstance(payload, dict):
        for key in ("payloads", "results", "messages"):
            nested = extract_text(payload.get(key))
            if nested:
                return nested
        for key in ("text", "content", "output", "answer", "message", "result"):
            value = payload.get(key)
            if isinstance(value, str) and value.strip():
                return value.strip()
            nested = extract_text(value)
            if nested:
                return nested
    return None


class OpenClawAdapter(MemoryProtocol):
    name = "openclaw"
    supported_pillars = (
        "memory",
        "execution",
        "proactive",
        "governance",
        "compaction",
        "skills",
        "multi_soul",
    )
    tool_surface = ("openclaw.agent",)

    def __init__(self) -> None:
        super().__init__()
        self.binary: Optional[str] = None
        self.home_dir = ""
        self.workspace_dir = ""
        self.config_path = ""
        self.reset_counts: Dict[str, int] = {}

    def configure(self) -> None:
        binary = resolve_binary()
        if binary is None:
            raise RuntimeError(
                "openclaw binary not found on PATH (or OPENCLAW_BIN unset); "
                "install OpenClaw (npm openclaw) to run this adapter"
            )
        version = probe_version(binary)
        if not version:
            raise RuntimeError("openclaw --version probe failed; binary present but unusable")
        if not self.model:
            raise RuntimeError(
                "openclaw adapter requires --model parity value in init payload"
            )
        if not self.state_dir:
            self.state_dir = tempfile.mkdtemp(prefix="openclaw-")
        self.binary = binary
        self.upstream_version = version
        self.home_dir = os.path.join(self.state_dir, "openclaw-home")
        self.workspace_dir = os.path.join(self.home_dir, "workspace")
        os.makedirs(self.workspace_dir, exist_ok=True)
        self.config_path = os.path.join(self.state_dir, "openclaw.json")
        config = build_openclaw_config(self.model, self.proxy_url, self.workspace_dir)
        with open(self.config_path, "w", encoding="utf-8") as fh:
            json.dump(config, fh, indent=2)
        os.chmod(self.config_path, 0o600)
        # Provision isolated SQLite auth profile via OpenClaw's official CLI command.
        api_key = self.api_key or os.environ.get("OPENROUTER_API_KEY") or "lab-proxy-token"
        proc = subprocess.run(
            [binary, "models", "auth", "paste-api-key", "--provider", PROVIDER_ID],
            capture_output=True,
            text=True,
            input=f"{api_key}\n",
            timeout=60,
            env=self._env(),
            check=False,
        )
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout or "").strip()[-300:]
            raise RuntimeError(
                f"openclaw models auth paste-api-key failed (exit {proc.returncode}): {detail}"
            )
        self.official_config = build_openclaw_config(
            self.model, self.proxy_url, "isolated-workspace"
        )
        self.official_config["isolation"] = {
            "OPENCLAW_HOME": "state_dir/openclaw-home",
            "OPENCLAW_STATE_DIR": "state_dir",
            "OPENCLAW_CONFIG_PATH": "state_dir/openclaw.json",
        }

    def _session_id(self, conversation_id: str) -> str:
        slug = session_slug(conversation_id)
        resets = self.reset_counts.get(conversation_id, 0)
        return f"{slug}-r{resets}" if resets else slug

    def _env(self) -> Dict[str, str]:
        return dict(
            os.environ,
            OPENCLAW_HOME=self.home_dir,
            OPENCLAW_STATE_DIR=self.state_dir,
            OPENCLAW_CONFIG_PATH=self.config_path,
            OPENCLAW_WORKSPACE_DIR=self.workspace_dir,
        )

    def _run_agent(self, conversation_id: str, message: str) -> str:
        if self.binary is None:
            raise RuntimeError("openclaw adapter is not configured")
        cmd = [
            self.binary,
            "agent",
            "--local",
            "--session-id",
            self._session_id(conversation_id),
            "--message-file",
            "-",
            "--model",
            provider_model_id(self.model),
            "--json",
        ]

        def _once() -> str:
            try:
                proc = subprocess.run(
                    cmd,
                    capture_output=True,
                    text=True,
                    input=message,
                    timeout=self.timeout_s,
                    env=self._env(),
                    check=False,
                )
            except subprocess.TimeoutExpired as exc:
                raise TransientUpstreamError(f"openclaw agent timed out: {exc}") from exc
            stdout = (proc.stdout or "").strip()
            if proc.returncode != 0:
                detail = (proc.stderr or stdout)[-500:]
                lowered = detail.lower()
                if any(marker in lowered for marker in TRANSIENT_MARKERS):
                    raise TransientUpstreamError(f"openclaw transient failure: {detail}")
                raise RuntimeError(f"openclaw agent failed (exit {proc.returncode}): {detail}")
            try:
                parsed = json.loads(stdout) if stdout else None
            except json.JSONDecodeError:
                parsed = None
            text = extract_text(parsed) if parsed is not None else None
            if text:
                return text
            if stdout:
                return stdout
            raise RuntimeError("openclaw agent returned empty output")

        return call_with_retry(_once)

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        chunk_size = max(1, int(os.environ.get("LAB_OPENCLAW_INGEST_CHUNK", "40")))
        for start in range(0, len(turns), chunk_size):
            chunk = turns[start : start + chunk_size]
            transcript = "\n".join(format_turn_line(t) for t in chunk)
            prompt = (
                "Remember this conversation segment (including all dates/timestamps) in your "
                "session memory for later questions. Reply briefly with OK:\n\n" + transcript
            )
            self._run_agent(conversation_id, prompt)

    def answer_question(self, conversation_id: str, question: str):
        answer = self._run_agent(conversation_id, format_concise_answer_prompt(question))
        return answer, []

    def reset_conversation(self, conversation_id: str) -> None:
        self.reset_counts[conversation_id] = self.reset_counts.get(conversation_id, 0) + 1


if __name__ == "__main__":
    run_ndjson_loop(OpenClawAdapter().handle)
