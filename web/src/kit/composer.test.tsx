import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TurnEnvelope } from "../api/types";
import { effortOf, modelInUse } from "../lib/models";
import { useStore } from "../store";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { ev, frames, part } from "../test-utils/turnFrames";
import { Chat } from "./ChatCanvas";
import { defaultApiClient, setMonoApiClient, type MonoApiClient } from "./client";

const PLACE = "web:soul:1";
const { sendMessage } = useStore.getState();
const field = () => screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
const type = (value: string) => fireEvent.change(field(), { target: { value, selectionStart: value.length } });

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({ ...chatStoreState([]), activePlace: PLACE, conversations: [chat({ kind: "other", place: PLACE, title: "Recent" })], drafts: {}, messagesByPlace: {}, deploymentMode: "local", sendMessage, contributions: null });
});
afterEach(() => { setMonoApiClient(null); vi.restoreAllMocks(); });

/** Turns that stay open until the test ends them. */
function openTurns({ joins = false, refuses = false, asks = false } = {}) {
  const sent: { text: string; model?: string; effort?: string; to?: string[]; reply_to?: string; attachments?: string[]; place: string }[] = [];
  const ends: ((last: TurnEnvelope[]) => void)[] = [];
  setMonoApiClient(Object.assign(Object.create(defaultApiClient) as MonoApiClient, {
    listApprovals: async () => [],
    cancelChat: async () => { ends.at(-1)?.(frames(`turn-${ends.length}`, [ev.status("interrupted")], 2)); },
    streamChat: async function* (place: string, body: { text: string }) {
      const n = sent.push({ ...body, place });
      if (n > 1 && refuses) throw new Error("offline");
      if (n > 1 && asks) { yield { v: 2, turn_id: "", seq: 0, ts: 1, ev: { type: "route_pending", place, message_id: "77" } } as TurnEnvelope; return; }
      if (n > 1 && joins) { yield* frames("turn-1", [ev.status("running")]); return; }
      yield* frames(`turn-${n}`, [ev.status("running")]);
      yield* await new Promise<TurnEnvelope[]>((resolve) => { ends.push(resolve); });
    },
  }));
  const end = (status: "completed" | "failed", more: TurnEnvelope["ev"][] = [], n = ends.length) => act(async () => {
    ends[n - 1](frames(`turn-${n}`, [...more, ev.speech("s", "ok"), ev.status(status, undefined, status === "failed" ? { code: "upstream_error", message: "x" } : undefined)], 2));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  return { sent, end };
}

it("the cursor is in the message box after a chat is chosen in the search, and after a card is answered", () => {
  const other = "web:soul:2";
  useStore.setState({ conversations: [chat({ kind: "other", place: PLACE, title: "Recent" }), chat({ kind: "other", place: other, title: "Older" })] });
  renderWithStore(<><button type="button">Search</button><Chat /></>);
  const opener = screen.getByRole("button", { name: "Search" });
  opener.focus();
  act(() => useStore.setState({ quickSearchOpen: true }));
  act(() => useStore.setState({ activePlace: other }));
  expect(opener).toHaveFocus();
  act(() => useStore.setState({ quickSearchOpen: false }));
  expect(field()).toHaveFocus();

  act(() => useStore.setState({ approvals: [{ id: "a1", status: "pending", chat: other, summary: "Change a setting" }] }));
  field().blur();
  act(() => useStore.setState({ approvals: [] }));
  expect(field()).toHaveFocus();
});

it("a card that changes by its own button does not move the page", async () => {
  const scrollTo = vi.fn();
  HTMLElement.prototype.scrollTo = scrollTo;
  const chat = (state: string) => ([
    { id: "u", role: "user" as const, text: "Change the rules" },
    { id: "a", role: "assistant" as const, text: "Press Apply.", status: "completed" as const, soul_id: "soul", feedback: state },
  ]);
  const show = (messages: object[]) => act(() => useStore.setState({ messages, messagesByPlace: { [PLACE]: messages } } as never));
  renderWithStore(<Chat />);
  show(chat("open"));
  await waitFor(() => expect(scrollTo).toHaveBeenCalled());
  scrollTo.mockClear();
  show(chat("applied"));
  expect(scrollTo).not.toHaveBeenCalled();
  show([...chat("applied"), { id: "u2", role: "user", text: "Thanks" }]);
  expect(scrollTo).toHaveBeenCalled();
});

it("who has scrolled to the end of a long answer stays there while it goes on", () => {
  const scrollTo = vi.fn();
  HTMLElement.prototype.scrollTo = scrollTo;
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(3000);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(600);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) { return { top: this.dataset.messageId === "u" ? -1800 : 0 } as DOMRect; });
  const show = (text: string) => act(() => {
    const messages = [{ id: "u", role: "user", text: "Explain" }, { id: "a", role: "assistant", text, soul_id: "soul" }];
    useStore.setState({ messages, messagesByPlace: { [PLACE]: messages }, isStreaming: true } as never);
  });
  renderWithStore(<Chat />);
  show("One");
  const page = document.querySelector<HTMLElement>(".thin-scroll.overflow-x-hidden")!;
  page.scrollTop = 2400;
  fireEvent.scroll(page);
  scrollTo.mockClear();
  show("One two");
  expect(scrollTo).toHaveBeenLastCalledWith({ top: 3000, behavior: "auto" });
  vi.restoreAllMocks();
});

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

  it("a message sent while a turn works joins it: it is shown once, at its place in the turn", async () => {
    const { sent, end } = openTurns({ joins: true });
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(sent.map((m) => m.text)).toEqual(["one", "two"]));
    expect(screen.getAllByText("two")).toHaveLength(1);
    await end("completed", [part("message:m", "done", { kind: "message", text: "two" })]);
    expect(within(await screen.findByTestId("joined-message")).getByText("two")).toBeInTheDocument();
    expect(screen.getAllByText("two")).toHaveLength(1);
    expect(useStore.getState().messages.map((m) => m.role)).toEqual(["user", "assistant"]);
  });

  it("a message that starts the answer of a turn already at work is shown once, with the schedule that began beside it", async () => {
    const { sent, end } = openTurns();
    renderWithStore(<Chat />);
    type("How far are you?");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(sent).toHaveLength(1));
    await end("completed", [
      part("message:s", "done", { kind: "message", text: "[Scheduled: sched-17-1] Read the groups", schedule: "sched-17-1" }),
      part("message:m", "done", { kind: "message", text: "How far are you?" }),
    ]);
    await screen.findByTestId("joined-message");
    expect(screen.getAllByText("How far are you?")).toHaveLength(1);
    expect(screen.getByTestId("schedule-line")).toHaveTextContent("From a schedule");
    expect(screen.queryByText(/sched-17/)).toBeNull();
  });

  it("a reply says which message it answers, and can be taken back before it is sent", async () => {
    const { sent, end } = openTurns();
    renderWithStore(<Chat />);
    const earlier = { id: "turn-9x", turn_id: "9x", role: "assistant" as const, text: "Rice or noodles?", status: "completed" as const, soul_id: "soul" };
    act(() => useStore.setState({ messages: [earlier], messagesByPlace: { [PLACE]: [earlier] } }));
    const reply = async () => fireEvent.click(await screen.findByRole("button", { name: "Reply" }));
    await reply();
    expect(screen.getByTestId("composer-reply")).toHaveTextContent("Rice or noodles?");
    fireEvent.click(screen.getByRole("button", { name: "Don’t reply to this message" }));
    expect(useStore.getState().replyTo).toBeNull();
    await reply();
    type("Rice");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(sent).toMatchObject([{ text: "Rice", reply_to: "9x" }]));
    expect(useStore.getState().replyTo).toBeNull();
    expect(screen.getByTestId("quote-line")).toHaveTextContent("Rice or noodles?");
    await end("completed");
  });

  it("a message the turn does not take gets its own answer after it", async () => {
    const { sent, end } = openTurns();
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(sent).toHaveLength(2));
    await end("completed", [], 1);
    await waitFor(() => expect(useStore.getState().messages.map((m) => m.role)).toEqual(["user", "assistant", "user", "assistant"]));
    await end("completed", [], 2);
    await waitFor(() => expect(useStore.getState().messages.at(-1)).toMatchObject({ text: "ok", status: "completed", turn_id: "turn-2" }));
  });

  it("a message in a channel is sent, also when it is not yet known whom it is for", async () => {
    const { end } = openTurns({ asks: true });
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(useStore.getState().messages.at(-1)).toMatchObject({ id: "77", role: "user", text: "two", route: null }));
    expect(field()).toHaveValue("");
    await end("completed", [], 1);
  });

  it("a message that could not be sent goes back into the field", async () => {
    openTurns({ refuses: true });
    renderWithStore(<Chat />);
    type("one");
    fireEvent.keyDown(field(), { key: "Enter" });
    await screen.findByRole("button", { name: "Stop" });
    type("two");
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(field()).toHaveValue("two"));
    expect(useStore.getState().messages).toHaveLength(2);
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

it("deleting a chat drops its draft", async () => {
  vi.spyOn(defaultApiClient, "deleteSession").mockResolvedValue();
  useStore.setState({ drafts: { [PLACE]: "a", "web:other": "b" } });
  await useStore.getState().deleteSession(PLACE);
  expect(useStore.getState().drafts).toEqual({ "web:other": "b" });
  expect(JSON.parse(localStorage.getItem("mono_drafts") ?? "{}")).toEqual({ "web:other": "b" });
});

describe("model and thinking level", () => {
  const models = [
    { alias: "plain", display_name: "Plain", provider: "ollama", floating: false, retired: false, current: true },
    { alias: "deep", display_name: "Deep", provider: "deepseek", supports_reasoning: true, efforts: ["off", "low", "high", "max"], floating: false, retired: false, current: false },
    { alias: "old", display_name: "Old", provider: "ollama", floating: false, retired: true, current: false },
  ];

  it("a message carries the level of its assistant, but none to a model that declares none", async () => {
    const { sent } = openTurns();
    useStore.setState({ models, souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true, effort: "high" }] });
    void useStore.getState().sendMessage("hi");
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0].effort).toBeUndefined();
  });

  it("a hosted account never gets a model it may not use", () => {
    const state = { ...useStore.getState(), models, souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true, model: "old" }], activeSoulId: "soul" };
    expect(modelInUse({ ...state, deploymentMode: "managed" }).alias).toBe("plain");
    expect(modelInUse({ ...state, deploymentMode: "local" }).alias).toBe("old");
    // "medium" is not one of its levels: the nearest is used.
    expect(effortOf(models[1], "medium")).toBe("high");
    expect(effortOf(models[1], "low")).toBe("low");
  });
});

