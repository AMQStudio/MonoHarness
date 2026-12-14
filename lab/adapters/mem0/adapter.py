"""Out-of-process Mem0 memory adapter (head-to-head, task 5.4).

Real `mem0.Memory` (mem0ai 2.2.1) configured through the Lab metering proxy
for LLM calls and the shared EmbeddingGemma2 `/v1/embeddings` route for
vectors (256d), FAISS store under the per-participant state dir. Ingestion
unit per Decision 6: one `add` pass per conversation (CHUNK_SIZE=1 protocol).
Reports `sdk_verified=false` with a reason instead of fabricating scores when
the SDK or its construction is unavailable.
"""

from __future__ import annotations

import os
import sys
import tempfile
from typing import Any, Dict, List

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import (
    MemoryProtocol,
    format_turn_line,
    package_version,
    run_ndjson_loop,
)

try:
    from mem0 import Memory as Mem0Memory

    MEM0_IMPORT_ERR = None
except Exception as exc:  # pragma: no cover - verified absent offline
    Mem0Memory = None
    MEM0_IMPORT_ERR = f"mem0 unavailable: {type(exc).__name__}: {exc}"


class Mem0Adapter(MemoryProtocol):
    name = "mem0"
    unavailable_reason = MEM0_IMPORT_ERR
    supported_pillars = ("memory",)
    tool_surface = ("mem0.add", "mem0.search", "mem0.delete_all")

    def __init__(self) -> None:
        super().__init__()
        self.client = None

    def configure(self) -> None:
        if Mem0Memory is None:
            raise RuntimeError(MEM0_IMPORT_ERR or "mem0 unavailable")
        self.upstream_version = package_version("mem0ai")
        self.official_config = {
            "llm": {"provider": "openai", "model": self.model},
            "embedder": {
                "provider": "openai",
                "model": "embeddinggemma-2",
                "embedding_dims": 256,
            },
            "vector_store": {"provider": "faiss", "embedding_model_dims": 256},
        }
        if not self.state_dir:
            self.state_dir = tempfile.mkdtemp(prefix="mem0-")
        faiss_path = os.path.join(self.state_dir, "mem0-faiss")
        os.makedirs(faiss_path, exist_ok=True)
        self.client = Mem0Memory.from_config(
            {
                "llm": {
                    "provider": "openai",
                    "config": {
                        "model": self.model,
                        "api_key": self.api_key or "unused",
                        "openai_base_url": self.proxy_url,
                    },
                },
                "embedder": {
                    "provider": "openai",
                    "config": {
                        "model": "embeddinggemma-2",
                        "api_key": "unused",
                        "openai_base_url": self.embedder_url,
                        "embedding_dims": 256,
                    },
                },
                "vector_store": {
                    "provider": "faiss",
                    "config": {
                        "collection_name": "mem0",
                        "path": faiss_path,
                        "embedding_model_dims": 256,
                    },
                },
            }
        )

    def ingest_turns(self, conversation_id: str, turns: list) -> None:
        messages = []
        for turn in turns:
            speaker = str(turn.get("speaker", "user"))
            role = "user" if speaker == "user" else "assistant"
            messages.append({"role": role, "content": format_turn_line(turn)})
        if messages:
            # Official Mem0 default is infer=True (LLM fact extraction + vector store).
            # Ingest in session-sized chunks (default 20 turns) per official Mem0 usage
            # so extraction JSON never truncates on 400-turn conversations.
            # Set LAB_MEM0_INFER=0 only for explicit raw-store ablation.
            infer = os.environ.get("LAB_MEM0_INFER", "1") != "0"
            chunk_size = int(os.environ.get("LAB_MEM0_INGEST_CHUNK", "20"))
            chunk_size = max(1, chunk_size)
            for start in range(0, len(messages), chunk_size):
                chunk = messages[start : start + chunk_size]
                self.client.add(chunk, user_id=conversation_id, infer=infer)

    def answer_question(self, conversation_id: str, question: str):
        result = self.client.search(
            question, filters={"user_id": conversation_id}, limit=10
        )
        rows = result.get("results", []) if isinstance(result, dict) else result
        recalled: List[str] = []
        for row in rows or []:
            if isinstance(row, dict):
                text = row.get("memory") or row.get("text") or ""
            else:
                text = str(row)
            if text:
                recalled.append(str(text))
        return self.recalled_answer(recalled, question), recalled

    def reset_conversation(self, conversation_id: str) -> None:
        self.client.delete_all(user_id=conversation_id)


if __name__ == "__main__":
    run_ndjson_loop(Mem0Adapter().handle)
