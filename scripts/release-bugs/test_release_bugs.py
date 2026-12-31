#!/usr/bin/env python3
"""Cross-binary release-bug tests for MonoHarness (WhatsApp and Telegram simulators).

Covers AMQ-48, AMQ-49, AMQ-62, AMQ-63, AMQ-81, and AMQ-86.
Uses Python standard library only, random loopback ports, invented numbers,
timeouts on every wait, barrier messages instead of sleeps, and strict cleanup.

Missing plugin binaries SKIP only when run by hand. Under --ci (or CI=true /
MONO_RELEASE_BUGS_REQUIRE_PLUGINS=1), a missing plugin binary is a FAILURE.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import sys
import threading
import time
import urllib.parse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import Home, cmdline_of, list_child_pids, pid_alive, wait_until  # noqa: E402
from standin_llm import StandinLLM  # noqa: E402
from tg_sim import TgSim  # noqa: E402
from wa_sim import WaSim, assert_fake_phone_binary  # noqa: E402

BOT_WA = "628110000100"
CUST_WA = "628110000201"
CUST_JID = f"{CUST_WA}@s.whatsapp.net"
STRANGER_WA = "628110000301"
STRANGER_JID = f"{STRANGER_WA}@s.whatsapp.net"
OWNER_WA = "628110000401"
OWNER_JID = f"{OWNER_WA}@s.whatsapp.net"
OWNER_ACCOUNT = f"wa:user:{OWNER_JID}"
GROUP_JID = "120363000000000001@g.us"

TG_STRANGER = 777001
TG_CUST = 777002
TG_TOKEN = "123456:fake-release-bug-token"


class SkipScenario(Exception):
    pass


def _wa_toml(wa_bin: str, db_path: Path) -> str:
    return f"""
[plugins.body-whatsapp]
enabled = true
kind = "adapter"
transport = "stdio"
command = "{wa_bin}"
args = ["--db", "{db_path.as_posix()}", "--live"]
"""


def _tg_toml(tg_bin: str, api_base: str) -> str:
    return f"""
