import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TurnEnvelope } from "../api/types";
import { effortInUse, modelInUse } from "../lib/models";
import { useStore } from "../store";
import { chatStoreState, renderWithStore } from "../test-utils/render";
import { ev, frames } from "../test-utils/turnFrames";
import { Chat } from "./ChatCanvas";
import { defaultApiClient, setMonoApiClient, type MonoApiClient } from "./client";

const PLACE = "web:soul:1";
const { sendMessage } = useStore.getState();
const field = () => screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
const type = (value: string) => fireEvent.change(field(), { target: { value, selectionStart: value.length } });
const queue = () => (useStore.getState().queueByPlace[PLACE] ?? []).map((m) => m.text);

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({ ...chatStoreState([]), activePlace: PLACE, sessionsBySoul: { soul: [{ place: PLACE, soul_id: "soul", title: "Recent" }] }, drafts: {}, queueByPlace: {}, messagesByPlace: {}, deploymentMode: "local", sendMessage, contributions: null });
});
afterEach(() => { setMonoApiClient(null); vi.restoreAllMocks(); });

/** Turns that stay open until the test ends them. */
function openTurns() {
  const sent: { text: string; model?: string; effort?: string; attachments?: string[]; place: string }[] = [];
  const ends: ((last: TurnEnvelope[]) => void)[] = [];
  setMonoApiClient(Object.assign(Object.create(defaultApiClient) as MonoApiClient, {
    listApprovals: async () => [],
    cancelChat: async () => { ends.at(-1)?.(frames(`turn-${ends.length}`, [ev.status("interrupted")], 2)); },
    streamChat: async function* (place: string, body: { text: string }) {
      const n = sent.push({ ...body, place });
      yield* frames(`turn-${n}`, [ev.status("running")]);
      yield* await new Promise<TurnEnvelope[]>((resolve) => { ends.push(resolve); });
    },
  }));
  const end = (status: "completed" | "failed") => act(async () => {
    const n = ends.length;
    ends[n - 1](frames(`turn-${n}`, [ev.speech("s", "ok"), ev.status(status, undefined, status === "failed" ? { code: "upstream_error", message: "x" } : undefined)], 2));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  return { sent, end };
}

describe("sending", () => {
  it("Enter sends, Shift+Enter does not, and an empty field cannot be sent", async () => {
    const send = vi.fn(async () => undefined);
    useStore.setState({ sendMessage: send });
    renderWithStore(<Chat />);
    expect(screen.getByRole("button", { name: "Send message" })).toBeDisabled();
    type("Hello");
    fireEvent.keyDown(field(), { key: "Enter", shiftKey: true });
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(send).toHaveBeenCalledWith("Hello");
    expect(field()).toHaveValue("");
  });

  it("while a turn works, Enter queues; the queue goes on by itself after an answer, one message per turn", async () => {
    const { sent, end } = openTurns();
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    for (const text of ["two", "three"]) {
      type(text);
      expect(screen.getByRole("button", { name: "Send when this is finished" })).toBeEnabled();
      fireEvent.keyDown(field(), { key: "Enter" });
    }
    expect(within(screen.getByRole("list", { name: "Waiting to be sent" })).getAllByRole("listitem").map((x) => x.textContent)).toEqual([expect.stringContaining("two"), expect.stringContaining("three")]);
    expect(sent.map((m) => m.text)).toEqual(["one"]);
    await end("completed");
    await waitFor(() => expect(sent.map((m) => m.text)).toEqual(["one", "two"]));
    expect(queue()).toEqual(["three"]);
  });

  it("the queue waits after a failure, and after Stop; a message can be removed", async () => {
    const { sent, end } = openTurns();
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    await end("failed");
    expect(sent).toHaveLength(1);
    expect(queue()).toEqual(["two"]);
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(queue()).toEqual([]);
  });

  it("Send now stops the turn and sends that message to the chat it was written in", async () => {
    const { sent } = openTurns();
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Send now" }));
    await waitFor(() => expect(sent.map((m) => [m.text, m.place])).toEqual([["one", PLACE], ["two", PLACE]]));
    expect(useStore.getState().messages.find((m) => m.role === "assistant")?.status).toBe("interrupted");
  });

  it("asks before the page closes only while something is queued", () => {
    renderWithStore(<Chat />);
    const closing = () => { const e = new Event("beforeunload", { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; };
    expect(closing()).toBe(false);
    act(() => useStore.setState({ queueByPlace: { "web:other": [{ id: "q", text: "later", attachments: [] }] } }));
    expect(closing()).toBe(true);
  });
});

describe("drafts", () => {
  it("stay with their chat, survive a reload and go when sent", () => {
    useStore.setState({ sendMessage: vi.fn(async () => undefined) });
    renderWithStore(<Chat />);
    type("half a thought");
    act(() => useStore.setState({ activePlace: "web:other" }));
    expect(field()).toHaveValue("");
    act(() => useStore.setState({ activePlace: PLACE }));
    expect(field()).toHaveValue("half a thought");
    expect(JSON.parse(localStorage.getItem("mono_drafts") ?? "{}")).toEqual({ [PLACE]: "half a thought" });
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(JSON.parse(localStorage.getItem("mono_drafts") ?? "{}")).toEqual({});
  });
});

it("deleting a chat drops its draft and its queue", async () => {
  vi.spyOn(defaultApiClient, "deleteSession").mockResolvedValue();
  useStore.setState({ drafts: { [PLACE]: "a", "web:other": "b" }, queueByPlace: { [PLACE]: [{ id: "q", text: "later", attachments: [] }] } });
  await useStore.getState().deleteSession(PLACE, "soul");
  expect(useStore.getState().drafts).toEqual({ "web:other": "b" });
  expect(JSON.parse(localStorage.getItem("mono_drafts") ?? "{}")).toEqual({ "web:other": "b" });
  expect(useStore.getState().queueByPlace).toEqual({});
});

describe("model and thinking level", () => {
  const models = [
    { alias: "plain", display_name: "Plain", provider: "ollama", floating: false, retired: false, current: true },
    { alias: "deep", display_name: "Deep", provider: "deepseek", supports_reasoning: true, efforts: ["off", "low", "high", "max"], floating: false, retired: false, current: false },
    { alias: "old", display_name: "Old", provider: "ollama", floating: false, retired: true, current: false },
  ];

  it("groups models by account, leaves out retired ones, and offers only levels the model declares", async () => {
    useStore.setState({ models, souls: [], composerEffort: "medium" });
    renderWithStore(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: "Model: Plain" }));
    const menu = await screen.findByTestId("model-popover");
    expect(within(menu).getAllByRole("group").map((g) => g.getAttribute("aria-label"))).toEqual(["Ollama", "DeepSeek"]);
    expect(within(menu).queryByText("Old")).toBeNull();
    expect(within(menu).queryByRole("radiogroup")).toBeNull();
    fireEvent.click(within(menu).getByRole("menuitemradio", { name: "Deep" }));
    // "medium" is not one of its levels: the nearest is used, and named because it is not the usual one.
    fireEvent.click(await screen.findByRole("button", { name: "Model: Deep, High" }));
    expect(within(await screen.findByTestId("model-popover")).getAllByRole("radio").map((r) => r.textContent)).toEqual(["Off", "Low", "High", "Max"]);
  });

  it("sends no level to a model that declares none", async () => {
    const { sent } = openTurns();
    useStore.setState({ models, composerModel: "plain", composerEffort: "high" });
    void useStore.getState().sendMessage("hi");
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ model: "plain" });
    expect(sent[0].effort).toBeUndefined();
  });

  it("a hosted account never gets a model it may not use", () => {
    const state = { ...useStore.getState(), models, souls: [], composerModel: "old" };
    expect(modelInUse({ ...state, deploymentMode: "managed" }).alias).toBe("plain");
    expect(modelInUse({ ...state, deploymentMode: "local" }).alias).toBe("old");
    expect(effortInUse({ ...state, composerModel: "deep", composerEffort: "low" })).toBe("low");
  });
});

