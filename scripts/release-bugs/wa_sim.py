"""Minimal in-process WhatsApp fake-phone simulator (stdlib only)."""
from __future__ import annotations
import base64, json, os, socket, subprocess, threading, time
from pathlib import Path


def _close(conn: socket.socket | None) -> None:
    if conn is None:
        return
    for fn in (lambda: conn.shutdown(socket.SHUT_RDWR), conn.close):
        try:
            fn()
        except OSError:
            pass


def assert_fake_phone_binary(wa_bin: str) -> None:
    if b"WHATSAPP_FAKE_PHONE" not in Path(wa_bin).read_bytes():
        raise RuntimeError(f"refusing WhatsApp binary without WHATSAPP_FAKE_PHONE: {wa_bin}")


class WaSim:
    def __init__(self, own_number: str = "628110000100", groups: list[dict] | None = None) -> None:
        self.own_jid = f"{own_number}@s.whatsapp.net"
        self.groups = list(groups or [])
        self._cond = threading.Condition()
        self._stop = threading.Event()
        self._pairing: socket.socket | None = None
        self._line: socket.socket | None = None
        self.offline = False
        self.drop_next_count = 0
        self._n = 0
        self._waiting: list[dict] = []
        self.outgoing: list[dict] = []
        self._srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._srv.bind(("127.0.0.1", 0))
        self._srv.listen(16)
        self._srv.settimeout(0.2)
        self.addr = f"127.0.0.1:{int(self._srv.getsockname()[1])}"
        threading.Thread(target=self._accept_loop, daemon=True).start()

    def _accept_loop(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            threading.Thread(target=self._serve_conn, args=(conn,), daemon=True).start()

    def _tell(self, conn: socket.socket | None, data: dict) -> bool:
        if conn is None:
            return False
        try:
            conn.sendall((json.dumps(data) + "\n").encode("utf-8"))
            return True
        except OSError:
            return False

    def _serve_conn(self, conn: socket.socket) -> None:
        with self._cond:
            if self.offline:
                _close(conn)
                return
        try:
            for raw in conn.makefile("r", encoding="utf-8"):
                if self._stop.is_set():
                    break
                op = json.loads(raw)
                kind = op.get("op")
                if kind == "pair":
                    with self._cond:
                        self._pairing = conn
                        self._cond.notify_all()
                    self._tell(conn, {"qr": "2@" + base64.b64encode(os.urandom(48)).decode()})
                elif kind == "serve":
                    with self._cond:
                        if self.offline:
                            _close(conn)
                            return
                        self._line = conn
                        self._cond.notify_all()
                    for g in self.groups:
                        self._tell(conn, {"group": g["id"], "title": g["title"], "members": g["members"]})
                    with self._cond:
                        missed, self._waiting = self._waiting, []
                    for m in missed:
                        self._tell(conn, {"message": m})
                else:
                    is_send = kind in ("text", "media", "sticker", "poll", "edit", "delete", "reaction")
                    drop_now = False
                    with self._cond:
                        if is_send and self.drop_next_count > 0:
                            self.drop_next_count -= 1
                            drop_now = True
                        self.outgoing.append({"at_ms": int(time.time() * 1000), "op": kind, "dropped_line": drop_now, **op})
                        self._cond.notify_all()
                    if drop_now:
                        _close(conn)
                        break
        except (OSError, json.JSONDecodeError):
            pass
        finally:
            with self._cond:
                if self._line is conn:
                    self._line = None
                if self._pairing is conn:
                    self._pairing = None
                self._cond.notify_all()
            _close(conn)

    def pair_qr(self, wa_bin: str, db_path: str, timeout: float = 15.0) -> None:
        assert_fake_phone_binary(wa_bin)
        env = dict(os.environ, WHATSAPP_FAKE_PHONE=self.addr)
        proc = subprocess.Popen([wa_bin, "pair", "--db", db_path], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            self._wait(lambda: self._pairing is not None, timeout, "fake-phone pair")
            with self._cond:
                if not self._tell(self._pairing, {"linked": self.own_jid}):
                    raise RuntimeError("failed to send linked frame")
                self._pairing = None
            proc.wait(timeout=timeout)
            if proc.returncode != 0:
                raise RuntimeError(f"pair failed ({proc.returncode})")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5.0)

    def deliver(self, chat: str, text: str, *, sender: str | None = None, name: str = "", from_me: bool = False, msg_id: str | None = None) -> dict:
        with self._cond:
            self._n += 1
            mid = msg_id or f"IN{int(time.time() * 1000)}{self._n}"
            msg: dict = {"id": mid, "chat": chat, "sender": sender or (self.own_jid if from_me else chat), "name": name or ("Owner" if from_me else ""), "text": text, "at_ms": int(time.time() * 1000)}
            if from_me:
                msg["from_me"] = True
            conn = None if self.offline else self._line
        reached = self._tell(conn, {"message": msg})
        if not reached:
            with self._cond:
                self._waiting.append(msg)
        return {"id": mid, "reached": reached}

    def owner_reply(self, chat: str, text: str) -> dict:
        return self.deliver(chat, text, from_me=True, name="Owner")

    def cut(self) -> None:
        with self._cond:
            self.offline, conn, self._line = True, self._line, None
            self._cond.notify_all()
        _close(conn)

    def restore(self) -> None:
        with self._cond:
            self.offline = False
            self._cond.notify_all()

    def drop_next_send(self, count: int = 1) -> None:
        with self._cond:
            self.drop_next_count += count

    def clear_outgoing(self) -> None:
        with self._cond:
            self.outgoing.clear()

    def outgoing_ops(self, chat: str | None = None, op: str | None = None) -> list[dict]:
        with self._cond:
            return [r for r in self.outgoing if (chat is None or (r.get("chat") or r.get("to")) == chat) and (op is None or r.get("op") == op)]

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

    def wait_online(self, timeout: float = 15.0) -> None:
        self._wait(lambda: self._line is not None and not self.offline, timeout, "WhatsApp online")

    def wait_outgoing(self, pred, timeout: float = 15.0, what: str = "WhatsApp outgoing") -> dict:
        return self._wait(lambda: next((r for r in self.outgoing if pred(r)), None), timeout, what)

    def stop(self) -> None:
        self._stop.set()
        with self._cond:
            line, pairing, self._line, self._pairing = self._line, self._pairing, None, None
            self._cond.notify_all()
        _close(line)
        _close(pairing)
        try:
            self._srv.close()
        except OSError:
            pass
