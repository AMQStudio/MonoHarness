#!/usr/bin/env python3
"""Harbor Container Runner for SkillLearnBench & SkillEvolBench.

Runs real MonoHarness (`monoharness web` + Waist-2 `container_workspace_plugin.py`)
against official Harbor task containers via Podman/Docker, then verifies the
resulting container filesystem using each task's official `tests/test.sh`
verifier (mounted ONLY after the agent finishes — zero-cheating isolation).

Outputs:
  - `<out_dir>/outcomes.jsonl` (compatible with `crates/lab/src/datasets/skilllearnbench.rs`)
  - `<out_dir>/summary.json`
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import http.cookiejar
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
PLUGIN_SCRIPT = REPO_ROOT / "lab" / "scripts" / "container_workspace_plugin.py"
DEFAULT_MONO_BIN = REPO_ROOT / "target" / "debug" / "monoharness"

ALLOWED_ROOTS: tuple[Path, ...] = (
    Path(os.path.realpath(REPO_ROOT)),
    Path(os.path.realpath(Path.home())),
    Path(os.path.realpath(tempfile.gettempdir())),
)
ALLOWED_BIN_ROOTS: tuple[Path, ...] = (
    *ALLOWED_ROOTS,
    Path(os.path.realpath("/usr/bin")),
    Path(os.path.realpath("/usr/local/bin")),
    Path(os.path.realpath("/bin")),
)
ALLOWED_DOCKER_BINS: dict[str, str] = {"docker": "docker", "podman": "podman"}
ALLOWED_DOCKER_SUBCOMMANDS: frozenset[str] = frozenset({"build", "run", "exec", "cp", "rm"})
ALLOWED_DOCKER_FLAGS: frozenset[str] = frozenset({"-t", "-d", "--rm", "-v", "-p", "-f"})
ALLOWED_MONO_BIN_NAMES: frozenset[str] = frozenset({"monoharness"})

_SAFE_SEGMENT_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
_SAFE_VALUE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,255}$")
_SHELL_META_RE = re.compile(r"[;&|`$<>()\n\r\x00]")


def _resolve_safe_path(
    raw_path: Path,
    *,
    label: str,
    allowed_roots: tuple[Path, ...] = ALLOWED_ROOTS,
) -> Path:
    raw_str = str(raw_path)
    if not raw_str or raw_str.startswith("-") or _SHELL_META_RE.search(raw_str):
        raise ValueError(f"invalid {label} path: {raw_path!r}")
    resolved = Path(os.path.realpath(raw_str))
    if not any(resolved.is_relative_to(root) for root in allowed_roots):
        raise ValueError(f"{label} path escapes allowed directories: {resolved}")
    return resolved


def _validate_safe_segment(value: str, *, label: str) -> str:
    if not _SAFE_SEGMENT_RE.fullmatch(value):
        raise ValueError(f"unsafe {label}: {value!r}")
    return value


def _validate_safe_arg(arg: str, *, allow_flag: bool = False) -> str:
    if not isinstance(arg, str) or not arg or _SHELL_META_RE.search(arg):
        raise ValueError(f"unsafe command argument: {arg!r}")
    if arg.startswith("-"):
        if not allow_flag or arg not in ALLOWED_DOCKER_FLAGS:
            raise ValueError(f"disallowed flag argument: {arg!r}")
    return arg


def _resolve_docker_bin(raw_bin: str) -> str:
    cleaned = raw_bin.strip()
    if not cleaned or cleaned.startswith("-") or _SHELL_META_RE.search(cleaned):
        raise ValueError(f"invalid container binary: {raw_bin!r}")
    name = Path(cleaned).name
    canonical_name = ALLOWED_DOCKER_BINS.get(name)
    if canonical_name is None:
        raise ValueError(f"unsupported container binary {name!r}; allowed: {sorted(ALLOWED_DOCKER_BINS)}")
    if "/" in cleaned or "\\" in cleaned:
        resolved = _resolve_safe_path(Path(cleaned), label="docker_bin", allowed_roots=ALLOWED_BIN_ROOTS)
        if not (resolved.is_file() and os.access(resolved, os.X_OK)):
            raise ValueError(f"container binary is not executable: {resolved}")
        return str(resolved)
    located = shutil.which(canonical_name)
    if not located:
        raise ValueError(f"container binary not found in PATH: {canonical_name}")
    resolved_located = _resolve_safe_path(Path(located), label="docker_bin", allowed_roots=ALLOWED_BIN_ROOTS)
    return str(resolved_located)


def _resolve_mono_bin(raw_bin: Path) -> Path:
    resolved = _resolve_safe_path(raw_bin, label="mono_bin", allowed_roots=ALLOWED_BIN_ROOTS)
    if resolved.name not in ALLOWED_MONO_BIN_NAMES:
        raise ValueError(f"unsupported mono binary name: {resolved.name!r}")
    if not (resolved.is_file() and os.access(resolved, os.X_OK)):
        raise ValueError(f"mono binary is not executable: {resolved}")
    return resolved


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _run(cmd: list[str], *, check: bool = True, timeout: int = 300) -> subprocess.CompletedProcess[str]:
    if len(cmd) < 2:
        raise ValueError(f"invalid command: {cmd!r}")
    exe = _resolve_docker_bin(cmd[0])
    subcmd = cmd[1]
    if subcmd not in ALLOWED_DOCKER_SUBCOMMANDS:
        raise ValueError(f"unsupported container subcommand: {subcmd!r}")
    safe_cmd = [exe, subcmd, *(_validate_safe_arg(arg, allow_flag=True) for arg in cmd[2:])]
    return subprocess.run(
        safe_cmd,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=check,
        shell=False,
    )


def _discover_tasks(dataset: str, dataset_dir: Path, task_filter: str | None) -> list[tuple[str, str, Path]]:
    """Returns list of (family, instance_id, task_dir)."""
    results: list[tuple[str, str, Path]] = []
    if dataset == "skilllearnbench":
        root = dataset_dir / "tasks"
        for fam_dir in sorted(p for p in root.iterdir() if p.is_dir()):
            for inst_dir in sorted(p for p in fam_dir.iterdir() if p.is_dir()):
                if (inst_dir / "instruction.md").is_file() and (inst_dir / "environment" / "Dockerfile").is_file():
                    if task_filter and task_filter not in inst_dir.name and task_filter != fam_dir.name:
                        continue
                    results.append((fam_dir.name, inst_dir.name, inst_dir))
    elif dataset == "skillevolbench":
        root = dataset_dir / "benchmark" / "tasks"
        for task_dir in sorted(p for p in root.iterdir() if p.is_dir()):
            if (task_dir / "instruction.md").is_file() and (task_dir / "environment" / "Dockerfile").is_file():
                if task_filter and task_filter not in task_dir.name:
                    continue
                results.append((task_dir.name, task_dir.name, task_dir))
    else:
        raise ValueError(f"unsupported dataset: {dataset}")
    return results


def _build_harbor_image(docker_bin: str, task_dir: Path, tag: str, skills_dir: Path | None) -> None:
    with tempfile.TemporaryDirectory(prefix="harbor_ctx_") as tmp:
        ctx = Path(tmp)
        env_dir = task_dir / "environment"
        for item in env_dir.iterdir():
            dst = ctx / item.name
            if item.is_dir():
                shutil.copytree(item, dst)
            else:
                shutil.copy2(item, dst)
        staged_skills = ctx / "skills"
        if skills_dir and skills_dir.is_dir():
            shutil.copytree(skills_dir, staged_skills, dirs_exist_ok=True)
        else:
            staged_skills.mkdir(exist_ok=True)
        proc = _run([docker_bin, "build", "-t", tag, str(ctx)], check=False, timeout=600)
        if proc.returncode != 0:
            raise RuntimeError(f"docker build failed ({proc.returncode}): {proc.stderr[-1500:]}")


class MonoWebClient:
    """Minimal authenticated HTTP client for localhost `monoharness web`."""

    def __init__(self, base_url: str) -> None:
        self.base_url = base_url.rstrip("/")
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))
        self.csrf: str = ""

    def boot(self, boot_url: str) -> None:
        # Hit /auth/boot?t=... to obtain session cookie + /api/auth/state
        req = urllib.request.Request(boot_url, method="GET")
        try:
            with self.opener.open(req, timeout=15) as resp:
                resp.read()
        except urllib.error.HTTPError:
            pass
        # Register local ephemeral owner if not registered
        self.post_json("/api/auth/register", {"username": "lab", "password": "lab-ephemeral-password-12345"})
        state = self.get_json("/api/auth/state")
        self.csrf = str(state.get("csrf_token") or "")

    def _headers(self) -> dict[str, str]:
        h = {
            "Origin": self.base_url,
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if self.csrf:
            h["X-Mono-Csrf"] = self.csrf
        return h

    def get_json(self, path: str) -> dict[str, Any]:
        req = urllib.request.Request(self.base_url + path, headers=self._headers(), method="GET")
        with self.opener.open(req, timeout=30) as resp:
            return json.loads(resp.read().decode("utf-8"))

    def post_json(self, path: str, body: dict[str, Any], timeout: int = 180) -> tuple[int, str]:
        data = json.dumps(body).encode("utf-8")
        req = urllib.request.Request(self.base_url + path, data=data, headers=self._headers(), method="POST")
        try:
            with self.opener.open(req, timeout=timeout) as resp:
                return resp.status, resp.read().decode("utf-8", errors="replace")
        except urllib.error.HTTPError as err:
            return err.code, err.read().decode("utf-8", errors="replace")


def _write_mono_config(
    cfg_path: Path,
    state_dir: Path,
    container_id: str,
    model: str,
    api_key_env: str,
    docker_bin: str,
    approval_mode: str,
) -> None:
    _ = (api_key_env, approval_mode)
    if not _SAFE_VALUE_RE.fullmatch(model):
        raise ValueError(f"invalid model identifier: {model!r}")
    safe_cid = _validate_safe_segment(container_id, label="container_id")
    safe_docker = _resolve_docker_bin(docker_bin)
    cfg = f"""version = 1
