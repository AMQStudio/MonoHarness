import { describe, expect, it } from "vitest";
import type { DisplayItem, TurnPart } from "../api/types";
import { diffRows, fileChanges, terminalLines } from "./display";

const diff = (path: string, change: "created" | "modified" | "deleted", patch = ""): DisplayItem => ({ type: "diff", path, change, patch });
const tool = (display: DisplayItem[], over: object = {}) =>
  ({ id: "tool:1", kind: "tool", call_id: "1", name: "x", state: "completed", status: "done", display, ...over }) as unknown as TurnPart;

describe("diffRows", () => {
  it("numbers both sides and keeps lines that look like headers", () => {
    expect(diffRows("@@ -3,2 +3,3 @@\n same\n--- gone\n+++ came\n+more\n\\ No newline at end of file\n")).toEqual([
      { mark: "@", text: "@@ -3,2 +3,3 @@" },
      { mark: " ", old: 3, now: 3, text: "same" },
      { mark: "-", old: 4, text: "-- gone" },
      { mark: "+", now: 4, text: "++ came" },
      { mark: "+", now: 5, text: "more" },
    ]);
  });
  it("shows hidden characters that reorder text", () => {
    expect(diffRows("+a\u202eb")[0].text).toBe("a<U+202E>b");
  });
});

describe("terminalLines", () => {
  it("removes escape codes, also unfinished ones, and leaves markup as text", () => {
    expect(terminalLines("\x1b[31mred\x1b[0m\x1b]8;;http://x\x07link\x1b]8;;\x1b\\\n<b>x</b>\x1b[")).toEqual(["redlink", "<b>x</b>"]);
  });
  it("shows a rewritten line as it ended", () => {
    expect(terminalLines("10%\r50%\r100%\r\ndone\n\n")).toEqual(["100%", "done"]);
  });
});

describe("fileChanges", () => {
  it("adds up several edits of a file and counts lines", () => {
    const [file] = fileChanges([tool([diff("a", "created", "@@ -0,0 +1 @@\n+one\n")]), tool([diff("a", "modified", "@@ -1 +1,2 @@\n-one\n+two\n+three\n")])]);
    expect(file).toMatchObject({ path: "a", change: "created", added: 2, removed: 0 });
    expect(file.edits).toHaveLength(2);
  });
  it("leaves out a file that came and went, and steps that did not work", () => {
    expect(fileChanges([tool([diff("a", "created")]), tool([diff("a", "deleted")]), tool([diff("b", "created")], { state: "error" })])).toEqual([]);
  });
  it("leaves out a folder that holds a changed file, but keeps one alone", () => {
    const wrote = (path: string) => tool([], { action: { kind: "write" }, args: { path } });
    expect(fileChanges([wrote("a/b"), wrote("a/b/c.md"), wrote("a/bc")]).map((f) => f.path)).toEqual(["a/b/c.md", "a/bc"]);
    expect(fileChanges([wrote("a/b/")]).map((f) => f.path)).toEqual(["a/b/"]);
  });
});
