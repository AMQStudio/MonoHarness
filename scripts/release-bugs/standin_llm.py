"""Single local OpenAI-chat stand-in LLM for release-bug tests (stdlib only)."""
from __future__ import annotations
import json, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def extract_user_texts(messages: list[dict]) -> list[str]:
    out = []
    for m in reversed(messages or []):
        if m.get("role") != "user":
            continue
        c = m.get("content", "")
        out.append(" ".join(str(p.get("text", "")) for p in c if isinstance(p, dict)) if isinstance(c, list) else str(c))
    return out


_user_texts = extract_user_texts


def send_json(handler: BaseHTTPRequestHandler, code: int, obj: dict) -> None:
    raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    try:
        handler.send_response(code)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Content-Length", str(len(raw)))
        handler.send_header("Connection", "close")
        handler.end_headers()
        handler.wfile.write(raw)
    except OSError:
        pass


def read_request_body(handler: BaseHTTPRequestHandler) -> bytes:
    n = int(handler.headers.get("Content-Length") or "0")
    return handler.rfile.read(n) if n > 0 else b""


def start_loopback_server(handler_cls: type[BaseHTTPRequestHandler]) -> tuple[ThreadingHTTPServer, str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    server.daemon_threads = True
    base_url = f"http://127.0.0.1:{int(server.server_address[1])}/v1"
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, base_url


def start_sse(handler: BaseHTTPRequestHandler) -> None:
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Cache-Control", "no-cache")
    handler.send_header("Connection", "close")
    handler.end_headers()


def _echo_snippet(trigger: str) -> str:
    quoted = [ln[1:].strip() for ln in trigger.splitlines() if ln.lstrip().startswith(">")]
    return " ".join(quoted if quoted else trigger.split())[:160]


class StandinLLM:
    def __init__(self) -> None:
        self._cond = threading.Condition()
        self._stop = threading.Event()
        self.seq = 0
        self.calls: list[dict] = []
        self.by_marker: dict[str, list[dict]] = {}
        self.default_reply = "STANDIN_OK"
        self.weigh_open_markers: list[str] = []
        self.hold_weigh: threading.Event | None = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *a): return

            def _json(self, code: int, obj: dict) -> None:
                send_json(self, code, obj)

            def do_GET(self):
                return self._json(200, {"object": "list", "data": [{"id": "standin"}]}) if self.path.endswith("/models") else self._json(200, {"ok": True})

            def do_POST(self):
                raw_body = read_request_body(self)
                body = json.loads(raw_body.decode("utf-8", "replace") or "{}") if raw_body else {}
                purpose = self.headers.get("x-mono-purpose") or ""
                stream, model = bool(body.get("stream")), body.get("model") or "standin"
                texts = _user_texts(body.get("messages") or [])
                latest = texts[0] if texts else ""
                trigger = latest.split("[TRIGGER]", 1)[1].split("[/TRIGGER]", 1)[0] if "[TRIGGER]" in latest else latest
                with outer._cond:
                    outer.seq += 1
                    seq = outer.seq
                    outer.calls.append({"seq": seq, "at_ms": int(time.time() * 1000), "purpose": purpose, "stream": stream, "trigger": trigger[:400], "latest": latest[:1200], "has_tools": bool(body.get("tools"))})
                    hold = outer.hold_weigh if purpose.startswith("group-weigh") else None
                    step = outer._pick(purpose, trigger, latest, bool(body.get("tools")))
                    outer._cond.notify_all()
                if hold is not None:
                    while not hold.is_set() and not outer._stop.is_set():
                        hold.wait(timeout=0.05)
                if step is None and purpose.startswith("group-weigh"):
                    return self._reply(stream, seq, model, content=outer._weigh(latest))
                if step and "tool" in step:
                    calls = [{"id": f"call_{seq}", "type": "function", "function": {"name": step["tool"], "arguments": json.dumps(step.get("args", {}), ensure_ascii=False)}}]
                    return self._reply(stream, seq, model, tool_calls=calls)
                text = str(step["text"]) if step and "text" in step else f"{outer.default_reply}[seq={seq}] {_echo_snippet(trigger)}"
                return self._reply(stream, seq, model, content=text)

            def _reply(self, stream: bool, seq: int, model: str, *, content=None, tool_calls=None) -> None:
                cid, created = f"chatcmpl-rbug-{seq}", int(time.time())
                usage = {"prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18}
                if not stream or tool_calls:
                    msg = {"role": "assistant", "content": content}
                    if tool_calls:
                        msg["tool_calls"] = tool_calls
                    return self._json(200, {"id": cid, "object": "chat.completion", "created": created, "model": model, "choices": [{"index": 0, "message": msg, "finish_reason": "tool_calls" if tool_calls else "stop"}], "usage": usage})
                chunks = [
                    {"id": cid, "object": "chat.completion.chunk", "created": created, "model": model, "choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": None}]},
                    {"id": cid, "object": "chat.completion.chunk", "created": created, "model": model, "choices": [{"index": 0, "delta": {"content": content or ""}, "finish_reason": None}]},
                    {"id": cid, "object": "chat.completion.chunk", "created": created, "model": model, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": usage},
                ]
                try:
                    start_sse(self)
                    for ch in chunks:
                        self.wfile.write(f"data: {json.dumps(ch, ensure_ascii=False)}\n\n".encode("utf-8"))
                        self.wfile.flush()
                    self.wfile.write(b"data: [DONE]\n\n")
                    self.wfile.flush()
                except OSError:
                    pass

        self.server, self.base_url = start_loopback_server(Handler)

    def _pick(self, purpose: str, trigger: str, latest: str, has_tools: bool) -> dict | None:
        if purpose.startswith("group-weigh") or not has_tools:
            return None
        for src in (trigger, latest):
            for mk, steps in list(self.by_marker.items()):
                if mk in src and steps:
                    return steps.pop(0)
        return None

    def _weigh(self, latest: str) -> str:
        if any(m in latest for m in self.weigh_open_markers):
            return json.dumps({"open": True, "messages": [{"message": 0, "from": "me", "say": None, "urgent": True}]})
        return json.dumps({"open": False, "messages": []})

    def reset(self) -> None:
        with self._cond:
            self.calls.clear()
            self.by_marker.clear()
            self.weigh_open_markers.clear()
            self.hold_weigh = None

    def count_calls(self, *, purpose_prefix: str | None = None) -> int:
        with self._cond:
            return sum(1 for c in self.calls if purpose_prefix is None or c["purpose"].startswith(purpose_prefix))

    def wait_for_call(self, pred, timeout: float, what: str = "model call") -> dict:
        end = time.monotonic() + timeout
        with self._cond:
            while True:
                for c in self.calls:
                    if pred(c):
                        return c
                rem = end - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(f"timed out after {timeout:.1f}s waiting for {what}")
                self._cond.wait(timeout=rem)

    def stop(self) -> None:
        self._stop.set()
        if self.hold_weigh is not None:
            self.hold_weigh.set()
        self.server.shutdown()
        self.server.server_close()