describe("the target of a message in a channel", () => {
  const souls = [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "sushi", name: "Sushi", instructions: "", is_default: false }];
  const channel = chat({ place: PLACE, kind: "channel", title: "Dinner", members: ["soul", "sushi"] });

  it("is found out from the text unless the person chooses; the choice goes with one message", async () => {
    const { sent } = openTurns();
    renderWithStore(<Chat />, { souls, conversations: [channel] });
    fireEvent.click(screen.getByRole("button", { name: "This message is for: Automatic" }));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Sushi" }));
    expect(screen.getByRole("button", { name: "This message is for: Sushi" })).toBeInTheDocument();
    type("Soup?");
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ to: ["sushi"] });
    expect(useStore.getState().aim).toBeNull();
  });

  it("offers everybody and the members with @; a pair has no field, only the way to either of them", () => {
    const shown = renderWithStore(<Chat />, { souls, conversations: [channel] });
    type("@");
    expect(screen.getAllByRole("option").slice(0, 4).map((o) => o.textContent)).toEqual(["@all2 assistants", "@Mono", "@Sushi", expect.stringContaining("Workspace")]);
    shown.unmount();
    renderWithStore(<Chat />, { souls, conversations: [chat({ place: PLACE, kind: "pair", members: ["soul", "sushi"] })] });
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.getByRole("button", { name: "Write to Sushi" })).toBeInTheDocument();
  });
});

