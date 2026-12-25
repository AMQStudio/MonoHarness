# Change: Pay for each tool once, in a fixed order

## Why

Measured with the real binary, no plugins, a fresh home, and the live model `deepseek-v4.1-flash-1214`:

| Prompt for "hello" | Prompt tokens | Request bytes |
|---|---|---|
| As sent today | 12,355 | 45,802 |
| Without the second text copy of the tool list | 10,275 | 38,904 |
| And tool schemas with only a `payload` field, sorted by name | 5,331 | 20,223 |
| And administration tools listed by name only | 4,121 | 15,371 |
| Same words sent to the model with no harness | 128 | – |

The model answered the greeting normally in every variant (one try each, so this is not a quality test).

Causes:
- Every tool appears twice: as a native tool and as a line in `[DYNAMIC_CAPABILITIES]` with a 64-character hash.
- Every native tool repeats the same envelope fields (`places`, `people`, `motivation`, `confidence_0_20`,
  `used_ids`, `human_prompt`) with their descriptions.
- Fifteen tools are sent, eleven of them `system_*` administration tools.
- Tools are re-ranked by relevance on **every message**. Between two turns the same fifteen tools came in a
  different order. Tools come first in the request, so the provider reported 0 cached tokens for the second
  turn, while an identical request reported 12,032 of 12,355 cached.

## What Changes

- Native tools are described once. `[DYNAMIC_CAPABILITIES]` stays only for models that cannot use native tools.
- Tools are sorted by id. Relevance decides nothing about order.
- The envelope fields leave the tool schemas; the runtime fills them in.
- Capabilities marked `on_demand` are listed by name in one line each. Two small tools, `tool.describe` and
  `tool.call`, reach them, so the tool list does not change during a conversation.

## Impact

- Specs: `gateway` (tool disclosure), `eval-gates` (a "hello" budget).
- Expected: "hello" at or below 4,500 prompt tokens on the same model (from 12,355).
- Breaking for plugins: none on the wire. `CapabilityFlags` gains `on_demand`.
- Not part of this change: the conversation part of the prompt (`conversation-transcript`).