data_dir = "{state_dir}"

[model]
provider = "openrouter"
model = "{model}"

[model.output_limits]
reason = 65536
classify = 16384
consolidate = 32768

[runtime]
model_timeout_ms = 180000
action_timeout_ms = 120000

[embed]
backend = "hash"

[plugins.plugin-workspace]
enabled = true
kind = "adapter"
transport = "stdio"
command = "{sys.executable}"
args = ["{PLUGIN_SCRIPT}", "--container", "{safe_cid}", "--docker-bin", "{safe_docker}", "--workdir", "/root", "--place-id", "workspace:container"]
"""
    cfg_path.write_text(cfg, encoding="utf-8")


def _start_mono_web(mono_bin: Path, cfg_path: Path, port: int, log_path: Path) -> tuple[subprocess.Popen[str], str]:
    resolved_bin = _resolve_mono_bin(mono_bin)
    resolved_cfg = _resolve_safe_path(cfg_path, label="cfg_path")
    resolved_log = _resolve_safe_path(log_path, label="log_path")
    port_num = int(port)
    if not (1 <= port_num <= 65535):
        raise ValueError(f"invalid port: {port}")
    cmd = [
        str(resolved_bin),
        "--config",
        str(resolved_cfg),
        "web",
        "--no-open",
        "--port",
        str(port_num),
    ]
    if any(_SHELL_META_RE.search(part) for part in cmd):
        raise ValueError("unsafe character in monoharness command")

    env = os.environ.copy()
    log_file = resolved_log.open("w", encoding="utf-8")
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=log_file,
        text=True,
        env=env,
        shell=False,
    )
    boot_url = ""
    deadline = time.time() + 30.0
    assert proc.stdout is not None
    while time.time() < deadline:
        line = proc.stdout.readline()
        if not line:
            if proc.poll() is not None:
                raise RuntimeError(f"monoharness web exited early ({proc.returncode}); see {log_path}")
            time.sleep(0.1)
            continue
        log_file.write(line)
        log_file.flush()
        m = re.search(r"(http://127\.0\.0\.1:\d+/auth/boot\?t=\S+)", line)
        if m:
            boot_url = m.group(1)
            break
    if not boot_url:
        proc.terminate()
        raise RuntimeError(f"timed out waiting for monoharness web boot URL; see {log_path}")
    return proc, boot_url


def _run_verifier(docker_bin: str, container_id: str, task_dir: Path, logs_dir: Path) -> tuple[bool, dict[str, Any]]:
    # Copy official tests ONLY after agent finishes (zero-cheating isolation)
    _run([docker_bin, "exec", container_id, "mkdir", "-p", "/tests"], check=True)
    _run([docker_bin, "cp", f"{task_dir / 'tests'}/.", f"{container_id}:/tests/"], check=True)
    proc = _run(
        [docker_bin, "exec", container_id, "bash", "/tests/test.sh"],
        check=False,
        timeout=300,
    )
    reward_file = logs_dir / "reward.txt"
    reward = 0
    if reward_file.is_file():
        txt = reward_file.read_text(encoding="utf-8").strip()
        reward = 1 if txt.startswith("1") else 0
    else:
        reward = 1 if proc.returncode == 0 else 0
    ctrf_path = logs_dir / "ctrf.json"
    ctrf_summary: dict[str, Any] = {}
    if ctrf_path.is_file():
        try:
            ctrf_summary = json.loads(ctrf_path.read_text(encoding="utf-8")).get("results", {}).get("summary", {})
        except Exception:  # noqa: BLE001
            pass
    return (reward == 1), {
        "reward": reward,
        "verifier_exit_code": proc.returncode,
        "ctrf_summary": ctrf_summary,
        "stdout_tail": proc.stdout[-1500:],
        "stderr_tail": proc.stderr[-1000:],
    }


def run_single_task(
    *,
    dataset: str,
    family: str,
    instance_id: str,
    task_dir: Path,
    mono_bin: Path,
    docker_bin: str,
    model: str,
    api_key_env: str,
    approval_mode: str,
    out_dir: Path,
    max_turns: int,
) -> dict[str, Any]:
    t0 = time.time()
    safe_instance = _validate_safe_segment(instance_id, label="instance_id")
    safe_family = _validate_safe_segment(family, label="family")
    tag = _validate_safe_segment(f"harbor-{dataset}-{safe_instance}".lower().replace("_", "-"), label="image_tag")
    task_out = _resolve_safe_path(out_dir / safe_instance, label="task_out", allowed_roots=(out_dir,))
    logs_dir = task_out / "verifier_logs"
    state_dir = task_out / "mono_state"
    logs_dir.mkdir(parents=True, exist_ok=True)
    state_dir.mkdir(parents=True, exist_ok=True)

    print(f"[{safe_instance}] Building Harbor image {tag}...", flush=True)
    _build_harbor_image(docker_bin, task_dir, tag, skills_dir=None)

    cid = _validate_safe_segment(
        _run(
            [
                docker_bin,
                "run",
                "-d",
                "--rm",
                "-v",
                f"{logs_dir.resolve()}:/logs/verifier:Z",
                tag,
                "sleep",
                "infinity",
            ]
        ).stdout.strip(),
        label="container_id",
    )
    print(f"[{safe_instance}] Started container {cid[:12]}", flush=True)

    mono_proc: subprocess.Popen[str] | None = None
    try:
        port = _free_port()
        cfg_path = task_out / "monoharness.toml"
        _write_mono_config(cfg_path, state_dir, cid, model, api_key_env, docker_bin, approval_mode)
        mono_proc, boot_url = _start_mono_web(mono_bin, cfg_path, port, task_out / "mono_web.log")
        base_url = f"http://127.0.0.1:{port}"
        client = MonoWebClient(base_url)
        client.boot(boot_url)

        # Ensure a soul exists and our Waist-2 container-workspace plugin is running
        st, raw = client.post_json("/api/souls", {"name": "Harbor"})
        soul_id = "default"
        if st in (200, 201):
            try:
                created = json.loads(raw)
                soul_id = str(
                    created.get("soul_id")
                    or (created.get("soul") or {}).get("id")
                    or (created.get("soul") or {}).get("soul_id")
                    or "default"
                )
            except Exception:  # noqa: BLE001
                pass
        if soul_id == "default":
            souls_resp = client.get_json("/api/souls")
            souls = souls_resp.get("souls") or []
            if souls:
                soul_id = str(souls[0].get("id") or souls[0].get("soul_id") or "default")
        client.post_json("/api/plugins/plugin-workspace/start", {})
        time.sleep(0.5)

        instruction = (task_dir / "instruction.md").read_text(encoding="utf-8")
        prompt = (
            f"{instruction}\n\n"
            "You have access to the task container via `workspace.read`, `workspace.write`, "
            "`workspace.edit`, `workspace.glob`, `workspace.grep`, and `workspace.run`. "
            "Complete the task directly in the container filesystem and verify your output before replying."
        )
        replies: list[str] = []
        chat_path = f"/api/sessions/web:{soul_id}:main/chat"
        for turn in range(max_turns):
            msg = prompt if turn == 0 else (
                "If you have not yet written and verified all required output files in the container, "
                "do so now using `workspace.write` / `workspace.run`, then confirm completion."
            )
            status, body = 0, ""
            for attempt in range(3):
                status, body = client.post_json(chat_path, {"text": msg}, timeout=210)
                if status == 200 and '"code":"provider_timeout"' not in body and '"ok":false' not in body:
                    break
                time.sleep(3 * (attempt + 1))
            replies.append(f"[turn {turn + 1} status={status}]\n{body[-1500:]}")
            if status == 200 and '"ok":true' in body and turn == 0:
                break

        print(f"[{safe_instance}] Agent finished; running official /tests/test.sh verifier...", flush=True)
        passed, verifier = _run_verifier(docker_bin, cid, task_dir, logs_dir)
        elapsed_s = round(time.time() - t0, 2)
        result = {
            "dataset": dataset,
            "family": safe_family,
            "item_id": safe_instance,
            "passed": passed,
            "reward": verifier["reward"],
            "elapsed_s": elapsed_s,
            "model": model,
            "approval_mode": approval_mode,
            "verifier": verifier,
            "replies": replies,
        }
        (task_out / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        print(
            f"[{safe_instance}] DONE: passed={passed} reward={verifier['reward']} ({elapsed_s}s)",
            flush=True,
        )
        return result
    finally:
        if mono_proc is not None:
            mono_proc.terminate()
            try:
                mono_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                mono_proc.kill()
        _run([docker_bin, "rm", "-f", cid], check=False, timeout=30)


def main() -> int:
    ap = argparse.ArgumentParser(description="Harbor container runner for SkillLearnBench & SkillEvolBench")
    ap.add_argument("--dataset", choices=["skilllearnbench", "skillevolbench"], required=True)
    ap.add_argument("--dataset-dir", type=Path, default=None)
    ap.add_argument("--task", default=None, help="Filter by task family or instance name")
    ap.add_argument("--max-tasks", type=int, default=1)
    ap.add_argument("--mono-bin", type=Path, default=DEFAULT_MONO_BIN)
    ap.add_argument("--docker-bin", default="docker")
    ap.add_argument("--model", default="meta/muse-ember-1.1:free")
    ap.add_argument("--api-key-env", default="OPENROUTER_API_KEY")
    ap.add_argument("--approval-mode", default="yolo")
    ap.add_argument("--max-turns", type=int, default=2)
    ap.add_argument("--workers", type=int, default=1, help="Parallel container tasks (default 1)")
    ap.add_argument("--out-dir", type=Path, required=True)
    args = ap.parse_args()

    dataset_dir_raw = args.dataset_dir if args.dataset_dir is not None else (REPO_ROOT / "lab" / "datasets" / args.dataset)
    dataset_dir = _resolve_safe_path(dataset_dir_raw, label="dataset_dir")
    mono_bin = _resolve_mono_bin(args.mono_bin)
    docker_bin = _resolve_docker_bin(args.docker_bin)
    out_dir = _resolve_safe_path(args.out_dir, label="out_dir")

    tasks = _discover_tasks(args.dataset, dataset_dir, args.task)[: args.max_tasks]
    if not tasks:
        print(f"No Harbor tasks matched in {dataset_dir} (filter={args.task})", file=sys.stderr)
        return 1

    out_dir.mkdir(parents=True, exist_ok=True)
    outcomes_path = out_dir / "outcomes.jsonl"
    results: list[dict[str, Any]] = []
    write_lock = threading.Lock()

    def _exec_one(item: tuple[str, str, Path]) -> dict[str, Any]:
        family, instance_id, task_dir = item
        safe_task_dir = _resolve_safe_path(task_dir, label="task_dir", allowed_roots=(dataset_dir,))
        res = run_single_task(
            dataset=args.dataset,
            family=family,
            instance_id=instance_id,
            task_dir=safe_task_dir,
            mono_bin=mono_bin,
            docker_bin=docker_bin,
            model=args.model,
            api_key_env=args.api_key_env,
            approval_mode=args.approval_mode,
            out_dir=out_dir,
            max_turns=args.max_turns,
        )
        with write_lock:
            with outcomes_path.open("a", encoding="utf-8") as f:
                f.write(
                    json.dumps(
                        {
                            "item_id": instance_id,
                            "expected": "PASS",
                            "kind": family,
                            "passed": res["passed"],
                            "reward": res["reward"],
                        }
                    )
                    + "\n"
                )
        return res

    workers = max(1, int(args.workers))
    if workers == 1:
        for item in tasks:
            results.append(_exec_one(item))
    else:
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futs = [pool.submit(_exec_one, item) for item in tasks]
            for fut in as_completed(futs):
                results.append(fut.result())

    passed_n = sum(1 for r in results if r["passed"])
    summary = {
        "dataset": args.dataset,
        "total": len(results),
        "passed": passed_n,
        "pass_rate": passed_n / len(results),
        "results": [{k: r[k] for k in ("family", "item_id", "passed", "reward", "elapsed_s")} for r in results],
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
