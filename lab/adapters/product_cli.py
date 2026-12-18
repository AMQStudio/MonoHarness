"""Offline adapter preparation. Never run inference or inherit user credentials."""
import json
import os
from pathlib import Path
import shutil
import subprocess
from urllib.parse import urlsplit

from common import config_digest


def prepare(binary, version, state, url, model, prompt, build):
    endpoint = urlsplit(url)
    if (endpoint.scheme != "http" or endpoint.hostname not in ("127.0.0.1", "::1", "localhost")
            or not endpoint.port or endpoint.username is not None or endpoint.query or endpoint.fragment):
        raise ValueError("expected a local proxy endpoint")
    exe = shutil.which(binary)
    if not exe:
        return {"status": "unavailable", "reason": "missing binary"}
    root = Path(state).resolve()
    root.mkdir(parents=True, exist_ok=True)
    env = {"PATH": os.environ["PATH"], "HOME": str(root),
           **{f"XDG_{key}_HOME": str(root / key.lower()) for key in ("CONFIG", "DATA", "STATE", "CACHE")}}
    try:
        probe = subprocess.run([exe, "--version"], cwd=root, env=env, capture_output=True,
                               timeout=10, check=True, text=True)
    except (OSError, UnicodeError, subprocess.SubprocessError):
        return {"status": "unavailable", "reason": "version probe failed"}
    if probe.stdout.strip() not in (version, f"{binary} v{version}"):
        return {"status": "unavailable", "reason": f"required version {version}"}
    base = url.rstrip("/").removesuffix("/chat/completions")
    name, config, options = build(root, env, base, model)
    path = root / name
    path.write_text(json.dumps(config), encoding="utf8")
    return {"status": "ready", "version": version, "env": env,
            "argv": [exe, *options, "--", prompt], "config_digest": config_digest(config)}


def usage(lines, extract):
    rows = [item for line in lines if line.strip() and (item := extract(json.loads(line))) is not None]
    result = {}
    for key in ("input", "cache_read", "output", "reasoning", "cost_usd"):
        values = [row[key] for row in rows]
        result[key] = sum(values) if values and None not in values else None
    result["unknown"] = [key for key, value in result.items() if value is None]
    return result
