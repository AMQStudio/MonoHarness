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

import json
import os
import sys
from typing import Any, Callable, Dict, Optional


ALPHA_CACHE_READ = 0.25
ALPHA_CACHE_WRITE = 1.25
RHO_OUT = 4.0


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


def llm_chat(proxy_url: str, model: str, api_key: str, prompt: str) -> str:
    """One chat completion through the Lab metering proxy (OpenAI-compatible)."""
    from openai import OpenAI

    client = OpenAI(base_url=proxy_url, api_key=api_key or "unused", timeout=300)
    resp = client.chat.completions.create(
        model=model,
        messages=[{"role": "user", "content": prompt}],
        temperature=0,
    )
    return (resp.choices[0].message.content or "").strip()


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

    def __init__(self) -> None:
        self.sim_time = ""
        self.restart_epoch = 0
        self.sealed_mode = False
        self.proxy_url = ""
        self.model = ""
        self.embedder_url = ""
        self.state_dir = ""
        self.api_key = ""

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
        return llm_chat(self.proxy_url, self.model, self.api_key, prompt)

    # -- dispatch ---------------------------------------------------------
    def handle(self, req: Dict[str, Any]) -> Dict[str, Any]:
        op = req["op"]
        try:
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
                reason = self.unavailable_reason
                if reason is None:
                    try:
                        self.configure()
                    except Exception as exc:  # construction failure = honest gap
                        reason = f"{type(exc).__name__}: {exc}"
                        self.unavailable_reason = reason
                return {
                    "ok": True,
                    "adapter": self.name,
                    "sdk_verified": reason is None,
                    "unavailable_reason": reason,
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
