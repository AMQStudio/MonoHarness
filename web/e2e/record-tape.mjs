#!/usr/bin/env node
/* global process, console, fetch, TextDecoder, AbortController */
// Records an SSE "tape" for the Playwright UI harness (see e2e/README.md).
//
// Live mode (captures a real turn from a running `monoharness web`):
//   node e2e/record-tape.mjs --url http://127.0.0.1:8787 --cookie "mono_session=..." \
//     --place web:soul:abc123 --prompt "Hello" --out e2e/tapes/my-scenario.json
//   Parked turns (Ask card / approval / background job) are followed: answer in a
//   browser and the recorder reattaches to /api/turns/<id>/stream after each
//   `turn.resumed` global event, until the turn finishes. Afterwards it snapshots
//   GET /messages as the reload fixture.
//
// Trace mode (derives a tape from a persisted `web_turn_traces.json`, read-only):
//   node e2e/record-tape.mjs --from-trace path/to/web_turn_traces.json \
//     --turn turn-123 --park question,job [--park-limit 1] --out e2e/tapes/x.json
//
// Never pass secrets on shared shells; the cookie is only used for requests and
// is never written to the tape.

import { readFileSync, writeFileSync } from "node:fs";

const PARK_REASON = { question: "waiting_for_question", job: "waiting_background" };
const TRIM = 300;

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i];
    if (!key.startsWith("--")) continue;
    const next = argv[i + 1];
    if (next === undefined || next.startsWith("--")) out[key.slice(2)] = true;
    else { out[key.slice(2)] = next; i += 1; }
  }
  return out;
}

function trimValue(value) {
  if (typeof value === "string") return value.length > TRIM ? `${value.slice(0, TRIM)}…` : value;
  if (Array.isArray(value)) return value.slice(0, 20).map(trimValue);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, trimValue(v)]));
  }
  return value;
}

/** Splits persisted ordered parts into the live SSE events the backend publishes. */
function eventsForPart(turnId, part, { unanswered = false } = {}) {
  const tp = (p) => ({ type: "turn_part", turn_id: turnId, part: p });
  switch (part.kind) {
    case "speech":
      return [{ type: "delta", text: `\n\n${part.text}` }, tp(part)];
    case "tool": {
      const running = { ...part.tool_call, status: "running" };
      delete running.result;
      return [
        { type: "tool_call", tool_call: running },
        tp({ ...part, tool_call: running }),
        { type: "phase", phase: "tool_call", tool_name: part.tool_call.name },
        { type: "tool_result", tool_call: part.tool_call },
        tp(part),
      ];
    }
    case "tasks":
      return [{ type: "task_update", tasks: part.tasks }, tp(part)];
    case "question": {
      const q = unanswered ? { ...part.question, answered: false, answers: [] } : part.question;
      return [{ type: "question_asked", ...q }, tp({ ...part, question: q })];
    }
    case "job": {
      const job = unanswered ? { ...part.job, status: "running", exit_code: undefined, output_preview: undefined } : part.job;
      return [{ type: "bg_started", job_id: job.job_id, command: job.command, status: "running" }, tp({ ...part, job })];
    }
    default:
      return [tp(part)];
  }
}

function messagesFromTrace(place, trace) {
  const iso = (ms) => new Date(ms).toISOString();
  const user = { id: `user-${trace.turn_id}`, role: "user", text: trace.user_text, content: trace.user_text, place, timestamp_ms: trace.started_at };
  const assistant = {
    id: `asst-${trace.turn_id}`, role: "assistant", place, turn_id: trace.turn_id,
    text: trace.assistant_text, content: trace.assistant_text, parts: trace.parts,
    ...(trace.reasoning ? { reasoning: trace.reasoning } : {}),
    ...(trace.tool_calls?.length ? { tool_calls: trace.tool_calls } : {}),
    ...(trace.bg_tasks?.length ? { bg_tasks: trace.bg_tasks } : {}),
    ...(trace.tasks?.length ? { tasks: trace.tasks } : {}),
    ...(trace.exit_reason ? { exit_reason: trace.exit_reason } : {}),
    duration_ms: trace.duration_ms, started_at: iso(trace.started_at), finished_at: iso(trace.finished_at),
    ...(trace.error ? { error: trace.error, error_code: trace.error_code, error_upstream_status: trace.error_upstream_status, error_detail: trace.error_detail } : {}),
  };
  return [user, assistant];
}

