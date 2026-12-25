# Change: The conversation is an append-only transcript

## Why

Today each wake builds the prompt from two overlapping parts: the last 16 messages of the place, and **every**
thought and action the soul ever made there. In the probe with 20 chats that second part was 100 segments (32 KB) with
10,000 events and 1,000 segments (323 KB) with 100,000; one chat with 10,000 events gave 2,000 segments (646 KB).
User messages older than 16 are gone while the soul's own old actions stay. No compaction is configured by the
gateway, so nothing stops the growth except the provider's error.

The order of sections also hurts caching. Volatile sections stand before the conversation, so an old message rarely
stays at the same position in the request. `harness-architecture` already requires that old messages are not
rewritten within a task and that compaction happens only near the window limit.

## What Changes

- The prompt has three parts in a fixed order: stable instructions and tools; the place's transcript, oldest first,
  only ever appended to; then a short block with the values of this moment (time, runtime, recalled memory).
- Near the model's real context window, the older part of the transcript is replaced once by a summary. Recent
  user messages stay word for word.
- If the provider reports that the context is too long, the runtime compacts and repeats the step.

## Impact

- Spec: `context-chronological-recall-and-hygiene`. Depends on `loop-hot-path` (reading one place cheaply) and works
  best after `prompt-cost`.
- `[WORKING_SET]` and `[PLACE_TAIL]` are replaced by the transcript. Golden prompts change: recorded as breaking.
- "No artificial context ceiling" stays true: the only limit is the model's own window.
