#!/usr/bin/env python3
"""Record real model answers for release-bug replay stories (stdlib only).

Renew one story (or all stories) against an OpenAI-compatible endpoint:
    python3 scripts/release-bugs/record.py \\
        --story first_chat_remember \\
        --base-url http://127.0.0.1:4197/rekam/v1 \\
        --model deepseek-v4.1-flash-1214 [--key-env OPENAI_API_KEY]

API keys come only from --key-env (never written to disk or recordings).
Stops immediately on HTTP 402 or when cumulative tokens reach --max-tokens.
"""
from __future__ import annotations

import argparse
import http.client
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from typing import Any
from urllib.parse import urlparse

sys.path.insert(0, str(Path(__file__).resolve().parent))

from replay_llm import build_fingerprint, compact_sse  # noqa: E402
from scrub import check_recording, scrub_obj  # noqa: E402
from standin_llm import read_request_body, send_json, start_loopback_server  # noqa: E402

RECORDINGS_DIR = Path(__file__).resolve().parent / "recordings"


class BudgetExceeded(RuntimeError):
    pass


class PaymentRequired(RuntimeError):
    pass


def _extract_usage(obj: Any) -> dict[str, int]:
    u = (obj.get("usage") if isinstance(obj, dict) else None) or {}
    tin, tout = int(u.get("prompt_tokens") or 0), int(u.get("completion_tokens") or 0)
    tcached = int((u.get("prompt_tokens_details") or {}).get("cached_tokens") or u.get("prompt_cache_hit_tokens") or 0)
    return {"tokens_in": tin, "tokens_cached": tcached, "tokens_out": tout, "tokens_total": int(u.get("total_tokens") or (tin + tout))}


