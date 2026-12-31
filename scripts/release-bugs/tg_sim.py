"""Minimal local Telegram Bot API simulator (stdlib only)."""
from __future__ import annotations
import json, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BOT_ID = 999000111
BOT_USERNAME = "monotest_bot"


class TgSim:
    def __init__(self, hold_get_updates_s: float = 1.0) -> None:
        self._cond = threading.Condition()
        self._stop = threading.Event()
        self.hold_get_updates_s = hold_get_updates_s
        self.updates: list[dict] = []
        self.outgoing: list[dict] = []
        self.get_updates_count = 0
        self._next_uid, self._next_mid = 1, 100
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *a): return

            def _send(self, code: int, obj: dict) -> None:
                raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
                try:
                    self.send_response(code)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(raw)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(raw)
                except OSError:
                    pass

            def do_GET(self):
                return self._dispatch(self.path.split("?", 1)[0], {})

            def do_POST(self):
                n = int(self.headers.get("Content-Length") or "0")
                try:
                    body = json.loads(self.rfile.read(n).decode("utf-8", "replace") or "{}") if n > 0 else {}
                except json.JSONDecodeError:
                    body = {}
                return self._dispatch(self.path.split("?", 1)[0], body)

            def _dispatch(self, path: str, body: dict) -> None:
                method = path.rsplit("/", 1)[-1]
                if method == "getMe":
                    return self._send(200, {"ok": True, "result": {"id": BOT_ID, "is_bot": True, "first_name": "MonoTest", "username": BOT_USERNAME}})
                if method == "getWebhookInfo":
                    return self._send(200, {"ok": True, "result": {"url": "", "has_custom_certificate": False, "pending_update_count": 0}})
                if method == "deleteWebhook":
                    return self._send(200, {"ok": True, "result": True})
                if method == "getUpdates":
                    return self._send(200, {"ok": True, "result": outer._poll(body)})
                with outer._cond:
                    outer._next_mid += 1
                    mid = outer._next_mid
                    outer.outgoing.append({"at_ms": int(time.time() * 1000), "method": method, "chat_id": body.get("chat_id"), "text": body.get("text") or body.get("caption") or ""})
                    outer._cond.notify_all()
                return self._send(200, {"ok": True, "result": {"message_id": mid, "chat": {"id": body.get("chat_id")}, "date": int(time.time()), "text": body.get("text", "")}})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.base_url = f"http://127.0.0.1:{int(self.server.server_address[1])}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def _poll(self, body: dict) -> list[dict]:
        offset = int(body.get("offset") or 0)
        end = time.monotonic() + max(0.0, self.hold_get_updates_s)
        with self._cond:
            self.get_updates_count += 1
            if offset > 0:
                self.updates[:] = [u for u in self.updates if u["update_id"] >= offset]
            self._cond.notify_all()
            while not self.updates and not self._stop.is_set():
                rem = end - time.monotonic()
                if rem <= 0:
                    return []
                self._cond.wait(timeout=rem)
            return list(self.updates) if not self._stop.is_set() else []

    def inject(self, chat_id: int, text: str, *, user_id: int | None = None, name: str = "User") -> dict:
        uid_val = chat_id if user_id is None else user_id
        with self._cond:
            uid, mid = self._next_uid, self._next_mid
            self._next_uid += 1
            self._next_mid += 1
            msg: dict = {"message_id": mid, "from": {"id": uid_val, "is_bot": False, "first_name": name, "username": f"user_{uid_val}"}, "chat": {"id": chat_id, "type": "private"}, "date": int(time.time()), "text": text}
            if text.strip().startswith("/"):
                cmd = text.strip().split()[0]
                msg["entities"] = [{"offset": text.index(cmd), "length": len(cmd), "type": "bot_command"}]
            self.updates.append({"update_id": uid, "message": msg})
            self._cond.notify_all()
        return {"update_id": uid, "message_id": mid}

    def clear_outgoing(self) -> None:
        with self._cond:
            self.outgoing.clear()

    def outgoing_for(self, chat_id: int | None = None) -> list[dict]:
        with self._cond:
            return [r for r in self.outgoing if chat_id is None or r.get("chat_id") == chat_id]

    def _wait(self, pred, timeout: float, what: str):
        end = time.monotonic() + timeout
        with self._cond:
            while True:
                v = pred()
                if v:
                    return v
                rem = end - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(f"timed out after {timeout:.1f}s waiting for {what}")
                self._cond.wait(timeout=rem)

    def wait_get_updates(self, min_count: int = 1, timeout: float = 15.0) -> None:
        self._wait(lambda: self.get_updates_count >= min_count, timeout, f"getUpdates >= {min_count}")

    def wait_outgoing(self, pred, timeout: float = 15.0, what: str = "Telegram outgoing") -> dict:
        return self._wait(lambda: next((r for r in self.outgoing if pred(r)), None), timeout, what)

    def stop(self) -> None:
        self._stop.set()
        with self._cond:
            self._cond.notify_all()
        self.server.shutdown()
        self.server.server_close()
