# WebUI real-browser harness (Playwright)

Deterministic UI tests that run the **production bundle** (`vite build` + `vite preview`)
in Chromium with the same store, CSS and layout as live. Only the network is replaced:
every `/api/**` request is answered by `TapeBackend` (`e2e/harness.ts`) from a *tape*.
No LLM, no `monoharness` binary, fully offline.

```bash
cd web
npm run test:e2e                 # builds into .e2e-dist, runs 4 projects (~70 s; ~30 s with E2E_SKIP_BUILD=1)
npm run test:e2e -- --project=desktop-dark -g T30
npm run test:e2e:update          # re-record visual baselines after an intended UI change
npx playwright show-report       # HTML report: screenshots, axe findings, live/reload outlines, traces
```

Env: `E2E_SKIP_BUILD=1` (reuse an existing build), `E2E_OUT_DIR=dist` (which build to
serve), `E2E_PORT` (default 4317). `scripts/ci-local.sh` runs the suite inside the web job
against the freshly built `dist/` (skipped when the pinned Chromium is not installed).
`@playwright/test` is pinned to `1.66.0` (Chromium 1259) so the cached browser is used.

Projects: `desktop-dark`, `desktop-light` (1440×900) and `mobile-dark`, `mobile-light`
(390×844, touch). Theme follows `prefers-color-scheme` (`mono_theme=system`), locale `en`, TZ UTC.

## What every scenario checks

1. Targeted assertions on stable `data-testid` selectors (bug ids from `WAVE7-AUDIT-TASKS.md`
   and `research/2026-12-18-uiux-audit.md`).
2. **live DOM == DOM after reload**: ordered outline of `[data-testid]` nodes inside
   `chat-thread` (normalized text: durations/clock times → `#`) before and after `page.reload()`,
   where the reload is served `messagesAfter` (the backend `GET /messages` shape).
   The outline is attached as `thread-outline.json`.
3. `toHaveScreenshot` baselines in `e2e/__screenshots__/<project>/` (wait timer and thought
   duration masked).
4. axe scan: all violations attached; the run fails only on *new* serious/critical nodes.
   Known upstream findings go in `KNOWN_A11Y` (currently empty; A11Y-1..3 were fixed) and are reported as annotations.

Bugs that are still open are encoded as `test.fail(...)` (expected failure, named bug id) or
`test.fixme(...)` (feature not built yet); remove the marker once the fix lands.

## Tape format (`e2e/tapes/*.json`)

```jsonc
{
  "version": 1,
  "name": "two-questions",
  "source": "trace:turn-…",            // or live:<turn_id>
  "soul": { "id": "soul", "name": "Mono" },
  "place": "web:soul:219e62b3",
  "title": "…", "turnId": "turn-…", "startedAtMs": 0,
  "userText": "prompt typed into the composer",
  "messagesBefore": [],                  // GET /messages before sending
  "segments": [                          // SSE responses, consumed in order
    { "route": "chat", "delayMs": 0, "events": [ { "type": "turn_started", "turn_id": "…" }, … ] },
    { "route": "turn", "events": [ … ] } // each GET /api/turns/:id/stream (reattach)
  ],
  "messagesAfter": [ … ]                 // GET /messages after the turn finished (reload)
}
```

Events are the exact `data:` payloads of the backend SSE (`turn_part`, `tool_call`,
`task_update`, `question_asked`, `bg_started`, `delta`, `reasoning`, `phase`, `error`,
`turn_exit`, `done`, …). Semantics mirror `crates/web/src/turn_registry.rs`:

- A segment ending in `turn_exit` with `waiting_for_question` / `waiting_background` /
  `awaiting_approval` **parks** the turn. `GET /api/turns/active` then lists it as running;
  an early reattach gets a replay of the parked state, not the next segment.
- The next segment is released by a resume: `POST /api/questions/:id/reply|dismiss`, or
  `backend.resume()` in the test (emits global `turn.resumed` on `/api/events/stream`).
- After the last segment ends with `done`, `/messages` returns `messagesAfter`.
- Recorded timestamps are shifted so the turn "finished just now".
- Unknown read endpoints answer `{}`. Each segment is one HTTP body, so all events in a segment
  arrive together; split a tape into more segments to observe intermediate states.

## Making new tapes

```bash
# From a real running harness (cookie is only sent, never stored). Parked turns are followed:
# answer in the browser and the recorder reattaches after each turn.resumed.
node e2e/record-tape.mjs --url http://127.0.0.1:8787 --cookie "<session cookie>" \
  --place web:soul:abc123 --prompt "…" --out e2e/tapes/new.json   # behind a proxy: --prefix <the client monoApiBasePrefix>

# From a persisted web_turn_traces.json (read-only), parking on Ask cards / background jobs:
node e2e/record-tape.mjs --from-trace <data>/web_turn_traces.json --turn turn-… \
  --park question,job --park-limit 1 --out e2e/tapes/new.json
```

The committed tapes come from real turns of the parity tenant (`--from-trace`, payloads
trimmed to 300 chars); `mixed-tools.json` was then cut to 5 completed + 1 refused tool calls.
Review new tapes for secrets before committing.
