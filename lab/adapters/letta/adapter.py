"""Out-of-process Letta memory adapter — GAP (Decision 6, Option C).

Letta's V1 Docker server is deprecated upstream and Docker is unavailable on
this host; the Node App Server would drop `letta-client` parity. Per the
head-to-head rules Letta is reported as a gap with this reason, never
substituted with another system and never scored with fabricated results.
Revisit only with Docker + a reachable Letta server.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import MemoryProtocol, run_ndjson_loop

GAP_REASON = (
    "letta gap (Option C): V1 Docker server deprecated + Docker unavailable; "
    "letta-server pip package is an empty placeholder; Letta Code local "
    "backend catalog-locks model handles (custom OpenAI-compatible endpoint "
    "rejected: Unknown model) even with model_settings base_url set — all "
    "full-support paths attempted 2026-12-13. Never substituted."
)


class LettaAdapter(MemoryProtocol):
    name = "letta"
    unavailable_reason = GAP_REASON


if __name__ == "__main__":
    run_ndjson_loop(LettaAdapter().handle)
