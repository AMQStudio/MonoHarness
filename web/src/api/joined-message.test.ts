import { describe, expect, it } from "vitest";
import { foldTurn } from "../lib/turnParts";
import { normTurnPart } from "./normalize";

const wire = {
  id: "message:31", seq: 4, step: 1, status: "done", t0: 1, t1: 1, kind: "message",
  text: "Use staging.", attachments: [{ handle_id: "h1", handle: "h1", filename: "notes.md", mime: "text/markdown" }],
};

describe("a message that joined the running turn", () => {
  it("is a part with its text and files", () => {
    const part = normTurnPart(wire);
    expect(part).toMatchObject({ kind: "message", text: "Use staging." });
    expect(part?.kind === "message" ? part.attachments?.map((a) => a.filename) : []).toEqual(["notes.md"]);
  });

  it("is not part of the reply text and stays done when the turn stops", () => {
    const part = normTurnPart(wire);
    if (!part) throw new Error("part expected");
    const view = foldTurn([
      { v: 2, turn_id: "t", seq: 1, ts: 1, ev: { type: "part.upsert", part } },
      { v: 2, turn_id: "t", seq: 2, ts: 2, ev: { type: "turn.status", status: "interrupted" } },
    ]);
    expect(view.parts.map((p) => p.status)).toEqual(["done"]);
  });
});