describe("permission", () => {
  it("names what the server does in each mode and saves the choice", async () => {
    renderWithStore(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: /^When Mono wants to do something: Doesn’t ask/ }));
    const menu = await screen.findByTestId("permission-popover");
    const options = within(menu).getAllByRole("menuitemradio");
    expect(options.map((o) => o.textContent)).toEqual([
      expect.stringContaining("Asks for risky steps"), expect.stringMatching(/Doesn’t ask.*blocked/), expect.stringContaining("No safety checks"),
    ]);
    fireEvent.click(options[0]);
    expect(await screen.findByRole("button", { name: "When Mono wants to do something: Asks for risky steps" })).toBeInTheDocument();
  });
});

describe("suggestions", () => {
  it("run a command, insert a plugin command, and mention by keyboard; the field keeps the focus", async () => {
    useStore.setState({ contributions: { sidebar_views: [], status_bar: [], settings_sections: [], chat_panels: [], message_parts: [], composer_actions: [], commands: [{ id: "s", plugin_id: "acme", title: "Search files", entry: "search-files" }] } });
    renderWithStore(<Chat />);
    field().focus();
    type("/sett");
    expect(screen.getByRole("listbox", { name: "Commands" })).toBeInTheDocument();
    expect(document.getElementById(field().getAttribute("aria-activedescendant") ?? "")).toHaveTextContent("/settings");
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(field()).toHaveValue("");
    act(() => useStore.setState({ settingsOpen: false }));
    type("/search");
    fireEvent.keyDown(field(), { key: "Tab" });
    expect(field()).toHaveValue("/search-files ");
    type("Ask @");
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(field()).toHaveValue("Ask @Mono ");
    type("/");
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(document.activeElement).toBe(field());
  });
});

it("a queued message keeps its files", async () => {
  const { sent, end } = openTurns();
  const attachment = { handle: "att:1", filename: "a.txt", mime_type: "text/plain", size_bytes: 1, kind: "file" as const };
  void useStore.getState().submit("one");
  await waitFor(() => expect(sent).toHaveLength(1));
  useStore.setState({ pendingAttachments: [{ file: new File(["x"], "a.txt"), handle: "att:1", attachment }] });
  await useStore.getState().submit("two");
  expect(useStore.getState().pendingAttachments).toEqual([]);
  await end("completed");
  await waitFor(() => expect(sent[1]?.attachments).toEqual(["att:1"]));
});
