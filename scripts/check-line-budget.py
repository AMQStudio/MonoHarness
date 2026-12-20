#!/usr/bin/env python3
"""Production line-count report for MonoHarness.

Counts non-empty, non-comment production lines:
- Rust: `crates/<crate>/src/**/*.rs`, excluding `tests/` directories and `#[cfg(test)]` items/blocks.
- TypeScript: `web/src/**/*.{ts,tsx}`, excluding `*.test.ts`, `*.test.tsx`, `*.spec.ts`,
  `*.spec.tsx`, `__tests__/`, and `test-utils/`.

Reports per-crate and `web/src` counts plus the delta against `git merge-base HEAD origin/main`
(falling back to `main`, then to no delta) by reading base file contents directly from git without
checking out another branch. Always exits 0 unless a real runtime error occurs.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_VERSION = "1"
BASE_REFS = ("origin/main", "main")
COMMIT_SHA_RE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")

CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
TS_EXCLUDED_SUFFIXES = (".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx")
TS_EXCLUDED_DIRS = {"__tests__", "test-utils"}
COUNTING_RULE = (
    "non-empty non-comment production lines; Rust excludes src/**/tests/ and #[cfg(test)] "
    "items/blocks; web/src excludes *.test.ts(x), *.spec.ts(x), __tests__/, and test-utils/"
)


def strip_rust_comments_and_cfg_test(source: str) -> list[str]:
    """Return non-empty, non-comment Rust production code lines with `#[cfg(test)]` items removed."""
    n = len(source)
    i = 0
    out_chars: list[str] = []

    in_block_comment = 0
    in_cfg_test_attr = False
    cfg_test_pending = False
    cfg_test_brace_depth: int | None = None
    brace_depth = 0
    skip_until_semi_or_brace = False

    def emit(ch: str) -> None:
        if not in_cfg_test_attr and cfg_test_brace_depth is None and not skip_until_semi_or_brace:
            out_chars.append(ch)
        elif ch == "\n":
            out_chars.append("\n")

    while i < n:
        ch = source[i]
        nxt = source[i + 1] if i + 1 < n else ""

        # Block comments (nested in Rust)
        if in_block_comment > 0:
            if ch == "/" and nxt == "*":
                in_block_comment += 1
                i += 2
                continue
            if ch == "*" and nxt == "/":
                in_block_comment -= 1
                i += 2
                continue
            if ch == "\n":
                out_chars.append("\n")
            i += 1
            continue

        # Line comment
        if ch == "/" and nxt == "/":
            while i < n and source[i] != "\n":
                i += 1
            continue

        # Block comment start
        if ch == "/" and nxt == "*":
            in_block_comment = 1
            i += 2
            continue

        # Raw string literal: r#"..."# or br#"..."#
        if (ch == "r" or (ch == "b" and nxt == "r")) and (
            i == 0 or not (source[i - 1].isalnum() or source[i - 1] == "_")
        ):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                j += 1
                end_marker = '"' + ("#" * hashes)
                end_pos = source.find(end_marker, j)
                if end_pos == -1:
                    chunk = source[i:]
                    for c in chunk:
                        emit(c)
                    break
                chunk = source[i : end_pos + len(end_marker)]
                for c in chunk:
                    emit(c)
                i = end_pos + len(end_marker)
                continue

        # Normal string literal
        if ch == '"':
            emit(ch)
            i += 1
            while i < n:
                c = source[i]
                emit(c)
                if c == "\\" and i + 1 < n:
                    emit(source[i + 1])
                    i += 2
                    continue
                i += 1
                if c == '"':
                    break
            continue

        # Char literal (avoid confusing Rust lifetimes like 'a)
        if ch == "'":
            if i + 2 < n and source[i + 1] == "\\":
                end = source.find("'", i + 2)
                if end != -1 and end - i <= 12:
                    for c in source[i : end + 1]:
                        emit(c)
                    i = end + 1
                    continue
            elif i + 2 < n and source[i + 2] == "'" and source[i + 1] != "\n":
                for c in source[i : i + 3]:
                    emit(c)
                i += 3
                continue

        # Detect #[cfg(test)] outside an already-skipped cfg(test) block
        if cfg_test_brace_depth is None and not skip_until_semi_or_brace and ch == "#":
            m = CFG_TEST_RE.match(source, i)
            if m:
                cfg_test_pending = True
                for c in source[i : m.end()]:
                    if c == "\n":
                        out_chars.append("\n")
                i = m.end()
                continue

        if cfg_test_pending:
            if ch.isspace():
                if ch == "\n":
                    out_chars.append("\n")
                i += 1
                continue
            # Allow stacked attributes like #[allow(...)] right before the item
            if ch == "#" and nxt == "[":
                depth = 1
                i += 2
                while i < n and depth > 0:
                    if source[i] == "[":
                        depth += 1
                    elif source[i] == "]":
                        depth -= 1
                    elif source[i] == "\n":
                        out_chars.append("\n")
                    i += 1
                continue
            cfg_test_pending = False
            skip_until_semi_or_brace = True

        if ch == "{":
            if skip_until_semi_or_brace:
                skip_until_semi_or_brace = False
                cfg_test_brace_depth = brace_depth + 1
            brace_depth += 1
            emit(ch)
            i += 1
            continue

        if ch == "}":
            if cfg_test_brace_depth is not None and brace_depth == cfg_test_brace_depth:
                cfg_test_brace_depth = None
                brace_depth = max(0, brace_depth - 1)
                i += 1
                continue
            brace_depth = max(0, brace_depth - 1)
            emit(ch)
            i += 1
            continue

        if ch == ";" and skip_until_semi_or_brace:
            skip_until_semi_or_brace = False
            i += 1
            continue

        emit(ch)
        i += 1

    return [line for line in "".join(out_chars).splitlines() if line.strip()]


def strip_ts_comments(source: str) -> list[str]:
    """Return non-empty, non-comment TypeScript/TSX lines."""
    n = len(source)
    i = 0
    out_chars: list[str] = []
    in_block_comment = False

    while i < n:
        ch = source[i]
        nxt = source[i + 1] if i + 1 < n else ""

        if in_block_comment:
            if ch == "*" and nxt == "/":
                in_block_comment = False
                i += 2
                continue
            if ch == "\n":
                out_chars.append("\n")
            i += 1
            continue

        if ch == "/" and nxt == "/":
            while i < n and source[i] != "\n":
                i += 1
            continue

        if ch == "/" and nxt == "*":
            in_block_comment = True
            i += 2
            continue

        if ch in ('"', "'", "`"):
            quote = ch
            out_chars.append(ch)
            i += 1
            while i < n:
                c = source[i]
                out_chars.append(c)
                if c == "\\" and i + 1 < n:
                    out_chars.append(source[i + 1])
                    i += 2
                    continue
                i += 1
                if c == quote:
                    break
            continue

        out_chars.append(ch)
        i += 1

    return [line for line in "".join(out_chars).splitlines() if line.strip()]


def is_excluded_rust_rel_path(rel_path: PurePosixPath) -> bool:
    return "tests" in rel_path.parts


def is_excluded_ts_rel_path(rel_path: PurePosixPath) -> bool:
    if any(part in TS_EXCLUDED_DIRS for part in rel_path.parts):
        return True
    return rel_path.name.endswith(TS_EXCLUDED_SUFFIXES)


def is_excluded_rust_path(path: Path, src_dir: Path) -> bool:
    return is_excluded_rust_rel_path(PurePosixPath(path.relative_to(src_dir).as_posix()))


def is_excluded_ts_path(path: Path, web_src: Path) -> bool:
    return is_excluded_ts_rel_path(PurePosixPath(path.relative_to(web_src).as_posix()))


def _build_counts_payload(rust_crates: dict[str, int], web_total: int) -> dict[str, object]:
    rust_total = sum(rust_crates.values())
    return {
        "schema_version": SCHEMA_VERSION,
        "counting_rule": COUNTING_RULE,
        "rust_crates": dict(sorted(rust_crates.items())),
        "rust_total": rust_total,
        "web_src": web_total,
        "total": rust_total + web_total,
    }


def measure_line_counts(root: Path) -> dict[str, object]:
    rust_crates: dict[str, int] = {}
    crates_dir = root / "crates"
    if crates_dir.is_dir():
        for crate_dir in sorted(p for p in crates_dir.iterdir() if p.is_dir()):
            src_dir = crate_dir / "src"
            if not src_dir.is_dir():
                continue
            total = 0
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_excluded_rust_path(rs_file, src_dir):
                    continue
                text = rs_file.read_text(encoding="utf-8", errors="ignore")
                total += len(strip_rust_comments_and_cfg_test(text))
            rust_crates[crate_dir.name] = total

    web_total = 0
    web_src = root / "web" / "src"
    if web_src.is_dir():
        for ext in ("*.ts", "*.tsx"):
            for ts_file in sorted(web_src.rglob(ext)):
                if is_excluded_ts_path(ts_file, web_src):
                    continue
                text = ts_file.read_text(encoding="utf-8", errors="ignore")
                web_total += len(strip_ts_comments(text))

    return _build_counts_payload(rust_crates, web_total)


def resolve_base_commit(root: Path) -> tuple[str, str] | None:
    """Return `(ref_name, merge_base_sha)` for `origin/main` or `main`, or `None`."""
    for ref in BASE_REFS:
        proc = subprocess.run(
            ["git", "merge-base", "HEAD", ref],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0:
            sha = proc.stdout.strip()
            if COMMIT_SHA_RE.fullmatch(sha):
                return ref, sha
    return None


def _classify_repo_path(path_str: str) -> tuple[str, str] | None:
    """Return `('rust', crate_name)` or `('web', '')` if the repo path is counted."""
    rel = PurePosixPath(path_str)
    parts = rel.parts
    if len(parts) >= 4 and parts[0] == "crates" and parts[2] == "src" and rel.suffix == ".rs":
        sub_rel = PurePosixPath(*parts[3:])
        if not is_excluded_rust_rel_path(sub_rel):
            return ("rust", parts[1])
    if len(parts) >= 3 and parts[0] == "web" and parts[1] == "src" and rel.suffix in (".ts", ".tsx"):
        sub_rel = PurePosixPath(*parts[2:])
        if not is_excluded_ts_rel_path(sub_rel):
            return ("web", "")
    return None


def _read_git_blobs(root: Path, commit: str, paths: list[str]) -> dict[str, str]:
    if not paths:
        return {}
    specs = "".join(f"{commit}:{p}\n" for p in paths).encode("utf-8")
    proc = subprocess.run(
        ["git", "cat-file", "--batch"],
        cwd=root,
        input=specs,
        capture_output=True,
        check=True,
    )
    data = proc.stdout
    pos = 0
    contents: dict[str, str] = {}
    for p in paths:
        nl = data.index(b"\n", pos)
        header = data[pos:nl].decode("utf-8", errors="replace").split()
        pos = nl + 1
        if len(header) >= 2 and header[1] == "missing":
            continue
        size = int(header[2])
        blob = data[pos : pos + size]
        pos += size + 1  # trailing newline emitted by cat-file --batch
        contents[p] = blob.decode("utf-8", errors="ignore")
    return contents


def measure_line_counts_at_commit(root: Path, commit: str) -> dict[str, object]:
    if not COMMIT_SHA_RE.fullmatch(commit):
        raise ValueError(f"not a commit sha: {commit!r}")
    proc = subprocess.run(
        ["git", "ls-tree", "-r", "--name-only", commit, "--", "crates", "web/src"],
        cwd=root,
        capture_output=True,
        text=True,
        check=True,
    )
    targets: list[tuple[str, str, str]] = []
    for raw_path in proc.stdout.splitlines():
        if not raw_path:
            continue
        kind_info = _classify_repo_path(raw_path)
        if kind_info is not None:
            targets.append((raw_path, kind_info[0], kind_info[1]))

    blobs = _read_git_blobs(root, commit, [p for p, _, _ in targets])
    rust_crates: dict[str, int] = {}
    web_total = 0
    for path_str, kind, crate in targets:
        text = blobs.get(path_str)
        if text is None:
            continue
        if kind == "rust":
            rust_crates[crate] = rust_crates.get(crate, 0) + len(strip_rust_comments_and_cfg_test(text))
        else:
            web_total += len(strip_ts_comments(text))

    return _build_counts_payload(rust_crates, web_total)


def compute_delta(actual: dict[str, object], base: dict[str, object]) -> dict[str, object]:
    actual_crates = actual["rust_crates"]
    base_crates = base["rust_crates"]
    assert isinstance(actual_crates, dict) and isinstance(base_crates, dict)

    all_crates = sorted(set(actual_crates) | set(base_crates))
    crate_deltas = {
        crate: int(actual_crates.get(crate, 0)) - int(base_crates.get(crate, 0))
        for crate in all_crates
    }
    return {
        "rust_crates": crate_deltas,
        "rust_total": int(actual["rust_total"]) - int(base["rust_total"]),
        "web_src": int(actual["web_src"]) - int(base["web_src"]),
        "total": int(actual["total"]) - int(base["total"]),
    }


def _print_text_report(
    actual: dict[str, object],
    base_ref: str | None,
    base_commit: str | None,
    base_counts: dict[str, object] | None,
    delta: dict[str, object] | None,
) -> None:
    if base_ref and base_commit and delta is not None and base_counts is not None:
        print(f"Line count report (production lines only, delta vs {base_ref} @ {base_commit[:8]}):")
        actual_crates = actual["rust_crates"]
        base_crates = base_counts["rust_crates"]
        crate_deltas = delta["rust_crates"]
        assert isinstance(actual_crates, dict) and isinstance(base_crates, dict) and isinstance(crate_deltas, dict)
        for crate in sorted(set(actual_crates) | set(base_crates)):
            count = int(actual_crates.get(crate, 0))
            diff = int(crate_deltas[crate])
            tag = " (new)" if crate not in base_crates else f" ({diff:+d})"
            print(f"  crates/{crate:<12} {count:>7}{tag}")
        print(f"  {'web/src':<19} {int(actual['web_src']):>7} ({int(delta['web_src']):+d})")
        print(f"  {'TOTAL':<19} {int(actual['total']):>7} ({int(delta['total']):+d})")
    else:
        print("Line count report (production lines only, no base ref available):")
        actual_crates = actual["rust_crates"]
        assert isinstance(actual_crates, dict)
        for crate, count in sorted(actual_crates.items()):
            print(f"  crates/{crate:<12} {count:>7}")
        print(f"  {'web/src':<19} {int(actual['web_src']):>7}")
        print(f"  {'TOTAL':<19} {int(actual['total']):>7}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Report production line counts per crate and web/src (non-blocking)."
    )
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root directory")
    parser.add_argument("--json", action="store_true", help="Emit JSON output")
    args = parser.parse_args(argv)

    if not args.root.is_dir():
        print(f"ERROR: root directory not found: {args.root}", file=sys.stderr)
        return 2

    actual = measure_line_counts(args.root)
    base_info = resolve_base_commit(args.root)
    base_ref: str | None = None
    base_commit: str | None = None
    base_counts: dict[str, object] | None = None
    delta: dict[str, object] | None = None

    if base_info is not None:
        base_ref, base_commit = base_info
        base_counts = measure_line_counts_at_commit(args.root, base_commit)
        delta = compute_delta(actual, base_counts)

    if args.json:
        print(
            json.dumps(
                {
                    "counts": actual,
                    "base_ref": base_ref,
                    "base_commit": base_commit,
                    "base_counts": base_counts,
                    "delta": delta,
                },
                indent=2,
            )
        )
    else:
        _print_text_report(actual, base_ref, base_commit, base_counts, delta)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
