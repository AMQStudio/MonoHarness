#!/usr/bin/env node
/* global process, console, fetch, TextDecoder */
// Records an SSE "tape" (v2 turn envelopes) for the Playwright UI harness (see e2e/README.md).
//
// Live mode (captures a real turn from a running `monoharness web`):
//   node e2e/record-tape.mjs --url http://127.0.0.1:8787 --cookie "mono_session=..." \
//     --place web:soul:abc123 --prompt "Hello" --out e2e/tapes/my-scenario.json
//   The turn stream stays open while the turn is parked (`requires_action`); a segment ends where
//   the connection ends and the recorder reattaches with `?after=<last durable seq>` until the
//   turn is terminal. Afterwards it snapshots GET /messages as the reload fixture.
//
// Trace mode (derives a tape from a persisted `web_turn_traces.json`, read-only):
//   node e2e/record-tape.mjs --from-trace path/to/web_turn_traces.json \
//     --turn turn-123 --park question,job [--park-limit 1] --out e2e/tapes/x.json
//   A trace stores the compacted durable log (`log`); parked kinds are split into a pending
//   frame + `requires_action`, then a resumed segment settles them.
//
// Never pass secrets on shared shells; the cookie is only used for requests and
// is never written to the tape.

import { readFileSync, writeFileSync } from "node:fs";

const PARK_KINDS = { question: "question", job: "background_job", approval: "approval" };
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

const isDurable = (env) => env.ev.type === "turn.status" || env.ev.type === "part.upsert";

/** The same part, but not yet settled: what the stream carried when the turn parked. */
function pendingForm(part) {
  switch (part.kind) {
    case "question": return { ...part, status: "running", state: "pending", question: { ...part.question, answered: false, dismissed: false, answers: [] } };
    case "job": return { ...part, status: "running", state: "running", exit_code: undefined, output_preview: undefined };
    case "approval": return { ...part, status: "running", decision: "pending" };
    default: return part;
  }
}

function messagesFromTrace(place, trace, view) {
  const iso = (ms) => new Date(ms).toISOString();
  const user = { id: `user-${trace.turn_id}`, role: "user", text: trace.user_text, content: trace.user_text, place, timestamp_ms: trace.started_at };
  const text = view.parts.filter((p) => p.kind === "speech").map((p) => p.text).join("\n\n");
  const assistant = {
    id: `asst-${trace.turn_id}`, role: "assistant", place, turn_id: trace.turn_id, text, content: text,
    status: view.status, parts: view.parts,
    meta: { started_at: iso(trace.started_at), finished_at: iso(trace.finished_at), duration_ms: trace.duration_ms, ...(view.error ? { error: view.error } : {}) },
  };
  return [user, assistant];
}

/** Minimal fold of a compacted trace log (upserts at their first seq, last status wins). */
function foldLog(log) {
  const parts = [];
  let status = "completed";
  let error;
  for (const env of log) {
    if (env.ev.type === "part.upsert") parts.push({ ...env.ev.part, seq: env.seq });
    else if (env.ev.type === "turn.status") { status = env.ev.status; error = env.ev.error; }
  }
  return { status, error, parts: parts.sort((a, b) => a.seq - b.seq) };
}

function tapeFromTrace(file, turnId, parkKinds, parkLimit = Infinity) {
  const all = JSON.parse(readFileSync(file, "utf8"));
  for (const [place, traces] of Object.entries(all)) {
    const raw = traces.find((t) => t.turn_id === turnId);
    if (!raw) continue;
    const trace = trimValue(raw);
    const view = foldLog(trace.log);
    const upserts = trace.log.filter((e) => e.ev.type === "part.upsert");
    const terminal = trace.log.findLast((e) => e.ev.type === "turn.status");
    let seq = 0;
    const frame = (ev) => { const durable = ev.type === "turn.status" || ev.type === "part.upsert"; if (durable) seq += 1; return { v: 2, turn_id: turnId, seq, ts: trace.started_at + seq * 10, ev }; };
    const segments = [{ route: "chat", events: [frame({ type: "turn.status", status: "running" })] }];
    let parked = 0;
    for (const env of upserts) {
      const part = env.ev.part;
      const kind = PARK_KINDS[part.kind];
      const parks = kind && parkKinds.includes(part.kind) && parked < parkLimit;
      if (parks) {
        parked += 1;
        segments.at(-1).events.push(frame({ type: "part.upsert", part: pendingForm(part) }), frame({ type: "turn.status", status: "requires_action", reason: kind }));
        segments.push({ route: "turn", events: [frame({ type: "turn.status", status: "running" }), frame({ type: "part.upsert", part })] });
      } else {
        segments.at(-1).events.push(frame({ type: "part.upsert", part }));
      }
    }
    segments.at(-1).events.push(frame({ type: "turn.status", status: terminal?.ev.status ?? "completed", ...(terminal?.ev.error ? { error: terminal.ev.error } : {}) }));
    return {
      version: 2,
      name: turnId,
      source: `trace:${turnId}`,
      soul: { id: "soul", name: "Mono" },
      place,
      title: trace.user_text.slice(0, 48),
      turnId,
      startedAtMs: trace.started_at,
      userText: trace.user_text,
      messagesBefore: [],
      segments,
      messagesAfter: messagesFromTrace(place, trace, view),
    };
  }
  throw new Error(`turn ${turnId} not found in ${file}`);
}

/* ---------------------------------------------------------------- live mode */

async function readSse(res, onFrame) {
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
        try { onFrame(JSON.parse(data)); } catch { /* partial frame */ }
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
  let lastSeq = 0;
  let terminal = false;
  const capture = async (route, res) => {
    const seg = { route, events: [] };
    segments.push(seg);
    await readSse(res, (env) => {
      if (env.v !== 2) return;
      seg.events.push(env);
      if (env.turn_id) turnId = env.turn_id;
      if (isDurable(env)) lastSeq = env.seq;
      if (env.ev.type === "turn.status" && ["completed", "failed", "interrupted"].includes(env.ev.status)) terminal = true;
    });
  };
  const chatRes = await fetch(`${base}${prefix}/api/sessions/${encodeURIComponent(place)}/chat`, {
    method: "POST",
    headers: { ...headers, ...csrf, "content-type": "application/json" },
    body: JSON.stringify({ text: String(args.prompt) }),
  });
  await capture("chat", chatRes);
  // A parked turn keeps its stream open; if the connection ended anyway, resume from the cursor.
  const needsReattach = () => !terminal && Boolean(turnId);
  while (needsReattach()) {
    console.error(`turn ${turnId} not terminal after seq ${lastSeq}; reattaching with ?after=${lastSeq} (resolve parked cards in the browser)`);
    await capture("turn", await get(`/api/turns/${encodeURIComponent(turnId)}/stream?after=${lastSeq}`));
  }
  const messagesAfter = await (await get(`/api/sessions/${encodeURIComponent(place)}/messages`)).json();
  const list = (m) => (Array.isArray(m) ? m : m.messages ?? []);
  return {
    version: 2, name: String(args.name ?? turnId), source: `live:${turnId}`,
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
