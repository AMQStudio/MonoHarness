/** Typed results of tools: changed files, command output, files. Their text is untrusted and only ever shown as text. */
import type { DisplayItem, TurnPart } from "../api/types";

export interface DiffRow { mark: "+" | "-" | " " | "@"; old?: number; now?: number; text: string }

export type DiffItem = Extract<DisplayItem, { type: "diff" }>;

/** A file a turn changed. Without `change` only its path is known. */
export interface FileChange {
  path: string;
  change?: DiffItem["change"];
  /** The edits, in order. */
  edits: DiffItem[];
  added: number;
  removed: number;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** Rows of the hunks of a unified diff. */
export function diffRows(patch: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let old = 0;
  let now = 0;
  const lines = patch.split("\n");
  if (lines.at(-1) === "") lines.pop();
  for (const line of lines) {
    const hunk = HUNK.exec(line);
    if (hunk) {
      old = Number(hunk[1]);
      now = Number(hunk[2]);
      rows.push({ mark: "@", text: line });
      continue;
    }
    const text = plainText(line.slice(1));
    if (line[0] === "+") rows.push({ mark: "+", now: now++, text });
    else if (line[0] === "-") rows.push({ mark: "-", old: old++, text });
    else if (line[0] !== "\\") rows.push({ mark: " ", old: old++, now: now++, text });
  }
  return rows;
}

/* eslint-disable no-control-regex */
const OSC = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?/g;
const CSI = /\x1b\[[0-?]*[ -/]*[@-~]/g;
const ESCAPE = /\x1b[ -/]*[0-~]?/g;
const CONTROL = /[\x00-\x08\x0b-\x1f\x7f-\x9f]/g;
/* eslint-enable no-control-regex */
/** Characters that change the order in which text is shown, so that it reads as something else. */
const REORDER = /[\u202a-\u202e\u2066-\u2069]/g;

/** One line without control characters; hidden reordering is made visible. */
function plainText(line: string): string {
  return line.replace(CONTROL, "").replace(REORDER, (c) => `<U+${c.charCodeAt(0).toString(16).toUpperCase()}>`);
}

/** What a terminal would show in the end: no escape codes, and a line written again replaces itself. */
export function terminalLines(output: string): string[] {
  const text = output.replace(OSC, "").replace(CSI, "").replace(ESCAPE, "");
  const lines = text.split("\n").map((line) => {
    const whole = line.endsWith("\r") ? line.slice(0, -1) : line;
    return plainText(whole.slice(whole.lastIndexOf("\r") + 1));
  });
  while (lines.length > 0 && lines.at(-1) === "") lines.pop();
  return lines;
}

/** The files a turn changed, in the order they were first touched. */
export function fileChanges(parts: readonly TurnPart[]): FileChange[] {
  const files = new Map<string, FileChange>();
  const add = (path: string, item?: DiffItem) => {
    const file = files.get(path) ?? { path, edits: [], added: 0, removed: 0 };
    files.set(path, file);
    if (!item) return;
    if (file.change === "created" && item.change === "deleted") {
      files.delete(path);
      return;
    }
    if (file.change === "deleted" && item.change === "created") file.change = "modified";
    else if (file.change !== "created") file.change = item.change;
    if (!item.patch) return;
    file.edits.push(item);
    for (const { mark } of diffRows(item.patch)) {
      if (mark === "+") file.added += 1;
      if (mark === "-") file.removed += 1;
    }
  };
  for (const part of parts) {
    if (part.kind !== "tool" || part.state !== "completed" || part.is_error) continue;
    const diffs = (part.display ?? []).filter((item) => item.type === "diff");
    for (const item of diffs) add(item.path, item);
    if (diffs.length > 0 || part.action?.kind !== "write") continue;
    const path = (part.args as { path?: unknown } | undefined)?.path;
    if (typeof path === "string" && path.trim()) add(path.trim());
  }
  // What a new file lost again on the way was never there before.
  for (const file of files.values()) if (file.change === "created") Object.assign(file, { added: Math.max(0, file.added - file.removed), removed: 0 });
  // A folder that was only made to hold a changed file says nothing more.
  const paths = [...files.keys()];
  return [...files.values()].filter((file) => file.change || !paths.some((path) => path !== file.path && path.startsWith(`${file.path.replace(/\/+$/, "")}/`)));
}
