import { expect, it } from "vitest";
import type { UiMessage } from "../api/types";
import { withoutSilentRuns } from "./silentRuns";

const run = (id: string): UiMessage => ({ id, role: "user", text: "Look", schedule: "Class groups" });
const answer = (id: string, over: Partial<UiMessage> = {}): UiMessage => ({ id, role: "assistant", text: "", status: "completed", parts: [], ...over });

it("leaves out only the runs that ended without a word", () => {
  const messages = [
    run("1"), answer("2"),
    run("3"), answer("4", { text: "New task" }),
    run("5"), answer("6", { parts: [{ kind: "approval", action_id: "a", decision: "pending" }] as never }),
    run("7"), answer("8", { status: "running" }),
  ];
  expect(withoutSilentRuns(messages).map((m) => m.id)).toEqual(["3", "4", "5", "6", "7", "8"]);
  const plain = [answer("a", { text: "Hi" })];
  expect(withoutSilentRuns(plain)).toBe(plain);
});
