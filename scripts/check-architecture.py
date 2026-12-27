#!/usr/bin/env python3
"""Enforce MonoHarness architectural invariants, abstraction boundaries, unsafe_code
confinement, and repository hygiene in CI.

Checked invariants (aligned with ARCHITECTURE.md & AGENTS.md):
1. Hourglass dependency DAG (one-way dependencies, no upward/lateral leaks, no lab in runtime).
2. `unsafe_code` confinement: only `crates/gateway/src/supervisor.rs` may use `unsafe` /
   `#[allow(unsafe_code)]`; all other crates forbid unsafe code.
3. Workspace boundary: no in-tree `plugins/` or `sdk/` directories (extracted to AMQStudio/mono-*).
4. Docs & repo hygiene: zero broken relative Markdown links in root/docs/*.md and zero
   tracked secret/OS-metadata files (`key.txt`, `.env`, `*:Zone.Identifier`).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

ALLOWED_WORKSPACE_DEPS: dict[str, set[str]] = {
    "monoharness-protocol": set(),
    "monoharness-core": {"monoharness-protocol"},
    "monoharness-store": {"monoharness-protocol", "monoharness-core"},
    "monoharness-reason": {"monoharness-protocol", "monoharness-core"},
    "monoharness-valve": {"monoharness-protocol", "monoharness-core"},
    "monoharness-workspace": {"monoharness-protocol"},
    "monoharness-script": {"monoharness-workspace"},
    "monoharness-gateway": {
        "monoharness-protocol",
        "monoharness-core",
        "monoharness-store",
        "monoharness-reason",
        "monoharness-valve",
    },
    "monoharness-cli": {
        "monoharness-protocol",
        "monoharness-core",
        "monoharness-store",
        "monoharness-reason",
        "monoharness-valve",
        "monoharness-workspace",
        "monoharness-script",
        "monoharness-gateway",
        "monoharness-conformance",
        "monoharness-web",
    },
    "monoharness-web": {
        "monoharness-protocol",
        "monoharness-core",
        "monoharness-store",
        "monoharness-reason",
        "monoharness-valve",
        "monoharness-gateway",
    },
    "monoharness-conformance": {
        "monoharness-protocol",
        "monoharness-core",
        "monoharness-store",
    },
    "monoharness-lab": {
        "monoharness-protocol",
        "monoharness-core",
        "monoharness-store",
        "monoharness-reason",
        "monoharness-valve",
        "monoharness-gateway",
    },
}

ALLOWED_UNSAFE_FILES = {
    "crates/gateway/src/supervisor.rs",
}

FORBIDDEN_UNSAFE_RE = re.compile(r"(?:(?:^\s*#\[allow\(unsafe_code\)\])|(?:\bunsafe\s*\{)|(?:\bunsafe\s+fn\b)|(?:\bunsafe\s+impl\b)|(?:\bunsafe\s+trait\b))")

DOC_FILES_TO_CHECK = [
    "README.md",
    "AGENTS.md",
    "ARCHITECTURE.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "docs/README.md",
    "docs/waist2.md",
    "docs/conformance.md",
    "docs/messaging-bodies.md",
    "docs/valve.md",
    "docs/lab-datasets.md",
]


def check_dependency_dag(errors: list[str]) -> None:
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    meta = json.loads(proc.stdout)
    ws_names = {pkg["name"] for pkg in meta["packages"]}

    for pkg in meta["packages"]:
        name = pkg["name"]
        normal_deps = {
            d["name"]
            for d in pkg["dependencies"]
            if d["name"] in ws_names and d.get("kind") is None
        }
        if name not in ALLOWED_WORKSPACE_DEPS:
            errors.append(f"[DAG] Unregistered workspace crate '{name}' — update ALLOWED_WORKSPACE_DEPS in scripts/check-architecture.py")
            continue
        forbidden = sorted(normal_deps - ALLOWED_WORKSPACE_DEPS[name])
        if forbidden:
            errors.append(
                f"[DAG] Architecture boundary violation in '{name}': forbidden workspace deps {forbidden} "
                f"(allowed: {sorted(ALLOWED_WORKSPACE_DEPS[name])})"
            )


def check_unsafe_confinement(errors: list[str]) -> None:
    for rs_file in sorted((ROOT / "crates").glob("*/src/**/*.rs")):
        rel = rs_file.relative_to(ROOT).as_posix()
        if rel in ALLOWED_UNSAFE_FILES:
            continue
        text = rs_file.read_text(encoding="utf-8", errors="ignore")
        for lineno, line in enumerate(text.splitlines(), start=1):
            stripped = line.lstrip()
            if stripped.startswith("//"):
                continue
            if FORBIDDEN_UNSAFE_RE.search(line):
                errors.append(f"[UNSAFE] Unauthorized unsafe usage at {rel}:{lineno}: {stripped}")


def check_workspace_boundaries(errors: list[str]) -> None:
    for retired in ("plugins", "sdk"):
        if (ROOT / retired).exists():
            errors.append(f"[BOUNDARY] Retired in-tree directory '{retired}/' must not be re-added (extracted to AMQStudio/mono-*)")


def check_orphan_modules(errors: list[str]) -> None:
    """Detect orphaned .rs files under crates/*/src/ not referenced by any `mod` or `#[path = ...]`."""
    mod_re = re.compile(r"\bmod\s+(?:r#)?([A-Za-z_][A-Za-z0-9_]*)\s*;")
    path_re = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')

    for crate_dir in sorted((ROOT / "crates").iterdir()):
        src_dir = crate_dir / "src"
        if not src_dir.is_dir():
            continue
        all_rs = {p.resolve() for p in src_dir.rglob("*.rs")}
        roots = [p for p in (src_dir / "lib.rs", src_dir / "main.rs") if p.exists()]
        bin_dir = src_dir / "bin"
        if bin_dir.is_dir():
            roots.extend(bin_dir.glob("*.rs"))
            roots.extend(bin_dir.glob("*/main.rs"))

        visited: set[Path] = set()
        queue: list[Path] = [r.resolve() for r in roots]

        while queue:
            cur = queue.pop()
            if cur in visited or not cur.exists():
                continue
            visited.add(cur)
            text = cur.read_text(encoding="utf-8", errors="ignore")
            # Determine directory where child modules live
            if cur.name in ("lib.rs", "main.rs", "mod.rs"):
                child_base = cur.parent
            else:
                child_base = cur.parent / cur.stem

            # Explicit #[path = "..."] references
            for pm in path_re.finditer(text):
                rel_p = pm.group(1)
                for base in (cur.parent, child_base):
                    cand = (base / rel_p).resolve()
                    if cand.exists():
                        queue.append(cand)
                        break

            # Standard `mod foo;` declarations
            for mm in mod_re.finditer(text):
                mod_name = mm.group(1)
                for cand in (
                    (child_base / f"{mod_name}.rs").resolve(),
                    (child_base / mod_name / "mod.rs").resolve(),
                    (cur.parent / f"{mod_name}.rs").resolve(),
                    (cur.parent / mod_name / "mod.rs").resolve(),
                ):
                    if cand.exists():
                        queue.append(cand)
                        break

        for orphan in sorted(all_rs - visited):
            rel = orphan.relative_to(ROOT).as_posix()
            errors.append(f"[ORPHAN] Rust file not loaded in module tree: {rel}")