function tapeFromTrace(file, turnId, parkKinds, parkLimit = Infinity) {
  const all = JSON.parse(readFileSync(file, "utf8"));
  for (const [place, traces] of Object.entries(all)) {
    const raw = traces.find((t) => t.turn_id === turnId);
    if (!raw) continue;
    const trace = trimValue(raw);
    trace.parts = [...trace.parts].sort((a, b) => a.seq - b.seq);
    const segments = [{ route: "chat", events: [{ type: "turn_started", turn_id: turnId }, { type: "phase", phase: "reasoning" }] }];
    if (trace.reasoning) segments[0].events.push({ type: "reasoning", text: trace.reasoning });
    const emitted = [];
    let parked = 0;
    for (const part of trace.parts) {
      const parks = parkKinds.includes(part.kind) && parked < parkLimit;
      if (parks) parked += 1;
      segments.at(-1).events.push(...eventsForPart(turnId, part, { unanswered: parks }));
      emitted.push(part);
      if (parks) {
        const reason = PARK_REASON[part.kind];
        segments.at(-1).events.push({ type: "phase", phase: reason }, { type: "turn_exit", exit_reason: reason });
        // Reattach replay (turn_registry::reattach): started + every committed part so far.
        segments.push({
          route: "turn",
          events: [
            { type: "turn_started", turn_id: turnId },
            ...emitted.map((p) => ({ type: "turn_part", turn_id: turnId, part: p })),
            { type: "phase", phase: "waiting_model" },
          ],
        });
      }
    }
    const tail = segments.at(-1).events;
    if (trace.error) {
      tail.push({ type: "error", message: trace.error, code: trace.error_code, upstream_status: trace.error_upstream_status, technical_detail: trace.error_detail });
    }
    tail.push({ type: "turn_exit", exit_reason: trace.exit_reason ?? "stop" }, { type: "done", ok: !trace.error });
    const soulId = "soul";
    return {
      version: 1,
      name: turnId,
      source: `trace:${turnId}`,
      soul: { id: soulId, name: "Mono" },
      place,
      title: trace.user_text.slice(0, 48),
      turnId,
      startedAtMs: trace.started_at,
      userText: trace.user_text,
      messagesBefore: [],
      segments,
      messagesAfter: messagesFromTrace(place, trace),
    };
  }
  throw new Error(`turn ${turnId} not found in ${file}`);
}

/* ---------------------------------------------------------------- live mode */

async function readSse(res, onEvent) {
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    buf += decoder.decode(value, { stream: true });
    let idx = buf.indexOf("\n\n");
    while (idx >= 0) {
      const chunk = buf.slice(0, idx);
      buf = buf.slice(idx + 2);
      const data = chunk.split("\n").filter((l) => l.startsWith("data:")).map((l) => l.slice(5).trim()).join("");
      if (data && data !== "[DONE]") {
        try { onEvent(JSON.parse(data)); } catch { /* partial frame */ }
      }
      idx = buf.indexOf("\n\n");
    }
  }
}

async function recordLive(args) {
  const base = String(args.url).replace(/\/$/, "");
  const prefix = args.prefix ? String(args.prefix) : "";
  const headers = { cookie: String(args.cookie ?? "") };
  const get = (p, extra = {}) => fetch(`${base}${prefix}${p}`, { headers: { ...headers, ...extra } });
  const status = await (await get("/api/status")).json();
  const csrf = { "x-mono-csrf": status.csrf_token ?? "" };
  const place = String(args.place);
  const messagesBefore = await (await get(`/api/sessions/${encodeURIComponent(place)}/messages`)).json();
  const segments = [];
  let turnId = "";
  let lastExit = "";
  const capture = async (route, res) => {
    const seg = { route, events: [] };
    segments.push(seg);
    lastExit = "";
    await readSse(res, (ev) => {
      seg.events.push(ev);
      if (ev.type === "turn_started" && ev.turn_id) turnId = ev.turn_id;
      if (ev.type === "turn_exit") lastExit = ev.exit_reason;
      if (ev.type === "done") lastExit = "done";
    });
  };
  const chatRes = await fetch(`${base}${prefix}/api/sessions/${encodeURIComponent(place)}/chat`, {
    method: "POST",
    headers: { ...headers, ...csrf, "content-type": "application/json" },
    body: JSON.stringify({ text: String(args.prompt) }),
  });
  await capture("chat", chatRes);
  while (lastExit && lastExit !== "done" && Object.values(PARK_REASON).concat("awaiting_approval").includes(lastExit)) {
    console.error(`turn ${turnId} parked (${lastExit}); resolve it in the browser — waiting for turn.resumed…`);
    const ctrl = new AbortController();
    const events = await fetch(`${base}${prefix}/api/events/stream`, { headers, signal: ctrl.signal });
    await readSse(events, (ev) => {
      if (ev.type === "turn.resumed" && ev.turn_id === turnId) ctrl.abort();
    }).catch(() => undefined);
    await capture("turn", await get(`/api/turns/${encodeURIComponent(turnId)}/stream`));
  }
  const messagesAfter = await (await get(`/api/sessions/${encodeURIComponent(place)}/messages`)).json();
  const list = (m) => (Array.isArray(m) ? m : m.messages ?? []);
  return {
    version: 1, name: String(args.name ?? turnId), source: `live:${turnId}`,
    soul: { id: String(args.soul ?? "soul"), name: "Mono" }, place, title: String(args.prompt).slice(0, 48),
    turnId, startedAtMs: Date.now(), userText: String(args.prompt),
    messagesBefore: list(messagesBefore), segments, messagesAfter: list(messagesAfter),
  };
}

const args = parseArgs(process.argv.slice(2));
if (!args.out || (!args["from-trace"] && !(args.url && args.place && args.prompt))) {
  console.error("usage: see header of e2e/record-tape.mjs");
  process.exit(2);
}
const tape = args["from-trace"]
  ? tapeFromTrace(String(args["from-trace"]), String(args.turn), String(args.park ?? "").split(",").filter(Boolean), Number(args["park-limit"] ?? Infinity))
  : await recordLive(args);
writeFileSync(String(args.out), `${JSON.stringify(tape, null, 2)}\n`);
console.error(`wrote ${args.out}: ${tape.segments.length} segment(s), ${tape.segments.reduce((n, s) => n + s.events.length, 0)} event(s)`);