class RecordingProxy:
    def __init__(self, upstream_base_url: str, *, model: str, api_key: str = "", max_tokens: int = 400_000) -> None:
        parsed = urlparse(upstream_base_url.rstrip("/"))
        self.host, self.use_tls = parsed.hostname or "", parsed.scheme == "https"
        self.port = parsed.port or (443 if self.use_tls else 80)
        if api_key and not self.use_tls and self.host not in ("127.0.0.1", "localhost"):
            raise ValueError("a key is only sent over https, or to this computer")
        self.base_path, self.model, self._api_key, self.max_tokens = parsed.path.rstrip("/"), model, api_key, max_tokens
        self._turn_lock, self._state_lock = threading.Lock(), threading.Lock()
        self.entries: list[dict[str, Any]] = []
        self.tokens_in = self.tokens_cached = self.tokens_out = self.tokens_total = self.seq = 0
        self.fatal_error: Exception | None = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *a): return

            def _forward(self):
                with outer._state_lock:
                    if outer.fatal_error is not None:
                        return send_json(self, 402 if isinstance(outer.fatal_error, PaymentRequired) else 429, {"error": {"message": str(outer.fatal_error)}})
                    if outer.tokens_total >= outer.max_tokens:
                        outer.fatal_error = BudgetExceeded(f"token budget exceeded: {outer.tokens_total} >= {outer.max_tokens}")
                        return send_json(self, 429, {"error": {"message": str(outer.fatal_error)}})
                req_body = read_request_body(self)
                purpose = self.headers.get("x-mono-purpose") or ""
                rel_path = self.path
                up_path = outer.base_path + (rel_path[3:] if outer.base_path.endswith("/v1") and rel_path.startswith("/v1") else rel_path)
                fwd_headers = {k: self.headers[k] for k in ("Content-Type", "Accept", "x-mono-purpose", "X-Mono-Purpose") if self.headers.get(k)}
                if outer._api_key:
                    fwd_headers["Authorization"] = f"Bearer {outer._api_key}"
                if req_body:
                    fwd_headers["Content-Length"] = str(len(req_body))
                with outer._turn_lock:
                    t0, conn, chunks, status, ctype = time.monotonic(), None, [], 502, ""
                    try:
                        conn = (http.client.HTTPSConnection(outer.host, outer.port, timeout=180)
                                if outer.use_tls else http.client.HTTPConnection(outer.host, outer.port, timeout=180))
                        conn.request(self.command, up_path, body=req_body or None, headers=fwd_headers)
                        resp = conn.getresponse()
                        status, ctype = resp.status, resp.getheader("Content-Type") or ""
                        if status == 402:
                            body = resp.read()
                            chunks.append(body)
                            with outer._state_lock:
                                outer.fatal_error = PaymentRequired(f"HTTP 402: {body.decode('utf-8', 'replace')[:200]}")
                            self.send_response(402)
                            self.send_header("Content-Type", ctype or "application/json")
                            self.send_header("Content-Length", str(len(body)))
                            self.send_header("Connection", "close")
                            self.end_headers()
                            self.wfile.write(body)
                            return
                        self.send_response(status, resp.reason)
                        for k, v in resp.getheaders():
                            if k.lower() not in ("transfer-encoding", "connection", "content-encoding", "content-length", "keep-alive"):
                                self.send_header(k, v)
                        if "text/event-stream" in ctype.lower():
                            self.send_header("Connection", "close")
                            self.end_headers()
                            while chunk := (resp.read1(4096) if hasattr(resp, "read1") else resp.read(4096)):
                                chunks.append(chunk)
                                try:
                                    self.wfile.write(chunk)
                                    self.wfile.flush()
                                except OSError:
                                    continue
                        else:
                            body = resp.read()
                            chunks.append(body)
                            self.send_header("Content-Length", str(len(body)))
                            self.send_header("Connection", "close")
                            self.end_headers()
                            if body:
                                self.wfile.write(body)
                                self.wfile.flush()
                    except Exception as exc:
                        chunks.append(json.dumps({"error": {"message": str(exc)}}).encode("utf-8"))
                        send_json(self, 502, {"error": {"message": str(exc)}})
                    finally:
                        if conn is not None:
                            try:
                                conn.close()
                            except OSError:
                                pass
                    outer._record_entry(self.command, rel_path.split("?", 1)[0], purpose, req_body, status, ctype, b"".join(chunks), round((time.monotonic() - t0) * 1000.0, 1))

            do_GET = _forward
            do_POST = _forward

        self.server, self.base_url = start_loopback_server(Handler)

    def _record_entry(self, method: str, path: str, purpose: str, req_body: bytes, status: int, ctype: str, raw_res: bytes, ms: float) -> None:
        with self._state_lock:
            self.seq += 1
            eid = f"{self.seq:03d}"
        if method == "GET" and path.endswith("/models"):
            with self._state_lock:
                self.entries.append({"id": eid, "method": "GET", "path": "/v1/models", "res": {"status": status, "body": {"object": "list", "data": [{"id": self.model, "object": "model", "owned_by": "recorded"}]}}})
            return
        if method != "POST":
            return
        rj = json.loads(req_body.decode("utf-8", "replace") or "{}")
        fp = build_fingerprint(rj, purpose)
        res_obj: dict[str, Any] = {"status": status}
        if "text/event-stream" in ctype.lower():
            res_obj["sse"] = compact_sse(raw_res)
            usage = _extract_usage({"usage": res_obj["sse"].get("usage")})
        else:
            try:
                bj = json.loads(raw_res.decode("utf-8", "replace") or "{}")
            except json.JSONDecodeError:
                bj = {"raw": raw_res.decode("utf-8", "replace")[:2000]}
            res_obj["body"] = bj
            usage = _extract_usage(bj)
        with self._state_lock:
            self.entries.append({"id": eid, "method": "POST", "path": path, "purpose": purpose, "duration_ms": ms, "match": fp, "res": res_obj})
            self.tokens_in += usage["tokens_in"]
            self.tokens_cached += usage["tokens_cached"]
            self.tokens_out += usage["tokens_out"]
            self.tokens_total += usage["tokens_total"]
            print(f"  [rec {eid}] {status} purpose={purpose!r} stream={fp['stream']} total={self.tokens_total}/{self.max_tokens} ({ms:.0f} ms)", flush=True)

    def build_recording(self, story: str, *, reasoning_effort: str | None = None) -> dict[str, Any]:
        raw: dict[str, Any] = {"schema": 1, "story": story, "model": self.model, "usage": {"tokens_in": self.tokens_in, "tokens_cached": self.tokens_cached, "tokens_out": self.tokens_out, "tokens_total": self.tokens_total}, "entries": self.entries}
        if reasoning_effort:
            raw["reasoning_effort"] = reasoning_effort
        cleaned = scrub_obj(raw, extra_secrets=(self._api_key,) if self._api_key else ())
        check_recording(cleaned)
        return cleaned

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def main() -> int:
    import test_replay

    parser = argparse.ArgumentParser(description="Record real model answers for replay stories")
    parser.add_argument("--story", required=True, choices=[*[n for n, _ in test_replay.REPLAY_STORIES], "all"])
    parser.add_argument("--base-url", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--key-env", default="")
    parser.add_argument("--monoharness", default=os.environ.get("MONOHARNESS_BIN", "./target/debug/monoharness"))
    parser.add_argument("--wa-bin", default=os.environ.get("WA_BIN"))
    parser.add_argument("--reasoning-effort", default="high")
    parser.add_argument("--max-tokens", type=int, default=400_000)
    cfg = parser.parse_args()
    api_key = os.environ.get(cfg.key_env, "").strip() if cfg.key_env else ""
    if cfg.key_env and not api_key:
        print(f"ERROR: env var {cfg.key_env} is empty or unset", file=sys.stderr)
        return 2
    selected = list(test_replay.REPLAY_STORIES) if cfg.story == "all" else [(n, fn) for n, fn in test_replay.REPLAY_STORIES if n == cfg.story]
    RECORDINGS_DIR.mkdir(exist_ok=True)
    spent = 0
    for name, fn in selected:
        if spent >= cfg.max_tokens:
            return 3
        proxy = RecordingProxy(cfg.base_url, model=cfg.model, api_key=api_key, max_tokens=cfg.max_tokens - spent)
        try:
            fn(cfg, proxy.base_url, is_recording=True)
            if proxy.fatal_error is not None:
                raise proxy.fatal_error
            rec = proxy.build_recording(name, reasoning_effort=cfg.reasoning_effort or None)
            out_path = RECORDINGS_DIR / f"{name}.json"
            out_path.write_text(json.dumps(rec, indent=2, ensure_ascii=False) + "\n", "utf-8")
            spent += proxy.tokens_total
            print(f"SAVED {out_path} ({out_path.stat().st_size / 1024:.1f} KB, {len(proxy.entries)} entries, {proxy.tokens_total} tokens)", flush=True)
        except (PaymentRequired, BudgetExceeded) as exc:
            print(f"STOP: {exc}", file=sys.stderr)
            return 3
        except Exception:
            try:
                (RECORDINGS_DIR / f".partial-{name}.json").write_text(json.dumps(proxy.build_recording(name, reasoning_effort=cfg.reasoning_effort or None), indent=2, ensure_ascii=False) + "\n", "utf-8")
            except Exception:
                pass
            raise
        finally:
            proxy.stop()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
