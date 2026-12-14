"""Out-of-process Letta memory adapter (head-to-head, task 5.4).

Real Letta ADE server (0.16.0) via Podman Compose: sqlite archival/recall
storage (no pgvector dimension constraint), LLM calls through the Lab
metering proxy, embeddings through the shared `/v1/embeddings` route at
256d. One agent per conversation (isolation by construction); ingestion is
one transcript message per conversation (recorded parity deviation: the
agent's own memory extraction writes archival memories from it).
The stack is left running after shutdown (documented dev-machine hygiene).
"""

from __future__ import annotations

import os
import subprocess
import sys
import time
import urllib.request
import uuid
from urllib.parse import urlsplit, urlunsplit
from typing import Dict, List

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import MemoryProtocol, package_version, run_ndjson_loop

HERE = os.path.dirname(os.path.abspath(__file__))
# The Letta server is a local loopback-only plain-HTTP service (no TLS listener);
# cleartext is confined to 127.0.0.1 and never leaves the host.
LOOPBACK_SCHEME = "http"
LETTA_URL = urlunsplit((LOOPBACK_SCHEME, "127.0.0.1:8283", "", "", ""))
PERSONA = (
    "You are a helpful assistant with long-term memory. Remember everything "
    "the user shares in this conversation and answer questions from it."
)
HUMAN = "The user is taking part in a memory test conversation."


def _container_url(url: str) -> str:
    """Rewrites loopback hosts to the container-visible host gateway.

    LLM/embedding calls from inside the Letta container to a host-loopback
    proxy URL (127.0.0.1:<proxy port>) would hit the container itself.
    """
    parts = urlsplit(url)
    if parts.hostname not in ("127.0.0.1", "localhost"):
        return url
    try:
        port = parts.port
    except ValueError:
        return url
    netloc = "host.containers.internal"
    if port is not None:
        netloc = f"{netloc}:{port}"
    return urlunsplit((parts.scheme, netloc, parts.path, parts.query, parts.fragment))


def _server_reachable() -> bool:
    # Direct http.client (urllib follows *_proxy env vars, which broke the
    # loopback probe inside the Lab suite environment).
    import http.client

    try:
        conn = http.client.HTTPConnection("127.0.0.1", 8283, timeout=10)
        conn.request("GET", "/health")
        resp = conn.getresponse()
        resp.read()
        conn.close()
        return True
    except Exception:
        return False


def _stack_up() -> None:
    if _server_reachable():
        return
    env_path = os.path.join(HERE, ".env")
    key = os.environ.get("LAB_PROXY_API_KEY", "")
    with open(env_path, "w") as fh:
        fh.write(f"OPENAI_API_KEY={key}\n")
    os.chmod(env_path, 0o600)
    env = dict(os.environ, COMPOSE_PROJECT_NAME="mh-letta")
    last_err = ""
    # Rootless Podman cannot work under WSL2 (uid_map blocked); the stack
    # is rootful by design on this host.
    for cmd in (
        ["sudo", "-n", "podman-compose", "up", "-d"],
        ["sudo", "podman-compose", "up", "-d"],
    ):
        try:
            proc = subprocess.run(
                cmd,
                cwd=HERE,
                env=env,
                capture_output=True,
                text=True,
                timeout=300,
                check=False,
            )
        except Exception as exc:
            last_err = f"{cmd}: {exc}"
            continue
        if proc.returncode == 0:
            break
        last_err = f"{cmd}: {(proc.stderr or proc.stdout)[-300:]}"
    else:
        raise RuntimeError(f"podman compose up failed for letta stack: {last_err}")
    deadline = time.time() + 180
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"{LETTA_URL}/health", timeout=5) as resp:
                if resp.status in (200, 404):
                    return
        except Exception:
            time.sleep(3)
    raise RuntimeError("letta server did not become reachable on 127.0.0.1:8283")


class LettaAdapter(MemoryProtocol):
    name = "letta"
    supported_pillars = ("memory", "execution")
    tool_surface = (
        "letta.agents.create",
        "letta.agents.messages.create",
        "letta.agents.delete",
    )

    def __init__(self) -> None:
        super().__init__()
        self.client = None
        self.agents: Dict[str, str] = {}

    def configure(self) -> None:
        _stack_up()
        from letta_client import Letta

        self.client = Letta(base_url=LETTA_URL)
        self.upstream_version = package_version("letta-client")
        self.official_config = {
            "server": LETTA_URL,
            "llm_endpoint_type": "openai",
            "model_endpoint": self._llm_endpoint(),
            "embedding_model": "embeddinggemma-2",
            "embedding_endpoint_type": "openai",
            "embedding_dim": 256,
        }

    def _llm_endpoint(self) -> str:
        url = self.proxy_url
        suffix = "/v1/chat/completions"
        if url.endswith(suffix):
            url = url[: -len(suffix)] + "/v1"
        return _container_url(url)

    def _embedder_endpoint(self) -> str:
        return _container_url(self.embedder_url)

    def _agent_for(self, conversation_id: str) -> str:
        if conversation_id in self.agents:
            return self.agents[conversation_id]
        agent = self.client.agents.create(
            name=f"lab-{conversation_id}-{uuid.uuid4().hex[:8]}",
            memory_blocks=[
                {"label": "persona", "value": PERSONA},
                {"label": "human", "value": HUMAN},
            ],
            llm_config={
                "model": self.model,
                "model_endpoint_type": "openai",
                "model_endpoint": self._llm_endpoint(),
                "context_window": 128000,
            },
            embedding_config={
                "embedding_model": "embeddinggemma-2",
                "embedding_endpoint_type": "openai",
                "embedding_endpoint": self._embedder_endpoint(),
                "embedding_dim": 256,
            },
        )
        self.agents[conversation_id] = agent.id
        return agent.id

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        agent_id = self._agent_for(conversation_id)
        transcript = "\n".join(
            f"{t.get('speaker', 'user')}: {t.get('text', '')}" for t in turns
        )
        content = (
            "Please remember this conversation for later questions:\n\n" + transcript
        )
        self.client.agents.messages.create(
            agent_id=agent_id,
            messages=[{"role": "user", "content": content}],
        )

    def answer_question(self, conversation_id: str, question: str):
        agent_id = self._agent_for(conversation_id)
        resp = self.client.agents.messages.create(
            agent_id=agent_id,
            messages=[{"role": "user", "content": question}],
        )
        parts: List[str] = []
        for msg in resp.messages or []:
            content = getattr(msg, "content", None)
            if isinstance(content, str) and content.strip():
                parts.append(content.strip())
            elif isinstance(content, list):
                for part in content:
                    text = getattr(part, "text", None)
                    if text:
                        parts.append(str(text).strip())
        answer = "\n".join(parts).strip()
        return answer, [answer] if answer else []

    def reset_conversation(self, conversation_id: str) -> None:
        agent_id = self.agents.pop(conversation_id, None)
        if agent_id:
            try:
                self.client.agents.delete(agent_id=agent_id)
            except Exception:
                pass


if __name__ == "__main__":
    run_ndjson_loop(LettaAdapter().handle)
