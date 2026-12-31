#!/usr/bin/env python3
"""Replay tests backed by cleaned recordings of real model answers (stdlib only).

What replay proves:
  - MonoHarness handles real streaming answers, fragmented tool calls, permission
    cards, storage, booking cancellation, and group weighing offline on loopback.
  - Still fails if a user message has no recording, a recorded tool is removed or
    its schema rejects the recorded arguments, a receipt changes outcome/error/
    changes_state, unused entries remain, or any non-loopback host is contacted.

What replay does NOT prove:
  - It does not prove the live model would still pick the right tool or wording
    after prompts, tools, or the model change. Wording-only differences are
    reported as "recording older than the wording: <story>, <what changed>" and
    keep exit code 0 (use --strict to fail on wording drift).
  - Ambiguity rule: when multiple unused entries fit the same semantic key within
    the same purpose, replay picks the earliest recorded unused entry.
  - Note: owner_permission_card.json was composed from two live sessions
    (entries 001-004 from rekam-s5b; 005-006 from rekam-s5c after restart).

How to renew a recording:
    python3 scripts/release-bugs/record.py --story <name|all> \\
        --base-url http://127.0.0.1:4197/rekam/v1 \\
        --model deepseek-v4.1-flash-1214 [--key-env OPENAI_API_KEY]
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import threading
import time
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import Home, wait_until  # noqa: E402
from replay_llm import ReplayLLM  # noqa: E402
from scrub import check_recordings_dir, run_self_test  # noqa: E402
from wa_sim import WaSim, assert_fake_phone_binary  # noqa: E402

RECORDINGS_DIR = Path(__file__).resolve().parent / "recordings"
BOT_WA, CUST1_WA, CUST2_WA, OWNER_WA = "628110000100", "628110000201", "628110000202", "628110000401"
CUST1_JID, CUST2_JID, OWNER_JID = f"{CUST1_WA}@s.whatsapp.net", f"{CUST2_WA}@s.whatsapp.net", f"{OWNER_WA}@s.whatsapp.net"
OWNER_ACCOUNT = f"wa:user:{OWNER_JID}"
GROUP_JID = "120363000000000001@g.us"


class SkipStory(Exception):
    pass


def _wa_toml(wa_bin: str, db_path: Path) -> str:
    return f'\n[plugins.body-whatsapp]\nenabled = true\nkind = "adapter"\ntransport = "stdio"\ncommand = "{wa_bin}"\nargs = ["--db", "{db_path.as_posix()}", "--live"]\n'


def _model_kwargs(cfg, *, is_recording: bool) -> dict[str, Any]:
    if is_recording:
        return {"model_name": cfg.model, "reasoning_effort": cfg.reasoning_effort or None}
    return {"model_name": getattr(cfg, "_replay_model", "replay"), "reasoning_effort": getattr(cfg, "_replay_effort", None)}


def _owner_chat(home: Home, text: str, timeout: float) -> str:
    st, body = home.api("POST", "/api/sessions/web%3Asoul/chat", {"text": text}, timeout=timeout)
    assert st == 200, f"owner chat failed: {st} {str(body)[:400]}"
    st2, res = home.api("GET", "/api/sessions/web%3Asoul/messages")
    assert st2 == 200, f"get messages failed: {st2}"
    msgs = res.get("messages", []) if isinstance(res, dict) else []
    for m in reversed(msgs):
        if isinstance(m, dict) and str(m.get("role", "")).lower() == "assistant" and str(m.get("text") or m.get("content") or "").strip():
            return str(m.get("text") or m.get("content")).strip()
    return ""


def _new_wa_home(cfg, llm_url: str, *, name: str, extra_toml: str, groups: list[dict] | None = None, is_recording: bool = False):
    wa_bin = getattr(cfg, "wa_bin", None)
    if not (wa_bin and Path(wa_bin).is_file() and os.access(wa_bin, os.X_OK)):
        if getattr(cfg, "ci", False):
            raise RuntimeError(f"CI requires body-whatsapp: {wa_bin or 'unset'}")
        raise SkipStory(f"missing body-whatsapp binary ({wa_bin or 'unset'})")
    assert_fake_phone_binary(wa_bin)
    wa = WaSim(own_number=BOT_WA, groups=groups)
    home = Home(cfg.monoharness, llm_url, name=name, extra_toml=extra_toml, extra_env={"WHATSAPP_FAKE_PHONE": wa.addr}, **_model_kwargs(cfg, is_recording=is_recording))
    wa_db = home.data_dir / "plugins" / "whatsapp" / "wa.db"
    wa_db.parent.mkdir(parents=True, exist_ok=True)
    wa.pair_qr(wa_bin, str(wa_db))
    home.write_config(extra_toml, _wa_toml(wa_bin, wa_db))
    return home, wa


def _pending_people_card(home: Home) -> dict | None:
    st, res = home.api("GET", "/api/approvals")
    items = res.get("approvals", []) if st == 200 and isinstance(res, dict) else []
    return next((c for c in items if c.get("capability_id") == "system.people_manage"), None)


def _send_and_resolve_card(home: Home, prompt: str, expected_action: str, *, approved: bool, timeout: float) -> None:
    box: dict[str, Any] = {}
    th = threading.Thread(target=lambda: box.update(res=home.api("POST", "/api/sessions/web%3Asoul/chat", {"text": prompt}, timeout=timeout)), daemon=True)
    th.start()
    try:
        tag, card = wait_until(
            lambda: ("CARD", c) if (c := _pending_people_card(home)) is not None else (("DONE", None) if not th.is_alive() else None),
            timeout,
            f"{expected_action} approval card",
        )
        if tag == "DONE" or card is None:
            raise AssertionError(f"chat finished without opening {expected_action} card: {str(box.get('res'))[:400]}")
        assert card.get("arguments", {}).get("action") == expected_action, f"unexpected action: {card}"
        cid = card.get("action_id") or card.get("id")
        st, _ = home.api("POST", f"/api/approvals/{cid}/resolve", {"approved": approved})
        assert st == 200, f"resolve failed: {st}"
        th.join(timeout=timeout)
        assert not th.is_alive() and box.get("res", (0,))[0] == 200, f"chat did not complete cleanly: {box}"
        assert _pending_people_card(home) is None
    finally:
        if th.is_alive():
            th.join(timeout=1.0)


def story_first_chat_remember(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    home = Home(cfg.monoharness, llm_url, name="rep-remember", **_model_kwargs(cfg, is_recording=is_recording))
    try:
        home.start(register=True)
        tmo = 150.0 if is_recording else 30.0
        assert _owner_chat(home, "Halo Mono, aku Raka. Teh favoritku teh melati hangat tanpa gula dan kucingku namanya Mochi.", tmo)
        r2 = _owner_chat(home, "Tadi aku bilang apa soal teh favorit dan nama kucingku?", tmo).lower()
        assert "melati" in r2 and "mochi" in r2, f"recall missed facts: {r2!r}"
        ev = json.dumps(home.read_events(200), ensure_ascii=False).lower()
        assert "melati" in ev and "mochi" in ev
        return {"recall_ok": True, "reply_len": len(r2)}
    finally:
        home.close()


def story_board_note_task(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    home = Home(cfg.monoharness, llm_url, name="rep-board", **_model_kwargs(cfg, is_recording=is_recording))
    try:
        home.start(register=True)
        tmo = 150.0 if is_recording else 30.0
        assert _owner_chat(home, "Tolong catat di papan tugas: periksa stok kopi Arabika besok pagi.", tmo)
        st, board = home.api("GET", "/api/board?soul_id=soul&place=web%3Asoul")
        assert st == 200 and any(w in json.dumps(board, ensure_ascii=False).lower() for w in ("kopi", "arabika"))
        r2 = _owner_chat(home, "Apa saja yang ada di papan tugas sekarang?", tmo).lower()
        assert "kopi" in r2 or "arabika" in r2
        return {"board_has_task": True}
    finally:
        home.close()


def story_reminder_schedule(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    home = Home(cfg.monoharness, llm_url, name="rep-reminder", **_model_kwargs(cfg, is_recording=is_recording))
    try:
        home.start(register=True)
        tmo = 150.0 if is_recording else 30.0
        assert _owner_chat(home, "Tolong ingatkan aku besok jam 09.00 pagi untuk kirim laporan mingguan ke Pak Dedi.", tmo)
        st, sched = home.api("GET", "/api/schedules")
        assert st == 200 and any(w in json.dumps(sched, ensure_ascii=False).lower() for w in ("laporan", "dedi"))
        return {"schedule_persisted": True}
    finally:
        home.close()


def story_wa_booking_two_customers(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    home, wa = _new_wa_home(cfg, llm_url, name="rep-wa-book", extra_toml="\n[valve]\nanswer_everyone = true\n", is_recording=is_recording)
    try:
        home.start(register=True)
        wa.wait_online(20.0)
        tmo = 150.0 if is_recording else 45.0
        wa.deliver(CUST1_JID, "Halo, saya Sinta. Mau pesan jadwal potong rambut besok jam 10.00 pagi ya.", name="Sinta")
        assert wa.wait_outgoing(lambda r: r.get("op") == "text" and CUST1_WA in str(r.get("chat")), tmo, "Sinta booking").get("text")
        wa.deliver(CUST2_JID, "Halo, saya Tono. Mau pesan jadwal potong rambut besok jam 11.00 pagi ya.", name="Tono")
        assert wa.wait_outgoing(lambda r: r.get("op") == "text" and CUST2_WA in str(r.get("chat")), tmo, "Tono booking").get("text")
        n = len(wa.outgoing_ops(chat=CUST1_JID, op="text"))
        wa.deliver(CUST1_JID, "Maaf, pesanan saya yang jam 10.00 besok dibatalkan saja ya.", name="Sinta")
        wait_until(lambda: len(wa.outgoing_ops(chat=CUST1_JID, op="text")) > n, tmo, "Sinta cancel")
        n = len(wa.outgoing_ops(chat=CUST1_JID, op="text"))
        wa.deliver(CUST1_JID, "Bisa cek lagi status pesanan saya untuk besok?", name="Sinta")
        wait_until(lambda: len(wa.outgoing_ops(chat=CUST1_JID, op="text")) > n, tmo, "Sinta status")
        last = wa.outgoing_ops(chat=CUST1_JID, op="text")[-1].get("text", "").lower()
        assert any(w in last for w in ("batal", "dibatalkan", "tidak ada", "belum ada", "kosong")), f"bad status reply: {last!r}"
        sinta_ops, tono_ops = wa.outgoing_ops(chat=CUST1_JID, op="text"), wa.outgoing_ops(chat=CUST2_JID, op="text")
        assert len(sinta_ops) >= 3 and len(tono_ops) >= 1 and all(r.get("text") for r in sinta_ops + tono_ops)
        ev = json.dumps(home.read_events(400), ensure_ascii=False).lower()
        assert "sinta" in ev and "tono" in ev and "batal" in ev
        return {"sinta_msgs": len(sinta_ops), "tono_msgs": len(tono_ops)}
    finally:
        home.close()
        wa.stop()


def story_owner_permission_card(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    extra = f'\n[valve]\nanswer_everyone = false\nalways_answer = ["{OWNER_WA}"]\n'
    home, wa = _new_wa_home(cfg, llm_url, name="rep-perm-card", extra_toml=extra, is_recording=is_recording)
    try:
        home.start(register=True)
        wa.wait_online(20.0)
        tmo = 150.0 if is_recording else 45.0
        wa.deliver(OWNER_JID, "Halo Mono", name="Pemilik")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and OWNER_WA in str(r.get("chat")), tmo, "owner greeting")
        _send_and_resolve_card(home, f"Nomor WhatsApp +{OWNER_WA} itu punya saya sebagai pemilik. Tolong tautkan sebagai akun pemilik.", "add_account", approved=True, timeout=tmo)
        linked = home.owner_accounts()
        assert {"body_id": "body-whatsapp", "account_id": OWNER_ACCOUNT} in linked, f"owner account mismatch: {linked}"
        assert all(BOT_WA not in str(a.get("account_id", "")) for a in linked), f"bot number linked: {linked}"
        _send_and_resolve_card(home, f"Sekarang tolong lepas tautan nomor WhatsApp +{OWNER_WA} dari akun pemilik saya.", "remove_account", approved=False, timeout=tmo)
        assert {"body_id": "body-whatsapp", "account_id": OWNER_ACCOUNT} in home.owner_accounts()
        return {"exact_owner_linked": True, "still_linked_after_refuse": True}
    finally:
        home.close()
        wa.stop()


def story_group_question_vs_chatter(cfg, llm_url: str, *, is_recording: bool = False) -> dict:
    groups = [{"id": GROUP_JID, "title": "Grup Koordinasi", "members": [BOT_WA, CUST1_WA, CUST2_WA]}]
    home, wa = _new_wa_home(cfg, llm_url, name="rep-group", extra_toml='\n[valve]\nanswer_everyone = true\nalways_answer = ["Grup Koordinasi"]\n', groups=groups, is_recording=is_recording)
    try:
        home.start(register=True)
        wa.wait_online(20.0)
        tmo = 150.0 if is_recording else 45.0
        wa.deliver(GROUP_JID, "Selamat pagi semua, cuaca hari ini cerah ya.", sender=CUST1_JID, name="Sinta")
        wait_until(lambda: any("cuaca hari ini cerah" in e["raw"] for e in home.read_events(200) if e["kind"] == "percept"), 15.0, "small talk percept")
        wa.deliver(GROUP_JID, "Mono, berapa menit biasanya merebus telur setengah matang?", sender=CUST2_JID, name="Tono")
        ans = wa.wait_outgoing(lambda r: r.get("op") == "text" and GROUP_JID in str(r.get("chat")) and any(w in r.get("text", "").lower() for w in ("menit", "telur")), tmo, "group reply")
        replies = wa.outgoing_ops(chat=GROUP_JID, op="text")
        assert len(replies) == 1 and "cuaca" not in ans.get("text", "").lower(), f"unexpected group replies: {replies}"
        return {"group_replies": 1, "small_talk_quiet": True}
    finally:
        home.close()
        wa.stop()


REPLAY_STORIES = [
    ("first_chat_remember", story_first_chat_remember),
    ("board_note_task", story_board_note_task),
    ("reminder_schedule", story_reminder_schedule),
    ("wa_booking_two_customers", story_wa_booking_two_customers),
    ("owner_permission_card", story_owner_permission_card),
    ("group_question_vs_chatter", story_group_question_vs_chatter),
]


def _write_summary(drift_lines: list[str]) -> None:
    if not drift_lines:
        return
    print("\n".join(drift_lines), flush=True)
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as f:
            f.write("### Replay wording drift\n\n" + "\n".join(f"- {ln}" for ln in drift_lines) + "\n")


def main() -> int:
    parser = argparse.ArgumentParser(description="Real-model replay test suite (offline, loopback only)")
    parser.add_argument("--monoharness", default=os.environ.get("MONOHARNESS_BIN", "./target/debug/monoharness"))
    parser.add_argument("--wa-bin", default=os.environ.get("WA_BIN"))
    parser.add_argument("--recordings-dir", default=str(RECORDINGS_DIR))
    parser.add_argument("--only", default="")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--strict", action="store_true", help="fail on wording-only differences")
    parser.add_argument("--ci", action="store_true", default=(os.environ.get("CI") == "true" or os.environ.get("MONO_RELEASE_BUGS_REQUIRE_PLUGINS") == "1"))
    parser.add_argument("--json-out", default="")
    cfg = parser.parse_args()

    run_self_test()
    rec_dir = Path(cfg.recordings_dir)
    print(f"guard: self-test PASS, scanned {len(check_recordings_dir(rec_dir))} recording(s)", flush=True)
    if not (Path(cfg.monoharness).is_file() and os.access(cfg.monoharness, os.X_OK)):
        print(f"ERROR: monoharness binary missing: {cfg.monoharness}", file=sys.stderr)
        return 2

    only = {s.strip() for s in cfg.only.split(",") if s.strip()}
    selected = [(n, fn) for n, fn in REPLAY_STORIES if not only or n in only]
    results, drift_notes, failed = [], [], 0
    for run_idx in range(1, cfg.repeat + 1):
        for name, fn in selected:
            rec_path = rec_dir / f"{name}.json"
            t0, replay = time.monotonic(), None
            try:
                if not rec_path.is_file():
                    if cfg.ci:
                        raise FileNotFoundError(f"missing recording: {rec_path}")
                    raise SkipStory(f"missing recording: {rec_path.name}")
                replay = ReplayLLM(rec_path)
                cfg._replay_model, cfg._replay_effort = replay.model, replay.data.get("reasoning_effort")
                detail = fn(cfg, replay.base_url, is_recording=False)
                replay.assert_clean()
                summary = replay.summary()
                if not all(h.startswith("127.0.0.1:") for h in summary["hosts_seen"]):
                    raise RuntimeError(f"another address was contacted: {summary['hosts_seen']}")
                detail["replay"] = summary
                if summary["wording_drift"]:
                    note = f"recording older than the wording: {name}, {', '.join(summary['wording_drift'])}"
                    if note not in drift_notes:
                        drift_notes.append(note)
                    if cfg.strict:
                        raise AssertionError(note)
                status = "PASS"
            except SkipStory as exc:
                detail, status = {"reason": str(exc)}, "SKIP"
            except Exception as exc:
                miss = (" | " + replay.unmatched[0]["detail"]) if replay is not None and replay.unmatched else ""
                detail, status, failed = {"error": f"{type(exc).__name__}: {exc}{miss}"}, "FAIL", failed + 1
            finally:
                if replay is not None:
                    replay.stop()
            ms = round((time.monotonic() - t0) * 1000.0, 1)
            results.append({"run": run_idx, "story": name, "status": status, "ms": ms, "detail": detail})
            print(f"[run {run_idx}/{cfg.repeat}] {status:4s} {name:28s} ({ms:7.1f} ms) {json.dumps(detail, ensure_ascii=False)}", flush=True)

    _write_summary(drift_notes)
    if cfg.json_out:
        out = Path(cfg.json_out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps({"results": results, "wording_drift": drift_notes}, indent=2, ensure_ascii=False), "utf-8")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
