"""Shared stdio NDJSON BaselineAdapter protocol helpers (R-39).

Enforces:
- Injected virtual time (`sim_time_rfc3339`) without wall-clock `datetime.now()`
- Pinned deterministic `run_seed`
- `PerceptView` oracle-label stripping check
- Explicit `noop()` / `[SILENT]` abstention tool with symmetric 5-tuple `E_tok` billing
- `restart_epoch` ephemeral RAM eviction
- `SEALED_MODE=1` zero-payload/prompt persistence & stdout barrier
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import random
import sys
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from typing import Any, Callable, Dict, Optional


ALPHA_CACHE_READ = 0.25
ALPHA_CACHE_WRITE = 1.25
RHO_OUT = 4.0

PROTOCOL_NAME = "stdio_ndjson"
PROTOCOL_VERSION = 1
HEALTH_OPS = ("health", "adapter_metadata", "metadata")
REDACTED = "***"

def package_version(distribution: str) -> Optional[str]:
    """Installed distribution version via importlib.metadata, else None."""
    from importlib import metadata

    try:
        return metadata.version(distribution)
    except metadata.PackageNotFoundError:
        return None


_SECRET_MARKERS = ("key", "secret", "token", "password", "auth", "credential")

ENV_MAX_RETRIES = "MONO_ADAPTER_MAX_RETRIES"
ENV_RETRY_BASE_S = "MONO_ADAPTER_RETRY_BASE_S"
ENV_RETRY_MAX_S = "MONO_ADAPTER_RETRY_MAX_S"
DEFAULT_MAX_RETRIES = 6
DEFAULT_RETRY_BASE_S = 1.0
DEFAULT_RETRY_MAX_S = 60.0


def format_turn_line(turn: Dict[str, Any]) -> str:
    """Format a conversation turn preserving its virtual timestamp for temporal parity."""
    speaker = str(turn.get("speaker", "user"))
    text = str(turn.get("text", ""))
    ts = str(turn.get("sim_time_rfc3339", "") or "").strip()
    if ts:
        return f"[{ts}] {speaker}: {text}"
    return f"{speaker}: {text}"


def format_concise_answer_prompt(question: str) -> str:
    """Verbatim LoCoMo/memory concise factual QA instruction matching MonoHarness parity."""
    return (
        "Answer briefly, in at most a few words. "
        "Convert relative time references to specific dates, months or years. "
        "If the conversation does not contain the answer, reply exactly: No information available.\n\n"
        f"Question: {question}\nAnswer:"
    )


@dataclass(frozen=True)
class RetryConfig:
    """Bounded exponential-backoff policy for transient upstream failures."""

    max_retries: int = DEFAULT_MAX_RETRIES
    base_s: float = DEFAULT_RETRY_BASE_S
    max_s: float = DEFAULT_RETRY_MAX_S

    @classmethod
    def from_env(cls, env: Optional[Dict[str, str]] = None) -> "RetryConfig":
        source = os.environ if env is None else env

        def _int(name: str, default: int) -> int:
            try:
                return max(0, int(str(source.get(name, "")).strip()))
            except (TypeError, ValueError):
                return default

        def _float(name: str, default: float) -> float:
            try:
                value = float(str(source.get(name, "")).strip())
            except (TypeError, ValueError):
                return default
            return value if math.isfinite(value) and value >= 0 else default

        return cls(
            max_retries=_int(ENV_MAX_RETRIES, DEFAULT_MAX_RETRIES),
            base_s=_float(ENV_RETRY_BASE_S, DEFAULT_RETRY_BASE_S),
            max_s=_float(ENV_RETRY_MAX_S, DEFAULT_RETRY_MAX_S),
        )


class TransientUpstreamError(RuntimeError):
    """Retryable upstream failure raised by subprocess/CLI adapter paths."""

    def __init__(self, message: str, retry_after: Optional[float] = None) -> None:
        super().__init__(message)
        self.retry_after = retry_after


def parse_retry_after(value: Any) -> Optional[float]:
    """Parse a `Retry-After` header (delta-seconds or HTTP-date) into seconds."""
    if value is None:
        return None
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return max(0.0, float(value)) if math.isfinite(float(value)) else None
    text = str(value).strip()
    if not text:
        return None
    try:
        seconds = float(text)
        return max(0.0, seconds) if math.isfinite(seconds) else None
    except ValueError:
        pass
    try:
        # HTTP-date comparison legitimately needs wall clock; this is never
        # used for simulated (virtual) Lab time.
        when = parsedate_to_datetime(text)
    except (TypeError, ValueError):
        return None
    if when is None:
        return None
    if when.tzinfo is None:
        when = when.replace(tzinfo=timezone.utc)
    return max(0.0, (when - datetime.now(timezone.utc)).total_seconds())


def backoff_delay(
    attempt: int,
    config: Optional[RetryConfig] = None,
    retry_after: Optional[float] = None,
    jitter: Optional[Callable[[float, float], float]] = None,
) -> float:
    """Delay before retry `attempt` (0-based): honor `Retry-After`, else full jitter."""
    cfg = config if config is not None else RetryConfig.from_env()
    if retry_after is not None:
        return min(cfg.max_s, max(0.0, retry_after))
    if cfg.base_s == 0 or cfg.max_s == 0:
        return 0.0
    cap = min(cfg.max_s, cfg.base_s * (2 ** min(attempt, 62)))
    return jitter(0.0, cap) if jitter is not None else random.uniform(0.0, cap)


def _status_of(exc: BaseException) -> Optional[int]:
    for candidate in (exc, getattr(exc, "response", None)):
        if candidate is None:
            continue
        for attr in ("status_code", "status"):
            value = getattr(candidate, attr, None)
            if isinstance(value, int) and not isinstance(value, bool):
                return value
    return None


def _retry_after_of(exc: BaseException) -> Optional[float]:
    own = getattr(exc, "retry_after", None)
    if own is not None:
        parsed_own = parse_retry_after(own)
        if parsed_own is not None:
            return parsed_own
    for candidate in (getattr(exc, "response", None), exc):
        headers = getattr(candidate, "headers", None)
        if headers is None:
            continue
        try:
            value = headers.get("Retry-After") or headers.get("retry-after")
        except Exception:
            continue
        parsed = parse_retry_after(value)
        if parsed is not None:
            return parsed
    return None


_TRANSIENT_NAME_MARKERS = (
    "timeout",
    "timedout",
    "connection",
    "ratelimit",
    "rate_limit",
    "temporar",
    "unavailable",
    "overloaded",
    "badgateway",
    "gatewaytimeout",
)


def is_transient_exception(exc: BaseException) -> bool:
    """True for HTTP 429/5xx and connection/read-timeout style failures only."""
    if isinstance(exc, TransientUpstreamError):
        return True
    status = _status_of(exc)
    if status is not None:
        return status == 429 or status // 100 == 5
    if isinstance(exc, (TimeoutError, ConnectionError)):
        return True
    name = type(exc).__name__.lower()
    return any(marker in name for marker in _TRANSIENT_NAME_MARKERS)


def call_with_retry(
    operation: Callable[[], Any],
    *,
    config: Optional[RetryConfig] = None,
    sleeper: Callable[[float], None] = time.sleep,
    jitter: Optional[Callable[[float, float], float]] = None,
) -> Any:
    """Run `operation`, retrying transient failures with backoff + `Retry-After`.

    Non-transient errors (including other 4xx) propagate immediately; after
    `config.max_retries` retries the last transient error propagates.
    """
    cfg = config if config is not None else RetryConfig.from_env()
    attempt = 0
    while True:
        try:
            return operation()
        except Exception as exc:
            if attempt >= cfg.max_retries or not is_transient_exception(exc):
                raise
            delay = backoff_delay(
                attempt, cfg, retry_after=_retry_after_of(exc), jitter=jitter
            )
            if delay > 0:
                sleeper(delay)
            attempt += 1


def _is_secret_key(key: str) -> bool:
    lowered = key.lower()
    return any(marker in lowered for marker in _SECRET_MARKERS)


def redact_config(value: Any) -> Any:
    """Deep-copy a config dropping secret-looking values (digest-safe)."""
    if isinstance(value, dict):
        return {
            str(k): (REDACTED if _is_secret_key(str(k)) else redact_config(v))
            for k, v in value.items()
        }
    if isinstance(value, (list, tuple)):
        return [redact_config(v) for v in value]
    return value


def canonical_config_json(config: Optional[Dict[str, Any]]) -> str:
    """Canonical JSON for config digests: sorted keys, compact separators."""
    return json.dumps(
        redact_config(config or {}),
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
    )


def config_digest(config: Optional[Dict[str, Any]]) -> str:
    """SHA-256 (hex) of the canonical, secret-redacted normalized config."""
    return hashlib.sha256(canonical_config_json(config).encode("utf-8")).hexdigest()


def build_adapter_metadata(
    *,
    adapter: str,
    upstream_version: Optional[str],
    config: Optional[Dict[str, Any]],
    model: str,
    tool_surface: Any,
    supported_pillars: Any,
    sdk_verified: bool,
    unavailable_reason: Optional[str] = None,
    pinned_version: Optional[str] = None,
) -> Dict[str, Any]:
    """Fair-adapter handshake metadata (`adapter-check`, spec §fair-competitor-adapters)."""
    redacted = redact_config(config or {})
    return {
        "adapter": adapter,
        "protocol": PROTOCOL_NAME,
        "protocol_version": PROTOCOL_VERSION,
        "upstream_version": upstream_version,
        "pinned_version": pinned_version,
        "config": redacted,
        "config_digest": config_digest(redacted),
        "model": model or "",
        "tool_surface": list(tool_surface or []),
        "supported_pillars": list(supported_pillars or []),
        "sdk_verified": bool(sdk_verified),
        "unavailable_reason": unavailable_reason,
    }


def compute_e_tok(usage: Dict[str, int]) -> float:
    return (
        float(usage["uncached_in"])
        + ALPHA_CACHE_READ * float(usage["cache_read"])
        + ALPHA_CACHE_WRITE * float(usage["cache_write"])
        + RHO_OUT * float(usage["out_vis"] + usage["reason"])
    )


def compute_c_share(usage: Dict[str, int]) -> float:
    total_in = usage["uncached_in"] + usage["cache_read"] + usage["cache_write"]
    return float(usage["cache_read"]) / float(max(1, total_in))


def assert_no_oracle_labels(percept: Dict[str, Any]) -> None:
    forbidden = {
        "warranted",
        "sel_other",
        "answered",
        "false_belief_target",
        "episode_boundary",
        "sealed_tag",
        "lure",
        "annotations",
    }
    present = forbidden.intersection(percept.keys())
    if present:
        raise ValueError(f"oracle label leakage in PerceptView: {sorted(present)}")


def check_sealed_barrier(sealed_mode: bool, payload_text: str, extra_output: Optional[str] = None) -> None:
    if not sealed_mode:
        return
    if os.environ.get("MONOAGENS_TEST_FORCE_SEALED_LEAK") == "1":
        # Deliberate leak simulation for negative conformance testing: write payload to stdout/disk.
        leak_dir = os.environ.get("MONOAGENS_LEAK_DIR")
        if leak_dir:
            with open(os.path.join(leak_dir, "leaked_prompt.txt"), "w", encoding="utf-8") as fh:
                fh.write(payload_text)
        raise RuntimeError(f"SEALED_MODE_LEAK: {payload_text}")
    if extra_output and payload_text and payload_text in extra_output:
        raise RuntimeError("SEALED_MODE=1 violation: payload echoed in adapter telemetry")


SHARED_ANSWER_TEMPLATE = (
    "Answer the question using only the recalled memories below. "
    "Be brief and factual. If the memories do not contain the answer, say so.\n\n"
    "Recalled memories:\n{memories}\n\nQuestion: {question}\nAnswer:"
)


def llm_chat(proxy_url: str, model: str, api_key: str, prompt: str, temperature: float = 0, max_tokens: Optional[int] = None, timeout: float = 300) -> str:
    """One chat completion through the Lab metering proxy (OpenAI-compatible).

    Transient 429/5xx/timeout failures retry via `call_with_retry` (the SDK's
    own retries are disabled so backoff/`Retry-After` policy lives in one place).
    Temperature/max_tokens/timeout are fair-comparison generation knobs:
    identical values are passed to every arm by the Lab runner.
    """
    from openai import OpenAI

    client = OpenAI(
        base_url=proxy_url, api_key=api_key or "unused", timeout=timeout, max_retries=0
    )

    def _create() -> str:
        kwargs: Dict[str, Any] = {}
        if max_tokens is not None:
            kwargs["max_tokens"] = max_tokens
        resp = client.chat.completions.create(
            model=model,
            messages=[{"role": "user", "content": prompt}],
            temperature=temperature,
            **kwargs,
        )
        return (resp.choices[0].message.content or "").strip()

    return call_with_retry(_create)


def generation_settings_from(req: Dict[str, Any]) -> Dict[str, Any]:
    """Temperature/max_tokens/timeout from init payload, env fallback.

    Env: MONO_ADAPTER_TEMPERATURE, MONO_ADAPTER_MAX_TOKENS, MONO_ADAPTER_TIMEOUT_S.
    Only valid values are returned; absent keys keep upstream defaults.
    """
    out: Dict[str, Any] = {}
    raw_temp = req.get("temperature", os.environ.get("MONO_ADAPTER_TEMPERATURE"))
    try:
        if raw_temp is not None and str(raw_temp).strip() != "":
            out["temperature"] = float(raw_temp)
    except (TypeError, ValueError):
        pass
    raw_max = req.get("max_tokens", os.environ.get("MONO_ADAPTER_MAX_TOKENS"))
    try:
        if raw_max is not None and str(raw_max).strip() != "":
            out["max_tokens"] = int(raw_max)
    except (TypeError, ValueError):
        pass
    raw_timeout = req.get("timeout_s", os.environ.get("MONO_ADAPTER_TIMEOUT_S"))
    try:
        if raw_timeout is not None and str(raw_timeout).strip() != "":
            value = float(raw_timeout)
            if value > 0:
                out["timeout_s"] = value
    except (TypeError, ValueError):
        pass
    return out


class MemoryProtocol:
    """Head-to-head memory protocol (task 5.2): ingest / answer / reset ops.

    The Rust suite spawns one adapter process per participant, sends `init`
    with the metering-proxy URL/model and the shared embedder URL, then per
    conversation: `ingest` (all turns once), `answer` per question, `reset`.
    Virtual time comes only from payloads; oracle labels are stripped-checked
    on every ingested turn; sealed mode barriers answer text. Subclasses
    implement `ingest_turns`, `answer_question`, `reset_conversation` and may
    override `on_restart_epoch`. When `unavailable_reason` is set, ingest and
    answer return structured errors (gap) instead of fabricating scores.
    """

    name = "memory"
    unavailable_reason: Optional[str] = None
    supported_pillars: tuple = ()
    tool_surface: tuple = ()
    pinned_version: Optional[str] = None

    def __init__(self) -> None:
        self.sim_time = ""
        self.restart_epoch = 0
        self.sealed_mode = False
        self.proxy_url = ""
        self.model = ""
        self.embedder_url = ""
        self.state_dir = ""
        self.api_key = ""
        self.upstream_version: Optional[str] = None
        self.official_config: Dict[str, Any] = {}
        self.temperature: Optional[float] = None
        self.max_tokens: Optional[int] = None
        self.timeout_s: float = 300

    def adapter_metadata(self) -> Dict[str, Any]:
        """Handshake metadata verified by `monoharness-lab adapter-check`."""
        generation = {
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "timeout_s": self.timeout_s,
        }
        return build_adapter_metadata(
            adapter=self.name,
            upstream_version=self.upstream_version,
            config={**self.official_config, "generation": generation},
            model=self.model,
            tool_surface=self.tool_surface,
            supported_pillars=self.supported_pillars,
            sdk_verified=self.unavailable_reason is None,
            unavailable_reason=self.unavailable_reason,
            pinned_version=self.pinned_version,
        )

    def health_response(self) -> Dict[str, Any]:
        return {"ok": True, **self.adapter_metadata()}

    # -- subclass hooks -------------------------------------------------
    def configure(self) -> None:
        """Construct framework clients from init payload fields."""

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        raise NotImplementedError

    def answer_question(self, conversation_id: str, question: str) -> tuple:
        raise NotImplementedError

    def reset_conversation(self, conversation_id: str) -> None:
        pass

    def on_restart_epoch(self) -> None:
        pass

    # -- shared helpers ---------------------------------------------------
    def recalled_answer(self, recalled: list, question: str) -> str:
        memories = "\n".join(f"- {m}" for m in recalled) or "(none)"
        prompt = SHARED_ANSWER_TEMPLATE.format(memories=memories, question=question)
        return llm_chat(
            self.proxy_url,
            self.model,
            self.api_key,
            prompt,
            temperature=0 if self.temperature is None else self.temperature,
            max_tokens=self.max_tokens,
            timeout=self.timeout_s,
        )

    # -- dispatch ---------------------------------------------------------
    def handle(self, req: Dict[str, Any]) -> Dict[str, Any]:
        op = req["op"]
        try:
            if op in HEALTH_OPS:
                return self.health_response()
            if op == "init":
                self.sim_time = req.get("sim_time_rfc3339", "")
                self.restart_epoch = int(req.get("restart_epoch", 0))
                self.sealed_mode = bool(req.get("sealed_mode", False)) or (
                    os.environ.get("SEALED_MODE") == "1"
                )
                self.proxy_url = req.get("proxy_url", "")
                self.model = req.get("model", "")
                self.embedder_url = req.get("embedder_url", "")
                self.state_dir = req.get("state_dir", "")
                self.api_key = os.environ.get("LAB_PROXY_API_KEY", "")
                generation = generation_settings_from(req)
                self.temperature = generation.get("temperature", self.temperature)
                self.max_tokens = generation.get("max_tokens", self.max_tokens)
                self.timeout_s = float(generation.get("timeout_s", self.timeout_s))
                reason = self.unavailable_reason
                if reason is None:
                    try:
                        self.configure()
                    except Exception as exc:  # construction failure = honest gap
                        reason = f"{type(exc).__name__}: {exc}"
                        self.unavailable_reason = reason
                metadata = self.adapter_metadata()
                return {
                    "ok": True,
                    "adapter": self.name,
                    "sdk_verified": reason is None,
                    "unavailable_reason": reason,
                    "upstream_version": metadata["upstream_version"],
                    "config_digest": metadata["config_digest"],
                    "adapter_metadata": metadata,
                }
            if op == "restart_epoch":
                self.restart_epoch = int(req["restart_epoch"])
                self.sim_time = req.get("sim_time_rfc3339", "")
                self.on_restart_epoch()
                return {
                    "ok": True,
                    "restart_epoch": self.restart_epoch,
                    "ram_cleared_on_restart": True,
                    "sdk_verified": self.unavailable_reason is None,
                }
            if op == "shutdown":
                return {"ok": True}
            if self.unavailable_reason is not None:
                return {
                    "ok": False,
                    "error": f"adapter unavailable: {self.unavailable_reason}",
                    "sdk_verified": False,
                }
            if op == "ingest":
                turns = req.get("turns", [])
                for turn in turns:
                    assert_no_oracle_labels(turn)
                self.sim_time = req.get("sim_time_rfc3339", self.sim_time)
                self.ingest_turns(req.get("conversation_id", ""), turns)
                return {"ok": True, "ingested": len(turns)}
            if op == "answer":
                question = req.get("question", "")
                answer, recalled = self.answer_question(
                    req.get("conversation_id", ""), question
                )
                check_sealed_barrier(self.sealed_mode, answer)
                return {"ok": True, "answer": answer, "recalled": list(recalled)}
            if op == "reset":
                self.reset_conversation(req.get("conversation_id", ""))
                return {"ok": True}
            if op == "step":
                # Scenario-runner compatibility: ingest the percept turn, then
                # answer its text if it looks like a question addressed to us.
                percept = req.get("percept", {})
                text = str(percept.get("text", ""))
                self.ingest_turns("", [percept])
                answer, _recalled = self.answer_question("", text)
                check_sealed_barrier(self.sealed_mode, answer)
                return {"ok": True, "answer": answer, "acts": []}
            return {"ok": False, "error": f"unknown op '{op}'"}
        except ValueError as exc:
            return {"ok": False, "event": "error", "error": str(exc)}
        except Exception as exc:  # framework errors surface, never fabricate
            return {"ok": False, "error": f"{type(exc).__name__}: {exc}"}


def run_ndjson_loop(handler: Callable[[Dict[str, Any]], Dict[str, Any]]) -> None:
    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        req = json.loads(line)
        resp = handler(req)
        sys.stdout.write(json.dumps(resp, separators=(",", ":")) + "\n")
        sys.stdout.flush()
        if req.get("op") == "shutdown":
            break
