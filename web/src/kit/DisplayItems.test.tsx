import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DisplayItem, UiMessage } from "../api/types";
import { fileChanges } from "../lib/display";
import { CHANGES_TAB, useStore } from "../store";
import { ChangesCard, ChangesPanel, DisplayItems } from "./DisplayItems";

const HOSTILE = "<img src=x onerror=alert(1)>";
const items: DisplayItem[] = [
  { type: "diff", path: "src/a.ts", change: "modified", patch: `@@ -1,2 +1,2 @@\n same\n-one\n+${HOSTILE}\n` },
  { type: "diff", path: "b.md", change: "created", patch: "@@ -0,0 +1 @@\n+new\n" },
];
const message = {
  id: "a1", role: "assistant", text: "", status: "completed",
  parts: [{ id: "tool:1", kind: "tool", call_id: "1", name: "x", state: "completed", status: "done", step: 1, seq: 1, t0: 1, display: items }],
} as unknown as UiMessage;
const card = () => <ChangesCard messageId="a1" files={fileChanges(message.parts ?? [])} />;

beforeEach(() => useStore.setState({ resolvedLocale: "en", messages: [message], changes: null, panel: null }));
afterEach(() => vi.unstubAllGlobals());

describe("changed files", () => {
  it("lists each file with its lines in words and opens it", () => {
    render(card());
    const [first, second] = screen.getAllByRole("button");
    expect(first).toHaveTextContent("src/a.ts");
    expect(first).toHaveTextContent("added 1, removed 1 lines");
    expect(second).toHaveTextContent("New");
    fireEvent.click(second);
    expect(useStore.getState()).toMatchObject({ panel: CHANGES_TAB, changes: { messageId: "a1", path: "b.md" } });
  });

  it("goes through the files with the keyboard and stops at the ends", () => {
    useStore.setState({ changes: { messageId: "a1", path: "src/a.ts" } });
    render(<ChangesPanel />);
    const panel = screen.getByTestId("changes-panel");
    expect(panel).toHaveTextContent("1 of 2");
    fireEvent.keyDown(panel, { key: "ArrowDown", altKey: true });
    expect(screen.getByRole("heading")).toHaveTextContent("b.md");
    fireEvent.keyDown(panel, { key: "ArrowDown", altKey: true });
    expect(screen.getByRole("heading")).toHaveTextContent("b.md");
    fireEvent.click(screen.getByRole("button", { name: "Previous file" }));
    expect(screen.getByRole("heading")).toHaveTextContent("src/a.ts");
  });

  it("says added and removed without colour, and shows markup as text", () => {
    useStore.setState({ changes: { messageId: "a1", path: "src/a.ts" } });
    const { container } = render(<ChangesPanel />);
    const diff = within(screen.getByRole("group", { name: "src/a.ts" }));
    expect(diff.getByText("Added:")).toBeInTheDocument();
    expect(diff.getByText("Removed:")).toBeInTheDocument();
    expect(diff.getByText(HOSTILE)).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
  });
});

describe("putting files back", () => {
  const answer = (status: number, body: object) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const kept = { state: "applied", running: false, restored: false, files: [{ path: "src/a.ts", kind: "changed" }, { path: "b.md", kind: "created" }, { path: "made-by-command.log", kind: "created" }] };
  const server = (...answers: Response[]) => {
    const asked = vi.fn(async (_url: string, _init?: RequestInit) => answers.shift() ?? answer(500, {}));
    vi.stubGlobal("fetch", asked);
    render(<ChangesCard messageId="a1" turnId="turn-1" soulId="bot-2" files={fileChanges(message.parts ?? [])} />);
    return asked;
  };

  it("also names what a command made, puts all back and applies it again", async () => {
    const asked = server(answer(200, kept), answer(200, { ...kept, state: "restored", restored: ["b.md"], skipped: [{ path: "src/a.ts", reason: "too large" }] }), answer(200, kept));
    fireEvent.click(await screen.findByRole("button", { name: "Put back" }));
    expect(screen.getByText("made-by-command.log")).toBeInTheDocument();
    expect(await screen.findByText("3 items put back")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("src/a.ts");
    expect(asked.mock.calls[0]![0]).toContain("/api/tasks/turn-1/changes?soul_id=bot-2");
    fireEvent.click(screen.getByRole("button", { name: "Apply again" }));
    expect(await screen.findByText("3 items changed")).toBeInTheDocument();
    expect(asked.mock.calls[2]![0]).toContain("/api/tasks/turn-1/reapply");
  });

  it("opens a file that is still there, and leaves out what ended as it was", async () => {
    const files = [{ path: "b.md", kind: "created", handle: "ws/bot-2/b.md", mime: "text/markdown" }];
    vi.stubGlobal("fetch", vi.fn(async () => answer(200, { ...kept, plugin_id: "work", files })));
    const folder = { path: "made-and-gone", edits: [], added: 0, removed: 0 };
    render(<ChangesCard messageId="a1" turnId="turn-1" files={[folder]} />);
    fireEvent.click(await screen.findByRole("button", { name: /b\.md/ }));
    expect(screen.queryByText("made-and-gone")).toBeNull();
    expect(useStore.getState().pluginPreview).toMatchObject({ name: "b.md", mime: "text/markdown", streamUrl: expect.stringContaining("/api/plugins/work/blob/") });
  });

  it("asks before it overwrites a file that changed since", async () => {
    const asked = server(answer(200, kept), answer(409, { error: "conflict", conflicts: ["b.md"] }), answer(200, { ...kept, state: "restored" }));
    fireEvent.click(await screen.findByRole("button", { name: "Put back" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("b.md");
    fireEvent.click(screen.getByRole("button", { name: "Overwrite" }));
    expect(await screen.findByText("3 items put back")).toBeInTheDocument();
    expect(JSON.parse(String(asked.mock.calls[2]![1]?.body))).toEqual({ force: ["b.md"], soul_id: "bot-2" });
  });

  it("offers nothing when no change was kept", async () => {
    const asked = server(answer(404, { error: "not_found" }));
    await waitFor(() => expect(asked).toHaveBeenCalled());
    expect(screen.queryByRole("button", { name: "Put back" })).toBeNull();
  });
});

describe("a command", () => {
  const terminal = (over: object = {}): DisplayItem => ({ type: "terminal", command: "npm test", output: `\x1b[31m${HOSTILE}\x1b[0m\n`, ...over });

  it("shows output as text without escape codes, and how it ended", () => {
    const { container } = render(<DisplayItems items={[terminal({ exit_code: 2 })]} />);
    expect(screen.getByText(HOSTILE)).toBeInTheDocument();
    expect(screen.getByText("Stopped with code 2")).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
    expect(container.textContent).not.toContain("\x1b");
  });

  it("loads the rest of a long output, and says when that does not work", async () => {
    const fetched = vi.fn().mockResolvedValueOnce({ ok: false, status: 404 }).mockResolvedValueOnce({ ok: true, text: async () => "first\nlast\n" });
    vi.stubGlobal("fetch", fetched);
    render(<DisplayItems items={[terminal({ output: "last\n", truncated: true, full: "att:web:1" })]} />);
    expect(screen.getByText("This is only the end of a long output.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be loaded");
    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    await waitFor(() => expect(screen.getByText("first")).toBeInTheDocument());
    expect(screen.queryByRole("button", { name: "Show all" })).toBeNull();
  });
});
