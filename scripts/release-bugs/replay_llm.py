#!/usr/bin/env python3
"""Loopback replay LLM server backed by cleaned real-model recordings (stdlib only).

Matching rules (decides whether the recorded answer still fits):
  - Matches on: purpose (x-mono-purpose), stream flag, last_role, and semantic
    trigger:
      * group-weigh prompts -> matched by purpose (prompt wording is driftable).
      * JSON tool receipts -> matched by (place, capability, outcome, error_code,
        target, changes_state); volatile IDs/hashes/timestamps are ignored.
      * tool_describe/skill_read texts -> matched by (place, tool/skill name);
        wording changes are driftable, not misses.
      * user messages -> matched by (place, normalized words after '> ').
  - System prompt text and tool description wording are NOT match keys. If only
    wording changed (system prompt, tool description, group-weigh prompt, or
    tool result wording), replay continues and records a wording-drift note.
  - Still fails immediately when: a user message has no recording; a recorded
    tool call names a tool no longer offered or whose JSON Schema (names,
    required fields, types, enum) rejects the recorded arguments; a tool receipt
    changes outcome/error_code/changes_state; unused POST entries remain at the
    end; or any non-loopback host is seen.
  - Ambiguity rule: when multiple unused entries share the exact same semantic
    key within the same purpose, the earliest recorded unused entry is chosen.
"""
from __future__ import annotations

import hashlib
import json
import re
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from typing import Any

from scrub import check_recording
from standin_llm import extract_user_texts, read_request_body, send_json, start_loopback_server, start_sse

