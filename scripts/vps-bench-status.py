#!/usr/bin/env python3
"""Accurate live preview dashboard for MonoHarness VPS benchmarks.

Detects the genuinely active process/phase/dataset from `ps` + `bench.log`,
computes real per-dataset progress (from checkpoints, unique live items in
bench.log, or Harbor outcomes.jsonl), real Last Token age, ASCII progress
bars (no font bleed), completed scores (including LoCoMo/LongMemEval 6-arm
head-to-head tables), sample answers, recent errors, and VPS health.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time
from typing import Any

DATASET_META: dict[str, tuple[str, str, int]] = {
    "agentdojo": ("Governance & Prompt-Injection Defense", "full", 24),
    "compactbench": ("Multi-Cycle Compaction Retention", "full", 4),
    "pm_bench": ("Prospective Memory (Virtual Week)", "screening 20%", 16),
    "proactive_bench": ("Proactive Intervention Timing", "screening 20%", 47),
    "when2speak": ("Turn-Taking / Silence Timing", "stratified", 100),
    "locomo": ("Long-Term Conversational Memory (6 arms)", "head-to-head", 199),
    "longmemeval": ("Longitudinal Multi-Session Memory (6 arms)", "head-to-head", 20),
    "skilllearnbench": ("Procedural Skill Learning (Podman Container)", "container", 10),
    "skillevolbench": ("Procedural Skill Evolution (Podman Container)", "container", 15),
}


def _fmt_dur(seconds: float) -> str:
    if seconds < 0 or seconds > 86400 * 7:
        return "--"
    s = int(seconds)
    h, rem = divmod(s, 3600)
    m, sec = divmod(rem, 60)
    if h:
        return f"{h}h {m:02d}m {sec:02d}s"
    if m:
        return f"{m}m {sec:02d}s"
    return f"{sec}s"


def _fmt_tokens(n: int) -> str:
    if n >= 1_000_000:
        return f"{n / 1_000_000:.2f}M"
    if n >= 1_000:
        return f"{n / 1_000:.1f}k"
    return str(n)


def _ascii_bar(frac: float, width: int = 24) -> str:
    f = max(0.0, min(1.0, frac))
    filled = int(round(f * width))
    return "[" + ("#" * filled) + ("-" * (width - filled)) + "]"


def _sys_health() -> str:
    try:
        mem = subprocess.check_output(["free", "-m"], text=True).splitlines()[1].split()
        ram_used, ram_tot = int(mem[2]), int(mem[1])
        swap = subprocess.check_output(["free", "-m"], text=True).splitlines()[2].split()
        sw_used, sw_tot = int(swap[2]), int(swap[1])
        du = shutil.disk_usage("/")
        disk_free_gb = du.free / (1024**3)
        load1 = os.getloadavg()[0]
        return (
            f"Load={load1:.2f} | RAM={ram_used}/{ram_tot} MiB | "
            f"Swap={sw_used}/{sw_tot} MiB | DiskFree={disk_free_gb:.1f} GiB"
        )
    except Exception:  # noqa: BLE001
        return "system stats unavailable"


def _active_processes() -> list[str]:
    try:
        raw = subprocess.check_output(
            [
                "bash",
                "-c",
                "ps -eo pid,pcpu,pmem,etime,args | grep -E 'monoharness-lab|run_harbor_skill_bench|lab/adapters/|embeddinggemma2_sidecar|openclaw|moltis|hermes' | grep -v grep || true",
            ],
            text=True,
        ).strip()
        return [l for l in raw.splitlines() if l.strip()] if raw else []
    except Exception:  # noqa: BLE001
        return []


def _detect_active_arm(ps_lines: list[str]) -> tuple[str | None, str]:
    """Return (active_arm_name, elapsed_str) for head-to-head memory runs."""
    for line in ps_lines:
        m = re.search(r"lab/adapters/([a-z0-9_]+)/adapter\.py", line)
        if m:
            parts = line.split()
            etime = parts[3] if len(parts) >= 4 else ""
            return m.group(1), etime
    for line in ps_lines:
        if "monoharness-lab" in line:
            parts = line.split()
            etime = parts[3] if len(parts) >= 4 else ""
            return "monoharness", etime
    return None, ""


def _h2h_live_status(out_root: pathlib.Path, active_ds: str | None, ps_lines: list[str]) -> dict[str, Any] | None:
    if active_ds not in ("locomo", "longmemeval"):
        return None
    sub = "locomo-full" if active_ds == "locomo" else "longmemeval-screening20"
    run_dir = out_root / sub
    if not run_dir.is_dir():
        return None

    active_arm, active_etime = _detect_active_arm(ps_lines)
    arms_order = ["monoharness", "hermes_agent", "openclaw", "moltis", "mem0", "langmem"]
    arms: list[dict[str, Any]] = []
    part_root = run_dir / "participants"
    done_arms = 0
    for arm in arms_order:
        pdir = part_root / arm / "items" / active_ds
        files = sorted(pdir.glob("*.json")) if pdir.is_dir() else []
        if files:
            done_arms += 1
            ok = spoke = total_q = 0
            for f in files:
                try:
                    data = json.loads(f.read_text(encoding="utf-8"))
                    rows = data if isinstance(data, list) else [data]
                    for r in rows:
                        if isinstance(r, dict):
                            total_q += 1
                            if r.get("judge_correct") is True:
                                ok += 1
                            if r.get("spoke") is True:
                                spoke += 1
                except Exception:  # noqa: BLE001
                    pass
            acc = (ok / total_q) if total_q else 0.0
            arms.append({"name": arm, "state": "DONE", "items": len(files), "ok": ok, "q": total_q, "acc": acc, "spoke": spoke, "etime": ""})
        elif arm == active_arm:
            arms.append({"name": arm, "state": "RUN", "items": 0, "ok": 0, "q": 0, "acc": None, "spoke": 0, "etime": active_etime})
        else:
            arms.append({"name": arm, "state": "WAIT", "items": 0, "ok": 0, "q": 0, "acc": None, "spoke": 0, "etime": ""})

    ledger = run_dir / "ledger.jsonl"
    ledger_lines = 0
    ledger_age_s: float | None = None
    tail_unknown = 0
    if ledger.is_file():
        try:
            ledger_age_s = max(0.0, time.time() - ledger.stat().st_mtime)
            raw_lines = ledger.read_text(encoding="utf-8", errors="replace").splitlines()
            ledger_lines = len(raw_lines)
            for l in reversed(raw_lines):
                if '"participant":"unknown"' in l or '"participant": "unknown"' in l:
                    tail_unknown += 1
                else:
                    break
        except Exception:  # noqa: BLE001
            pass

    return {
        "active_arm": active_arm,
        "active_etime": active_etime,
        "arms": arms,
        "done_arms": done_arms,
        "total_arms": len(arms_order),
        "ledger_lines": ledger_lines,
        "ledger_age_s": ledger_age_s,
        "tail_unknown": tail_unknown,
    }


def _detect_active_dataset(ps_lines: list[str], last_item: str) -> str | None:
    joined = "\n".join(ps_lines)
    for ds in ("longmemeval", "locomo", "skilllearnbench", "skillevolbench", "when2speak", "proactive_bench", "pm_bench", "compactbench", "agentdojo"):
        if f"--only {ds}" in joined or f"--dataset {ds}" in joined:
            return ds
    low = last_item.lower()
    if low.startswith("lme_"):
        return "longmemeval"
    if low.startswith("conv-"):
        return "locomo"
    if low.startswith("w2s_"):
        return "when2speak"
    if low.startswith("pb_"):
        return "proactive_bench"
    if low.startswith("pm_step"):
        return "pm_bench"
    if low.startswith(("workspace__", "banking__", "slack__", "travel__")):
        return "agentdojo"
    if any(k in low for k in ("buried_constraint", "decision_override", "state_update")):
        return "compactbench"
    return None


def _parse_lab_log(bench_log: pathlib.Path, active_ds: str | None) -> dict[str, Any]:
    info: dict[str, Any] = {
        "api_calls": 0,
        "success": 0,
        "retries": 0,
        "errors": 0,
        "tok_in": 0,
        "tok_out": 0,
        "state": "IDLE",
        "last_item": "",
        "last_turn": "",
        "last_purpose": "",
        "last_age_s": None,
        "seen_items": set(),
        "seen_qa": set(),
        "recent_errors": [],
        "recent_logs": [],
        "active_phase_started_line": 0,
    }
    if not bench_log.is_file():
        return info
    try:
        info["last_age_s"] = max(0.0, time.time() - bench_log.stat().st_mtime)
        lines = bench_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except Exception:  # noqa: BLE001
        return info

    # Scope live metrics to the latest Phase banner in bench.log
    start_idx = 0
    for idx, line in enumerate(lines):
        if line.startswith("=== [Phase "):
            start_idx = idx
    scoped = lines[start_idx:]

    lab_lines: list[str] = []
    err_lines: list[str] = []
    in_dry = False
    for line in scoped:
        if line.startswith("[lab] "):
            if "model=preflight-scripted" in line or "model=dry-run-scripted" in line:
                in_dry = True
                continue
            if "model=" in line:
                in_dry = False
            if in_dry and "latency_ms=1 " in line:
                continue
            lab_lines.append(line)
            if "state=WAITING_API" in line:
                info["api_calls"] += 1
                info["state"] = "WAITING_API"
            elif "state=CALL_OK" in line:
                info["success"] += 1
                info["state"] = "RUNNING"
                m_in = re.search(r"tok_in=(\d+)", line)
                m_out = re.search(r"tok_out=(\d+)", line)
                if m_in:
                    info["tok_in"] += int(m_in.group(1))
                if m_out:
                    info["tok_out"] += int(m_out.group(1))
            elif "state=RETRY" in line:
                info["retries"] += 1
                info["state"] = "RETRYING"
            elif "state=CALL_ERR" in line:
                info["errors"] += 1
                info["state"] = "ERROR_RETRY"
                err_lines.append(line)
            m_it = re.search(r"item=([^\s]+)", line)
            m_turn = re.search(r"turn=([^\s]+)", line)
            m_purp = re.search(r"purpose=([^\s]+)", line)
            if m_it:
                it = m_it.group(1)
                info["last_item"] = it
                if active_ds == "longmemeval" and it.startswith("lme_"):
                    info["seen_items"].add(it)
                elif active_ds != "longmemeval":
                    info["seen_items"].add(it)
            if m_turn:
                t = m_turn.group(1)
                info["last_turn"] = t
                if t.startswith("qa_"):
                    info["seen_qa"].add(t)
            if m_purp:
                info["last_purpose"] = m_purp.group(1)
        elif re.search(r"\b(error:|ERROR:|Traceback|RuntimeError)\b", line):
            if "error_detail" not in line and '"errors": 0' not in line:
                err_lines.append(line.strip()[:120])

    info["recent_logs"] = lab_lines[-6:]
    info["recent_errors"] = err_lines[-5:]
    return info


def _active_progress(
    out_root: pathlib.Path, active_ds: str | None, log_info: dict[str, Any], ps_lines: list[str]
) -> tuple[int, int, float, float]:
    """Returns (done, total, throughput_items_per_min, eta_seconds)."""
    if not active_ds:
        return 0, 0, 0.0, -1.0
    total = DATASET_META.get(active_ds, ("Benchmark", "run", 1))[2]
    done = 0
    if active_ds == "longmemeval":
        done = len(log_info["seen_items"])
    elif active_ds == "locomo":
        done = len(log_info["seen_qa"])
    elif active_ds in ("skilllearnbench", "skillevolbench"):
        sub = "skilllearnbench-20" if active_ds == "skilllearnbench" else "skillevolbench-20"
        p = out_root / sub / "outcomes.jsonl"
        if p.is_file():
            done = sum(1 for l in p.read_text(encoding="utf-8").splitlines() if l.strip())
    else:
        ckpt_dir = out_root / "core-full" / "checkpoints" / active_ds
        if ckpt_dir.is_dir():
            done = min(total, len(list(ckpt_dir.glob("*.json"))))

    # Estimate active process elapsed minutes from `ps` etime ([[dd-]hh:]mm:ss)
    proc_min = 0.0
    for line in ps_lines:
        if "monoharness-lab" in line or "run_harbor_skill_bench" in line:
            parts = line.split()
            if len(parts) >= 4:
                et = parts[3]
                days = 0
                if "-" in et:
                    d_s, et = et.split("-", 1)
                    days = int(d_s)
                nums = [int(x) for x in et.split(":")]
                if len(nums) == 3:
                    proc_min = days * 1440 + nums[0] * 60 + nums[1] + nums[2] / 60.0
                elif len(nums) == 2:
                    proc_min = days * 1440 + nums[0] + nums[1] / 60.0
            break
    throughput = (done / proc_min) if (done > 0 and proc_min > 0.1) else 0.0
    eta_s = ((total - done) / throughput * 60.0) if (throughput > 0 and total > done) else -1.0
    return done, total, throughput, eta_s


def _collect_outcomes(out_root: pathlib.Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for p in sorted(out_root.rglob("*.outcomes.json")):
        try:
            data = json.loads(p.read_text(encoding="utf-8"))
        except Exception:  # noqa: BLE001
            continue
        if not isinstance(data, list) or not data:
            continue
        rel_phase = str(p.relative_to(out_root).parent)
        ds = str(data[0].get("dataset_id") or p.stem.split("__")[0])
        passed = sum(1 for o in data if o.get("passed") is True)
        failed_exec = sum(1 for o in data if o.get("failed") is True)
        scores = [float(o["score"]) for o in data if isinstance(o.get("score"), (int, float))]
        avg_score = (sum(scores) / len(scores)) if scores else None
        meta_path = p.with_name(p.name.replace(".outcomes.json", ".json"))
        tok_in = tok_out = calls = 0
        cost_usd = 0.0
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                for c in meta.get("cost_by_purpose") or []:
                    tok_in += int(c.get("tokens_in") or 0)
                    tok_out += int(c.get("tokens_out") or 0)
                    calls += int(c.get("calls") or 0)
                    cost_usd += float(c.get("cost_usd") or 0.0)
            except Exception:  # noqa: BLE001
                pass
        rows.append(
            {
                "phase": rel_phase,
                "dataset": ds,
                "n": len(data),
                "passed": passed,
                "failed_exec": failed_exec,
                "avg_score": avg_score,
                "tok_in": tok_in,
                "tok_out": tok_out,
                "calls": calls,
                "cost_usd": cost_usd,
                "latest": data[-1],
            }
        )
    for p in sorted(out_root.rglob("outcomes.jsonl")):
        items = []
        for line in p.read_text(encoding="utf-8").splitlines():
            if line.strip():
                try:
                    items.append(json.loads(line))
                except Exception:  # noqa: BLE001
                    pass
        if not items:
            continue
        rel_phase = str(p.relative_to(out_root).parent)
        rewards: list[float] = []
        passed = 0
        for o in items:
            item_id = str(o.get("item_id") or "")
            rew = float(o.get("reward") or 0.0)
            rew_file = p.parent / item_id / "verifier_logs" / "reward.txt"
            if item_id and rew_file.is_file():
                try:
                    rew = float(rew_file.read_text(encoding="utf-8").strip())
                except Exception:  # noqa: BLE001
                    pass
            rewards.append(rew)
            if o.get("passed") is True or rew >= 0.999:
                passed += 1
        avg_rew = sum(rewards) / len(rewards) if rewards else 0.0
        rows.append(
            {
                "phase": rel_phase,
                "dataset": rel_phase,
                "n": len(items),
                "passed": passed,
                "failed_exec": 0,
                "avg_score": avg_rew,
                "tok_in": 0,
                "tok_out": 0,
                "calls": 0,
                "cost_usd": 0.0,
                "latest": {
                    "item_id": items[-1].get("item_id"),
                    "question": f"Harbor container task ({items[-1].get('kind', '')})",
                    "gold_answer": "pytest reward=1",
                    "soul_answer": f"reward={rewards[-1]:.4f} passed={items[-1].get('passed')}",
                },
            }
        )
    return rows


def _harbor_live_status(out_root: pathlib.Path, active_ds: str | None) -> dict[str, Any] | None:
    if active_ds not in ("skilllearnbench", "skillevolbench"):
        return None
    sub = "skilllearnbench-20" if active_ds == "skilllearnbench" else "skillevolbench-20"
    run_dir = out_root / sub
    if not run_dir.is_dir():
        return None

    outcomes_path = run_dir / "outcomes.jsonl"
    done_ids: set[str] = set()
    passed = 0
    done_rows: list[dict[str, Any]] = []
    latest_mtime: float | None = None
    if outcomes_path.is_file():
        try:
            latest_mtime = outcomes_path.stat().st_mtime
            for line in outcomes_path.read_text(encoding="utf-8", errors="replace").splitlines():
                if not line.strip():
                    continue
                row = json.loads(line)
                item_id = str(row.get("item_id") or "")
                rew_file = run_dir / item_id / "verifier_logs" / "reward.txt"
                if item_id and rew_file.is_file():
                    try:
                        row["reward"] = float(rew_file.read_text(encoding="utf-8").strip())
                    except Exception:  # noqa: BLE001
                        pass
                done_rows.append(row)
                if item_id:
                    done_ids.add(item_id)
                if row.get("passed") is True or float(row.get("reward") or 0.0) >= 0.999:
                    passed += 1
        except Exception:  # noqa: BLE001
            pass

    active_tasks: list[dict[str, Any]] = []
    now = time.time()
    for child in sorted(run_dir.iterdir()):
        if not child.is_dir() or child.name in done_ids:
            continue
        web_log = child / "mono_web.log"
        v_logs = child / "verifier_logs"
        state_dir = child / "mono_state"
        mtime = child.stat().st_mtime
        stage = "building/starting"
        if web_log.is_file():
            st = web_log.stat()
            mtime = max(mtime, st.st_mtime)
            stage = f"agent running ({st.st_size // 1024} KiB log)"
        if state_dir.is_dir():
            for db_f in state_dir.rglob("*"):
                if db_f.is_file():
                    try:
                        mtime = max(mtime, db_f.stat().st_mtime)
                    except OSError:
                        pass
        if v_logs.is_dir() and any(v_logs.iterdir()):
            stage = "verifying pytest"
        latest_mtime = max(latest_mtime, mtime) if latest_mtime is not None else mtime
        active_tasks.append({
            "id": child.name,
            "stage": stage,
            "age_s": max(0.0, now - mtime),
        })

    age_s = max(0.0, now - latest_mtime) if latest_mtime is not None else None
    return {
        "done": len(done_rows),
        "passed": passed,
        "active_tasks": active_tasks,
        "recent_done": done_rows[-4:],
        "last_age_s": age_s,
    }


def _collect_h2h_tables(out_root: pathlib.Path) -> list[str]:
    out: list[str] = []
    for name, sub in (("LoCoMo (6-arm Head-to-Head)", "locomo-full"), ("LongMemEval_S (6-arm Head-to-Head)", "longmemeval-screening20")):
        rpt = out_root / sub / "head_to_head_report.md"
        if not rpt.is_file():
            continue
        table_lines = [l for l in rpt.read_text(encoding="utf-8").splitlines() if l.startswith("|")]
        if table_lines:
            out.append(f"  [{name}]")
            for tl in table_lines[:10]:
                out.append(f"    {tl[:88]}")
    return out


def render(out_root: pathlib.Path, started_at: float) -> str:
    now = time.time()
    elapsed = now - started_at
    ts = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    lines: list[str] = []
    lines.append("=" * 94)
    lines.append(f"MonoHarness v0.1.0 VPS Benchmark Live Status  |  {ts}  |  Elapsed: {_fmt_dur(elapsed)}")
    lines.append(f"Run Dir : {out_root}")
    lines.append(f"System  : {_sys_health()}")
    lines.append("=" * 94)

    ps_lines = _active_processes()
    prelim_log = _parse_lab_log(out_root / "bench.log", None)
    active_ds = _detect_active_dataset(ps_lines, prelim_log["last_item"])
    log_info = _parse_lab_log(out_root / "bench.log", active_ds)
    done, total, throughput, ds_eta = _active_progress(out_root, active_ds, log_info, ps_lines)
    h2h_live = _h2h_live_status(out_root, active_ds, ps_lines)
    harbor_live = _harbor_live_status(out_root, active_ds)

    lines.append("\nLIVE TELEMETRY (Current Active Run):")
    if active_ds:
        kind, stage, _ = DATASET_META.get(active_ds, ("Benchmark", "run", 1))
        frac = (done / total) if total else 0.0
        bar = _ascii_bar(frac)
        age = log_info["last_age_s"]
        if h2h_live and h2h_live["ledger_age_s"] is not None:
            age = min(age, h2h_live["ledger_age_s"]) if age is not None else h2h_live["ledger_age_s"]
        if harbor_live and harbor_live["last_age_s"] is not None:
            age = min(age, harbor_live["last_age_s"]) if age is not None else harbor_live["last_age_s"]
        age_str = f"{age:.2f}s ago" if age is not None else "--"
        if harbor_live is not None:
            n_active = len(harbor_live["active_tasks"])
            state = f"RUNNING_CONTAINERS ({n_active} active)" if ps_lines else "STOPPED"
            if ps_lines and age is not None and age > 900:
                state = f"{state} (SLOW {age:.0f}s)"
            lines.append(f"  Dataset     : {active_ds}")
            lines.append(f"  Benchmark   : {kind}  [{stage}]")
            lines.append(f"  Progress    : {bar} {done}/{total} ({frac * 100:.1f}%)  |  Pass: {harbor_live['passed']}/{done}  |  Dataset ETA: {_fmt_dur(ds_eta)}")
            lines.append(f"  Last Event  : {age_str}")
            lines.append(f"  Throughput  : {throughput:.2f} tasks/min")
            lines.append(f"  State       : {state}")
            if harbor_live["active_tasks"]:
                lines.append("  Active Harbor Containers:")
                for t in harbor_live["active_tasks"][:6]:
                    lines.append(f"    [RUN ] {t['id']:<38} {t['stage']} (updated {t['age_s']:.0f}s ago)")
            if harbor_live["recent_done"]:
                lines.append("  Recent Completed Tasks:")
                for r in harbor_live["recent_done"]:
                    rew = float(r.get("reward") or 0.0)
                    mark = "PASS" if (r.get("passed") or rew >= 0.999) else ("PART" if rew > 0.0 else "FAIL")
                    lines.append(f"    [{mark}] {str(r.get('item_id', '?')):<38} reward={rew:.4f}")
        elif h2h_live and h2h_live["active_arm"] and h2h_live["active_arm"] != "monoharness":
            arm = h2h_live["active_arm"]
            done_arms = h2h_live["done_arms"]
            tot_arms = h2h_live["total_arms"]
            frac = done_arms / tot_arms
            bar = _ascii_bar(frac)
            state = f"RUNNING_ARM:{arm}" if ps_lines else "STOPPED"
            if ps_lines and age is not None and age > 900:
                state = f"{state} (EMBED/SLOW {age:.0f}s)"
            lines.append(f"  Dataset     : {active_ds}")
            lines.append(f"  Benchmark   : {kind}  [{stage}]")
            lines.append(f"  Arm Progress: {bar} {done_arms}/{tot_arms} arms done ({frac * 100:.1f}%)  |  Active: {arm} ({h2h_live['active_etime']})")
            lines.append(f"  Ledger Calls: {h2h_live['ledger_lines']} total  (active arm calls since last judge: {h2h_live['tail_unknown']})")
            lines.append(f"  Last Ledger : {age_str}")
            lines.append(f"  State       : {state}")
        else:
            state = log_info["state"] if ps_lines else "STOPPED"
            if ps_lines and age is not None and age > 120:
                state = f"{state} (SLOW {age:.0f}s)"
            lines.append(f"  Dataset     : {active_ds}")
            lines.append(f"  Benchmark   : {kind}  [{stage}]")
            lines.append(f"  Progress    : {bar} {done}/{total} ({frac * 100:.1f}%)  |  Dataset ETA: {_fmt_dur(ds_eta)}")
            lines.append(f"  API Calls   : {log_info['api_calls']}  (Success: {log_info['success']} | Retries: {log_info['retries']} | Errors: {log_info['errors']})")
            lines.append(f"  Last Token  : {age_str}")
            lines.append(f"  Throughput  : {throughput:.2f} items/min")
            lines.append(f"  State       : {state}")
            if log_info["last_item"]:
                lines.append(f"  Current Item: {log_info['last_item']}  (turn={log_info['last_turn']} purpose={log_info['last_purpose']})")
        if h2h_live:
            lines.append("  Head-to-Head Arms (Live):")
            for a in h2h_live["arms"]:
                if a["state"] == "DONE":
                    lines.append(
                        f"    [DONE] {a['name']:<13} items={a['items']:>2}  judge_acc={a['acc']:.4f} ({a['ok']}/{a['q']})  spoke={a['spoke']}/{a['q']}"
                    )
                elif a["state"] == "RUN":
                    lines.append(
                        f"    [RUN ] {a['name']:<13} elapsed={a['etime']}  ledger_calls={h2h_live['tail_unknown']}  (embedding/querying)"
                    )
                else:
                    lines.append(f"    [WAIT] {a['name']:<13} queued")
    else:
        state = "RUNNING" if ps_lines else "STOPPED / COMPLETE"
        lines.append(f"  State       : {state}")

    expected_files = [
        ("Phase 0 : engineering-bench ($0 offline)", out_root / "engineering-bench.json", 1.0),
        ("Phase 1a: CompactBench (4/4) + AgentDojo (24/24) [full]", out_root / "core-full-1a.json", 20.0),
        ("Phase 1b: PM-Bench (16/80) + ProactiveBench (47/233) [20%]", out_root / "core-full-1b.json", 30.0),
        ("Phase 1c: When2Speak (100 stratified)", out_root / "core-full.json", 35.0),
        ("Phase 2a: LoCoMo (6 arms, 1 full conv = 199 QA)", out_root / "locomo-full.json", 120.0),
        ("Phase 2b: LongMemEval_S (6 arms, 25 QA)", out_root / "longmemeval-screening20.json", 240.0),
        ("Phase 3a: SkillLearnBench (Podman, 10 tasks)", out_root / "skilllearnbench-20" / "summary.json", 35.0),
        ("Phase 3b: SkillEvolBench (Podman, 15 tasks)", out_root / "skillevolbench-20" / "summary.json", 55.0),
    ]
    done_phases = sum(1 for _, p, _ in expected_files if p.is_file() and p.stat().st_size > 2)
    total_w = sum(w for _, _, w in expected_files)
    done_w = sum(w for _, p, w in expected_files if p.is_file() and p.stat().st_size > 2)
    rem_min = sum(w for _, p, w in expected_files if not (p.is_file() and p.stat().st_size > 2))
    if active_ds and total > 0 and done > 0 and done_phases < len(expected_files):
        # Credit partial completion of the currently running phase
        cur_w = expected_files[done_phases][2]
        frac_cur = min(1.0, done / total)
        done_w += cur_w * frac_cur
        rem_min -= cur_w * frac_cur
    g_frac = min(1.0, done_w / total_w)
    g_bar = _ascii_bar(g_frac)
    global_eta = _fmt_dur(max(60.0, rem_min * 60.0)) if done_phases < len(expected_files) else "DONE"
    lines.append(f"\nGlobal Progress: {g_bar} {done_phases}/{len(expected_files)} phases ({g_frac * 100:.1f}%)  |  Global ETA: ~{global_eta}")
    for label, path, _ in expected_files:
        mark = "[DONE]" if (path.is_file() and path.stat().st_size > 2) else "[....]"
        lines.append(f"  {mark} {label}")

    rows = _collect_outcomes(out_root)
    tot_in = sum(r["tok_in"] for r in rows) + log_info["tok_in"]
    tot_out = sum(r["tok_out"] for r in rows) + log_info["tok_out"]
    tot_cost = sum(r["cost_usd"] for r in rows)
    lines.append(
        f"\nMetering: tokens_in={_fmt_tokens(tot_in)} | tokens_out={_fmt_tokens(tot_out)} | "
        f"phase1_est_credit=${tot_cost:.2f} (API billed: $0.00 free tier)"
    )

    if rows:
        lines.append("\nCompleted Dataset Scores:")
        lines.append(
            f"  {'Phase/Dataset':<36} {'Items':>6} {'Pass':>7} {'Score':>7} {'Err':>4} {'TokIn':>8} {'TokOut':>8}"
        )
        lines.append("  " + "-" * 82)
        for r in rows:
            name = f"{r['phase']}/{r['dataset']}"[:36]
            sc = f"{r['avg_score']:.3f}" if r["avg_score"] is not None else "  --"
            lines.append(
                f"  {name:<36} {r['n']:>6} {r['passed']:>3}/{r['n']:<3} {sc:>7} {r['failed_exec']:>4} "
                f"{_fmt_tokens(r['tok_in']):>8} {_fmt_tokens(r['tok_out']):>8}"
            )

    h2h = _collect_h2h_tables(out_root)
    if h2h:
        lines.append("\nCompleted Memory Head-to-Head Scores:")
        lines.extend(h2h)

    if log_info["recent_errors"]:
        lines.append("\nRecent Errors / Warnings (Current Phase):")
        for e in log_info["recent_errors"]:
            lines.append(f"  ! {e[:115]}")

    if log_info["recent_logs"]:
        lines.append("\nLive Runtime Log ([lab]):")
        for l in log_info["recent_logs"]:
            lines.append(f"  {l[:115]}")

    lines.append("\nActive Processes:")
    lines.append("\n".join(ps_lines) if ps_lines else "  (none currently running)")
    lines.append("=" * 94)
    return "\n".join(lines) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description="Live status dashboard for VPS benchmarks")
    ap.add_argument("--out-root", type=pathlib.Path, required=True)
    ap.add_argument("--out-file", type=pathlib.Path, default=None, help="Write status snapshot to this file")
    ap.add_argument("--watch", type=int, default=0, help="Refresh every N seconds (0 = run once)")
    args = ap.parse_args()

    start_file = args.out_root / ".started_at"
    if start_file.is_file():
        try:
            started_at = float(start_file.read_text(encoding="utf-8").strip())
        except Exception:  # noqa: BLE001
            started_at = time.time()
    else:
        started_at = time.time()

    while True:
        txt = render(args.out_root, started_at)
        if args.out_file is not None:
            args.out_file.parent.mkdir(parents=True, exist_ok=True)
            tmp = args.out_file.with_suffix(".tmp")
            tmp.write_text(txt, encoding="utf-8")
            tmp.replace(args.out_file)
        else:
            sys.stdout.write(txt)
            sys.stdout.flush()
        if args.watch <= 0:
            break
        time.sleep(args.watch)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