[plugins.body-telegram]
enabled = true
kind = "adapter"
transport = "stdio"
command = "{tg_bin}"
args = ["--api-base", "{api_base}", "--token-env", "TELEGRAM_BOT_TOKEN"]
"""


def _require_bin(path: str | None, label: str, ci: bool) -> str:
    if path and Path(path).is_file() and os.access(path, os.X_OK):
        return path
    msg = f"missing {label} binary ({path or 'unset'})"
    if ci:
        raise RuntimeError(f"CI requires plugin binaries: {msg}")
    raise SkipScenario(msg)


def _new_wa_home(cfg, llm: StandinLLM, *, name: str, extra_toml: str = "", groups: list[dict] | None = None):
    wa_bin = _require_bin(cfg.wa_bin, "body-whatsapp", cfg.ci)
    assert_fake_phone_binary(wa_bin)
    wa = WaSim(own_number=BOT_WA, groups=groups)
    home = Home(
        cfg.monoharness,
        llm.base_url,
        name=name,
        extra_toml=extra_toml,
        extra_env={"WHATSAPP_FAKE_PHONE": wa.addr},
    )
    wa_db = home.data_dir / "plugins" / "whatsapp" / "wa.db"
    wa_db.parent.mkdir(parents=True, exist_ok=True)
    wa.pair_qr(wa_bin, str(wa_db))
    home.write_config(extra_toml, _wa_toml(wa_bin, wa_db))
    return home, wa


def _find_plugin_child(home: Home, needle: str) -> int | None:
    if home.proc is None:
        return None
    for pid in list_child_pids(home.proc.pid):
        if needle in cmdline_of(pid):
            return pid
    return None


def _percept_count(home: Home, marker: str) -> int:
    return sum(1 for ev in home.read_events(limit=800) if ev["kind"] == "percept" and marker in ev["raw"])


def _wa_text_count(wa: WaSim, chat: str, marker: str) -> int:
    return sum(1 for r in wa.outgoing_ops(chat=chat, op="text") if marker in r.get("text", ""))


def _tg_text_count(tg: TgSim, chat_id: int, marker: str) -> int:
    return sum(1 for r in tg.outgoing_for(chat_id) if r.get("method") == "sendMessage" and marker in r.get("text", ""))


def _pending_people_card(home: Home) -> dict | None:
    st, res = home.api("GET", "/api/approvals")
    if st != 200 or not isinstance(res, dict):
        return None
    items = res.get("approvals", [])
    return next((c for c in items if c.get("capability_id") == "system.people_manage"), None)


def _send_and_approve_people_card(home: Home, prompt: str, expected_action: str, prev_card: dict | None = None) -> dict:
    box: dict = {}

    def run_chat() -> None:
        try:
            box["res"] = home.api("POST", "/api/sessions/web%3Asoul/chat", {"text": prompt}, timeout=25.0)
        except Exception as exc:  # pragma: no cover - surfaced below
            box["err"] = exc

    th = threading.Thread(target=run_chat, daemon=True)
    th.start()
    try:
        card = wait_until(lambda: _pending_people_card(home), 15.0, f"{expected_action} approval card")
        assert card.get("arguments", {}).get("action") == expected_action, f"unexpected card action: {card}"
        if prev_card is not None:
            assert (card.get("h_act"), card.get("timestamp_ms")) != (prev_card.get("h_act"), prev_card.get("timestamp_ms")), (
                f"second card matched previous card: {card}"
            )
        card_id = card.get("action_id") or card.get("id")
        st, body = home.api("POST", f"/api/approvals/{card_id}/resolve", {"approved": True})
        assert st == 200 and isinstance(body, dict), f"resolve approval failed: {st} {body!r}"
        th.join(timeout=15.0)
        assert not th.is_alive(), f"chat stream did not finish after approving {expected_action}"
        assert "err" not in box, f"chat thread raised: {box.get('err')}"
        chat_st, chat_body = box.get("res", (0, ""))
        assert chat_st == 200, f"chat stream failed: {chat_st} {str(chat_body)[:400]}"
        assert _pending_people_card(home) is None, f"approval card still pending after resolve: {expected_action}"
        return card
    finally:
        if th.is_alive():
            th.join(timeout=1.0)


def stranger_slash_commands_silent(cfg) -> dict:
    """Checks AMQ-86: stranger slash commands produce zero wire ops on WhatsApp and Telegram."""
    wa_bin = _require_bin(cfg.wa_bin, "body-whatsapp", cfg.ci)
    tg_bin = _require_bin(cfg.tg_bin, "body-telegram", cfg.ci)
    assert_fake_phone_binary(wa_bin)

    llm = StandinLLM()
    wa = WaSim(own_number=BOT_WA)
    tg = TgSim(hold_get_updates_s=1.0)
    extra = f"""