_TEMPORAL_RE = re.compile(r"\[TEMPORAL\].*?\[/TEMPORAL\]", re.DOTALL)
_ISO_TS_RE = re.compile(r"\b\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?(?:\s+(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun))?")
_DATE_RE = re.compile(r"\b\d{4}-\d{2}-\d{2}\b")
_CLOCK_RE = re.compile(r"\b\d{2}:\d{2}:\d{2}\b")
_EPOCH_RE = re.compile(r"\b1[789]\d{8,11}\b")
_UUID_RE = re.compile(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b", re.I)
_TMP_RE = re.compile(re.escape(tempfile.gettempdir()) + r"/mono-rbug-[A-Za-z0-9._-]+")
_PORT_RE = re.compile(r"(127\.0\.0\.1|localhost):\d+")
_GUEST_RE = re.compile(r"\bguest_[0-9a-f]{8,}\b")
_GEN_ID_RE = re.compile(r"\b(?:chatcmpl|call)_[A-Za-z0-9_-]{6,}|\bchatcmpl-[A-Za-z0-9_-]{6,}|\b(?:IN\d{10,}|FAKE\d{6,}|out_\d+|tg_\d+)\b")
_KV_RE = re.compile(r"\b(id|seq|at|at_ms|timestamp_ms|mean_delivery_latency_ms)=\d+\b")
_JSON_TS_RE = re.compile(r'("(?:timestamp_ms|created_at_ms|updated_at_ms|at_ms|saved_ms|due_at_ms|next_run_ms|created_at|updated_at|when_iso)"\s*:\s*)(?:"[^"]*"|\d+)')
_JSON_ID_RE = re.compile(r'("(?:id|item_id|schedule_id|record_id|action_id|h_act|job_id|receipt_id|percept_id|turn_id|receipt_event_id|root_event_id|event_id|memory_id|board_id|entry_id|booking_id|seq|duration_ms|latency_ms|elapsed_ms|call|result)"\s*:\s*)(?:"[^"]*"|\d+)')
_PLACE_RE = re.compile(r"\bplace=([^\s]+)")
_TOOL_TEXT_RE = re.compile(r"^([a-z][a-z0-9_.-]+):\s", re.I)
_WS_RE = re.compile(r"\s+")

_TYPE_CHECKERS = {
    "string": lambda v: isinstance(v, str),
    "boolean": lambda v: isinstance(v, bool),
    "integer": lambda v: isinstance(v, int) and not isinstance(v, bool),
    "number": lambda v: isinstance(v, (int, float)) and not isinstance(v, bool),
    "array": lambda v: isinstance(v, list),
    "object": lambda v: isinstance(v, dict),
    "null": lambda v: v is None,
}


def _sha12(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8", "replace")).hexdigest()[:12]


def normalize_text(text: str) -> str:
    if not text:
        return ""
    s = _TEMPORAL_RE.sub("[TEMPORAL]<NORMALIZED>[/TEMPORAL]", text)
    s = re.sub(r"/(?:home|Users|root)/[A-Za-z0-9._-]+", "<HOME>", s)
    s = _TMP_RE.sub("<TMP>", s)
    s = _PORT_RE.sub(r"\1:<PORT>", s)
    s = _ISO_TS_RE.sub("<ISO_TS>", s)
    s = _DATE_RE.sub("<DATE>", s)
    s = _CLOCK_RE.sub("<TIME>", s)
    s = _EPOCH_RE.sub("<EPOCH>", s)
    s = _UUID_RE.sub("<UUID>", s)
    s = _GUEST_RE.sub("guest_<ID>", s)
    s = _GEN_ID_RE.sub("<GEN_ID>", s)
    s = _JSON_TS_RE.sub(r'\1"<TS>"', s)
    s = _JSON_ID_RE.sub(r'\1"<ID>"', s)
    s = _KV_RE.sub(r"\1=<N>", s)
    s = re.sub(r"\bcloseness=\d+\.\d+\b", "closeness=<F>", s)
    return _WS_RE.sub(" ", s).strip()


def _msg_text(msg: dict[str, Any]) -> str:
    c = msg.get("content", "")
    return " ".join(str(p.get("text", "")) for p in c if isinstance(p, dict)) if isinstance(c, list) else str(c or "")


def _tools_signature(tools: list[dict[str, Any]] | None) -> list[list[str]]:
    out = []
    for t in tools or []:
        fn = (t.get("function") if isinstance(t, dict) else None) or {}
        if not fn.get("name"):
            continue
        desc = normalize_text(str(fn.get("description") or ""))
        params = json.dumps(fn.get("parameters") or {}, sort_keys=True, ensure_ascii=False)
        out.append([str(fn["name"]), _sha12(f"{desc}\n{normalize_text(params)}")])
    return sorted(out, key=lambda p: p[0])


def _extract_trigger(user_text: str) -> str:
    if "[TRIGGER]" in user_text and "[/TRIGGER]" in user_text:
        return user_text.split("[TRIGGER]", 1)[1].split("[/TRIGGER]", 1)[0].strip()
    return user_text


def semantic_trigger_key(purpose: str, trigger_norm: str) -> dict[str, Any]:
    """Classify a normalized trigger into its semantic match key."""
    if purpose.startswith("group-weigh"):
        return {"kind": "group_weigh"}
    place_m = _PLACE_RE.search(trigger_norm)
    place = place_m.group(1) if place_m else ""
    body = trigger_norm.split(" > ", 1)[1] if " > " in trigger_norm else trigger_norm
    body = body.split("[/UNTRUSTED_QUOTED]", 1)[0].strip()
    if body.startswith("{"):
        # Parse complete or truncated JSON receipts cleanly.
        try:
            obj = json.loads(body)
        except json.JSONDecodeError:
            obj = None
        if isinstance(obj, dict) and ("capability" in obj or "outcome" in obj):
            return {
                "kind": "receipt",
                "place": place,
                "capability": obj.get("capability") or "",
                "outcome": obj.get("outcome") or "",
                "error_code": obj.get("error_code") or obj.get("code") or "",
                "target": obj.get("target") or "",
                "changes_state": obj.get("changes_state"),
            }
        # Fallback regex for truncated preview JSON inside legacy recordings.
        cap_m = re.search(r'"capability"\s*:\s*"([^"]*)"', body)
        out_m = re.search(r'"outcome"\s*:\s*"([^"]*)"', body)
        if cap_m and out_m:
            err_m = re.search(r'"(?:error_code|code)"\s*:\s*"([^"]*)"', body)
            tgt_m = re.search(r'"target"\s*:\s*"([^"]*)"', body)
            cs_m = re.search(r'"changes_state"\s*:\s*(true|false)', body)
            return {
                "kind": "receipt",
                "place": place,
                "capability": cap_m.group(1),
                "outcome": out_m.group(1),
                "error_code": err_m.group(1) if err_m else "",
                "target": tgt_m.group(1) if tgt_m else "",
                "changes_state": (cs_m.group(1) == "true") if cs_m else None,
            }
    tm = _TOOL_TEXT_RE.match(body)
    if tm and "basis=told" not in trigger_norm:
        return {"kind": "tool_text", "place": place, "name": tm.group(1)}
    return {"kind": "user", "place": place, "text": body}


def build_fingerprint(body: dict[str, Any], purpose: str) -> dict[str, Any]:
    messages = body.get("messages") or []
    sys_parts = [normalize_text(_msg_text(m)) for m in messages if m.get("role") == "system"]
    user_texts = extract_user_texts(messages)
    norm_trigger = normalize_text(_extract_trigger(user_texts[0] if user_texts else ""))
    return {
        "purpose": purpose,
        "stream": bool(body.get("stream")),
        "system_hash": _sha12("\n".join(sys_parts)),
        "tools_sig": _tools_signature(body.get("tools")),
        "last_role": str(messages[-1].get("role") or "") if messages else "",
        "trigger_hash": _sha12(norm_trigger),
        "trigger_preview": norm_trigger[:360],
        "key": semantic_trigger_key(purpose, norm_trigger),
    }


def _entry_key(fp: dict[str, Any]) -> dict[str, Any]:
    return fp.get("key") or semantic_trigger_key(fp.get("purpose") or "", fp.get("trigger_preview") or "")


def _recorded_tool_calls(entry: dict[str, Any]) -> list[tuple[str, str]]:
    """Reassemble (name, raw_arguments_json) tool calls from a recorded SSE or JSON response."""
    res = entry.get("res") or {}
    if "sse" in res:
        by_idx: dict[int, list[str]] = {}
        for ev in res["sse"].get("events") or []:
            for tc in ev.get("tc") or []:
                idx = int(tc.get("index", 0))
                slot = by_idx.setdefault(idx, ["", ""])
                fn = tc.get("function") or {}
                if fn.get("name"):
                    slot[0] += str(fn["name"])
                if fn.get("arguments"):
                    slot[1] += str(fn["arguments"])
        return [(n, a) for _, (n, a) in sorted(by_idx.items()) if n]
    choices = (res.get("body") or {}).get("choices") or []
    if not choices:
        return []
    tcs = ((choices[0].get("message") or {}).get("tool_calls")) or []
    return [(str((tc.get("function") or {}).get("name") or ""), str((tc.get("function") or {}).get("arguments") or "")) for tc in tcs if (tc.get("function") or {}).get("name")]


def _matches_schema_type(val: Any, spec_type: Any) -> bool:
    if isinstance(spec_type, list):
        return any(_matches_schema_type(val, t) for t in spec_type)
    fn = _TYPE_CHECKERS.get(str(spec_type))
    return fn(val) if fn else True


def validate_tool_calls_against_tools(entry: dict[str, Any], incoming_tools: list[dict[str, Any]] | None) -> list[str]:
    """Return hard errors if a recorded tool call targets a removed tool or incompatible schema."""
    calls = _recorded_tool_calls(entry)
    if not calls:
        return []
    offered: dict[str, dict[str, Any]] = {}
    for t in incoming_tools or []:
        fn = (t.get("function") if isinstance(t, dict) else None) or {}
        if fn.get("name"):
            offered[str(fn["name"])] = fn.get("parameters") or {}
    errors: list[str] = []
    for name, raw_args in calls:
        if name not in offered:
            errors.append(f"tool removed: '{name}' is no longer offered")
            continue
        schema = offered[name]
        try:
            args = json.loads(raw_args) if raw_args.strip() else {}
        except json.JSONDecodeError:
            continue
        if not isinstance(args, dict):
            errors.append(f"tool schema mismatch ({name}): arguments must be object")
            continue
        for req in schema.get("required") or []:
            if req not in args:
                errors.append(f"tool schema mismatch ({name}): missing required field '{req}'")
        props = schema.get("properties") or {}
        if schema.get("additionalProperties") is False:
            for k in args:
                if k not in props:
                    errors.append(f"tool schema mismatch ({name}): unexpected field '{k}'")
        for k, v in args.items():
            pspec = props.get(k)
            if not isinstance(pspec, dict):
                continue
            if "type" in pspec and not _matches_schema_type(v, pspec["type"]):
                errors.append(f"tool schema mismatch ({name}): field '{k}' expected {pspec['type']}, got {type(v).__name__}")
            if "enum" in pspec and v not in pspec["enum"]:
                errors.append(f"tool schema mismatch ({name}): field '{k}' value {v!r} not in enum")
    return errors


def _wording_diffs(expected: dict[str, Any], actual: dict[str, Any], key: dict[str, Any]) -> list[str]:
    notes: list[str] = []
    if expected.get("system_hash") != actual.get("system_hash"):
        notes.append("system prompt")
    em, am = dict(expected.get("tools_sig") or []), dict(actual.get("tools_sig") or [])
    changed = sorted(k for k in set(em) & set(am) if em[k] != am[k])
    added = sorted(set(am) - set(em))
    removed = sorted(set(em) - set(am))
    if changed:
        notes.append(f"tool description/schema {changed}")
    if added:
        notes.append(f"tools added {added}")
    if removed:
        notes.append(f"tools removed {removed}")
    if expected.get("trigger_hash") != actual.get("trigger_hash"):
        if key.get("kind") == "group_weigh":
            notes.append("group-weigh prompt")
        elif key.get("kind") == "tool_text":
            notes.append(f"tool result wording ({key.get('name')})")
    return notes


def compact_sse(raw_bytes: bytes) -> dict[str, Any]:
    keepalive = False
    events: list[dict[str, Any]] = []
    model = ""
    usage = None
    for line in raw_bytes.decode("utf-8", "replace").splitlines():
        if line.startswith((": keepalive", ":keepalive")):
            keepalive = True
            continue
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if not payload or payload == "[DONE]":
            continue
        try:
            obj = json.loads(payload)
        except json.JSONDecodeError:
            events.append({"raw": payload})
            continue
        if not model and isinstance(obj.get("model"), str):
            model = obj["model"]
        if isinstance(obj.get("usage"), dict):
            usage = obj["usage"]
        choices = obj.get("choices") or []
        if not choices:
            if not isinstance(obj.get("usage"), dict):
                events.append({"raw_obj": obj})
            continue
        ch = choices[0]
        delta = ch.get("delta") or {}
        ev: dict[str, Any] = {}
        for src, dst in (("reasoning_content", "r"), ("content", "c"), ("tool_calls", "tc")):
            if delta.get(src) is not None:
                ev[dst] = delta[src]
        if delta.get("role") is not None and not ev:
            ev["role"] = delta["role"]
        extra = {k: v for k, v in delta.items() if k not in {"reasoning_content", "content", "tool_calls", "role"}}
        if extra:
            ev["delta_extra"] = extra
        if ch.get("finish_reason") is not None:
            ev["finish"] = ch["finish_reason"]
        if ev:
            events.append(ev)
    out: dict[str, Any] = {"events": events}
    if keepalive:
        out["keepalive"] = True
    if model:
        out["model"] = model
    if usage:
        out["usage"] = usage
    return out


def render_sse_chunks(sse_data: dict[str, Any], *, entry_id: str, model: str) -> list[bytes]:
    frames: list[bytes] = [b": keepalive\n\n"] if sse_data.get("keepalive") else []
    cid, created = f"chatcmpl-replay-{entry_id}", int(time.time())
    use_model = sse_data.get("model") or model or "replay"
    for ev in sse_data.get("events") or []:
        if "raw" in ev:
            frames.append(f"data: {ev['raw']}\n\n".encode("utf-8"))
            continue
        if "raw_obj" in ev:
            frames.append(f"data: {json.dumps(ev['raw_obj'], ensure_ascii=False)}\n\n".encode("utf-8"))
            continue
        delta: dict[str, Any] = {}
        for src, dst in (("role", "role"), ("r", "reasoning_content"), ("c", "content"), ("tc", "tool_calls")):
            if src in ev:
                delta[dst] = ev[src]
        if "delta_extra" in ev:
            delta.update(ev["delta_extra"])
        chunk = {"id": cid, "created": created, "model": use_model, "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": ev.get("finish")}]}
        frames.append(f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n".encode("utf-8"))
    if sse_data.get("usage"):
        frames.append(f"data: {json.dumps({'id': cid, 'created': created, 'model': use_model, 'object': 'chat.completion.chunk', 'choices': [], 'usage': sse_data['usage']}, ensure_ascii=False)}\n\n".encode("utf-8"))
    frames.append(b"data: [DONE]\n\n")
    return frames


class ReplayMissError(RuntimeError):
    pass


class ReplayLLM:
    def __init__(self, recording_path: Path, *, chunk_delay_s: float = 0.0) -> None:
        self.recording_path = recording_path
        self.data = json.loads(recording_path.read_text("utf-8"))
        check_recording(self.data)
        self.story = str(self.data.get("story") or recording_path.stem)
        self.model = str(self.data.get("model") or "replay")
        self.entries: list[dict[str, Any]] = list(self.data.get("entries") or [])
        self.chunk_delay_s = chunk_delay_s
        self._lock = threading.Lock()
        self.used: set[int] = set()
        self.matched_calls: list[dict[str, Any]] = []
        self.unmatched: list[dict[str, Any]] = []
        self.wording_drift: list[str] = []
        self.all_hosts_seen: set[str] = set()
        self._models_entry = next((e for e in self.entries if e.get("method") == "GET" and str(e.get("path", "")).endswith("/models")), None)
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *a): return

            def do_GET(self):
                with outer._lock:
                    outer.all_hosts_seen.add(self.headers.get("Host") or "")
                if self.path.split("?", 1)[0].endswith("/models"):
                    body = outer._models_entry["res"].get("body") if outer._models_entry else {"object": "list", "data": [{"id": outer.model, "object": "model", "owned_by": "replay"}]}
                    status = int(outer._models_entry["res"].get("status", 200)) if outer._models_entry else 200
                    return send_json(self, status, body or {"object": "list", "data": []})
                return send_json(self, 404, {"error": {"message": f"unrecorded GET {self.path}"}})

            def do_POST(self):
                raw = read_request_body(self)
                body = json.loads(raw.decode("utf-8", "replace") or "{}") if raw else {}
                purpose = self.headers.get("x-mono-purpose") or ""
                fp = build_fingerprint(body, purpose)
                with outer._lock:
                    outer.all_hosts_seen.add(self.headers.get("Host") or "")
                    entry, schema_errs = outer._match(fp, body.get("tools"))
                if entry is None:
                    detail = outer._miss_message(fp, schema_errs)
                    with outer._lock:
                        outer.unmatched.append({"purpose": purpose, "detail": detail})
                    return send_json(self, 412, {"error": {"message": detail, "type": "replay_miss"}})
                res = entry["res"]
                status = int(res.get("status", 200))
                if "sse" in res and status == 200:
                    try:
                        start_sse(self)
                        for frame in render_sse_chunks(res["sse"], entry_id=str(entry.get("id", "0")), model=outer.model):
                            self.wfile.write(frame)
                            self.wfile.flush()
                            if outer.chunk_delay_s > 0:
                                time.sleep(outer.chunk_delay_s)
                    except OSError:
                        pass
                    return
                send_json(self, status, res.get("body") or {})

        self.server, self.base_url = start_loopback_server(Handler)

    def _match(self, fp: dict[str, Any], incoming_tools: list[dict[str, Any]] | None) -> tuple[dict[str, Any] | None, list[str]]:
        key = fp["key"]
        # Deterministic order: first unused entry within the same purpose matching semantically.
        for idx, entry in enumerate(self.entries):
            if idx in self.used or entry.get("method") != "POST":
                continue
            em = entry.get("match") or {}
            if em.get("purpose") != fp["purpose"] or em.get("stream") != fp["stream"] or em.get("last_role") != fp["last_role"]:
                continue
            if _entry_key(em) != key:
                continue
            schema_errs = validate_tool_calls_against_tools(entry, incoming_tools)
            if schema_errs:
                return None, schema_errs
            self.used.add(idx)
            for note in _wording_diffs(em, fp, key):
                if note not in self.wording_drift:
                    self.wording_drift.append(note)
            self.matched_calls.append({"entry_id": entry.get("id"), "purpose": fp["purpose"]})
            return entry, []
        return None, []

    def _miss_message(self, fp: dict[str, Any], schema_errs: list[str]) -> str:
        if schema_errs:
            return f"REPLAY SCHEMA ERROR story={self.story} purpose={fp['purpose']!r} | {'; '.join(schema_errs)}"
        posts = [(i, e) for i, e in enumerate(self.entries) if e.get("method") == "POST"]
        if not posts:
            return f"REPLAY MISS story={self.story} purpose={fp['purpose']!r} key={fp['key']!r} (empty recording)"
        same_p = [(i, e) for i, e in posts if (e.get("match") or {}).get("purpose") == fp["purpose"]] or posts
        best_i, best = min(same_p, key=lambda p: (1 if p[0] in self.used else 0, 0 if _entry_key(p[1].get("match") or {}).get("kind") == fp["key"].get("kind") else 1))
        bkey = _entry_key(best.get("match") or {})
        used_flag = "used" if best_i in self.used else "unused"
        return (
            f"REPLAY MISS story={self.story} purpose={fp['purpose']!r} "
            f"last_user={fp['trigger_preview'][:180]!r} | nearest={best.get('id')} ({used_flag}) | "
            f"recorded_key={bkey!r} actual_key={fp['key']!r}"
        )

    def assert_clean(self) -> None:
        with self._lock:
            if self.unmatched:
                raise ReplayMissError("replay had unmatched request(s):\n  " + "\n  ".join(u["detail"] for u in self.unmatched))
            unused = [str(e.get("id")) for i, e in enumerate(self.entries) if e.get("method") == "POST" and i not in self.used]
            if unused:
                raise ReplayMissError(f"replay left unused recorded entries: {unused}")

    def summary(self) -> dict[str, Any]:
        with self._lock:
            return {
                "story": self.story,
                "matched": len(self.matched_calls),
                "recorded_posts": sum(1 for e in self.entries if e.get("method") == "POST"),
                "unmatched": len(self.unmatched),
                "wording_drift": list(self.wording_drift),
                "hosts_seen": sorted(self.all_hosts_seen),
            }

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()
