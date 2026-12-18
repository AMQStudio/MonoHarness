"""Unit tests for shared retry, fair-adapter metadata, and CLI adapters.

Covers: 429 + Retry-After auto-retry (owner requirement), transient 5xx
backoff, non-transient no-retry, config digest redaction/canonicalization,
openclaw/moltis official config generation + isolation + fail-closed
handshakes, and hermes v1.0.3 config generation. The real-`adapter-check`
parity probe lives in Rust (`monoharness-lab adapter-check`); these tests
verify adapter-side behavior only.
"""

import importlib.util
import os
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import common


def load_adapter(slug):
    path = os.path.join(HERE, slug, "adapter.py")
    spec = importlib.util.spec_from_file_location(f"adapter_{slug}", path)
    assert spec is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FakeResponse:
    def __init__(self, headers):
        self.headers = headers


class FakeHttpError(Exception):
    def __init__(self, status, headers=None):
        super().__init__(f"http {status}")
        self.status_code = status
        self.response = FakeResponse(headers or {})


class RetryTests(unittest.TestCase):
    def test_429_retry_after_honored(self):
        calls = {"n": 0}
        delays = []

        def operation():
            calls["n"] += 1
            if calls["n"] in (1, 2):
                raise FakeHttpError(429, {"Retry-After": "2"})
            return "ok"

        cfg = common.RetryConfig(max_retries=6, base_s=1.0, max_s=60.0)
        result = common.call_with_retry(operation, config=cfg, sleeper=delays.append)
        self.assertEqual(result, "ok")
        self.assertEqual(calls["n"], 3)
        self.assertEqual(delays, [2.0, 2.0])

    def test_5xx_exponential_backoff(self):
        calls = {"n": 0}
        delays = []

        def operation():
            calls["n"] += 1
            if calls["n"] in (1, 2):
                raise FakeHttpError(503)
            return "ok"

        cfg = common.RetryConfig(max_retries=6, base_s=1.0, max_s=60.0)
        result = common.call_with_retry(
            operation, config=cfg, sleeper=delays.append, jitter=lambda _lo, hi: hi
        )
        self.assertEqual(result, "ok")
        self.assertEqual(delays, [1.0, 2.0])

    def test_non_transient_400_not_retried(self):
        calls = {"n": 0}

        def operation():
            calls["n"] += 1
            raise FakeHttpError(400)

        cfg = common.RetryConfig(max_retries=6, base_s=1.0, max_s=60.0)
        with self.assertRaises(FakeHttpError):
            common.call_with_retry(operation, config=cfg, sleeper=lambda _s: None)
        self.assertEqual(calls["n"], 1)

    def test_retry_exhaustion_raises(self):
        calls = {"n": 0}

        def operation():
            calls["n"] += 1
            raise FakeHttpError(429, {"Retry-After": "0"})

        cfg = common.RetryConfig(max_retries=2, base_s=0.0, max_s=0.0)
        with self.assertRaises(FakeHttpError):
            common.call_with_retry(operation, config=cfg, sleeper=lambda _s: None)
        self.assertEqual(calls["n"], 3)

    def test_retry_config_from_env(self):
        cfg = common.RetryConfig.from_env({})
        self.assertEqual(cfg.max_retries, 6)
        self.assertEqual(cfg.base_s, 1.0)
        self.assertEqual(cfg.max_s, 60.0)
        cfg = common.RetryConfig.from_env(
            {
                "MONO_ADAPTER_MAX_RETRIES": "3",
                "MONO_ADAPTER_RETRY_BASE_S": "0.5",
                "MONO_ADAPTER_RETRY_MAX_S": "9",
            }
        )
        self.assertEqual((cfg.max_retries, cfg.base_s, cfg.max_s), (3, 0.5, 9.0))
        cfg = common.RetryConfig.from_env({"MONO_ADAPTER_MAX_RETRIES": "bogus"})
        self.assertEqual(cfg.max_retries, 6)

    def test_parse_retry_after_http_date(self):
        import email.utils
        import time

        stamp = email.utils.formatdate(time.time() + 30, usegmt=True)
        value = common.parse_retry_after(stamp)
        self.assertIsNotNone(value)
        seconds = float(value)
        self.assertGreater(seconds, 0)
        self.assertLessEqual(seconds, 30)