[valve]
answer_everyone = false
always_answer = ["{CUST_WA}", "{TG_CUST}", "tg:user:{TG_CUST}", "tg:dm:{TG_CUST}"]
"""
    home = Home(
        cfg.monoharness,
        llm.base_url,
        name="stranger-cmds",
        extra_toml=extra,
        extra_env={"WHATSAPP_FAKE_PHONE": wa.addr, "TELEGRAM_BOT_TOKEN": TG_TOKEN},
        secrets_toml=f'[env]\nTELEGRAM_BOT_TOKEN = "{TG_TOKEN}"\n',
    )
    wa_db = home.data_dir / "plugins" / "whatsapp" / "wa.db"
    wa_db.parent.mkdir(parents=True, exist_ok=True)
    wa.pair_qr(wa_bin, str(wa_db))
    home.write_config(extra, _wa_toml(wa_bin, wa_db) + _tg_toml(tg_bin, tg.base_url))
    try:
        home.start(register=True)
        wa.wait_online(20.0)
        tg.wait_get_updates(1, 20.0)
        wa.clear_outgoing()
        tg.clear_outgoing()
        llm.reset()

        for cmd in ("/help", "/doctor", "/link"):
            wa.deliver(STRANGER_JID, cmd, name="StrangerWA")
            tg.inject(TG_STRANGER, cmd, name="StrangerTG")

        # Use allowed customer replies as the barrier (never wait on stranger percepts).
        wa.deliver(CUST_JID, "/help", name="CustomerWA")
        wa_help = wa.wait_outgoing(lambda r: r.get("op") == "text" and CUST_WA in str(r.get("chat")), 15.0, "WA customer /help")
        assert "/doctor" not in wa_help.get("text", ""), f"WA /help leaked admin command: {wa_help}"

        wa.deliver(CUST_JID, "/doctor", name="CustomerWA")
        wa_doc = wa.wait_outgoing(
            lambda r: r.get("op") == "text" and CUST_WA in str(r.get("chat")) and r.get("text") != wa_help.get("text"),
            15.0,
            "WA customer /doctor refusal",
        )
        assert "pemilik" in wa_doc.get("text", "").lower() or "owner" in wa_doc.get("text", "").lower(), f"unexpected WA /doctor reply: {wa_doc}"

        tg.inject(TG_CUST, "/help", name="CustomerTG")
        tg_help = tg.wait_outgoing(lambda r: r.get("method") == "sendMessage" and r.get("chat_id") == TG_CUST, 15.0, "TG customer /help")
        assert "/doctor" not in tg_help.get("text", ""), f"TG /help leaked admin command: {tg_help}"

        tg.inject(TG_CUST, "/doctor", name="CustomerTG")
        tg_doc = tg.wait_outgoing(
            lambda r: r.get("method") == "sendMessage" and r.get("chat_id") == TG_CUST and r.get("text") != tg_help.get("text"),
            15.0,
            "TG customer /doctor refusal",
        )
        assert "pemilik" in tg_doc.get("text", "").lower() or "owner" in tg_doc.get("text", "").lower(), f"unexpected TG /doctor reply: {tg_doc}"

        wa_stranger_ops = wa.outgoing_ops(chat=STRANGER_JID)
        tg_stranger_ops = tg.outgoing_for(chat_id=TG_STRANGER)
        assert wa_stranger_ops == [], f"stranger got WA wire ops: {wa_stranger_ops}"
        assert tg_stranger_ops == [], f"stranger got TG wire ops: {tg_stranger_ops}"
        assert llm.count_calls() == 0, f"slash commands triggered model calls: {llm.calls}"
        return {"wa_stranger_ops": 0, "tg_stranger_ops": 0, "llm_calls": 0}
    finally:
        home.close()
        wa.stop()
        tg.stop()
        llm.stop()


def owner_link_and_unlink(cfg) -> dict:
    """Checks AMQ-81: from_me reply does not block linking or unlinking owner WA via approval cards."""
    llm = StandinLLM()
    extra = f'\n[valve]\nanswer_everyone = false\nalways_answer = ["{OWNER_WA}"]\n'
    home, wa = _new_wa_home(cfg, llm, name="owner-link", extra_toml=extra)
    try:
        home.start(register=True)
        wa.wait_online(20.0)

        assert all(a.get("account_id") != OWNER_ACCOUNT for a in home.owner_accounts()), "owner account present before link"

        wa.deliver(OWNER_JID, "OWNER_CHECK_BEFORE", name="OwnerPhone")
        before_call = llm.wait_for_call(lambda c: "OWNER_CHECK_BEFORE" in c["trigger"], 15.0, "before-link call")
        assert "by=guest_" in before_call["trigger"], f"expected guest before link, got: {before_call['trigger']}"

        wa.owner_reply(OWNER_JID, "OWNER_FROM_ME_REPLY")
        wait_until(lambda: _percept_count(home, "OWNER_FROM_ME_REPLY") >= 1, 15.0, "from_me percept")
        # Return control after owner_reply so subsequent test messages reach the model (owner takeover).
        enc_dm = urllib.parse.quote(f"wa:dm:{OWNER_JID}", safe="")
        st_ret, _ = home.api("POST", f"/api/sessions/{enc_dm}/return", {})
        assert st_ret == 200, f"return takeover failed: {st_ret}"

        llm.by_marker["LINK_OWNER_REQ"] = [
            {"tool": "system.people_manage", "args": {"action": "add_account", "actor_id": "owner", "chat": f"wa:dm:{OWNER_JID}"}},
            {"text": "Card ready to link."},
        ]
        link_card = _send_and_approve_people_card(home, "LINK_OWNER_REQ", "add_account")

        linked = home.owner_accounts()
        assert {"body_id": "body-whatsapp", "account_id": OWNER_ACCOUNT} in linked, f"expected exact owner account after link: {linked}"
        assert all(BOT_WA not in str(a.get("account_id", "")) for a in linked), f"bot number must never be linked: {linked}"

        wa.deliver(OWNER_JID, "OWNER_CHECK_LINKED", name="OwnerPhone")
        linked_call = llm.wait_for_call(lambda c: "OWNER_CHECK_LINKED" in c["trigger"], 15.0, "linked call")
        assert "by=per_owner" in linked_call["trigger"], f"expected per_owner while linked, got: {linked_call['trigger']}"
        linked_ev = wait_until(lambda: next((e for e in home.read_events(400) if e["kind"] == "percept" and "OWNER_CHECK_LINKED" in e["raw"]), None), 10.0, "linked percept")
        assert linked_ev["actor"] == "per_owner", f"expected hot.db actor per_owner, got: {linked_ev['actor']}"

        llm.by_marker["UNLINK_OWNER_REQ"] = [
            {"tool": "system.people_manage", "args": {"action": "remove_account", "actor_id": "owner", "chat": f"wa:dm:{OWNER_JID}"}},
            {"text": "Card ready to unlink."},
        ]
        unlink_card = _send_and_approve_people_card(home, "UNLINK_OWNER_REQ", "remove_account", prev_card=link_card)

        after_unlink = home.owner_accounts()
        assert all(a.get("account_id") != OWNER_ACCOUNT for a in after_unlink), f"owner account still present after unlink: {after_unlink}"

        wa.deliver(OWNER_JID, "OWNER_CHECK_AFTER", name="OwnerPhone")
        after_call = llm.wait_for_call(lambda c: "OWNER_CHECK_AFTER" in c["trigger"], 15.0, "after-unlink call")
        assert "by=guest_" in after_call["trigger"], f"expected guest after unlink without restart, got: {after_call['trigger']}"
        after_ev = wait_until(lambda: next((e for e in home.read_events(400) if e["kind"] == "percept" and "OWNER_CHECK_AFTER" in e["raw"]), None), 10.0, "after-unlink percept")
        assert after_ev["actor"].startswith("guest_"), f"expected hot.db actor guest_*, got: {after_ev['actor']}"
        return {"link_h_act": link_card["h_act"][:18], "unlink_h_act": unlink_card["h_act"][:18], "verified_guest_owner_guest": True}
    finally:
        home.close()
        wa.stop()
        llm.stop()


def whatsapp_clean_stop_and_reconnect(cfg) -> dict:
    """Checks AMQ-48 and AMQ-62: clean WA exit on SIGTERM, replay while stopped, cut/restore, and drop_line."""
    llm = StandinLLM()
    extra = f'\n[valve]\nanswer_everyone = false\nalways_answer = ["{CUST_WA}"]\n'
    home, wa = _new_wa_home(cfg, llm, name="wa-stop", extra_toml=extra)
    try:
        home.start(register=True)
        wa.wait_online(20.0)
        wa_pid = wait_until(lambda: _find_plugin_child(home, "body-whatsapp"), 10.0, "body-whatsapp PID")

        stop_res = home.stop(signal.SIGTERM, timeout=10.0)
        assert not stop_res["timed_out"], f"monoharness SIGTERM timed out: {stop_res}"
        assert stop_res["stop_ms"] < 1800, f"slow stop suggests SIGKILL fallback: {stop_res}"
        wait_until(lambda: not pid_alive(wa_pid), 5.0, "body-whatsapp exited by itself")

        # Stopped replay with barrier message to detect late duplicates.
        wa.clear_outgoing()
        wa.deliver(CUST_JID, "WA_WHILE_STOPPED", name="Cust")
        home.start(register=False)
        wa.wait_online(20.0)
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "WA_WHILE_STOPPED" in r.get("text", ""), 20.0, "stopped replay reply")
        wa.deliver(CUST_JID, "WA_STOP_BARRIER", name="Cust")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "WA_STOP_BARRIER" in r.get("text", ""), 20.0, "stop barrier reply")
        assert _wa_text_count(wa, CUST_JID, "WA_WHILE_STOPPED") == 1, f"duplicate stopped replay: {wa.outgoing_ops(CUST_JID, 'text')}"
        assert _wa_text_count(wa, CUST_JID, "WA_STOP_BARRIER") == 1, f"unexpected stop barrier count: {wa.outgoing_ops(CUST_JID, 'text')}"

        # Cut/restore TCP with barrier message.
        wa.clear_outgoing()
        wa.cut()
        wa.deliver(CUST_JID, "WA_WHILE_CUT", name="Cust")
        wa.restore()
        wa.wait_online(20.0)
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "WA_WHILE_CUT" in r.get("text", ""), 20.0, "cut/restore reply")
        wa.deliver(CUST_JID, "WA_CUT_BARRIER", name="Cust")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "WA_CUT_BARRIER" in r.get("text", ""), 20.0, "cut barrier reply")
        assert _wa_text_count(wa, CUST_JID, "WA_WHILE_CUT") == 1, f"duplicate cut/restore reply: {wa.outgoing_ops(CUST_JID, 'text')}"
        assert _wa_text_count(wa, CUST_JID, "WA_CUT_BARRIER") == 1, f"unexpected cut barrier count: {wa.outgoing_ops(CUST_JID, 'text')}"

        # Drop TCP mid-send with barrier message.
        wa.clear_outgoing()
        wa.drop_next_send(1)
        wa.deliver(CUST_JID, "WA_DROP_LINE", name="Cust")
        wa.wait_outgoing(lambda r: r.get("dropped_line") is True, 20.0, "dropped outbound send")
        wa.wait_online(20.0)
        wa.deliver(CUST_JID, "WA_DROP_BARRIER", name="Cust")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "WA_DROP_BARRIER" in r.get("text", ""), 20.0, "drop barrier reply")
        assert _wa_text_count(wa, CUST_JID, "WA_DROP_LINE") == 1, f"duplicate drop_line send: {wa.outgoing_ops(CUST_JID, 'text')}"
        assert _wa_text_count(wa, CUST_JID, "WA_DROP_BARRIER") == 1, f"unexpected drop barrier count: {wa.outgoing_ops(CUST_JID, 'text')}"
        return {"stop_ms": stop_res["stop_ms"], "barriers_passed": 3}
    finally:
        home.close()
        wa.stop()
        llm.stop()


def group_weigh_kill_recovery_and_expiry(cfg) -> dict:
    """Checks AMQ-63: SIGKILL during group weigher recovers once; stale pending entry expires to /quiet + notice."""
    llm = StandinLLM()
    groups = [{"id": GROUP_JID, "title": "Grup Uji", "members": [BOT_WA, CUST_WA]}]
    extra = '\n[valve]\nanswer_everyone = true\nalways_answer = ["Grup Uji"]\n'
    home, wa = _new_wa_home(cfg, llm, name="group-weigh", extra_toml=extra, groups=groups)
    try:
        home.start(register=True)
        wa.wait_online(20.0)

        hold = threading.Event()
        llm.hold_weigh = hold
        llm.weigh_open_markers = ["GROUP_HOLD_MSG", "GROUP_RECOVERY_BARRIER", "GROUP_EXPIRY_BARRIER"]
        wa.deliver(GROUP_JID, "GROUP_HOLD_MSG", sender=CUST_JID, name="Cust")
        llm.wait_for_call(lambda c: c["purpose"].startswith("group-weigh"), 20.0, "group-weigh call")

        home.stop(signal.SIGKILL, timeout=10.0)
        pw_path = home.pending_weigh_path()
        assert pw_path.exists(), "pending_weigh.json missing after SIGKILL during weigh"
        saved_pending = json.loads(pw_path.read_text("utf-8"))
        assert len(saved_pending) >= 1, f"pending_weigh.json empty: {saved_pending}"

        llm.hold_weigh = None
        hold.set()
        wa.clear_outgoing()
        home.start(register=False)
        wa.wait_online(20.0)
        wa.wait_outgoing(lambda r: r.get("op") == "text" and GROUP_JID in str(r.get("chat")), 25.0, "recovered group reply")
        wa.deliver(GROUP_JID, "GROUP_RECOVERY_BARRIER", sender=CUST_JID, name="Cust")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "GROUP_RECOVERY_BARRIER" in r.get("text", ""), 25.0, "group recovery barrier")
        assert _wa_text_count(wa, GROUP_JID, "GROUP_HOLD_MSG") == 1, f"expected 1 recovered reply: {wa.outgoing_ops(GROUP_JID, 'text')}"
        assert _wa_text_count(wa, GROUP_JID, "GROUP_RECOVERY_BARRIER") == 1, f"unexpected recovery barrier count: {wa.outgoing_ops(GROUP_JID, 'text')}"

        # Backdate captured pending entry by 12 minutes -> expires to /quiet + owner notice; barrier proves no late reply.
        home.stop(signal.SIGTERM, timeout=10.0)
        stale_ms = int(time.time() * 1000) - 12 * 60 * 1000
        stale = {}
        for k, entry in saved_pending.items():
            e2 = json.loads(json.dumps(entry))
            e2["saved_ms"] = stale_ms
            if isinstance(e2.get("percept"), dict) and "timestamp_ms" in e2["percept"]:
                e2["percept"]["timestamp_ms"] = stale_ms
            stale[k] = e2
        pw_path.write_text(json.dumps(stale), "utf-8")

        wa.clear_outgoing()
        llm.reset()
        llm.weigh_open_markers = ["GROUP_EXPIRY_BARRIER"]
        home.start(register=False)
        wa.wait_online(20.0)
        enc_group = urllib.parse.quote(f"wa:group:{GROUP_JID}", safe="")
        wait_until(
            lambda: (lambda r: r[0] == 200 and "expired_while_offline" in json.dumps(r[1]))(home.api("GET", f"/api/places/{enc_group}/quiet")),
            15.0,
            "expired_while_offline in /quiet",
        )
        wa.deliver(GROUP_JID, "GROUP_EXPIRY_BARRIER", sender=CUST_JID, name="Cust")
        wa.wait_outgoing(lambda r: r.get("op") == "text" and "GROUP_EXPIRY_BARRIER" in r.get("text", ""), 25.0, "group expiry barrier")
        assert _wa_text_count(wa, GROUP_JID, "GROUP_HOLD_MSG") == 0, f"expired message must not be answered: {wa.outgoing_ops(GROUP_JID, 'text')}"
        assert _wa_text_count(wa, GROUP_JID, "GROUP_EXPIRY_BARRIER") == 1, f"unexpected expiry barrier count: {wa.outgoing_ops(GROUP_JID, 'text')}"
        owner_msgs = home.api("GET", "/api/sessions/web%3Asoul/messages")[1]
        assert "10 menit" in json.dumps(owner_msgs) or "10 minutes" in json.dumps(owner_msgs), "owner notice missing for expired offline message"
        return {"recovered_replies": 1, "expired_replies": 0, "expired_quiet": True}
    finally:
        home.close()
        wa.stop()
        llm.stop()


def telegram_clean_stop_and_replay(cfg) -> dict:
    """Checks AMQ-49: body-telegram exits cleanly on SIGTERM with held getUpdates; offline message answered once."""
    tg_bin = _require_bin(cfg.tg_bin, "body-telegram", cfg.ci)
    llm = StandinLLM()
    tg = TgSim(hold_get_updates_s=10.0)
    extra = f"""
