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
