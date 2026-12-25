# Change: A soul can hand a side task to a short-lived worker

## Why

The model cannot delegate today. `delegations_submit_as` is an owner API that sends work to another **named** soul;
no capability exposes it to the model, and there is no worker with its own context, budget and narrower
permissions. A research task or a large code search therefore fills the user's own conversation.

`harness-architecture` already describes the target: threads that end with a Report, a coordinator that receives only the
Report, at most three active threads per soul, and permissions that are a subset. This change builds it.

Topologies compared:

| | One agent only | **Soul with short-lived workers** | Permanent coordinator with standing workers |
|---|---|---|---|
| Greeting | 1 call | 1 call | at least 2 calls, or a router |
| Large side task | fills the conversation | separate context, report returns | separate context |
| Parallel research | no | yes, up to 3 | yes |
| Two agents editing the same files | impossible | avoided: writes are serial, workers mostly read | common problem |
| Idle cost and state | none | none | each worker keeps memory and needs care |
| What the user sees | one Mono | one Mono with task cards | who is talking? |

Codex, OpenCode, Goose, Hermes, DeepSeek Harness and Claude Code all use the middle form.

## What Changes

- One new capability `task.start` with a goal, needed context and an optional tool list.
- A worker is an ordinary turn of the same soul in its own private place. It uses the same loop.
- Its result is the existing `TaskReport`, delivered as the receipt of `task.start`.
- The parent turn waits as "working in the background" and still answers the user meanwhile.

## Impact

- Specs: `harness-architecture`, `webui-first`. Depends on `loop-behaviour` groups 1 and 2.
- Expected size: about 500 production lines, because the loop, receipts, reports and background state exist.
- A greeting gets one more tool definition (about 100 tokens) and nothing else.