class MetadataTests(unittest.TestCase):
    def test_config_digest_redacts_secrets(self):
        left = common.config_digest({"model": "m", "api_key": "secret-one"})
        right = common.config_digest({"model": "m", "api_key": "secret-two"})
        other = common.config_digest({"model": "other", "api_key": "secret-one"})
        self.assertEqual(left, right)
        self.assertNotEqual(left, other)
        self.assertEqual(len(left), 64)

    def test_generation_settings_from_payload_and_env(self):
        got = common.generation_settings_from(
            {"temperature": 0.2, "max_tokens": 128, "timeout_s": 45}
        )
        self.assertEqual(got, {"temperature": 0.2, "max_tokens": 128, "timeout_s": 45.0})
        got = common.generation_settings_from({"temperature": "bogus"})
        self.assertNotIn("temperature", got)


class OpenClawTests(unittest.TestCase):
    def test_official_config_generation(self):
        mod = load_adapter("openclaw")
        cfg = mod.build_openclaw_config("test-model", "https://proxy.example/v1", "/tmp/ws")
        provider = cfg["models"]["providers"]["lab"]
        self.assertEqual(provider["api"], "openai-completions")
        self.assertEqual(provider["baseUrl"], "https://proxy.example/v1")
        self.assertEqual(provider["apiKey"], "${LAB_PROXY_API_KEY}")
        self.assertEqual(cfg["agents"]["defaults"]["model"]["primary"], "lab/test-model")
        self.assertEqual(cfg["agents"]["defaults"]["workspace"], "/tmp/ws")
        self.assertEqual(mod.session_slug("conv 1/ü"), "conv-1")

    def test_fail_closed_without_binary(self):
        mod = load_adapter("openclaw")
        adapter = mod.OpenClawAdapter()
        adapter.model = "test-model"
        with mock.patch.object(mod, "resolve_binary", return_value=None):
            with self.assertRaises(RuntimeError):
                adapter.configure()

    def test_isolated_configure_and_health(self):
        mod = load_adapter("openclaw")
        adapter = mod.OpenClawAdapter()
        adapter.model = "test-model"
        adapter.proxy_url = "https://proxy.example/v1"
        with tempfile.TemporaryDirectory() as tmp:
            adapter.state_dir = tmp
            with (
                mock.patch.object(mod, "resolve_binary", return_value="/fake/openclaw"),
                mock.patch.object(mod, "probe_version", return_value="openclaw 2026.12.11"),
                mock.patch.object(
                    mod.subprocess,
                    "run",
                    return_value=mock.Mock(returncode=0, stdout="", stderr=""),
                ),
            ):
                adapter.configure()
            self.assertTrue(os.path.isfile(adapter.config_path))
            self.assertTrue(os.path.isdir(adapter.workspace_dir))
            health = adapter.handle({"op": "health"})
            self.assertTrue(health["ok"])
            self.assertTrue(health["sdk_verified"])
            self.assertIn("2026.12.11", health["upstream_version"])
            self.assertIn("memory", health["supported_pillars"])
            self.assertEqual(len(health["config_digest"]), 64)


class MoltisTests(unittest.TestCase):
    def test_official_config_generation(self):
        mod = load_adapter("moltis")
        text = mod.build_moltis_config("test-model", "https://proxy.example/v1", "k", 13131)
        self.assertIn("[providers.custom-lab]", text)
        self.assertIn('bind = "127.0.0.1"', text)
        self.assertIn('models = ["test-model"]', text)
        self.assertIn("request_timeout_secs = 30", text)

    def test_fail_closed_without_binary(self):
        mod = load_adapter("moltis")
        adapter = mod.MoltisAdapter()
        adapter.model = "test-model"
        with mock.patch.object(mod, "resolve_binary", return_value=None):
            with self.assertRaises(RuntimeError):
                adapter.configure()

    def test_isolated_configure_and_health(self):
        mod = load_adapter("moltis")
        adapter = mod.MoltisAdapter()
        adapter.model = "test-model"
        adapter.proxy_url = "https://proxy.example/v1"
        with tempfile.TemporaryDirectory() as tmp:
            adapter.state_dir = tmp
            with (
                mock.patch.object(mod, "resolve_binary", return_value="/fake/moltis"),
                mock.patch.object(mod, "probe_version", return_value="moltis 20261023.01"),
                mock.patch.object(mod, "probe_agent_cli", return_value=True),
            ):
                adapter.configure()
            self.assertTrue(os.path.isfile(os.path.join(adapter.config_dir, "moltis.toml")))
            self.assertTrue(os.path.isdir(adapter.data_dir))
            self.assertGreater(adapter.port, 0)
            health = adapter.handle({"op": "health"})
            self.assertTrue(health["sdk_verified"])
            self.assertIn("20261023.01", health["upstream_version"])
            self.assertIn("execution", health["supported_pillars"])


