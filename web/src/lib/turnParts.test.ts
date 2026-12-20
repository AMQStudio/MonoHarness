import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { TurnEnvelope, TurnPart, TurnView } from "../api/types";
import {
  applyDelta, applyEnvelope, applyFrame, canonicalJson, changedFiles, emptyView, foldTurn, headerMode, segments, statusLine,
  thoughtDurationMs,
} from "./turnParts";

const FIXTURES = join(__dirname, "../../../crates/web/tests/fixtures/turn-fold");
const fixtures = readdirSync(FIXTURES).filter((f) => f.endsWith(".json")).sort().map((f) => ({
  name: f.replace(/\.json$/, ""),
  doc: JSON.parse(readFileSync(join(FIXTURES, f), "utf8")) as { envelopes: TurnEnvelope[]; expected_view: TurnView },
}));

describe("turn fold golden parity with Rust", () => {
  it("covers every scenario", () => {
    expect(fixtures.map((f) => f.name)).toEqual(expect.arrayContaining([
      "two-questions", "approval", "bg-job", "provider-retry", "artifact-inline", "cancelled-mid-tool", "failed-with-tasks", "metrics",
    ]));
  });

  for (const { name, doc } of fixtures) {
    it(`${name}: fold(envelopes) == expected_view byte-for-byte`, () => {
      const view = doc.envelopes.reduce((v, e) => applyFrame(v, e), emptyView());
      expect(canonicalJson(view)).toBe(canonicalJson(doc.expected_view));
    });

    it(`${name}: resume after any cursor equals the full fold`, () => {
      const durable = doc.envelopes.filter((e) => e.ev.type === "turn.status" || e.ev.type === "part.upsert");
      const full = foldTurn(durable);
      for (let k = 0; k <= full.last_seq; k += 1) {
        const resumed = durable.filter((e) => e.seq > k).reduce(applyEnvelope, foldTurn(durable.filter((e) => e.seq <= k)));
        expect(canonicalJson(resumed)).toBe(canonicalJson(full));
      }
    });
  }
});

describe("fold semantics", () => {
  const base = fixtures.find((f) => f.name === "two-questions")!.doc.envelopes;

  it("ignores duplicate durable events", () => {
    const once = foldTurn(base);
    const twice = base.reduce(applyEnvelope, once);
    expect(twice).toBe(once);
  });

  it("a final upsert is authoritative over deltas and drops the draft", () => {
    let view = applyDelta(emptyView(), "speech:draft", "Hel");
    view = applyDelta(view, "speech:draft", "lo wor");
    expect(view.parts.at(-1)).toMatchObject({ id: "speech:draft", status: "running", text: "Hello wor" });
    view = applyEnvelope(view, {
      v: 2, turn_id: "t", seq: 1, ts: 0,
      ev: { type: "part.upsert", part: { id: "speech:3", seq: 0, step: 1, status: "done", t0: 0, kind: "speech", role: "final", text: "Hello world" } },
    });
    expect(view.parts.map((p) => p.id)).toEqual(["speech:3"]);
    expect(view.parts[0]).toMatchObject({ text: "Hello world", seq: 1 });
  });

  it("resync replaces the whole view", () => {
    const view = applyEnvelope(foldTurn(base), {
      v: 2, turn_id: "t", seq: 3, ts: 0, ev: { type: "resync", status: "running", parts: [], },
    });
    expect(view).toMatchObject({ status: "running", parts: [], last_seq: 3 });
  });
});

