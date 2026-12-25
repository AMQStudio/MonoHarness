# Change: One loop that listens, learns from failure and finishes

## Why

The loop already detects stalls, repeated refusals and repeated failures. Probes on the current core show that
the model rarely benefits from it:

| Situation | What happens today |
|---|---|
| A tool fails again and again | Markers `turn.recovery` and `turn.non_progress` are recorded with no reason. In nine model steps the prompt never said that the approach is not working. The turn then fails |
| The same successful call, 40 times | No notice and no brake, although the spec promises a brake at 3 |
| The user adds a message while a tool runs | It is recorded, but it is not in the next prompt |
| The user adds a message during the last step | The turn completes and the message is never answered |
| A reply that only promises work | Found by lists of English and Indonesian phrases (`speak_only.rs`), against the no-word-list rule |
| Two tools in one step on a messaging channel | The turn wakes once per receipt; only web turns wait for both |
| Two slow reads in one plugin | The gateway sends both at once, but the plugin SDK handles one line at a time, so they run one after the other, and a Stop request waits behind them |

Codex, OpenCode, Pi and DeepSeek Harness add new user input at the next step boundary. Codex, OpenCode and Pi also
continue when input is waiting at the moment the model wants to stop.

## What Changes

1. Every addressed message starts the same kind of turn on every channel.
2. A message for a running turn is included in the next step. A turn does not end while one is waiting.
3. When a turn is not progressing, the next prompt says what failed, how often, and asks for another approach.
4. A repeated identical call gets a notice in its result. It is not cancelled.
5. Before a turn ends with something unresolved, the model gets one extra step with the facts. A turn without
   tools never gets it. The word lists are deleted.
6. Reads run in parallel; writes to the same resource run one after the other. The SDKs answer requests
   concurrently.

## Impact

- Specs: `harness-architecture`, `core-sim-and-tool-reliability` (the repeat rule changes).
- Code: core turn module, gateway dispatch, `speak_only.rs` (204 lines) and its branch in failover deleted.
- Separate repository: `mono-sdk` (concurrent requests, cancel during execute), then the official plugins.
- No new limit on reasoning, steps or time.