describe("emoji", () => {
  it("are found by a word and put where the caret is; typing : finds them too", async () => {
    renderWithStore(<Chat />);
    type("ab");
    field().setSelectionRange(1, 1);
    fireEvent.click(screen.getByRole("button", { name: "Emoji" }));
    const search = await screen.findByRole("textbox", { name: "Find an emoji" });
    expect((await screen.findAllByTitle("Indonesia")).length).toBe(1);
    fireEvent.change(search, { target: { value: "hot beverage" } });
    fireEvent.keyDown(search, { key: "Enter" });
    expect(field()).toHaveValue("a☕b");
    await waitFor(() => expect(screen.queryByTestId("emoji-picker")).toBeNull());
    type("nice :coffee");
    await screen.findByRole("option", { name: /hot beverage/ });
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(field()).toHaveValue("nice ☕ ");
  });
});

describe("suggestions", () => {
  it("run a command, insert a plugin command, and mention by keyboard; the field keeps the focus", async () => {
    useStore.setState({ contributions: { sidebar_views: [], status_bar: [], settings_sections: [], chat_panels: [], message_parts: [], composer_actions: [], commands: [{ id: "s", plugin_id: "acme", title: "Search files", entry: "search-files" }] } });
    renderWithStore(<Chat />, { souls: [...useStore.getState().souls, { id: "sushi", name: "Sushi", instructions: "", is_default: false }] });
    field().focus();
    type("/sett");
    expect(screen.getByRole("listbox", { name: "Commands" })).toBeInTheDocument();
    expect(document.getElementById(field().getAttribute("aria-activedescendant") ?? "")).toHaveTextContent("/settings");
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(field()).toHaveValue("");
    act(() => useStore.setState({ settingsOpen: false }));
    type("/search-f");
    fireEvent.keyDown(field(), { key: "Tab" });
    expect(field()).toHaveValue("/search-files ");
    type("Ask @");
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    fireEvent.keyDown(field(), { key: "ArrowUp" });
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(field()).toHaveValue("Ask @Sushi ");
    type("/");
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(document.activeElement).toBe(field());
  });
});

