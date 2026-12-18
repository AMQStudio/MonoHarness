"""pi 1.10.0 --help, local docs/models.md and Context7 /earendil-works/pi.
--agent-dir isolates models.json. Assistant message_end input and cacheRead
are separate counters, never substitute self-reported usage for the ledger.
"""
from product_cli import prepare as plan, usage


def config(root, env, base, model):
    env["PI_CODING_AGENT_DIR"] = str(root)
    provider = {"api": "openai-completions", "baseUrl": base, "apiKey": "$LAB_PROXY_API_KEY",
                "models": [{"id": model, "name": model, "reasoning": True}]}
    return "models.json", {"providers": {"lab": provider}}, [
        "--agent-dir", str(root), "-p", "--mode", "json", "--model", f"lab/{model}",
        "--thinking", "medium", "--tools", "read,bash,edit,write", "--no-session",
        "--no-extensions", "--no-mcp", "--no-skills", "--no-context-files"]


def prepare(state, url, model, prompt):
    return plan("pi", "1.10.0", state, url, model, prompt, config)


def extract(event):
    msg = event.get("message", {})
    if event.get("type") != "message_end" or msg.get("role") != "assistant":
        return None
    counts = msg.get("usage", {})
    return dict(input=counts.get("input"), cache_read=counts.get("cacheRead"),
                output=counts.get("output"), reasoning=counts.get("reasoning"),
                cost_usd=counts.get("cost", {}).get("total"))


def parse(lines):
    return usage(lines, extract)
