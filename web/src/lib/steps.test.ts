import { describe, expect, it } from "vitest";
import type { ActionText, UiMessage } from "../api/types";
import { DICTS } from "../i18n";
import { asstMsg, ev, part } from "../test-utils/turnFrames";
import { actionSentence, hasChanges, inNoteNames, sentenceText, statusOf, summaryOf, turnBlocks } from "./steps";
import { fileChanges } from "./display";

const t = DICTS.en;
const RUN: ActionText = {
  kind: "exec", label: "Run Commands", subject: "npm test",
  activity: { en: { running: "Running {subject}", done: "Ran {subject}" }, id: { running: "Menjalankan {subject}", done: "Menjalankan {subject}" } },
};
const READ: ActionText = { kind: "read", label: "Read Files", subject: "a.md" };
const WRITE: ActionText = { kind: "write", label: "Write Files", subject: "b.md" };
const parts = (events: Parameters<typeof asstMsg>[1]) => asstMsg("a", events).parts ?? [];
/** Every visible text of a turn, block by block. */
const texts = (events: Parameters<typeof asstMsg>[1], locale = "en") => turnBlocks(parts(events), locale, DICTS[locale as "en" | "id"]).map((b) =>
  b.type === "steps" ? sentenceText(summaryOf(b.steps, DICTS[locale as "en" | "id"])) : b.part.kind);

describe("the sentence of an action", () => {
  it("is the manifest's own in the page's language, else one for its kind, else its label", () => {
    expect(sentenceText(actionSentence(RUN, "done", "id", DICTS.id))).toBe("Menjalankan npm test");
    expect(sentenceText(actionSentence(READ, "running", "en", t))).toBe("Reading a.md");
    expect(sentenceText(actionSentence({ label: "Send Polls", kind: "write" }, "done", "en", t))).toBe("Used Send Polls");
    expect(sentenceText(actionSentence(undefined, "done", "en", t))).toBe("Used a tool");
  });

  it("never shows a capability id", () => {
    const all = texts([ev.tool("1", "acme.secret_tool", "completed"), ev.speech("s", "x"), ev.tool("2", "acme.secret_tool", "error", { is_error: true, action: READ })]);
    expect(all.join(" ")).not.toContain("acme");
  });
});

describe("the summary of finished steps", () => {
  it("names a single step, and counts several by what they did", () => {
    expect(texts([ev.tool("1", "x", "completed", { action: RUN })])).toEqual(["Ran npm test"]);
    expect(texts([
      ev.tool("1", "x", "completed", { action: READ }), ev.tool("2", "x", "completed", { action: READ }),
      ev.tool("3", "x", "completed", { action: RUN }), ev.tool("4", "x", "completed", { action: WRITE }),
    ])).toEqual(["Read 2 items, ran 1 command, changed 1 item"]);
  });

  it("says what did not work and what was not allowed, never as done", () => {
    expect(texts([
      ev.tool("1", "x", "completed", { action: READ }), ev.tool("2", "x", "completed", { action: RUN, result: { exit_code: 2 } }),
      ev.tool("3", "x", "denied", { action: WRITE }),
    ])).toEqual(["Read 1 item · 1 didn’t work · 1 not allowed"]);
    expect(texts([ev.tool("3", "x", "denied", { action: WRITE })])).toEqual(["Changing b.md · blocked by a safety rule"]);
    expect(texts([ev.tool("3", "x", "denied", { action: WRITE }), ev.approval("3", "denied")])).toEqual(["Changing b.md · not allowed"]);
  });

  it("keeps prose between the steps it was said between", () => {
    expect(texts([ev.speech("0", "A"), ev.tool("1", "x", "completed", { action: READ }), ev.speech("2", "B"), ev.tool("3", "x", "completed", { action: RUN })]))
      .toEqual(["speech", "Read a.md", "speech", "Ran npm test"]);
  });

  it("is not cut in two by the plan, which has its own place", () => {
    expect(texts([ev.tool("1", "x", "completed", { action: READ }), ev.tasks([{ id: "t", title: "T", status: "completed" }]), ev.tool("2", "x", "completed", { action: READ })])).toEqual(["Read 2 items"]);
  });

  it("shows the final words once when an attempt was redone", () => {
    const dropped = part("speech:retried:1", "incomplete", { kind: "speech", role: "progress", text: "Rea", incomplete_reason: "retried" });
    expect(texts([dropped, ev.speech("1", "Ready.")])).toEqual(["speech"]);
  });

  it("leaves a question to its card", () => {
    expect(texts([ev.tool("ix", "system.interaction_request", "completed"), ev.question({ id: "ix" }, "answered")])).toEqual(["question"]);
  });
});