it("a message sent into a turn keeps its files and whom it is for", async () => {
  const { sent } = openTurns();
  const attachment = { handle: "att:1", filename: "a.txt", mime_type: "text/plain", size_bytes: 1, kind: "file" as const };
  void useStore.getState().submit("one");
  await waitFor(() => expect(sent).toHaveLength(1));
  useStore.setState({ aim: ["sushi"], pendingAttachments: [{ id: "1", file: new File(["x"], "a.txt"), handle: "att:1", attachment }] });
  void useStore.getState().submit("two");
  expect(useStore.getState().pendingAttachments).toEqual([]);
  await waitFor(() => expect(sent[1]).toMatchObject({ attachments: ["att:1"], to: ["sushi"] }));
  expect(useStore.getState().aim).toBeNull();
});

describe("notification offer", () => {
  const origNotification = Object.getOwnPropertyDescriptor(window, "Notification");

  function setNotification(permission: NotificationPermission, requestPermission?: () => Promise<NotificationPermission>) {
    Object.defineProperty(window, "Notification", {
      configurable: true,
      writable: true,
      value: { permission, ...(requestPermission ? { requestPermission } : {}) },
    });
  }

  afterEach(() => {
    if (origNotification) Object.defineProperty(window, "Notification", origNotification);
    else delete (window as { Notification?: unknown }).Notification;
  });

  it("waits for permission answer, shows shared status text for granted/denied/unsupported, and marks offered only after an answer", async () => {
    useStore.setState({ schedules: [{ schedule_id: "s1", place: PLACE, name: "Reminder", prompt: "Ping", enabled: true, next_run_ms: 1 }] as never });

    // Granted path
    let resolvePerm!: (p: NotificationPermission) => void;
    setNotification("default", () => new Promise<NotificationPermission>((r) => { resolvePerm = r; }));
    const first = renderWithStore(<Chat />);
    const offer = screen.getByTestId("notify-offer");
    expect(offer).toHaveTextContent("Should this device tell you when a reminder arrives?");
    expect(offer.textContent?.toLowerCase()).not.toContain("browser");
    fireEvent.click(within(offer).getByRole("button", { name: "Notify me" }));
    expect(localStorage.getItem("mono_notifications_offered")).toBeNull();
    await act(async () => { resolvePerm("granted"); });
    expect(await screen.findByTestId("notify-offer-result")).toHaveTextContent("Notifications are turned on for this device.");
    expect(localStorage.getItem("mono_notifications_offered")).toBe("1");
    first.unmount();

    // Denied path
    localStorage.clear();
    setNotification("default", async () => "denied");
    const second = renderWithStore(<Chat />);
    fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
    expect(await screen.findByTestId("notify-offer-result")).toHaveTextContent("This browser blocks notifications from this page. Allow them in the browser's site settings, then check again.");
    expect(localStorage.getItem("mono_notifications_offered")).toBe("1");
    second.unmount();

    // Dismissed without an answer ("default"): must NOT mark as offered.
    localStorage.clear();
    setNotification("default", async () => "default");
    const third = renderWithStore(<Chat />);
    fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
    await waitFor(() => expect(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" })).not.toBeDisabled());
    expect(localStorage.getItem("mono_notifications_offered")).toBeNull();
    third.unmount();

    // Unsupported path (API missing when accepting)
    localStorage.clear();
    setNotification("default", undefined);
    renderWithStore(<Chat />);
    fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
    expect(await screen.findByTestId("notify-offer-result")).toHaveTextContent("This browser cannot show notifications.");
    expect(localStorage.getItem("mono_notifications_offered")).toBe("1");
  });

  it("auto-dismisses granted after 6s or on send, while denied and unsupported stay until closed or sent", async () => {
    vi.useFakeTimers();
    try {
      useStore.setState({
        schedules: [{ schedule_id: "s1", place: PLACE, name: "Reminder", prompt: "Ping", enabled: true, next_run_ms: 1 }] as never,
        submit: vi.fn(async () => undefined),
      });

      // 1. Granted auto-dismisses after 6 seconds.
      setNotification("default", async () => "granted");
      const first = renderWithStore(<Chat />);
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
      });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(5999); });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(1); });
      expect(screen.queryByTestId("notify-offer-result")).toBeNull();
      first.unmount();

      // 2. Granted disappears early when owner sends a message, and unmounting cleans up timer.
      localStorage.clear();
      setNotification("default", async () => "granted");
      const second = renderWithStore(<Chat />);
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
      });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      type("Halo");
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
      expect(screen.queryByTestId("notify-offer-result")).toBeNull();
      second.unmount();

      // 3. Timer is cleared on unmount while granted result is still shown.
      localStorage.clear();
      setNotification("default", async () => "granted");
      const clearSpy = vi.spyOn(window, "clearTimeout");
      const third = renderWithStore(<Chat />);
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
      });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      third.unmount();
      expect(clearSpy).toHaveBeenCalled();

      // 4. Denied stays past 6s until closed manually or message sent.
      localStorage.clear();
      setNotification("default", async () => "denied");
      const fourth = renderWithStore(<Chat />);
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
      });
      act(() => { vi.advanceTimersByTime(60_000); });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      fireEvent.click(screen.getByTestId("notify-offer-close"));
      expect(screen.queryByTestId("notify-offer-result")).toBeNull();
      fourth.unmount();

      // 5. Unsupported stays past 6s until owner sends a message.
      localStorage.clear();
      setNotification("default", undefined);
      const fifth = renderWithStore(<Chat />);
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("notify-offer")).getByRole("button", { name: "Notify me" }));
      });
      act(() => { vi.advanceTimersByTime(60_000); });
      expect(screen.getByTestId("notify-offer-result")).toBeInTheDocument();
      type("Pesan");
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
      expect(screen.queryByTestId("notify-offer-result")).toBeNull();
      fifth.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});
