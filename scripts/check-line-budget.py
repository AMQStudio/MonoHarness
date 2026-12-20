#!/usr/bin/env python3
"""Production line-budget checker for MonoHarness.

Counts non-empty, non-comment production lines:
- Rust: `crates/<crate>/src/**/*.rs`, excluding `tests/` directories and `#[cfg(test)]` items/blocks.
- TypeScript: `web/src/**/*.{ts,tsx}`, excluding `*.test.ts`, `*.test.tsx`, `*.spec.ts`,
  `*.spec.tsx`, `__tests__/`, and `test-utils/`.

Default mode is read-only and exits non-zero if any crate or `web/src` exceeds its budget in
`ci/line-budget.json`. Use `--update-baseline` only intentionally (with owner review).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE = ROOT / "ci" / "line-budget.json"
SCHEMA_VERSION = "1"

CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
TS_EXCLUDED_SUFFIXES = (".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx")
TS_EXCLUDED_DIRS = {"__tests__", "test-utils"}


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
    # Track inner attributes/whitespace right after #[cfg(test)]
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
        if (
            cfg_test_brace_depth is None
            and not skip_until_semi_or_brace
            and ch == "#"
        ):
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


def is_excluded_rust_path(path: Path, src_dir: Path) -> bool:
    rel_parts = path.relative_to(src_dir).parts
    return "tests" in rel_parts


def is_excluded_ts_path(path: Path, web_src: Path) -> bool:
    rel = path.relative_to(web_src)
    if any(part in TS_EXCLUDED_DIRS for part in rel.parts):
        return True
    name = path.name
    return name.endswith(TS_EXCLUDED_SUFFIXES)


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

    rust_total = sum(rust_crates.values())
    return {
        "schema_version": SCHEMA_VERSION,
        "counting_rule": (
            "non-empty non-comment production lines; Rust excludes src/**/tests/ and #[cfg(test)] "
            "items/blocks; web/src excludes *.test.ts(x), *.spec.ts(x), __tests__/, and test-utils/"
        ),
        "rust_crates": rust_crates,
        "rust_total": rust_total,
        "web_src": web_total,
        "total": rust_total + web_total,
    }


def compare_against_budget(
    actual: dict[str, object],
    budget: dict[str, object],
) -> list[str]:
    violations: list[str] = []
    actual_crates = actual["rust_crates"]
    budget_crates = budget.get("rust_crates", {})
    assert isinstance(actual_crates, dict) and isinstance(budget_crates, dict)

    for crate, count in sorted(actual_crates.items()):
        if crate not in budget_crates:
            violations.append(
                f"rust:{crate}: new crate with {count} production lines (no budget recorded)"
            )
            continue
        limit = int(budget_crates[crate])
        if count > limit:
            violations.append(
                f"rust:{crate}: {count} lines exceeds budget {limit} (+{count - limit})"
            )

    actual_web = int(actual["web_src"])
    budget_web = int(budget.get("web_src", 0))
    if actual_web > budget_web:
        violations.append(
            f"web/src: {actual_web} lines exceeds budget {budget_web} (+{actual_web - budget_web})"
        )

    return violations


def resolve_baseline_path(root: Path, baseline: Path) -> Path:
    """Return `baseline` resolved inside `root`; refuse paths outside it or non-JSON files."""
    root_dir = root.resolve()
    candidate = baseline if baseline.is_absolute() else root_dir / baseline
    resolved = candidate.resolve()
    if not resolved.is_relative_to(root_dir) or resolved.suffix != ".json":
        raise SystemExit(f"ERROR: baseline must be a .json file inside {root_dir}: {baseline}")
    return resolved


def write_baseline_atomic(path: Path, data: dict[str, object]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check production line budget per crate and web/src.")
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root directory")
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE, help="Budget JSON file")
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Explicitly overwrite the budget JSON file with current measured counts",
    )
    parser.add_argument("--json", action="store_true", help="Emit JSON output")
    args = parser.parse_args(argv)

    args.baseline = resolve_baseline_path(args.root, args.baseline)
    actual = measure_line_counts(args.root)

    if args.update_baseline:
        write_baseline_atomic(args.baseline, actual)
        if args.json:
            print(json.dumps({"updated": True, "baseline": str(args.baseline), "counts": actual}, indent=2))
        else:
            print(f"Updated line budget baseline at {args.baseline}")
            print(f"  rust_total: {actual['rust_total']}")
            print(f"  web_src:    {actual['web_src']}")
            print(f"  total:      {actual['total']}")
        return 0

    if not args.baseline.is_file():
        print(
            f"ERROR: line budget baseline not found: {args.baseline} "
            "(run with --update-baseline to record)",
            file=sys.stderr,
        )
        return 2

    budget = json.loads(args.baseline.read_text(encoding="utf-8"))
    violations = compare_against_budget(actual, budget)

    if args.json:
        print(
            json.dumps(
                {
                    "passed": not violations,
                    "violations": violations,
                    "actual": actual,
                    "budget": budget,
                },
                indent=2,
            )
        )
    else:
        print("Line budget check (production lines only):")
        actual_crates = actual["rust_crates"]
        budget_crates = budget.get("rust_crates", {})
        assert isinstance(actual_crates, dict) and isinstance(budget_crates, dict)
        for crate, count in sorted(actual_crates.items()):
            limit = budget_crates.get(crate, "—")
            delta = f" ({count - limit:+d})" if isinstance(limit, int) else ""
            print(f"  crates/{crate:<12} {count:>7} / {limit}{delta}")
        web_actual = int(actual["web_src"])
        web_limit = int(budget.get("web_src", 0))
        print(f"  {'web/src':<19} {web_actual:>7} / {web_limit} ({web_actual - web_limit:+d})")
        print(f"  {'TOTAL':<19} {actual['total']:>7} / {budget.get('total', '—')}")

    if violations:
        print("\nLine budget VIOLATIONS:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    if not args.json:
        print("Line budget PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
