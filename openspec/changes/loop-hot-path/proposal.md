# Change: A turn costs the same at any history size

## Why

Time spent in the core for one web turn with two tools (no model time; optimised build, synthetic log, 20 chats):

| Events in the log | Web turn | Non-web turn |
|---|---|---|
| 1,000 | 35 ms | 20 ms |
| 10,000 | 300 ms | 159 ms |
| 100,000 | 5,523 ms | 2,905 ms |

Steps that do not read the whole log take 1–2 ms at every size. One turn reads the whole log seven times; the
first message alone reads it three times (39,022 rows with 10,000 events).

The web server adds more, through the same single owner task:

- while tools run, the turn driver asks for "events since" **every 100 ms**, and each request reads the whole
  log and then drops all but the end;
- each open browser tab does the same **every 400 ms per soul**, even when nothing happens;
- starting a chat turn reads and JSON-encodes all events only to count them.

Measured again on the finished program: one long chat through the web API, with a stand-in model that answers at
once (debug build, so the numbers are not those of the table above; before is the state of 24 December):

| Events in the log | A message, before | after | Opening the chat, before | after | Memory, before | after |
|---|---|---|---|---|---|---|
| 500 | 75 ms | 64 ms | 74 ms | 41 ms | 130 MB | 87 MB |
| 2,100 | 225 ms | 112 ms | 304 ms | 109 ms | 295 MB | 114 MB |
| 5,500 | 585 ms | 186 ms | 737 ms | 115 ms | 600 MB | 124 MB |
| 8,700 | – | 273 ms | – | 100 ms | – | 143 MB |

What still grows is the request to the model (27 KB to 166 KB), because the test never fills the context window.

`read_events_after(cursor)` already exists and returns only new events.

## What Changes

- The core keeps the state of open turns in memory, updated as events are appended.
- The store can read the last events of one place, using an index on `(place, seq)`.
- Web code uses the cursor read, and is woken by new events instead of polling.

## Impact

- Specs: `gateway`, `webui-first`. Behaviour and prompts stay byte-identical.
- The existing hot database gets one new index at open.
- Not part of this change: how much of the conversation goes into the prompt (`conversation-transcript`) and
  the time to open a very large log (7.9 s for 100,000 events in the probe).
