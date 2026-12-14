"""Out-of-process Moltis adapter (moltis-org/moltis, full authentic harness).

Official integration (Context7 /moltis-org/moltis docs): the real `moltis`
Rust binary runs against an isolated `--config-dir` / `--data-dir` sandbox
(`MOLTIS_CONFIG_DIR` / `MOLTIS_DATA_DIR` equivalents) holding an official
`moltis.toml`: loopback `[server]` bind/port, a `custom-` prefixed
OpenAI-compatible `[providers.custom-lab]` stanza (`enabled`, `api_key`,
`base_url`, `models` per official providers docs), and the global `[mcp]`
request-timeout default. Moltis itself regenerates `defaults.toml` on
startup, so every non-normalized setting keeps its official recommended
value. Only shared experimental controls are normalized across arms (same
model/provider endpoint, generation/timeout/retry budgets, isolated dirs).
Turns execute headless via `moltis agent --session ...` one-shot turns.
When the `moltis` binary is not installed, configuration fails closed with
an explicit reason instead of fabricating scores.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
from typing import Any, Dict, Optional

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import (
    MemoryProtocol,
    TransientUpstreamError,
    call_with_retry,
    run_ndjson_loop,
)

ENV_MOLTIS_BIN = "MOLTIS_BIN"
ENV_PROXY_KEY = "LAB_PROXY_API_KEY"
PROVIDER_NAME = "custom-lab"
LOOPBACK_BIND = "127.0.0.1"
MCP_DEFAULT_TIMEOUT_SECS = 30
TRANSIENT_MARKERS = ("429", "rate limit", "rate_limit", "overloaded", "502", "503", "504", "timeout")


def resolve_binary() -> Optional[str]:
    return os.environ.get(ENV_MOLTIS_BIN) or shutil.which("moltis")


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


def probe_agent_cli(binary: str) -> bool:
    try:
        proc = subprocess.run(
            [binary, "agent", "--help"],
            capture_output=True,
            text=True,
            timeout=30,
            stdin=subprocess.DEVNULL,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
    return proc.returncode == 0


def session_slug(conversation_id: str) -> str:
    slug = re.sub(r"[^A-Za-z0-9_-]+", "-", conversation_id or "default").strip("-")
    return (slug or "default")[:80]


def free_loopback_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind((LOOPBACK_BIND, 0))
        return int(sock.getsockname()[1])


def _toml_string(value: str) -> str:
    return json.dumps(value)


def build_moltis_config(model: str, proxy_url: str, api_key: str, port: int) -> str:
    """Official moltis.toml: loopback server + custom OpenAI-compatible provider."""
    lines = [
        "[server]",
        f"port = {port}",
        f'bind = "{LOOPBACK_BIND}"',
        "",
        f"[providers.{PROVIDER_NAME}]",
        "enabled = true",
        f"api_key = {_toml_string(api_key)}",
        f"base_url = {_toml_string(proxy_url)}",
        f"models = [{_toml_string(model)}]",
        "",
        "[mcp]",
        f"request_timeout_secs = {MCP_DEFAULT_TIMEOUT_SECS}",
        "",
    ]
    return "\n".join(lines)


def official_config_summary(model: str, proxy_url: str, port: int) -> Dict[str, Any]:
    """Secret-free official config view used for the recorded SHA-256 digest."""
    return {
        "server": {"bind": LOOPBACK_BIND, "port": port},
        "providers": {
            PROVIDER_NAME: {
                "enabled": True,
                "base_url": proxy_url,
                "models": [model],
                "env_var": ENV_PROXY_KEY,
            }
        },
        "mcp": {"request_timeout_secs": MCP_DEFAULT_TIMEOUT_SECS},
        "isolation": {
            "config_dir": "state_dir/config",
            "data_dir": "state_dir/data",
        },
    }


class MoltisAdapter(MemoryProtocol):
    name = "moltis"
    supported_pillars = ("memory", "execution", "proactive", "skills", "compaction")
    tool_surface = ("moltis.agent", "moltis.gateway")

    def __init__(self) -> None:
        super().__init__()
        self.binary: Optional[str] = None
        self.config_dir = ""
        self.data_dir = ""
        self.port = 0
        self.reset_counts: Dict[str, int] = {}

    def configure(self) -> None:
        binary = resolve_binary()
        if binary is None:
            raise RuntimeError(
                "moltis binary not found on PATH (or MOLTIS_BIN unset); "
                "install Moltis (moltis-org/moltis release binary) to run this adapter"
            )
        version = probe_version(binary)
        if not version:
            raise RuntimeError("moltis --version probe failed; binary present but unusable")
        if not probe_agent_cli(binary):
            raise RuntimeError("moltis agent --help probe failed; headless agent CLI unusable")
        if not self.model:
            raise RuntimeError("moltis adapter requires --model parity value in init payload")
        if not self.state_dir:
            self.state_dir = tempfile.mkdtemp(prefix="moltis-")
        self.binary = binary
        self.upstream_version = version
        self.config_dir = os.path.join(self.state_dir, "config")
        self.data_dir = os.path.join(self.state_dir, "data")
        os.makedirs(self.config_dir, exist_ok=True)
        os.makedirs(self.data_dir, exist_ok=True)
        self.port = free_loopback_port()
        api_key = self.api_key or os.environ.get(ENV_PROXY_KEY, "")
        cfg_path = os.path.join(self.config_dir, "moltis.toml")
        with open(cfg_path, "w", encoding="utf-8") as fh:
            fh.write(build_moltis_config(self.model, self.proxy_url, api_key, self.port))
        os.chmod(cfg_path, 0o600)
        self.official_config = official_config_summary(self.model, self.proxy_url, self.port)

    def _session_id(self, conversation_id: str) -> str:
        slug = session_slug(conversation_id)
        resets = self.reset_counts.get(conversation_id, 0)
        return f"{slug}-r{resets}" if resets else slug

    def _run_agent(self, conversation_id: str, message: str) -> str:
        if self.binary is None:
            raise RuntimeError("moltis adapter is not configured")
        cmd = [
            self.binary,
            "--config-dir",
            self.config_dir,
            "--data-dir",
            self.data_dir,
            "agent",
            "--session",
            self._session_id(conversation_id),
            message,
        ]

        def _once() -> str:
            try:
                proc = subprocess.run(
                    cmd,
                    capture_output=True,
                    text=True,
                    timeout=self.timeout_s,
                    stdin=subprocess.DEVNULL,
                    check=False,
                )
            except subprocess.TimeoutExpired as exc:
                raise TransientUpstreamError(f"moltis agent timed out: {exc}") from exc
            stdout = (proc.stdout or "").strip()
            if proc.returncode != 0:
                detail = (proc.stderr or stdout)[-500:]
                lowered = detail.lower()
                if any(marker in lowered for marker in TRANSIENT_MARKERS):
                    raise TransientUpstreamError(f"moltis transient failure: {detail}")
                raise RuntimeError(f"moltis agent failed (exit {proc.returncode}): {detail}")
            if not stdout:
                raise RuntimeError("moltis agent returned empty output")
            try:
                parsed = json.loads(stdout)
            except json.JSONDecodeError:
                return stdout
            if isinstance(parsed, dict):
                for key in ("text", "content", "output", "answer", "message"):
                    value = parsed.get(key)
                    if isinstance(value, str) and value.strip():
                        return value.strip()
            return stdout

        return call_with_retry(_once)

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        transcript = "\n".join(
            f"{t.get('speaker', 'user')}: {t.get('text', '')}" for t in turns
        )
        prompt = (
            "Remember this conversation in your session memory for later "
            "questions. Do not answer yet:\n\n" + transcript
        )
        self._run_agent(conversation_id, prompt)

    def answer_question(self, conversation_id: str, question: str):
        prompt = (
            "Answer the question using only what you remember from this "
            "conversation session. Be brief and factual. If your memory does "
            f"not contain the answer, say so.\n\nQuestion: {question}\nAnswer:"
        )
        answer = self._run_agent(conversation_id, prompt)
        return answer, []

    def reset_conversation(self, conversation_id: str) -> None:
        self.reset_counts[conversation_id] = self.reset_counts.get(conversation_id, 0) + 1


if __name__ == "__main__":
    run_ndjson_loop(MoltisAdapter().handle)