def check_docs_and_hygiene(errors: list[str]) -> None:
    for rel in DOC_FILES_TO_CHECK:
        path = ROOT / rel
        if not path.exists():
            continue
        text = path.read_text(encoding="utf-8", errors="ignore")
        for match in re.finditer(r"\]\(([^)]+)\)", text):
            href = match.group(1).split("#")[0].strip()
            if not href or href.startswith(("http://", "https://", "mailto:")):
                continue
            target = (path.parent / href).resolve()
            # research/ is free-form scratch space: docs may mention it but never pin its files.
            if target.is_relative_to(ROOT / "research"):
                continue
            if not target.exists():
                errors.append(f"[DOCS] Broken relative link in {rel}: ({href})")

    proc = subprocess.run(
        ["git", "ls-files"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    for tracked in proc.stdout.splitlines():
        if tracked in ("key.txt", ".env") or tracked.endswith(":Zone.Identifier") or tracked.endswith(".pem"):
            errors.append(f"[HYGIENE] Forbidden tracked file in git: {tracked}")


FORBIDDEN_PLUGIN_IDS = frozenset({"telegram", "whatsapp", "web-search", "mono-workspace"})

PLUGIN_NEUTRALITY_ALLOWLIST = {
    "web/src/kit/ShareChatModal.tsx",
}

FORBIDDEN_CAP_PREFIXES = ("workspace.", "web_search.")
FORBIDDEN_PLUGIN_ARTIFACT_CAPS = (
    "artifact.list",
    "artifact.get",
    "artifact.write",
    "artifact.rename",
    "artifact.delete",
    "artifact.preview_info",
)
FORBIDDEN_PLACE_PREFIXES = ("telegram:", "wa:", "whatsapp:")


def _is_test_path(rel: str) -> bool:
    return (
        "/tests/" in rel
        or rel.endswith((".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx"))
        or rel.startswith("web/src/test-utils/")
    )


def _strip_rust_cfg_test(text: str) -> list[tuple[int, str]]:
    """Returns (1-based lineno, line) excluding trailing `#[cfg(test)]` module."""
    lines = text.splitlines()
    out: list[tuple[int, str]] = []
    for idx, line in enumerate(lines, start=1):
        stripped = line.strip()
        if stripped == "#[cfg(test)]":
            break
        if stripped.startswith("//") or stripped.startswith("/*") or stripped.startswith("*"):
            continue
        out.append((idx, line))
    return out


def check_plugin_neutrality(errors: list[str], root: Path = ROOT) -> None:
    plugin_ids = set(FORBIDDEN_PLUGIN_IDS)
    patterns: list[tuple[str, re.Pattern[str]]] = [
        ("plugin capability", re.compile(r'["\'](?:workspace|web_search)\.[a-z0-9_]+["\']')),
        (
            "plugin artifact capability",
            re.compile(r'["\'](?:' + "|".join(re.escape(c) for c in FORBIDDEN_PLUGIN_ARTIFACT_CAPS) + r')["\']'),
        ),
        (
            "channel place prefix",
            re.compile(r'["\'](?:' + "|".join(re.escape(p) for p in FORBIDDEN_PLACE_PREFIXES) + r')'),
        ),
    ]
    if plugin_ids:
        id_alt = "|".join(re.escape(pid) for pid in sorted(plugin_ids))
        patterns.append(("official plugin id", re.compile(rf'["\'](?:{id_alt})["\']')))

    # Catch plugin ids inside regex literals (e.g. `/^(plugin-|mono-)?workspace$/`).
    regex_terms = sorted(plugin_ids | {p.rstrip(".") for p in FORBIDDEN_CAP_PREFIXES})
    regex_literal_re = re.compile(r'(?:^|[\s(=,\[!?:;&|])/(?!/)((?:\\.|[^/\\\r\n])+)/[gimsuyd]*')
    regex_term_re = re.compile(r'(?:^|[^A-Za-z0-9_])(?:' + "|".join(re.escape(t) for t in regex_terms) + r')(?:$|[^A-Za-z0-9_])')

    scan_roots = [
        *(root / "crates" / c / "src" for c in ("protocol", "core", "store", "reason", "valve", "gateway", "web", "cli")),
        root / "web" / "src",
    ]
    for base in scan_roots:
        if not base.exists():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file() or path.suffix not in (".rs", ".ts", ".tsx"):
                continue
            rel = path.relative_to(root).as_posix()
            if rel in PLUGIN_NEUTRALITY_ALLOWLIST or _is_test_path(rel):
                continue
            raw = path.read_text(encoding="utf-8", errors="ignore")
            rows = _strip_rust_cfg_test(raw) if path.suffix == ".rs" else list(enumerate(raw.splitlines(), start=1))
            for lineno, line in rows:
                for label, pat in patterns:
                    m = pat.search(line)
                    if m:
                        errors.append(
                            f"[NEUTRALITY] {rel}:{lineno} mentions {label} {m.group(0)}"
                        )
                if path.suffix in (".ts", ".tsx"):
                    for rm in regex_literal_re.finditer(line):
                        tm = regex_term_re.search(rm.group(1))
                        if tm:
                            errors.append(
                                f"[NEUTRALITY] {rel}:{lineno} mentions plugin id in regex literal /{rm.group(1)}/"
                            )


KIT_RELATIVE_IMPORT_RE = re.compile(r'from "(\.[^"]*)"')
KIT_SOURCE_SUFFIXES = (".ts", ".tsx", "/index.ts", "/index.tsx")


def check_kit_shims(errors: list[str], root: Path = ROOT) -> None:
    """Every `kit/` shim import and `kit/package.json` export must resolve to a file."""
    kit = root / "kit"
    if not kit.is_dir():
        return
    for path in sorted(kit.rglob("*.ts*")):
        if "node_modules" in path.parts:
            continue
        for spec in KIT_RELATIVE_IMPORT_RE.findall(path.read_text(encoding="utf-8")):
            target = (path.parent / spec).resolve()
            if not any(Path(f"{target}{suffix}").is_file() for suffix in KIT_SOURCE_SUFFIXES):
                errors.append(f"{path.relative_to(root)}: import '{spec}' does not resolve")
    package = kit / "package.json"
    if package.is_file():
        exports = json.loads(package.read_text(encoding="utf-8")).get("exports", {})
        for name, entry in exports.items():
            targets = entry.values() if isinstance(entry, dict) else [entry]
            for target in targets:
                if isinstance(target, str) and not (kit / target).is_file():
                    errors.append(f"kit/package.json: export '{name}' points to missing {target}")


def main() -> int:
    errors: list[str] = []
    check_dependency_dag(errors)
    check_unsafe_confinement(errors)
    check_workspace_boundaries(errors)
    check_orphan_modules(errors)
    check_docs_and_hygiene(errors)
    check_plugin_neutrality(errors)
    check_kit_shims(errors)

    if errors:
        print("Architecture & Hygiene Guard FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print("Architecture & Hygiene Guard PASSED:")
    print(f"  - Hourglass DAG verified across {len(ALLOWED_WORKSPACE_DEPS)} workspace crates")
    print(f"  - unsafe_code confinement verified (allowed: {sorted(ALLOWED_UNSAFE_FILES)})")
    print("  - Workspace boundaries verified (no in-tree plugins/ or sdk/)")
    print("  - Orphan Rust module check verified across all 10 crates")
    print(f"  - Docs relative links & git hygiene verified across {len(DOC_FILES_TO_CHECK)} docs")
    print("  - Plugin neutrality verified across runtime crates and web/src")
    print("  - kit shims and package exports resolve")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
