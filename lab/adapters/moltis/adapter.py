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
    format_concise_answer_prompt,
    format_turn_line,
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
        self._acp_proc: Optional[subprocess.Popen[str]] = None
        self._acp_req_id = 0
        self._acp_sessions: Dict[str, str] = {}

    def _acp_env(self) -> Dict[str, str]:
        env = dict(os.environ)
        env["HOME"] = self.state_dir
        env["MOLTIS_CONFIG_DIR"] = self.config_dir
        env["MOLTIS_DATA_DIR"] = self.data_dir
        # Strip ambient provider keys so Moltis routes strictly via custom-lab proxy.
        for key in ("OPENROUTER_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"):
            env.pop(key, None)
        return env

    def _ensure_acp(self) -> subprocess.Popen[str]:
        if self._acp_proc is not None and self._acp_proc.poll() is None:
            return self._acp_proc
        if self.binary is None:
            raise RuntimeError("moltis adapter is not configured")
        proc = subprocess.Popen(
            [
                self.binary,
                "acp",
                "--config-dir",
                self.config_dir,
                "--data-dir",
                self.data_dir,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            env=self._acp_env(),
        )
        self._acp_proc = proc
        self._acp_sessions.clear()
        self._acp_rpc(
            "initialize",
            {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {"name": "monoharness-lab", "version": "0.1.0"},
            },
        )
        return proc

    def _acp_rpc(self, method: str, params: Dict[str, Any]) -> tuple[Dict[str, Any], str]:
        proc = self._acp_proc
        if proc is None or proc.stdin is None or proc.stdout is None:
            raise RuntimeError("moltis acp process is not running")
        self._acp_req_id += 1
        req_id = self._acp_req_id
        proc.stdin.write(
            json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params})
            + "\n"
        )
        proc.stdin.flush()
        chunks: List[str] = []
        while True:
            line = proc.stdout.readline()
            if not line:
                raise RuntimeError(
                    f"moltis acp closed stdout unexpectedly (code={proc.poll()})"
                )
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("id") == req_id:
                if "error" in msg and msg["error"] is not None:
                    err_text = json.dumps(msg["error"])
                    if any(m in err_text.lower() for m in TRANSIENT_MARKERS):
                        raise TransientUpstreamError(f"moltis acp transient error: {err_text}")
                    raise RuntimeError(f"moltis acp {method} error: {err_text}")
                return msg.get("result") or {}, "".join(chunks).strip()
            if msg.get("method") == "session/update":
                upd = (msg.get("params") or {}).get("update") or {}
                if upd.get("sessionUpdate") == "agent_message_chunk":
                    content = upd.get("content") or {}
                    if isinstance(content, dict) and isinstance(content.get("text"), str):
                        chunks.append(content["text"])

    def _get_acp_session(self, conversation_id: str) -> str:
        key = self._session_id(conversation_id)
        existing = self._acp_sessions.get(key)
        if existing:
            return existing
        result, _ = self._acp_rpc(
            "session/new", {"cwd": os.path.abspath(self.state_dir), "mcpServers": []}
        )
        sid = str(result.get("sessionId") or "")
        if not sid:
            raise RuntimeError(f"moltis acp session/new returned no sessionId: {result}")
        self._acp_sessions[key] = sid
        return sid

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
        api_key = self.api_key or os.environ.get(ENV_PROXY_KEY, "") or "lab-proxy-token"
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

        def _once() -> str:
            self._ensure_acp()
            sid = self._get_acp_session(conversation_id)
            result, streamed = self._acp_rpc(
                "session/prompt",
                {
                    "sessionId": sid,
                    "prompt": [{"type": "text", "text": message}],
                },
            )
            if streamed:
                return streamed
            if isinstance(result, dict):
                for key in ("text", "content", "output", "answer", "message"):
                    value = result.get(key)
                    if isinstance(value, str) and value.strip():
                        return value.strip()
            raise RuntimeError(f"moltis acp session/prompt returned empty output: {result}")

        return call_with_retry(_once)

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        chunk_size = max(1, int(os.environ.get("LAB_MOLTIS_INGEST_CHUNK", "40")))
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
    run_ndjson_loop(MoltisAdapter().handle)
