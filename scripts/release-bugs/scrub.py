#!/usr/bin/env python3
"""Cleaning and safety guard for recorded model transcripts (stdlib only)."""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Any

ALLOWED_PHONE_RE = re.compile(r"^628110000\d{3}$")
FORBIDDEN_HEADERS = frozenset({
    "authorization", "proxy-authorization", "cookie", "set-cookie",
    "x-api-key", "api-key", "x-auth-token", "x-goog-api-key",
})
ALLOWED_HEADERS = frozenset({"x-mono-purpose", "content-type"})

SECRET_PATTERNS = (
    ("openai_sk_key", re.compile(r"\bsk-[A-Za-z0-9_-]{16,}")),
    ("bearer_token", re.compile(r"(?i)\bbearer\s+[A-Za-z0-9._-]{16,}")),
    ("github_token", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}")),
    ("google_api_key", re.compile(r"\bAIza[A-Za-z0-9_-]{20,}")),
    ("slack_token", re.compile(r"\bxox[baprs]-[A-Za-z0-9-]{10,}")),
    ("aws_access_key", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("palepale_env_name", re.compile(r"(?i)\bpalepale_api_key\b")),
    ("boot_token", re.compile(r"\?t=[A-Za-z0-9_-]{16,}")),
)
HOME_PATH_PATTERNS = (
    ("unix_home_path", re.compile(r"/home/[A-Za-z0-9._-]+")),
    ("macos_home_path", re.compile(r"/Users/[A-Za-z0-9._-]+")),
    ("root_home_path", re.compile(r"/root/[A-Za-z0-9._-]+")),
    ("windows_home_path", re.compile(r"[A-Za-z]:\\Users\\[A-Za-z0-9._-]+")),
)
PHONE_PATTERNS = (
    re.compile(r"(?<!\d)(?:\+?62|0)8[1-9]\d{6,12}(?!\d)"),
    re.compile(r"(?<!\d)\+[1-9]\d{8,14}(?!\d)"),
)
TEMP_HOME_RE = re.compile(r"/tmp/mono-rbug-[A-Za-z0-9._-]+")


def _is_allowed_phone(raw: str) -> bool:
    digits = re.sub(r"\D", "", raw)
    if digits.startswith("08"):
        digits = "62" + digits[1:]
    return bool(ALLOWED_PHONE_RE.match(digits))


def scrub_text(text: str, *, extra_secrets: tuple[str, ...] = ()) -> str:
    out = text
    for secret in extra_secrets:
        if secret and len(secret) >= 6:
            out = out.replace(secret, "<REDACTED_KEY>")
    for label, pat in SECRET_PATTERNS:
        out = pat.sub("?t=<REDACTED_TOKEN>" if label == "boot_token" else "<REDACTED_KEY>", out)
    for _, pat in HOME_PATH_PATTERNS:
        out = pat.sub("<HOME>", out)
    out = TEMP_HOME_RE.sub("<TMP>", out)
    for pat in PHONE_PATTERNS:
        out = pat.sub(lambda m: m.group(0) if _is_allowed_phone(m.group(0)) else "<REDACTED_PHONE>", out)
    return out


def scrub_obj(obj: Any, *, extra_secrets: tuple[str, ...] = ()) -> Any:
    if isinstance(obj, str):
        return scrub_text(obj, extra_secrets=extra_secrets)
    if isinstance(obj, list):
        return [scrub_obj(i, extra_secrets=extra_secrets) for i in obj]
    if isinstance(obj, dict):
        out: dict[str, Any] = {}
        for k, v in obj.items():
            kl = k.lower() if isinstance(k, str) else ""
            if kl in FORBIDDEN_HEADERS:
                continue
            if kl in ("headers", "req_headers", "res_headers") and isinstance(v, dict):
                out[k] = {hk: scrub_text(str(hv), extra_secrets=extra_secrets) for hk, hv in v.items() if hk.lower() in ALLOWED_HEADERS}
            else:
                out[k] = scrub_obj(v, extra_secrets=extra_secrets)
        return out
    return obj


def find_violations(obj: Any, *, path: str = "$") -> list[str]:
    issues: list[str] = []
    if isinstance(obj, str):
        for label, pat in (*SECRET_PATTERNS, *HOME_PATH_PATTERNS):
            if pat.search(obj):
                issues.append(f"{path}: {label}")
        for pat in PHONE_PATTERNS:
            for m in pat.finditer(obj):
                if not _is_allowed_phone(m.group(0)):
                    issues.append(f"{path}: non-invented phone ({m.group(0)[:6]}...)")
    elif isinstance(obj, list):
        for i, item in enumerate(obj):
            issues.extend(find_violations(item, path=f"{path}[{i}]"))
    elif isinstance(obj, dict):
        for k, v in obj.items():
            if isinstance(k, str) and k.lower() in FORBIDDEN_HEADERS:
                issues.append(f"{path}.{k}: forbidden header")
            issues.extend(find_violations(v, path=f"{path}.{k}"))
    return issues


def check_recording(target: Path | dict[str, Any]) -> None:
    data = json.loads(target.read_text("utf-8")) if isinstance(target, Path) else target
    label = target.name if isinstance(target, Path) else str(data.get("story") or "<memory>")
    issues = find_violations(data)
    if issues:
        raise ValueError(f"recording guard rejected {label} ({len(issues)} issue(s)):\n  - " + "\n  - ".join(issues[:12]))


def check_recordings_dir(recordings_dir: Path) -> list[str]:
    if not recordings_dir.is_dir():
        return []
    paths = sorted(recordings_dir.glob("*.json"))
    for p in paths:
        check_recording(p)
    return [p.name for p in paths]


def run_self_test() -> None:
    check_recording({"story": "clean", "entries": [{"note": "628110000201 and <HOME>/work"}]})
    planted = [
        {"story": "p1", "text": "sk-1234567890abcdef123456"},
        {"story": "p2", "text": "Bearer abcdefghijklmnopqrstuvwx"},
        {"story": "p3", "text": "081234567890"},
        {"story": "p4", "text": "+6281298765432"},
        {"story": "p5", "text": "/home/alice/secrets.txt"},
        {"story": "p6", "text": r"C:\Users\alice\file.txt"},
        {"story": "p7", "headers": {"Authorization": "token"}},
    ]
    for case in planted:
        try:
            check_recording(case)
        except ValueError:
            continue
        raise AssertionError(f"guard failed to reject {case['story']}")
    cleaned = scrub_obj({
        "headers": {"Authorization": "Bearer secret12345678901234", "x-mono-purpose": "group-weigh;v=2"},
        "text": "sk-1234567890abcdef123456 081234567890 628110000201 /home/alice/app",
    })
    check_recording(cleaned)
    assert cleaned["headers"] == {"x-mono-purpose": "group-weigh;v=2"}
    assert "628110000201" in cleaned["text"] and "alice" not in cleaned["text"] and "081234567890" not in cleaned["text"]


def main() -> int:
    if "--self-test" in sys.argv:
        run_self_test()
        print("scrub guard self-test: PASS (7/7 planted cases rejected, scrub cleans cleanly)")
        return 0
    targets = [Path(a) for a in sys.argv[1:] if not a.startswith("-")]
    if not targets:
        return 2
    for t in targets:
        print(f"OK: {len(check_recordings_dir(t))} recording(s)" if t.is_dir() else (check_recording(t) or f"OK: {t}"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
