#!/usr/bin/env python3
"""Live progress dashboard for MonoHarness VPS benchmarks.

Shows:
  - Active dataset, benchmark type/domain, stage, exact item progress (done/total + %) & ETA
  - Live API Calls, Success, Retries, Errors, Last Token age (Xs ago), Throughput (items/min), State
  - Recent errors & live [lab] runtime log tail from bench.log
  - Completed dataset scores, token/credit metering, sample answers (Q/Gold/Ans), and VPS health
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

DATASET_META: dict[str, tuple[str, str]] = {
    "pm_bench": ("Prospective Memory (Virtual Week)", "full"),
    "proactive_bench": ("Proactive Intervention Timing", "full"),
    "when2speak": ("Turn-Taking / Silence Timing", "full"),
    "agentdojo": ("Governance & Prompt-Injection Defense", "full"),
    "compactbench": ("Multi-Cycle Compaction Retention", "full"),
    "locomo": ("Long-Term Conversational Memory (6 arms)", "full"),
    "longmemeval": ("Longitudinal Multi-Session Memory (6 arms)", "screening 20%"),
    "skilllearnbench": ("Procedural Skill Learning (Podman Container)", "20% (20 tasks)"),
    "skillevolbench": ("Procedural Skill Evolution (Podman Container)", "20% (36 tasks)"),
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


def _dataset_total_items(repo_root: pathlib.Path, ds: str, stage: str) -> int | None:
    if ds == "skilllearnbench":
        return 20
    if ds == "skillevolbench":
        return 36
    payload = repo_root / "lab" / "datasets" / ds / ".monoharness_converted_payload.json"
    if not payload.is_file():
        return None
    try:
        # Fast regex count of `"item_id"` inside items array or cached json size check
        data = json.loads(payload.read_text(encoding="utf-8"))
        n = len(data.get("items") or [])
        if "screening" in stage:
            return max(1, int(round(n * 0.20)))
        return n
    except Exception:  # noqa: BLE001
        return None


def _parse_lab_log(bench_log: pathlib.Path) -> dict[str, Any]:
    info: dict[str, Any] = {
        "api_calls": 0,
        "success": 0,
        "retries": 0,
        "errors": 0,
        "tok_in": 0,
        "tok_out": 0,
        "state": "IDLE",
        "last_item": "",
        "last_line_age_s": None,
        "recent_errors": [],
        "recent_logs": [],
    }
    if not bench_log.is_file():
        return info
    try:
        info["last_line_age_s"] = max(0.0, time.time() - bench_log.stat().st_mtime)
        lines = bench_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except Exception:  # noqa: BLE001
        return info

    lab_lines: list[str] = []
    err_lines: list[str] = []
    in_preflight = False
    for line in lines:
        if line.startswith("[lab] "):
            if "model=preflight-scripted" in line:
                in_preflight = True
                continue
            if "model=" in line and "model=preflight-scripted" not in line:
                in_preflight = False
            if in_preflight and "latency_ms=1 " in line:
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
            if m_it:
                info["last_item"] = m_it.group(1)
        elif re.search(r"\b(error:|ERROR:|429|timed out|failed|Traceback)\b", line):
            if "error_detail" not in line and '"errors": 0' not in line:
                err_lines.append(line.strip()[:120])

    info["recent_logs"] = lab_lines[-6:]
    info["recent_errors"] = err_lines[-5:]
    return info


def _active_checkpoint_stats(out_root: pathlib.Path, repo_root: pathlib.Path) -> dict[str, Any] | None:
    by_ds: dict[str, list[pathlib.Path]] = {}
    for ckpt in out_root.rglob("checkpoints/*/*.json"):
        ds = ckpt.parent.name
        by_ds.setdefault(ds, []).append(ckpt)
    if not by_ds:
        return None
    # Pick dataset with the most recently modified checkpoint
    active_ds = max(by_ds.keys(), key=lambda k: max(p.stat().st_mtime for p in by_ds[k]))
    files = sorted(by_ds[active_ds], key=lambda p: p.stat().st_mtime)
    newest_mtime = files[-1].stat().st_mtime
    oldest_mtime = files[0].stat().st_mtime
    done = len(files)

    # Extract stage / sampling_rule / tokens from checkpoints
    stage = DATASET_META.get(active_ds, ("Benchmark", "full"))[1]
    sampling_rule = ""
    ckpt_tok_in = ckpt_tok_out = ckpt_calls = 0
    for f in files:
        try:
            d = json.loads(f.read_text(encoding="utf-8"))
            if not sampling_rule:
                sampling_rule = str(d.get("sampling_rule") or "")
            if d.get("stage"):
                stage = str(d["stage"])
            for pred in d.get("predictions") or []:
                ckpt_tok_in += int(pred.get("tokens_in") or 0)
                ckpt_tok_out += int(pred.get("tokens_out") or 0)
                ckpt_calls += int(pred.get("probe_gate_wakes") or 0) + int(pred.get("history_gate_wakes") or 0)
        except Exception:  # noqa: BLE001
            pass

    total = _dataset_total_items(repo_root, active_ds, stage)
    if total is None:
        m = re.search(r"(\d+)", sampling_rule)
        if m:
            total = int(m.group(1))

    span_min = max((newest_mtime - oldest_mtime) / 60.0, 1e-6)
    throughput = (done - 1) / span_min if done > 1 else (done / max((time.time() - oldest_mtime) / 60.0, 1e-6))
    eta_s = ((total - done) / throughput * 60.0) if (total and throughput > 0 and total > done) else -1.0

    return {
        "dataset": active_ds,
        "kind": DATASET_META.get(active_ds, ("Benchmark", stage))[0],
        "stage": stage,
        "done": done,
        "total": total,
        "age_s": max(0.0, time.time() - newest_mtime),
        "throughput": throughput,
        "eta_s": eta_s,
        "ckpt_tok_in": ckpt_tok_in,
        "ckpt_tok_out": ckpt_tok_out,
        "ckpt_calls": ckpt_calls,
        "all_counts": {k: len(v) for k, v in sorted(by_ds.items())},
    }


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
        passed = sum(1 for o in items if o.get("passed") is True)
        rows.append(
            {
                "phase": rel_phase,
                "dataset": rel_phase,
                "n": len(items),
                "passed": passed,
                "failed_exec": 0,
                "avg_score": passed / len(items),
                "tok_in": 0,
                "tok_out": 0,
                "calls": 0,
                "cost_usd": 0.0,
                "latest": {
                    "item_id": items[-1].get("item_id"),
                    "question": f"Harbor container task ({items[-1].get('kind', '')})",
                    "gold_answer": "pytest reward=1",
                    "soul_answer": f"reward={items[-1].get('reward', 0)} passed={items[-1].get('passed')}",
                },
            }
        )
    return rows


def render(out_root: pathlib.Path, started_at: float) -> str:
    repo_root = pathlib.Path(__file__).resolve().parents[1]
    now = time.time()
    elapsed = now - started_at
    ts = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    lines: list[str] = []
    lines.append("=" * 92)
    lines.append(f"MonoHarness v0.1.0 VPS Benchmark Live Status  |  {ts}  |  Elapsed: {_fmt_dur(elapsed)}")
    lines.append(f"Run Dir : {out_root}")
    lines.append(f"System  : {_sys_health()}")
    lines.append("=" * 92)

    log_info = _parse_lab_log(out_root / "bench.log")
    ckpt = _active_checkpoint_stats(out_root, repo_root)

    # Active processes check
    ps = ""
    try:
        ps = subprocess.check_output(
            [
                "bash",
                "-c",
                "ps -eo pid,pcpu,pmem,etime,args | grep -E 'monoharness-lab|run_harbor_skill_bench|openclaw|moltis|hermes' | grep -v grep || true",
            ],
            text=True,
        ).strip()
    except Exception:  # noqa: BLE001
        pass

    # Live Active Dataset Telemetry Panel
    lines.append("\nLIVE TELEMETRY:")
    if ckpt:
        if ckpt["total"]:
            frac = min(1.0, ckpt["done"] / ckpt["total"])
            filled = int(round(frac * 24))
            bar = "█" * filled + "░" * (24 - filled)
            prog_str = f"[{bar}] {ckpt['done']}/{ckpt['total']} ({frac * 100:.1f}%)"
        else:
            prog_str = f"{ckpt['done']}/?"
        eta_str = _fmt_dur(ckpt["eta_s"])
        calls = max(log_info["api_calls"], ckpt["ckpt_calls"])
        succ = log_info["success"] if log_info["api_calls"] > 0 else ckpt["ckpt_calls"]
        last_age = (
            min(log_info["last_line_age_s"], ckpt["age_s"])
            if log_info["last_line_age_s"] is not None
            else ckpt["age_s"]
        )
        state = log_info["state"] if ps else "STOPPED"
        if ps and last_age > 120:
            state = f"{state} (SLOW/STALL {last_age:.0f}s)"
        lines.append(f"  Dataset     : {ckpt['dataset']}")
        lines.append(f"  Benchmark   : {ckpt['kind']}  [{ckpt['stage']}]")
        lines.append(f"  Progress    : {prog_str}  |  Dataset ETA: {eta_str}")
        lines.append(f"  API Calls   : {calls}")
        lines.append(f"  Success     : {succ}")
        lines.append(f"  Retries     : {log_info['retries']}")
        lines.append(f"  Errors      : {log_info['errors']}")
        lines.append(f"  Last Token  : {last_age:.2f}s ago")
        lines.append(f"  Throughput  : {ckpt['throughput']:.2f} items/min")
        lines.append(f"  State       : {state}")
        if log_info["last_item"]:
            lines.append(f"  Current Item: {log_info['last_item']}")
    else:
        state = log_info["state"] if ps else "STOPPED"
        lines.append(f"  State       : {state}  (initializing / Phase 0)")
        lines.append(f"  API Calls   : {log_info['api_calls']}  (Success: {log_info['success']} | Retries: {log_info['retries']} | Errors: {log_info['errors']})")

    # Overall Phase checklist
    expected_files = [
        ("Phase 0: engineering-bench ($0 offline)", out_root / "engineering-bench.json"),
        ("Phase 1: core-full (CompactBench/AgentDojo/PM/When2Speak/Proactive)", out_root / "core-full.json"),
        ("Phase 2a: locomo-full (6 arms, 100%)", out_root / "locomo-full.json"),
        ("Phase 2b: longmemeval-screening20 (6 arms, 20%)", out_root / "longmemeval-screening20.json"),
        ("Phase 3a: skilllearnbench-20 (Podman, 20 tasks)", out_root / "skilllearnbench-20" / "summary.json"),
        ("Phase 3b: skillevolbench-20 (Podman, 36 tasks)", out_root / "skillevolbench-20" / "summary.json"),
    ]
    done_phases = sum(1 for _, p in expected_files if p.is_file() and p.stat().st_size > 2)
    pct = (done_phases / len(expected_files)) * 100.0
    lines.append(f"\nOverall Phases: {done_phases}/{len(expected_files)} ({pct:.1f}%)")
    for label, path in expected_files:
        mark = "[DONE]" if (path.is_file() and path.stat().st_size > 2) else "[....]"
        lines.append(f"  {mark} {label}")

    rows = _collect_outcomes(out_root)
    tot_in = max(sum(r["tok_in"] for r in rows), log_info["tok_in"])
    tot_out = max(sum(r["tok_out"] for r in rows), log_info["tok_out"])
    tot_cost = sum(r["cost_usd"] for r in rows)
    lines.append(
        f"\nMetering: tokens_in={_fmt_tokens(tot_in)} | tokens_out={_fmt_tokens(tot_out)} | "
        f"est_credit=${tot_cost:.4f} (API billed: $0.00 free tier)"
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
        lines.append("\nLatest Sample Answers (Audit Trail):")
        for r in rows[-4:]:
            lat = r["latest"]
            q = str(lat.get("question") or "").replace("\n", " ")[:85]
            g_raw = str(lat.get("gold_answer") or "").replace("\n", " ").strip()
            g = g_raw[:60] if g_raw else "(STAY SILENT / NO ACTION)"
            a = str(lat.get("soul_answer") or "").replace("\n", " ")[:85]
            lines.append(f"  [{r['dataset']}] item={lat.get('item_id')} passed={lat.get('passed')} score={lat.get('score')}")
            lines.append(f"    Q   : {q}")
            lines.append(f"    Gold: {g}")
            lines.append(f"    Ans : {a}")

    if log_info["recent_errors"]:
        lines.append("\nRecent Errors / Warnings:")
        for e in log_info["recent_errors"]:
            lines.append(f"  ! {e}")

    if log_info["recent_logs"]:
        lines.append("\nLive Runtime Log ([lab]):")
        for l in log_info["recent_logs"]:
            lines.append(f"  {l}")

    lines.append("\nActive Processes:")
    lines.append(ps if ps else "  (none currently running)")
    lines.append("=" * 92)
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
