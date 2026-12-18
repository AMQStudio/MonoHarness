"""OpenCode 2.6.0 run --help and Context7 /anomalyco/opencode run JSON.
Private server, isolated XDG dirs, explicit permissions and medium variant.
The self-reported step_finish counters are separate from proxy totals.
"""
from product_cli import prepare as plan, usage


def config(root, env, base, model):
    env.update(OPENCODE_CONFIG=str(root / "opencode.json"), OPENCODE_DISABLE_PROJECT_CONFIG="1",
               OPENCODE_DISABLE_AUTOUPDATE="1", OPENCODE_DISABLE_MODELS_FETCH="1")
    provider = {"npm": "@ai-sdk/openai-compatible",
                "options": {"baseURL": base, "apiKey": "{env:LAB_PROXY_API_KEY}"},
                "models": {model: {"name": model, "reasoning": True,
                                   "variants": {"medium": {"reasoningEffort": "medium"}}}}}
    settings = {"provider": {"lab": provider}, "enabled_providers": ["lab"],
                "permission": {"*": "deny", "read": "allow", "edit": "allow", "bash": "allow"}}
    return "opencode.json", settings, ["run", "--standalone", "--format", "json", "--auto",
                                        "--model", f"lab/{model}#medium"]


def prepare(state, url, model, prompt):
    return plan("opencode", "2.6.0", state, url, model, prompt, config)


def extract(event):
    if event.get("type") != "step_finish":
        return None
    part = event.get("part", event)
    tokens = part.get("tokens", {})
    return dict(input=tokens.get("input"), cache_read=tokens.get("cache", {}).get("read"),
                output=tokens.get("output"), reasoning=tokens.get("reasoning"), cost_usd=part.get("cost"))


def parse(lines):
    return usage(lines, extract)
