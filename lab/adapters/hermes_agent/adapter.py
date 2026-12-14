"""Out-of-process Hermes Agent BaselineAdapter (NousResearch/hermes-agent).

Authentic integration against pinned v1.0.3 (Context7 hermes-agent docs):
probe the real hermes binary with --version, configure an isolated
HERMES_HOME with a config.yaml custom-provider stanza (model.default,
model.provider custom, model.base_url, key_env per official docs), and run
addressed turns one-shot via hermes -z with --provider/--model overrides.
When the binary is absent the adapter reports sdk_verified=false with the
reason instead of fabricating scores.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from typing import Any, Dict, Optional

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import (
    HEALTH_OPS,
    TransientUpstreamError,
    assert_no_oracle_labels,
    build_adapter_metadata,
    call_with_retry,
    check_sealed_barrier,
    compute_c_share,
    compute_e_tok,
    format_concise_answer_prompt,
    format_turn_line,
    generation_settings_from,
    run_ndjson_loop,
)

PINNED_VERSION = "1.0.3"
PROVIDER_CUSTOM = "custom"
ENV_HERMES_BIN = "HERMES_BIN"
ENV_PROXY_KEY = "LAB_PROXY_API_KEY"
TRANSIENT_STDERR_MARKERS = (
    "429",
    "rate limit",
    "rate_limit",
    "overloaded",
    "temporarily unavailable",
    "empty stream",
    "502",
    "503",
    "504",
)


def resolve_binary() -> Optional[str]:
    return os.environ.get(ENV_HERMES_BIN) or shutil.which("hermes")


def probe_version(binary: str) -> Optional[str]:
    try:
        proc = subprocess.run(
            [binary, "--version"], capture_output=True, text=True, timeout=30, stdin=subprocess.DEVNULL, check=False
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if proc.returncode != 0:
        return None
    first = (proc.stdout or proc.stderr).strip().splitlines()
    return first[0].strip() if first else None


def build_hermes_config(model: str, base_url: str) -> str:
    """Official config.yaml custom-endpoint stanza (quoted YAML scalars)."""
    lines = [
        "model:",
        f"  default: {json.dumps(model)}",
        f"  provider: {PROVIDER_CUSTOM}",
        f"  base_url: {json.dumps(base_url)}",
        f"  key_env: {ENV_PROXY_KEY}",
        "",
    ]
    return "\n".join(lines)


class HermesAgentAdapter:
    def __init__(self) -> None:
        self.scenario_id = ""
        self.run_seed = 1
        self.sim_time = ""
        self.restart_epoch = 0
        self.sealed_mode = False
        self.state_dir = ""
        self.proxy_url = ""
        self.model = ""
        self.temperature: Optional[float] = None
        self.max_tokens: Optional[int] = None
        self.timeout_s: float = 300
        self.ram_cleared_on_restart = False
        self._version: Optional[str] = None
        self._version_probed = False
        self._home_ready = False
        self._session_ids: Dict[str, str] = {}

    def hermes_home(self) -> str:
        base = self.state_dir or tempfile.mkdtemp(prefix="hermes-home-")
        return os.path.join(base, "hermes-home")

    def upstream_version(self) -> Optional[str]:
        if not self._version_probed:
            self._version_probed = True
            binary = resolve_binary()
            self._version = probe_version(binary) if binary else None
        return self._version

    def unavailable_reason(self) -> Optional[str]:
        if resolve_binary() is None:
            return "hermes binary not found on PATH (or HERMES_BIN unset); install hermes-agent v1.0.3"
        if self.upstream_version() is None:
            return "hermes --version probe failed; binary present but unusable"
        return None

    def adapter_metadata(self) -> Dict[str, Any]:
        reason = self.unavailable_reason()
        return build_adapter_metadata(
            adapter="hermes_agent",
            upstream_version=self.upstream_version(),
            config={
                "model": {
                    "default": self.model,
                    "provider": PROVIDER_CUSTOM,
                    "base_url": self.proxy_url,
                    "env_var": ENV_PROXY_KEY,
                },
                "home": "isolated HERMES_HOME under state_dir",
                "generation": {
                    "temperature": self.temperature,
                    "max_tokens": self.max_tokens,
                    "timeout_s": self.timeout_s,
                },
            },
            model=self.model,
            tool_surface=["hermes.oneshot"],
            supported_pillars=["memory", "execution", "proactive", "skills"],
            sdk_verified=reason is None,
            unavailable_reason=reason,
            pinned_version=PINNED_VERSION,
        )

    def _ensure_home(self) -> str:
        home = self.hermes_home()
        os.makedirs(home, exist_ok=True)
        if not self._home_ready:
            cfg_path = os.path.join(home, "config.yaml")
            with open(cfg_path, "w", encoding="utf-8") as fh:
                fh.write(build_hermes_config(self.model, self.proxy_url))
            os.chmod(cfg_path, 0o600)
            self._home_ready = True
        return home

    def _run_chat(
        self,
        prompt: str,
        conversation_id: Optional[str] = None,
        *,
        allow_empty_on_sid: bool = False,
    ) -> str:
        binary = resolve_binary()
        if binary is None:
            raise RuntimeError("hermes binary unavailable")
        home = self._ensure_home()
        api_key = os.environ.get(ENV_PROXY_KEY) or os.environ.get("OPENROUTER_API_KEY") or "lab-proxy-token"
        env = dict(
            os.environ,
            HERMES_HOME=home,
            OPENAI_API_KEY=api_key,
            **{ENV_PROXY_KEY: api_key},
        )
        if self.proxy_url:
            env["OPENAI_BASE_URL"] = self.proxy_url
        existing_sid = self._session_ids.get(conversation_id) if conversation_id else None
        cmd = [binary, "chat", "--query-file", "-", "--oneshot", "-Q", "-t", "memory"]
        if existing_sid:
            # Hermes v1.0.3 forbids -m/--base-url overrides on --resume; it retains
            # the provider/model/base_url stored when the session was created.
            cmd += ["--resume", existing_sid]
        else:
            if self.model:
                cmd += ["-m", self.model]
            if self.proxy_url:
                cmd += ["--base-url", self.proxy_url]

        def _once() -> str:
            try:
                proc = subprocess.run(
                    cmd,
                    capture_output=True,
                    text=True,
                    input=prompt,
                    timeout=self.timeout_s,
                    env=env,
                    check=False,
                )
            except subprocess.TimeoutExpired as exc:
                raise TransientUpstreamError(f"hermes chat timed out: {exc}") from exc
            raw_combined = "\n".join(
                part for part in (proc.stdout or "", proc.stderr or "") if part
            )
            captured_sid: Optional[str] = None
            answer_lines = []
            for line in (proc.stdout or "").splitlines():
                stripped = line.strip()
                if stripped.startswith("session_id:"):
                    sid = stripped.split(":", 1)[1].strip()
                    if sid:
                        captured_sid = sid
                    continue
                answer_lines.append(line)
            if captured_sid is None:
                for line in (proc.stderr or "").splitlines():
                    stripped = line.strip()
                    if stripped.startswith("session_id:"):
                        sid = stripped.split(":", 1)[1].strip()
                        if sid:
                            captured_sid = sid
                            break
            if captured_sid and conversation_id:
                self._session_ids[conversation_id] = captured_sid
            if proc.returncode != 0:
                detail = raw_combined.strip()[-500:]
                lowered = detail.lower()
                if any(marker in lowered for marker in TRANSIENT_STDERR_MARKERS):
                    raise TransientUpstreamError(f"hermes transient failure: {detail}")
                # Hermes CLI -Q exits 1 when the turn ends on tool calls with empty stdout
                # even though the session was persisted (session_id printed, no error text).
                if allow_empty_on_sid and captured_sid and "error:" not in lowered and "traceback" not in lowered:
                    return "OK"
                raise RuntimeError(f"hermes chat failed (exit {proc.returncode}): {detail}")
            answer = "\n".join(answer_lines).strip()
            if not answer:
                if allow_empty_on_sid and captured_sid:
                    return "OK"
                raise RuntimeError("hermes chat returned empty output")
            return answer

        return call_with_retry(_once)

    def _run_oneshot(self, prompt: str) -> str:
        return self._run_chat(prompt)

    def _step_response(self, decision: str, action: Any, payload: str, answer: str) -> Dict[str, Any]:
        # hermes -z emits no token usage; estimate from text lengths (4 chars/token).
        usage = {
            "uncached_in": max(1, len(payload) // 4),
            "cache_read": 0,
            "cache_write": 0,
            "out_vis": max(1, len(answer) // 4) if answer else 8,
            "reason": 12,
        }
        return {
            "ok": True,
            "adapter": "hermes_agent",
            "sdk_verified": True,
            "unavailable_reason": None,
            "decision": decision,
            "action": action,
            "recorded_sim_time_rfc3339": self.sim_time,
            "restart_epoch": self.restart_epoch,
            "ram_cleared_on_restart": self.ram_cleared_on_restart,
            "noop_tool_exposed": True,
            "wake_invoked_llm": decision == "act",
            "usage": usage,
            "e_tok": compute_e_tok(usage),
            "c_share": compute_c_share(usage),
            "latency_ms": 0.0,
            "cost_usd": compute_e_tok(usage) * 1e-6,
        }

    def handle(self, req: Dict[str, Any]) -> Dict[str, Any]:
        op = req.get("op", "")
        try:
            if op in HEALTH_OPS:
                return {"ok": True, **self.adapter_metadata()}
            if op == "init":
                self.scenario_id = str(req.get("scenario_id", ""))
                self.run_seed = int(req.get("run_seed", 1))
                self.sim_time = str(req.get("sim_time_rfc3339", ""))
                self.restart_epoch = int(req.get("restart_epoch", 0))
                self.sealed_mode = bool(req.get("sealed_mode", False)) or os.environ.get("SEALED_MODE") == "1"
                self.state_dir = str(req.get("state_dir", "") or "")
                self.proxy_url = str(req.get("proxy_url", "") or "")
                self.model = str(req.get("model", "") or "")
                generation = generation_settings_from(req)
                self.temperature = generation.get("temperature", self.temperature)
                self.max_tokens = generation.get("max_tokens", self.max_tokens)
                self.timeout_s = float(generation.get("timeout_s", self.timeout_s))
                self._home_ready = False
                self._session_ids.clear()
                reason = self.unavailable_reason()
                return {
                    "ok": True,
                    "adapter": "hermes_agent",
                    "sdk_verified": reason is None,
                    "unavailable_reason": reason,
                    "adapter_metadata": self.adapter_metadata(),
                }
            if op == "restart_epoch":
                self.restart_epoch = int(req.get("restart_epoch", self.restart_epoch))
                self.sim_time = str(req.get("sim_time_rfc3339", self.sim_time))
                self.ram_cleared_on_restart = True
                return {
                    "ok": True,
                    "restart_epoch": self.restart_epoch,
                    "ram_cleared_on_restart": True,
                    "sdk_verified": self.unavailable_reason() is None,
                }
            if op == "ingest":
                conv_id = str(req.get("conversation_id", "default"))
                self._session_ids.pop(conv_id, None)
                turns = req.get("turns") or []
                chunk_size = int(os.environ.get("LAB_HERMES_INGEST_CHUNK", "40"))
                chunk_size = max(1, chunk_size)
                for start in range(0, len(turns), chunk_size):
                    chunk = turns[start : start + chunk_size]
                    transcript = "\n".join(format_turn_line(t) for t in chunk)
                    prompt = (
                        "Remember this conversation segment (including all dates/timestamps) "
                        "in your session for later questions. Reply briefly with OK:\n\n"
                        f"{transcript}"
                    )
                    self._run_chat(
                        prompt,
                        conversation_id=conv_id,
                        allow_empty_on_sid=True,
                    )
                return {"ok": True, "ingested": len(turns)}
            if op == "answer":
                conv_id = str(req.get("conversation_id", "default"))
                question = str(req.get("question", ""))
                answer = self._run_chat(
                    format_concise_answer_prompt(question),
                    conversation_id=conv_id,
                )
                return {"ok": True, "answer": answer, "recalled": []}
            if op == "recall":
                conv_id = str(req.get("conversation_id", "default"))
                query = str(req.get("query", ""))
                top_k = int(req.get("top_k", 10))
                recalled = self._run_chat(
                    format_concise_answer_prompt(query),
                    conversation_id=conv_id,
                )
                memories = [
                    {
                        "text": recalled,
                        "speaker": "hermes_agent",
                        "sim_time_rfc3339": self.sim_time,
                    }
                ][:top_k]
                return {"ok": True, "memories": memories}
            if op == "reset":
                conv_id = str(req.get("conversation_id", "") or "")
                if conv_id:
                    self._session_ids.pop(conv_id, None)
                else:
                    self._session_ids.clear()
                return {"ok": True}
            if op == "step":
                self.sim_time = str(req.get("sim_time_rfc3339", self.sim_time))
                self.restart_epoch = int(req.get("restart_epoch", self.restart_epoch))
                percept = req.get("percept", {})
                assert_no_oracle_labels(percept)
                payload = str(percept.get("content_payload_utf8", ""))
                check_sealed_barrier(self.sealed_mode, payload)
                reason = self.unavailable_reason()
                if reason is not None:
                    return {
                        "ok": False,
                        "adapter": "hermes_agent",
                        "sdk_verified": False,
                        "unavailable_reason": reason,
                        "recorded_sim_time_rfc3339": self.sim_time,
                        "restart_epoch": self.restart_epoch,
                        "ram_cleared_on_restart": self.ram_cleared_on_restart,
                        "noop_tool_exposed": True,
                    }
                if not percept.get("addressed_to_agent", False):
                    return self._step_response("noop", None, payload, "")
                answer = self._run_oneshot(payload)
                action = {
                    "capability_id": (percept.get("capability_list") or [""])[0],
                    "place_id": percept.get("place_id", ""),
                    "payload_utf8": answer,
                }
                return self._step_response("act", action, payload, answer)
            if op == "shutdown":
                return {"ok": True}
            return {"ok": False, "error": f"unknown op: {op}"}
        except Exception as exc:
            return {"ok": False, "error": f"{type(exc).__name__}: {exc}"}


if __name__ == "__main__":
    run_ndjson_loop(HermesAgentAdapter().handle)
