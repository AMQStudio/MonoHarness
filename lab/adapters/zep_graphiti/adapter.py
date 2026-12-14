"""Out-of-process Zep / Graphiti memory adapter (head-to-head, task 5.4).

Real `graphiti_core.Graphiti` over an embedded FalkorDB-lite driver
(`redislite.AsyncFalkorDB`, in-process server file under the state dir — no
Docker, Decision 6 Option A-lite), LLM via the Lab metering proxy and
embeddings via the shared `/v1/embeddings` route. Ingestion unit per
Decision 6: per-message `add_episode` (published protocol).
Any construction failure surfaces as `sdk_verified=false` with the reason —
never fabricated scores.
"""

from __future__ import annotations

import asyncio
import datetime
import os
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import MemoryProtocol, package_version, run_ndjson_loop

try:
    from types import SimpleNamespace

    from graphiti_core import Graphiti
    from graphiti_core.driver.falkordb_driver import FalkorDriver
    from graphiti_core.embedder import OpenAIEmbedder, OpenAIEmbedderConfig
    from graphiti_core.llm_client import LLMConfig, OpenAIClient
    from graphiti_core.nodes import EpisodeType

    GRAPHITI_IMPORT_ERR = None
except Exception as exc:  # pragma: no cover
    Graphiti = None
    OpenAIClient = object  # guard: subclass below must stay importable offline
    GRAPHITI_IMPORT_ERR = f"graphiti_core unavailable: {type(exc).__name__}: {exc}"


class ChatStructuredOpenAIClient(OpenAIClient):
    """OpenAIClient with structured output routed through chat completions.

    The stock structured path uses the Responses API (`responses.parse`),
    which the Lab metering proxy does not serve (chat completions only);
    the chat path returns `response_format=json_object` and the JSON text is
    handed back in the shape `_handle_structured_response` expects.
    """

    async def _create_structured_completion(
        self, model, messages, temperature, max_tokens, response_model,
        reasoning=None, verbosity=None,
    ):
        resp = await self._create_completion(
            model, messages, temperature, max_tokens, response_model,
            reasoning, verbosity,
        )
        content = resp.choices[0].message.content or "{}"
        usage = resp.usage
        return SimpleNamespace(
            output_text=content,
            usage=SimpleNamespace(
                input_tokens=getattr(usage, "prompt_tokens", 0) or 0,
                output_tokens=getattr(usage, "completion_tokens", 0) or 0,
            ),
        )


def _parse_time(text: str) -> datetime.datetime:
    try:
        dt = datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))
    except Exception:
        return datetime.datetime.now(datetime.timezone.utc)
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=datetime.timezone.utc)
    return dt


class GraphitiAdapter(MemoryProtocol):
    name = "zep_graphiti"
    unavailable_reason = GRAPHITI_IMPORT_ERR
    supported_pillars = ("memory",)
    tool_surface = ("graphiti.add_episode", "graphiti.search")

    def __init__(self) -> None:
        super().__init__()
        self.graphiti = None
        self._db = None

    def configure(self) -> None:
        if Graphiti is None:
            raise RuntimeError(GRAPHITI_IMPORT_ERR or "graphiti unavailable")
        import redislite

        self.upstream_version = package_version("graphiti-core")
        self.official_config = {
            "graph_driver": "FalkorDriver (embedded FalkorDB-lite)",
            "llm": {"provider": "openai-compatible", "model": self.model},
            "embedder": {"model": "embeddinggemma-2", "embedding_dim": 256},
        }

        if not self.state_dir:
            self.state_dir = tempfile.mkdtemp(prefix="zep-graphiti-")
        db_path = os.path.join(self.state_dir, "falkor.rdb")
        os.makedirs(os.path.dirname(db_path), exist_ok=True)
        self._db = redislite.AsyncFalkorDB(dbfilename=db_path)
        driver = FalkorDriver(falkor_db=self._db)
        from graphiti_core.cross_encoder.openai_reranker_client import (
            OpenAIRerankerClient,
        )

        llm_cfg = LLMConfig(
            base_url=self.proxy_url,
            api_key=self.api_key or "unused",
            model=self.model,
        )
        llm = ChatStructuredOpenAIClient(config=llm_cfg)
        reranker = OpenAIRerankerClient(config=llm_cfg)
        embedder = OpenAIEmbedder(
            config=OpenAIEmbedderConfig(
                api_key="unused",
                base_url=self.embedder_url,
                embedding_model="embeddinggemma-2",
                embedding_dim=256,
            )
        )
        self.graphiti = Graphiti(
            graph_driver=driver,
            llm_client=llm,
            embedder=embedder,
            cross_encoder=reranker,
        )

        async def _indices():
            await self.graphiti.build_indices_and_constraints()

        asyncio.run(_indices())

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        async def _add_all():
            for i, turn in enumerate(turns):
                speaker = str(turn.get("speaker", "user"))
                text = str(turn.get("text", ""))
                ref = _parse_time(str(turn.get("sim_time_rfc3339", "")))
                await self.graphiti.add_episode(
                    name=f"{conversation_id}-{i}",
                    episode_body=f"{speaker}: {text}",
                    source_description="lab-memory-head-to-head",
                    reference_time=ref,
                    source=EpisodeType.message,
                    group_id=conversation_id or "default",
                )

        asyncio.run(_add_all())

    def answer_question(self, conversation_id: str, question: str):
        async def _search():
            results = await self.graphiti.search(
                query=question,
                group_ids=[conversation_id or "default"],
                num_results=10,
            )
            recalled = []
            for edge in results.edges or []:
                fact = getattr(edge, "fact", None)
                if fact:
                    recalled.append(str(fact))
            return recalled

        recalled = asyncio.run(_search())
        return self.recalled_answer(recalled, question), recalled

    def reset_conversation(self, conversation_id: str) -> None:
        # Per-conversation isolation is by group_id; dropping the whole
        # embedded graph is the documented reset for this participant.
        async def _clear():
            driver = self.graphiti.graph_driver
            await driver.delete_all_nodes(group_id=conversation_id or "default")

        try:
            asyncio.run(_clear())
        except Exception:
            # Older drivers without group-scoped delete: full clear.
            async def _clear_all():
                await self.graphiti.graph_driver.delete_all_nodes()

            asyncio.run(_clear_all())


if __name__ == "__main__":
    run_ndjson_loop(GraphitiAdapter().handle)
