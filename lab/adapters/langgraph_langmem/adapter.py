"""Out-of-process LangGraph + LangMem memory adapter (head-to-head, task 5.4).

Real LangGraph `InMemoryStore` (the store backend LangMem manages) with
EmbeddingGemma2 256d vectors through the shared `/v1/embeddings` route;
answers are generated through the Lab metering proxy with the shared answer
template. Ingestion unit per Decision 6: one store put per turn under the
per-conversation namespace (per-message-pair manager granularity simplified
to direct puts — recorded parity deviation, same recall surface).
"""

from __future__ import annotations

import asyncio
import os
import sys
import uuid
from typing import List

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import MemoryProtocol, call_with_retry, package_version, run_ndjson_loop

try:
    from langchain_core.embeddings import Embeddings
    from langgraph.store.memory import InMemoryStore
    from openai import OpenAI

    LANGMEM_IMPORT_ERR = None
except Exception as exc:  # pragma: no cover
    InMemoryStore = None
    Embeddings = object
    OpenAI = None
    LANGMEM_IMPORT_ERR = f"langgraph store unavailable: {type(exc).__name__}: {exc}"


class ProxyEmbeddings(Embeddings):
    """Raw-text embeddings via the Lab proxy `/v1/embeddings` route.

    langchain-openai pre-tokenizes inputs (token-id lists), which the local
    sidecar cannot consume; the raw OpenAI client sends plain strings.
    """

    def __init__(self, base_url: str) -> None:
        self._client = OpenAI(
            base_url=base_url, api_key="unused", timeout=300, max_retries=0
        )

    def embed_documents(self, texts: list) -> list:
        def _create():
            return self._client.embeddings.create(
                model="embeddinggemma-2", input=list(texts)
            )

        resp = call_with_retry(_create)
        return [row.embedding for row in sorted(resp.data, key=lambda r: r.index)]

    def embed_query(self, text: str) -> list:
        return self.embed_documents([text])[0]


class LangMemAdapter(MemoryProtocol):
    name = "langmem"
    unavailable_reason = LANGMEM_IMPORT_ERR
    supported_pillars = ("memory",)
    tool_surface = ("langgraph.store.aput", "langgraph.store.asearch")

    def __init__(self) -> None:
        super().__init__()
        self.store = None

    def configure(self) -> None:
        if InMemoryStore is None:
            raise RuntimeError(LANGMEM_IMPORT_ERR or "langgraph store unavailable")
        self.upstream_version = package_version("langgraph")
        self.official_config = {
            "store": "langgraph.store.memory.InMemoryStore",
            "embedding_model": "embeddinggemma-2",
            "embedding_dims": 256,
            "indexed": bool(self.embedder_url),
        }
        if self.embedder_url and OpenAI is not None:
            embedder = ProxyEmbeddings(self.embedder_url)
            self.store = InMemoryStore(
                index={"embedder": embedder, "embed": embedder, "dims": 256}
            )
        else:
            self.store = InMemoryStore()

    def _namespace(self, conversation_id: str):
        return ("lab-memory", conversation_id or "default")

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        ns = self._namespace(conversation_id)

        async def _put_all():
            for turn in turns:
                await self.store.aput(
                    ns,
                    str(uuid.uuid4()),
                    {
                        "speaker": str(turn.get("speaker", "user")),
                        "text": str(turn.get("text", "")),
                        "sim_time_rfc3339": str(turn.get("sim_time_rfc3339", "")),
                    },
                )

        asyncio.run(_put_all())

    def answer_question(self, conversation_id: str, question: str):
        ns = self._namespace(conversation_id)

        async def _search():
            if self.store.index_config is None:
                items = await self.store.asearch(ns, limit=50)
                return [str(i.value.get("text", "")) for i in items]
            items = await self.store.asearch(ns, query=question, limit=10)
            return [
                f"{i.value.get('speaker', '')}: {i.value.get('text', '')}"
                for i in items
            ]

        recalled: List[str] = asyncio.run(_search())
        return self.recalled_answer(recalled, question), recalled

    def reset_conversation(self, conversation_id: str) -> None:
        ns = self._namespace(conversation_id)

        async def _delete():
            items = await self.store.asearch(ns, limit=1000)
            for item in items:
                await self.store.adelete(ns, item.key)

        asyncio.run(_delete())

    def on_restart_epoch(self) -> None:
        self.store = None
        self.configure()


if __name__ == "__main__":
    run_ndjson_loop(LangMemAdapter().handle)
