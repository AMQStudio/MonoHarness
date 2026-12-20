#!/usr/bin/env python3
"""Unit tests for scripts/check-line-budget.py."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "check-line-budget.py"
SPEC = importlib.util.spec_from_file_location("check_line_budget", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def _git(root: Path, *args: str) -> str:
    proc = subprocess.run(
        ["git", "-C", str(root), *args],
        capture_output=True,
        text=True,
        check=True,
    )
    return proc.stdout.strip()


class LineBudgetTests(unittest.TestCase):
    def _create_repo(self, root: Path) -> None:
        rs_dir = root / "crates" / "demo" / "src"
        rs_dir.mkdir(parents=True)
        (rs_dir / "lib.rs").write_text(
            """// module doc
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn works() {
        let brace = "{";
        assert_eq!(brace, "{");
        assert_eq!(add(1, 2), 3);
    }
}
""",
            encoding="utf-8",
        )
        tests_dir = rs_dir / "tests"
        tests_dir.mkdir()
        (tests_dir / "extra.rs").write_text("pub fn ignored() {}\n", encoding="utf-8")

        web_src = root / "web" / "src"
        web_src.mkdir(parents=True)
        (web_src / "app.ts").write_text(
            """// comment
export const x = 1;
/* block
comment */
export const y = 2;
""",
            encoding="utf-8",
        )
        (web_src / "app.test.ts").write_text("export const ignoredTest = 1;\n", encoding="utf-8")
        (web_src / "app.spec.tsx").write_text("export const ignoredSpec = 1;\n", encoding="utf-8")
        test_utils = web_src / "test-utils"
        test_utils.mkdir()
        (test_utils / "mock.ts").write_text("export const ignoredUtil = 1;\n", encoding="utf-8")
        dunder_tests = web_src / "__tests__"
        dunder_tests.mkdir()
        (dunder_tests / "helper.ts").write_text("export const ignoredDir = 1;\n", encoding="utf-8")

    def _init_git_main(self, root: Path) -> str:
        _git(root, "init", "-b", "main")
        _git(root, "config", "user.name", "Test User")
        _git(root, "config", "user.email", "test@example.com")
        _git(root, "add", "-A")
        _git(root, "commit", "-m", "initial")
        return _git(root, "rev-parse", "HEAD")

    def _run_json(self, root: Path) -> tuple[int, dict[str, object]]:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = MOD.main(["--root", str(root), "--json"])
        return rc, json.loads(buf.getvalue())

    def test_excludes_cfg_test_and_test_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_repo(root)
            counts = MOD.measure_line_counts(root)
            self.assertEqual(counts["rust_crates"], {"demo": 3})
            self.assertEqual(counts["web_src"], 2)

            # Growing #[cfg(test)] and *.test.ts must NOT change production counts.
            lib_rs = root / "crates" / "demo" / "src" / "lib.rs"
            lib_rs.write_text(
                lib_rs.read_text(encoding="utf-8").replace(
                    "assert_eq!(add(1, 2), 3);",
                    "assert_eq!(add(1, 2), 3);\n        assert_eq!(add(2, 2), 4);\n        assert_eq!(add(3, 3), 6);",
                ),
                encoding="utf-8",
            )
            (root / "web" / "src" / "app.test.ts").write_text(
                "export const ignored1 = 1;\nexport const ignored2 = 2;\n",
                encoding="utf-8",
            )
            after = MOD.measure_line_counts(root)
            self.assertEqual(after["rust_crates"], {"demo": 3})
            self.assertEqual(after["web_src"], 2)

    def test_reports_no_delta_without_git(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_repo(root)
            rc, payload = self._run_json(root)
            self.assertEqual(rc, 0)
            self.assertIsNone(payload["base_ref"])
            self.assertIsNone(payload["base_commit"])
            self.assertIsNone(payload["delta"])
            self.assertEqual(payload["counts"]["rust_crates"], {"demo": 3})
            self.assertEqual(payload["counts"]["web_src"], 2)

    def test_reports_delta_against_main_and_exits_zero_on_increase(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_repo(root)
            base_sha = self._init_git_main(root)
            _git(root, "checkout", "-b", "feature")

            lib_rs = root / "crates" / "demo" / "src" / "lib.rs"
            lib_rs.write_text(
                lib_rs.read_text(encoding="utf-8") + "\npub fn extra() -> i32 { 42 }\n",
                encoding="utf-8",
            )
            app_ts = root / "web" / "src" / "app.ts"
            app_ts.write_text(
                app_ts.read_text(encoding="utf-8") + "export const z = 3;\n",
                encoding="utf-8",
            )

            rc, payload = self._run_json(root)
            self.assertEqual(rc, 0)
            self.assertEqual(payload["base_ref"], "main")
            self.assertEqual(payload["base_commit"], base_sha)
            self.assertEqual(payload["counts"]["rust_crates"], {"demo": 4})
            self.assertEqual(payload["counts"]["web_src"], 3)
            self.assertEqual(payload["delta"]["rust_crates"], {"demo": 1})
            self.assertEqual(payload["delta"]["web_src"], 1)
            self.assertEqual(payload["delta"]["total"], 2)
            # Must not switch branches.
            self.assertEqual(_git(root, "rev-parse", "--abbrev-ref", "HEAD"), "feature")

    def test_prefers_origin_main_over_main(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_repo(root)
            first_sha = self._init_git_main(root)
            _git(root, "update-ref", "refs/remotes/origin/main", first_sha)

            # Advance local main past origin/main.
            lib_rs = root / "crates" / "demo" / "src" / "lib.rs"
            lib_rs.write_text(
                lib_rs.read_text(encoding="utf-8") + "\npub fn second() -> i32 { 1 }\n",
                encoding="utf-8",
            )
            _git(root, "add", "-A")
            _git(root, "commit", "-m", "advance main")

            rc, payload = self._run_json(root)
            self.assertEqual(rc, 0)
            self.assertEqual(payload["base_ref"], "origin/main")
            self.assertEqual(payload["base_commit"], first_sha)
            self.assertEqual(payload["delta"]["rust_crates"], {"demo": 1})


if __name__ == "__main__":
    unittest.main()
