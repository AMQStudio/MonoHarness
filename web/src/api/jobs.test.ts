import { expect, it } from "vitest";
import { normJob } from "./normalize";

// Shapes of `DelegationTask::view_list` and of `GET /api/promises`.
it("reads work that was handed over, and what an assistant will come back to", () => {
  const task = { task_id: "t1", sender_soul_id: "soul", receiver_soul_id: "study", state: "running", message: null, updated_at_ms: 9 };
  expect(normJob({ ...task, title: "Compare offers", place: "web:study" })).toEqual({ id: "t1", title: "Compare offers", state: "running", soul_id: "study", place: "web:study" });
  expect(normJob({ ...task, state: "completed", result: { summary: "Two fit.\nThe rest do not.", status: "completed" } })).toEqual({ id: "t1", title: "Two fit.", state: "done", soul_id: "study", step: "Two fit.\nThe rest do not.", ended_ms: 9 });
  expect(["queued", "failed", "cancelled"].map((state) => normJob({ ...task, state }).state)).toEqual(["running", "failed", "failed"]);
  expect(normJob({ id: "p1", kind: "remind", text: "Ask on Friday", status: "open", soul_id: "soul", place: "web:soul" })).toMatchObject({ id: "p1", title: "Ask on Friday", soul_id: "soul" });
});
