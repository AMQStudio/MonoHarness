"""Unit tests for the plugin neutrality guard in scripts/check-architecture.py."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).with_name("check-architecture.py")
SPEC = importlib.util.spec_from_file_location("check_architecture", SCRIPT_PATH)
assert SPEC and SPEC.loader
check_arch = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check_arch)


class TestPluginNeutrality(unittest.TestCase):
    def _make_tree(self, tmp: Path, rel_files: dict[str, str], plugin_ids: list[str] | None = None) -> None:
        catalog = tmp / "crates/gateway/src/official-catalog.json"
        catalog.parent.mkdir(parents=True, exist_ok=True)
        entries = [{"id": pid} for pid in (plugin_ids or ["telegram", "whatsapp"])]
        catalog.write_text(json.dumps({"entries": entries}), encoding="utf-8")
        for rel, content in rel_files.items():
            path = tmp / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    def test_rejects_plugin_capability_in_kernel_src(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_tree(
                root,
                {"crates/core/src/example.rs": 'pub fn f(cap: &str) -> bool { cap == "workspace.run" }\n'},
            )
            errors: list[str] = []
            check_arch.check_plugin_neutrality(errors, root)
            self.assertEqual(len(errors), 1)
            self.assertIn("crates/core/src/example.rs:1", errors[0])
            self.assertIn("workspace.run", errors[0])

    def test_rejects_official_plugin_id_and_channel_prefix(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_tree(
                root,
                {
                    "crates/gateway/src/ex.rs": 'const P: &str = "telegram";\n',
                    "web/src/ex.ts": 'export const isWa = (p: string) => p.startsWith("wa:");\n',
                },
            )
            errors: list[str] = []
            check_arch.check_plugin_neutrality(errors, root)
            self.assertEqual(len(errors), 2)

    def test_allows_catalog_share_modal_and_tests(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_tree(
                root,
                {
                    "web/src/kit/ShareChatModal.tsx": 'const url = "https://t.me/share"; const k = "telegram";\n',
                    "crates/core/src/ok.rs": 'pub fn ok() {}\n#[cfg(test)]\nmod tests { const X: &str = "workspace.run"; }\n',
                    "web/src/ok.test.ts": 'export const X = "workspace.run";\n',
                },
            )
            errors: list[str] = []
            check_arch.check_plugin_neutrality(errors, root)
            self.assertEqual(errors, [])

    def test_rejects_plugin_id_in_regex_literal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_tree(
                root,
                {
                    "web/src/match.ts": (
                        "export const isWs = (id: string) => /^(plugin-|mono-)?workspace$/.test(id);\n"
                        "export const isTg = (id: string) => /telegram/.test(id);\n"
                    ),
                },
            )
            errors: list[str] = []
            check_arch.check_plugin_neutrality(errors, root)
            self.assertEqual(len(errors), 2)
            self.assertIn("regex literal", errors[0])
            self.assertIn("workspace", errors[0])
            self.assertIn("telegram", errors[1])


if __name__ == "__main__":
    unittest.main()
