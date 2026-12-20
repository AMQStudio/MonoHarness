#!/usr/bin/env python3
"""Unit tests for scripts/check-line-budget.py."""

from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "check-line-budget.py"
SPEC = importlib.util.spec_from_file_location("check_line_budget", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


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

    def test_fails_when_production_lines_increase(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_repo(root)
            baseline = root / "ci" / "line-budget.json"
            self.assertEqual(
                MOD.main(["--root", str(root), "--baseline", str(baseline), "--update-baseline"]),
                0,
            )
            self.assertTrue(baseline.is_file())
            self.assertEqual(
                MOD.main(["--root", str(root), "--baseline", str(baseline)]),
                0,
            )

            lib_rs = root / "crates" / "demo" / "src" / "lib.rs"
            lib_rs.write_text(
                lib_rs.read_text(encoding="utf-8") + "\npub fn extra() -> i32 { 42 }\n",
                encoding="utf-8",
            )
            rc = MOD.main(["--root", str(root), "--baseline", str(baseline)])
            self.assertEqual(rc, 1)

            data = json.loads(baseline.read_text(encoding="utf-8"))
            self.assertEqual(data["rust_crates"]["demo"], 3)


if __name__ == "__main__":
    unittest.main()