describe("status line and segments are pure functions of the view", () => {
  it("shows Waiting for a parked background job and Retrying while a retry waits", () => {
    const bgEnvs = fixtures.find((f) => f.name === "bg-job")!.doc.envelopes;
    const bg = foldTurn(bgEnvs.slice(0, bgEnvs.findIndex((e) => e.ev.type === "turn.status" && e.ev.status === "requires_action") + 1));
    expect(bg.status).toBe("requires_action");
    const line = statusLine(bg, { kind: "waiting", label_key: "activity.waiting_background", since_ms: 1000, last_event_ms: 1000 }, 73_000);
    expect(line).toMatchObject({ icon: "wait", label_key: "status.waiting_background", elapsed_ms: 72_000 });
    const retryEnvs = fixtures.find((f) => f.name === "provider-retry")!.doc.envelopes;
    const waiting = retryEnvs.slice(0, retryEnvs.findIndex((e) => e.ev.type === "part.upsert" && e.ev.part.id === "retry:1") + 1).reduce(applyEnvelope, emptyView());
    expect(statusLine(waiting, undefined, 5)).toMatchObject({ icon: "retry", label_key: "status.retrying", args: { attempt: 1 } });
  });

  it("flags a stall after 45s without events and hides the line once terminal", () => {
    const reasoning = { id: "r:1", seq: 1, step: 1, status: "streaming", t0: 0, kind: "reasoning", text: "plan" } as never;
    const view = { ...emptyView(), status: "running" as const, parts: [reasoning] };
    const act = { kind: "model" as const, label_key: "activity.thinking", since_ms: 0, last_event_ms: 0 };
    expect(statusLine(view, act, 44_000)?.stalled).toBe(false);
    expect(statusLine(view, act, 46_000)?.stalled).toBe(true);
    expect(statusLine({ ...view, status: "completed" }, act, 1)).toBeNull();
  });

  it("says waiting for the provider, with elapsed time, until the first token and never cancels", () => {
    const view = { ...emptyView(), status: "running" as const };
    const act = { kind: "model" as const, label_key: "activity.thinking", since_ms: 1_000, last_event_ms: 1_000 };
    // Far past the stall window the line still reports the provider wait, not a stall or a stop.
    expect(statusLine(view, act, 301_000)).toMatchObject({
      icon: "logo", label_key: "status.waiting_provider", elapsed_ms: 300_000, stalled: false,
    });
    const token = { id: "r:1", seq: 1, step: 1, status: "streaming", t0: 2_000, kind: "reasoning", text: "plan" } as never;
    expect(statusLine({ ...view, parts: [token] }, act, 5_000)).toMatchObject({ label_key: "status.thinking" });
  });

  it("counts tools per state (5 ok, 1 failed) and chooses header mode", () => {
    const mk = (i: number, state: "completed" | "error") => ({
      id: `tool:${i}`, seq: i, step: 1, status: state === "error" ? "error" : "done", t0: i, kind: "tool", call_id: `${i}`, name: "x.y", state,
    }) as never;
    const parts = [...Array.from({ length: 5 }, (_, i) => mk(i, "completed")), mk(9, "error")];
    const segs = segments(parts);
    expect(segs).toHaveLength(1);
    expect(segs[0]).toMatchObject({ type: "activity", counts: { ok: 5, failed: 1, running: 0 } });
    expect(headerMode(segs)).toBe("per-segment");
    expect(headerMode(segments(parts.slice(0, 2)))).toBe("single");
  });

  it.each(["system.interaction_request", "chat.send_media"])("hides %s only when a card exists in the same step", (name) => {
    const base = { seq: 1, step: 1, status: "done", t0: 100, t1: 1100 } as const;
    const tool: TurnPart = { ...base, id: "tool:a", kind: "tool", name, state: "completed", call_id: "a" };
    const card: TurnPart = name === "system.interaction_request"
      ? { ...base, id: "question:a", kind: "question", state: "answered", question: { id: "a", header: "Choose", question: "Which one?", options: [] } }
      : { ...base, id: "media:1", kind: "media", items: [{ kind: "document" }] };
    const timeline = segments([
      tool,
      { ...base, id: "s", kind: "summary", text: "Checked files" },
      { ...base, id: "r", kind: "reasoning", text: "Inspect" },
      { ...base, id: "t", kind: "tasks", tasks: [] },
      { ...base, id: "n", kind: "notice", level: "warn", text: "Delayed" },
      card,
    ]);
    expect(timeline).toMatchObject([
      { type: "activity", summary: "Checked files", counts: { ok: 0 }, parts: [{ id: "s" }, { id: "r" }] },
      { type: "content", part: { id: "t" } },
      { type: "activity", parts: [{ id: "n" }] },
      { type: "content", part: { id: card.id } },
    ]);
    expect(headerMode(timeline)).toBe("per-segment");
    expect(segments([tool])).toMatchObject([{ type: "activity", counts: { ok: 1 } }]);
    expect(segments([tool, { ...card, step: 2 }])[0]).toMatchObject({ type: "activity", counts: { ok: 1 } });
    expect(segments([{ ...tool, state: "error" }, card])[0]).toMatchObject({ type: "activity", counts: { failed: 1 } });
  });

  it("thought duration sums reasoning model_ms and ignores the waiting time between", () => {
    const view = foldTurn(fixtures.find((f) => f.name === "cancelled-mid-tool")!.doc.envelopes);
    expect(thoughtDurationMs(view.parts)).toBe(120);
  });
});

describe("changedFiles", () => {
  const tool = (id: string, name: string, extra: Partial<Extract<TurnPart, { kind: "tool" }>> = {}): TurnPart => ({
    id, seq: 0, step: 1, status: "done", t0: 0, kind: "tool", call_id: id, name, state: "completed", ...extra,
  });

  it("lists successful write-like tool paths once, in first-seen order", () => {
    expect(changedFiles([
      tool("a", "workspace.write", { args: { path: "site/index.html" } }),
      tool("b", "fs.apply_patch", { args: { file_path: "src/app.ts" } }),
      tool("c", "workspace.edit", { args: { path: "site/index.html" } }),
      tool("d", "docs.create", { args: {}, result: { path: "notes.md" } }),
    ])).toEqual(["site/index.html", "src/app.ts", "notes.md"]);
  });

  it("ignores reads, mkdir, failed/unfinished calls, directories and pathless calls", () => {
    expect(changedFiles([
      tool("a", "workspace.read", { args: { path: "a.txt" } }),
      tool("b", "workspace.mkdir", { args: { path: "site" } }),
      tool("c", "workspace.write", { args: { path: "b.txt" }, is_error: true }),
      tool("d", "workspace.write", { args: { path: "c.txt" }, state: "running" }),
      tool("e", "workspace.write", { args: { path: "dir/" } }),
      tool("f", "workspace.write", { args: { content: "x" } }),
      { id: "s", seq: 0, step: 1, status: "done", t0: 0, kind: "speech", role: "final", text: "wrote d.txt" },
    ])).toEqual([]);
  });
});