describe("the status line", () => {
  const line = (events: Parameters<typeof asstMsg>[1], opts: Parameters<typeof asstMsg>[2], locale: "en" | "id" = "en") => {
    const status = statusOf(asstMsg("a", events, opts), locale, DICTS[locale]);
    return status && [status.mark, sentenceText(status.sentence)];
  };
  it("says the one thing that happens now", () => {
    expect(line([], { status: "running" })).toEqual(["work", "Thinking"]);
    expect(line([ev.tool("1", "x", "running", { action: RUN })], { status: "running" }, "id")).toEqual(["work", "Menjalankan npm test"]);
    expect(line([], { status: "running", extra: { preview_text: "Hel" } })).toEqual(["work", "Writing"]);
    expect(line([ev.retry(2)], { status: "running" })).toEqual(["work", "Retrying (#2)…"]);
    expect(line([ev.retry(1)], { status: "running", extra: { preview_text: "[CHUNK-01]" } }, "id")).toEqual(["work", "Menulis"]);
  });
  it("says which step the model is writing, before its subject is known", () => {
    const activity = { kind: "model" as const, label_key: "activity.writing_call", since_ms: 5, last_event_ms: 5, action: { label: "Search", activity: { en: { running: "Searching for “{subject}”", done: "Searched" } } } };
    expect(line([], { status: "running", extra: { activity } })).toEqual(["work", "Searching for…"]);
    expect(line([ev.tool("1", "x", "running", { action: RUN })], { status: "running", extra: { activity } })).toEqual(["work", "Running npm test"]);
  });
  it("tells waiting for the person from waiting for a background job", () => {
    expect(line([ev.approval("1", "pending")], { status: "requires_action", reason: "approval" })).toEqual(["you", "Waiting for your answer"]);
    expect(line([ev.job("j", "running", { command: "make" })], { status: "requires_action", reason: "background_job" })).toEqual(["work", "Running make in the background"]);
  });
  it("is gone when the turn is over", () => {
    for (const status of ["completed", "failed", "interrupted"] as const) expect(line([], { status })).toBeNull();
    expect(statusOf({ id: "a", role: "assistant", text: "" } as UiMessage, "en", t)).toBeNull();
  });
});

describe("what a turn changed", () => {
  it("is nothing when it only read, or was not allowed to change", () => {
    expect(hasChanges(parts([ev.tool("1", "x", "completed", { action: READ })]))).toBe(false);
    expect(hasChanges(parts([ev.tool("1", "x", "denied", { action: WRITE })]))).toBe(false);
    expect(hasChanges(parts([ev.tool("1", "x", "completed", { action: RUN })]))).toBe(true);
  });
  it("lists written paths once, in order, and only those that worked", () => {
    expect(fileChanges(parts([
      ev.tool("1", "x", "completed", { action: WRITE, args: { path: "b.md" } }), ev.tool("2", "x", "completed", { action: READ, args: { path: "a.md" } }),
      ev.tool("3", "x", "error", { action: WRITE, args: { path: "c.md" }, is_error: true }), ev.tool("4", "x", "completed", { action: WRITE, args: { path: "b.md" } }),
    ]))).toEqual([{ path: "b.md", edits: [], added: 0, removed: 0 }]);
  });
});

describe("side task jobs", () => {
  it("keeps running task lines visible with activity and shows done tasks cleanly", () => {
    const running = ev.job("act-1", "running", {
      command: "Check pricing",
      place: "task:act-1",
      activity: "thinking",
    } as Record<string, unknown>);
    const blocks = turnBlocks(asstMsg("a", [running], { status: "running" }).parts ?? [], "en", t);
    expect(blocks).toHaveLength(1);
    expect(blocks[0].type).toBe("steps");
    if (blocks[0].type === "steps") {
      expect(sentenceText(blocks[0].steps[0].sentence)).toBe("Task: Check pricing · thinking");
    }

    const done = ev.job("act-1", "exited", {
      command: "Check pricing",
      place: "task:act-1",
      exit_code: 0,
      output_preview: "Starts at $20/mo.",
    } as Record<string, unknown>);
    expect(texts([done])).toEqual(["Task done: Check pricing"]);
    expect(texts([done], "id")).toEqual(["Tugas selesai: Check pricing"]);
  });

  it("shows the running task title and activity on the status line while waiting", () => {
    const running = ev.job("act-1", "running", {
      command: "Check docs",
      place: "task:act-1",
      activity: "waiting_approval",
    } as Record<string, unknown>);
    const status = statusOf(
      asstMsg("a", [running], { status: "requires_action", reason: "background_job" }),
      "en",
      t,
    );
    expect(status && sentenceText(status.sentence)).toBe("Task: Check docs · waiting for approval");
  });
});

it("names notes as people know them, and leaves everything else as it is", () => {
  expect(inNoteNames("Add to catatan/utang-pelanggan.md, then `a/stok.csv`.")).toBe("Add to “Utang pelanggan”, then “Stok”.");
  for (const same of ["Fix src/main.rs", "Read README.md", "Ask what they owe, and/or when"]) expect(inNoteNames(same)).toBe(same);
});
