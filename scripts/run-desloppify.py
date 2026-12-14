#!/usr/bin/env python3
"""Run Desloppify CLI with memoized Rust production-file indexing.

Workaround for an upstream performance regression in desloppify==1.0 where
`desloppify.languages.rust.test_coverage.resolve_import_spec` omits
`production_index`, causing `_candidate_matches` to rebuild the entire
production-file `Path.resolve()` index on every `use` candidate check.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any


def _install_rust_index_cache() -> None:
    try:
        from desloppify.languages.rust import support as rust_support
    except ImportError:
        return

    original = getattr(rust_support, "build_production_file_index", None)
    if not callable(original):
        return

    by_frozen: dict[tuple[frozenset[str], Path | None], Any] = {}
    last_set: set[str] | None = None
    last_len = -1
    last_root: Path | None = None
    last_index: Any = None

    def cached_build_production_file_index(
        production_files: set[str],
        *,
        project_root: Path | None = None,
    ) -> Any:
        nonlocal last_set, last_len, last_root, last_index
        if (
            production_files is last_set
            and len(production_files) == last_len
            and project_root == last_root
        ):
            return last_index

        key = (frozenset(production_files), project_root)
        result = by_frozen.get(key)
        if result is None:
            result = original(production_files, project_root=project_root)
            by_frozen[key] = result

        last_set = production_files
        last_len = len(production_files)
        last_root = project_root
        last_index = result
        return result

    rust_support.build_production_file_index = cached_build_production_file_index


def main() -> int:
    _install_rust_index_cache()
    from desloppify.cli import main as desloppify_main

    return int(desloppify_main() or 0)


if __name__ == "__main__":
    raise SystemExit(main())
