import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { TurnEnvelope, TurnView } from "../api/types";
import {
  applyDelta, applyEnvelope, applyFrame, canonicalJson, emptyView, foldTurn,
} from "./turnParts";

const FIXTURES = join(__dirname, "../../../crates/web/tests/fixtures/turn-fold");
const fixtures = readdirSync(FIXTURES).filter((f) => f.endsWith(".json")).sort().map((f) => ({
  name: f.replace(/\.json$/, ""),
  doc: JSON.parse(readFileSync(join(FIXTURES, f), "utf8")) as { envelopes: TurnEnvelope[]; expected_view: TurnView },
}));

describe("turn fold golden parity with Rust", () => {
  it("covers every scenario", () => {
    expect(fixtures.map((f) => f.name)).toEqual(expect.arrayContaining([
      "two-questions", "approval", "denied", "bg-job", "provider-retry", "artifact-inline", "cancelled-mid-tool", "failed-with-tasks", "metrics",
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

import { hasTurnBody, splitTurnSegments } from "./turnParts";

describe("channel waiting state and joined person messages", () => {
  it("puts a person message that joined before anything visible above the assistant block", () => {
    const segments = splitTurnSegments([
      { id: "message:1", seq: 1, step: 0, status: "done", t0: 1, kind: "message", text: "Follow up" },
      { id: "reasoning:2", seq: 2, step: 0, status: "running", t0: 2, kind: "reasoning", text: "Thinking" },
    ]);
    expect(segments.map((s) => s.type)).toEqual(["message", "assistant"]);
    expect(segments[1]).toMatchObject({ type: "assistant", tail: true });
  });

  it("ends the assistant block before a mid-turn person message and resumes under the name after it", () => {
    const segments = splitTurnSegments([
      { id: "speech:1", seq: 1, step: 1, status: "done", t0: 1, kind: "speech", role: "progress", text: "Checking" },
      { id: "message:2", seq: 2, step: 1, status: "done", t0: 2, kind: "message", text: "Also check Room B" },
      { id: "speech:3", seq: 3, step: 2, status: "done", t0: 3, kind: "speech", role: "final", text: "Done." },
    ]);
    expect(segments.map((s) => s.type)).toEqual(["assistant", "message", "assistant"]);
    expect(segments[0]).toMatchObject({ tail: false });
    expect(segments[2]).toMatchObject({ tail: true });
  });

  it("leaves nothing behind for a completed turn without visible words or work", () => {
    expect(hasTurnBody({ status: "completed", parts: [], text: "", pending: false })).toBe(false);
    expect(hasTurnBody({
      status: "completed",
      parts: [{ id: "notice:1", seq: 1, step: 0, status: "done", t0: 1, kind: "notice", level: "info", text: "ok" }],
      text: "",
      pending: false,
    })).toBe(false);
    expect(hasTurnBody({ status: "running", parts: [], text: "", pending: true })).toBe(true);
    expect(hasTurnBody({
      status: "failed",
      parts: [],
      text: "",
      pending: false,
      error: "Could not reach provider",
    })).toBe(true);
  });
});