class HermesTests(unittest.TestCase):
    def test_official_config_generation(self):
        mod = load_adapter("hermes_agent")
        text = mod.build_hermes_config("test-model", "https://proxy.example/v1")
        self.assertIn("provider: custom", text)
        self.assertIn("key_env: LAB_PROXY_API_KEY", text)
        self.assertEqual(mod.PINNED_VERSION, "1.0.3")

    def test_fail_closed_without_binary(self):
        mod = load_adapter("hermes_agent")
        adapter = mod.HermesAgentAdapter()
        with mock.patch.object(mod, "resolve_binary", return_value=None):
            meta = adapter.adapter_metadata()
        self.assertFalse(meta["sdk_verified"])
        self.assertIn("binary not found", meta["unavailable_reason"])


class StatelessHealthTests(unittest.TestCase):
    def test_health_handshake(self):
        mod = load_adapter("stateless_react")
        resp = mod.StatelessReActAdapter().handle({"op": "health"})
        self.assertTrue(resp["ok"])
        self.assertTrue(resp["sdk_verified"])
        self.assertEqual(resp["supported_pillars"], ["execution"])


class ProductAdapters(unittest.TestCase):
    def test_offline_preparation(self):
        import json
        from pathlib import Path

        for slug, version, name, key in [
            ("opencode_cli", "opencode v2.6.0", "opencode.json", "provider"),
            ("pi_cli", "1.10.0", "models.json", "providers"),
        ]:
            cli = load_adapter(slug)
            with tempfile.TemporaryDirectory() as state, mock.patch("shutil.which") as which, \
                    mock.patch("subprocess.run") as probe:
                args = (state, "http://127.0.0.1:8000/v1/chat/completions", "test", "do work")
                which.return_value = None
                self.assertEqual(cli.prepare(*args)["status"], "unavailable")
                probe.assert_not_called()
                which.return_value = "/fake/agent"
                for invalid in ["", "0.1", version + "-dev"]:
                    probe.return_value.stdout = invalid
                    self.assertEqual(cli.prepare(*args)["status"], "unavailable")
                probe.return_value.stdout = version
                plan = cli.prepare(*args)
                self.assertEqual(plan["status"], "ready")
                self.assertEqual(plan["env"]["HOME"], state)
                self.assertEqual(plan["argv"][-1], "do work")
                self.assertIn("medium", " ".join(plan["argv"]))
                provider = json.loads((Path(state) / name).read_text())[key]["lab"]
                self.assertIn("http://127.0.0.1:8000/v1", str(provider))
                self.assertTrue(all(c.args[0] == ["/fake/agent", "--version"] for c in probe.call_args_list))

    def test_ndjson_usage(self):
        for slug, event in [
            ("opencode_cli", '{"type":"step_finish","part":{"tokens":{"input":3,"cache":{"read":2},"output":4}}}'),
            ("pi_cli", '{"type":"message_end","message":{"role":"assistant","usage":{"input":3,"cacheRead":2,"output":4}}}'),
        ]:
            cli = load_adapter(slug)
            result = cli.parse([event, '{"type":"message_end","message":{"role":"user"}}', event])
            self.assertEqual((result["input"], result["cache_read"], result["output"]), (6, 4, 8))
            self.assertEqual(result["unknown"], ["reasoning", "cost_usd"])
            self.assertIsNone(cli.parse([])["input"])


if __name__ == "__main__":
    unittest.main()