[valve]
answer_everyone = false
always_answer = ["{TG_CUST}", "tg:user:{TG_CUST}", "tg:dm:{TG_CUST}"]
"""
    home = Home(
        cfg.monoharness,
        llm.base_url,
        name="tg-stop",
        extra_toml=extra,
        extra_env={"TELEGRAM_BOT_TOKEN": TG_TOKEN},
        secrets_toml=f'[env]\nTELEGRAM_BOT_TOKEN = "{TG_TOKEN}"\n',
    )
    home.write_config(extra, _tg_toml(tg_bin, tg.base_url))
    try:
        home.start(register=True)
        tg.wait_get_updates(1, 20.0)
        tg_pid = wait_until(lambda: _find_plugin_child(home, "body-telegram"), 10.0, "body-telegram PID")

        stop_res = home.stop(signal.SIGTERM, timeout=10.0)
        assert not stop_res["timed_out"], f"monoharness SIGTERM timed out: {stop_res}"
        assert stop_res["stop_ms"] < 1800, f"slow stop suggests SIGKILL fallback: {stop_res}"
        wait_until(lambda: not pid_alive(tg_pid), 5.0, "body-telegram exited by itself")

        tg.clear_outgoing()
        tg.inject(TG_CUST, "TG_WHILE_STOPPED", name="TgCust")
        home.start(register=False)
        tg.wait_outgoing(lambda r: r.get("method") == "sendMessage" and "TG_WHILE_STOPPED" in r.get("text", ""), 20.0, "TG stopped replay reply")
        tg.inject(TG_CUST, "TG_STOP_BARRIER", name="TgCust")
        tg.wait_outgoing(lambda r: r.get("method") == "sendMessage" and "TG_STOP_BARRIER" in r.get("text", ""), 20.0, "TG stop barrier reply")
        assert _tg_text_count(tg, TG_CUST, "TG_WHILE_STOPPED") == 1, f"duplicate TG replay: {tg.outgoing_for(TG_CUST)}"
        assert _tg_text_count(tg, TG_CUST, "TG_STOP_BARRIER") == 1, f"unexpected TG barrier count: {tg.outgoing_for(TG_CUST)}"
        return {"stop_ms": stop_res["stop_ms"], "barriers_passed": 1}
    finally:
        home.close()
        tg.stop()
        llm.stop()


SCENARIOS = [
    ("stranger_slash_commands_silent", "wa,tg", stranger_slash_commands_silent),
    ("owner_link_and_unlink", "wa", owner_link_and_unlink),
    ("whatsapp_clean_stop_and_reconnect", "wa", whatsapp_clean_stop_and_reconnect),
    ("group_weigh_kill_recovery_and_expiry", "wa", group_weigh_kill_recovery_and_expiry),
    ("telegram_clean_stop_and_replay", "tg", telegram_clean_stop_and_replay),
]


def main() -> int:
    parser = argparse.ArgumentParser(description="Cross-binary release-bug test suite")
    parser.add_argument("--monoharness", default=os.environ.get("MONOHARNESS_BIN", "./target/debug/monoharness"))
    parser.add_argument("--wa-bin", default=os.environ.get("WA_BIN"))
    parser.add_argument("--tg-bin", default=os.environ.get("TG_BIN"))
    parser.add_argument("--only", default="", help="comma-separated scenario names")
    parser.add_argument("--suite", choices=["all", "wa", "tg"], default="all")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--ci", action="store_true", default=(os.environ.get("CI") == "true" or os.environ.get("MONO_RELEASE_BUGS_REQUIRE_PLUGINS") == "1"))
    parser.add_argument("--json-out", default="")
    cfg = parser.parse_args()

    if not (Path(cfg.monoharness).is_file() and os.access(cfg.monoharness, os.X_OK)):
        print(f"ERROR: monoharness binary missing or not executable: {cfg.monoharness}", file=sys.stderr)
        return 2

    only = {s.strip() for s in cfg.only.split(",") if s.strip()}
    selected = [(name, fn) for name, tags, fn in SCENARIOS if (not only or name in only) and (cfg.suite == "all" or cfg.suite in tags.split(","))]

    results = []
    failed = 0
    for run_idx in range(1, cfg.repeat + 1):
        for name, fn in selected:
            t0 = time.monotonic()
            try:
                detail = fn(cfg)
                status = "PASS"
            except SkipScenario as exc:
                detail = {"reason": str(exc)}
                status = "SKIP"
            except Exception as exc:
                detail = {"error": f"{type(exc).__name__}: {exc}"}
                status = "FAIL"
                failed += 1
            ms = round((time.monotonic() - t0) * 1000.0, 1)
            rec = {"run": run_idx, "scenario": name, "status": status, "ms": ms, "detail": detail}
            results.append(rec)
            print(f"[run {run_idx}/{cfg.repeat}] {status:4s} {name:38s} ({ms:7.1f} ms) {json.dumps(detail, ensure_ascii=False)}", flush=True)

    if cfg.json_out:
        out_path = Path(cfg.json_out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(results, indent=2, ensure_ascii=False), "utf-8")

    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
