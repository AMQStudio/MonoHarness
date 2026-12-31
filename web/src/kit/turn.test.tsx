import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { normApproval } from "../api/normalize";
import type { ActionText, UiMessage } from "../api/types";
import { useStore } from "../store";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { asstMsg, ev, part } from "../test-utils/turnFrames";
import { Chat } from "./ChatCanvas";
import { defaultApiClient } from "./client";

const RUN: ActionText = { kind: "exec", label: "Run Commands", subject: "npm test" };
const WRITE: ActionText = { kind: "write", label: "Write Files", subject: "b.md" };
const TASKS = [
  { id: "t1", title: "Read the SOP", status: "completed" },
  { id: "t2", title: "Render the video", status: "in_progress" },
  { id: "t3", title: "Send to chat", status: "pending" },
];
const { regenerate, sendMessage, resolveApproval } = useStore.getState();

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({ drafts: {}, deploymentMode: "local", connectModelOpen: false, providers: [], regenerate, sendMessage, resolveApproval });
});
afterEach(() => { vi.restoreAllMocks(); });

function show(answer: UiMessage, state: Partial<ReturnType<typeof useStore.getState>> = {}) {
  return renderWithStore(<Chat />, { ...chatStoreState([{ id: "u1", role: "user", text: "go" }, answer]), ...state });
}

describe("a turn", () => {
  it("shows prose, steps and cards in order, each with its stable identity", () => {
    const { container } = show(asstMsg("a1", [
      ev.speech("1", "First I look.", "opening"),
      ev.tool("2", "x", "completed", { action: RUN, args: { command: "npm test" }, result: { exit_code: 1, stdout: "2 failed" } }),
      ev.artifact("art", "Report"),
      ev.speech("3", "Done."),
    ]));
    expect([...container.querySelectorAll("[data-part-id]")].map((n) => [n.getAttribute("data-part-id"), n.getAttribute("data-part-status")]))
      .toEqual([["speech:1", "done"], ["tool:2", "completed"], ["artifact:art", "done"], ["speech:3", "done"]]);
    const steps = screen.getByTestId("turn-steps");
    expect(steps).not.toHaveAttribute("open");
    const summary = steps.querySelector("summary")!;
    expect(summary).toHaveTextContent("Ran npm test · didn’t work");
    expect(summary.className).toContain("pointer-coarse:relative");
    expect(summary.className).toContain("pointer-coarse:z-1");
    expect(summary.className).toContain("pointer-coarse:min-h-11");
    expect(summary.className).toContain("pointer-coarse:py-3");
    expect(summary.className).toContain("pointer-coarse:-my-3");
    // The raw output is one click away and says how the command ended.
    expect(within(steps).getByRole("group", { name: "Result, stopped with code 1" })).toHaveTextContent("2 failed");
  });

  it("hides the machine's own services on a hosted account only", () => {
    const answer = asstMsg("a1", [ev.tool("1", "x", "completed", { action: RUN, result: "see http://127.0.0.1:4319/api now" })]);
    const local = show(answer);
    expect(screen.getByTestId("turn-step")).toHaveTextContent("http://127.0.0.1:4319/api");
    local.unmount();
    show(answer, { deploymentMode: "managed" });
    expect(screen.getByTestId("turn-step")).toHaveTextContent("see [internal service] now");
  });

  it("leads from a passed-on question to the chat it was asked in", () => {
    const selectSession = vi.fn(async () => undefined);
    const asked = { id: "a1", role: "assistant" as const, text: "**Ani**\n\nIs it halal?", asked_in: "wa:dm:1" };
    show(asked, { selectSession, conversations: [{ place: "wa:dm:1", title: "Ani" }] as never });
    fireEvent.click(screen.getByRole("button", { name: "Open the chat with Ani" }));
    expect(selectSession).toHaveBeenCalledWith("wa:dm:1");
  });

  it("has one status line while it works, which opens to the live reasoning, and tools under it only when done", async () => {
    show(asstMsg("a1", [part("reasoning:1", "running", { kind: "reasoning", text: "Compare both plans" })], { status: "running" }));
    expect(screen.getByTestId("turn-status")).toHaveTextContent(/^Thinking/);
    expect(screen.getByTestId("live-reasoning")).toHaveTextContent("Compare both plans");
    expect(screen.getByTestId("turn-elapsed")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getAllByTestId("message-toolbar")).toHaveLength(1); // only the person's
    act(() => useStore.setState({ messages: [{ id: "u1", role: "user", text: "go" }, asstMsg("a1", [ev.speech("1", "Done.")])] }));
    expect(screen.queryByTestId("turn-status")).toBeNull();
    expect(screen.getAllByTestId("message-toolbar")).toHaveLength(2);
  });

  it("speaks through one polite live region, without the seconds", () => {
    show(asstMsg("a1", [ev.tool("1", "x", "running", { action: RUN })], { status: "running" }));
    expect(screen.getByTestId("assistant-live-region")).toHaveTextContent(/^Running npm test$/);
  });

  it.each([
    ["completed", {}, /^Response complete\. Half$/],
    ["failed", { error: "x" }, /^$/],
    ["interrupted", {}, /^$/],
  ] as const)("calls an answer that %s complete only when it is", (status, extra, spoken) => {
    show(asstMsg("a1", [ev.speech("1", "Half")], { status, extra }));
    expect(screen.getByTestId("assistant-live-region")).toHaveTextContent(spoken);
  });

  it("lists changed files when it is over", () => {
    show(asstMsg("a1", [ev.tool("1", "x", "completed", { action: WRITE, args: { path: "b.md" } }), ev.speech("2", "Done.")]));
    expect(within(screen.getByRole("group", { name: "Saved" })).getByText("B")).toHaveAttribute("title", "b.md");
  });
});

describe("the plan", () => {
  it("stands in the turn, folds to the current step while it works, and says what was not finished", () => {
    const live = show(asstMsg("a1", [ev.tasks(TASKS)], { status: "running" }));
    const plan = within(screen.getByTestId("turn")).getByTestId("turn-plan");
    const toggle = within(plan).getByRole("button");
    expect(within(plan).getAllByRole("listitem")).toHaveLength(3);
    fireEvent.click(toggle);
    expect(within(plan).queryByRole("list")).toBeNull();
    expect(toggle).toHaveTextContent("Step 2 of 3 Render the video");
    live.unmount();
    show(asstMsg("a1", [ev.tasks(TASKS)], { status: "failed", extra: { error: "x" } }));
    const rows = within(screen.getByTestId("turn-plan")).getAllByRole("listitem");
    expect(rows.map((r) => /not finished/.test(r.textContent ?? ""))).toEqual([false, true, true]);
  });
  it("is one line when every step is done, and opens on a click", () => {
    show(asstMsg("a1", [ev.tasks(TASKS.map((task) => ({ ...task, status: "completed" }))), ev.speech("2", "Done.")]));
    const plan = screen.getByTestId("turn-plan");
    const toggle = within(plan).getByRole("button", { name: "3 of 3 steps done" });
    expect(within(plan).queryByRole("list")).toBeNull();
    fireEvent.click(toggle);
    expect(within(plan).getAllByRole("listitem")).toHaveLength(3);
  });
});

describe("the plan of a chat that goes on", () => {
  it("leaves out what an earlier answer finished, and stays one line with open steps", () => {
    const step = (id: string, title: string, status: string) => ({ ...TASKS[0], id, title, status }) as (typeof TASKS)[number];
    const earlier = asstMsg("a1", [ev.tasks([step("1", "Count the profit", "completed"), step("2", "Note the stock", "pending")])]);
    const now = asstMsg("a2", [ev.tasks([step("1", "Count the profit", "completed"), step("2", "Note the stock", "completed"), step("3", "List who owes", "pending")])]);
    show(now, { messages: [earlier, now] });
    fireEvent.click(within(screen.getAllByTestId("turn-plan")[1]).getByRole("button", { name: "1 of 2 steps done" }));
    expect(screen.queryByText("Count the profit")).toBeNull();
    expect(screen.getByText("List who owes")).toBeInTheDocument();
  });
});

describe("a stopped turn", () => {
  it("is not an error and says whether something changed; Continue asks for the rest", () => {
    const send = vi.fn(async () => undefined);
    const clean = show(asstMsg("a1", [ev.speech("1", "I was")], { status: "interrupted" }), { sendMessage: send });
    expect(screen.getByTestId("turn-stopped")).toHaveTextContent("You stopped this. Nothing was changed.");
    expect(screen.queryByTestId("turn-failure")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(send).toHaveBeenCalledWith("Continue where you stopped.");
    clean.unmount();
    show(asstMsg("a1", [ev.tool("1", "x", "completed", { action: RUN })], { status: "interrupted" }));
    expect(screen.getByTestId("turn-stopped")).toHaveTextContent("What was already done stays.");
  });
});

describe("a failed turn", () => {
  const failed = (code: string, extra: Partial<UiMessage> = {}, events: Parameters<typeof asstMsg>[1] = []) =>
    asstMsg("a1", events, { status: "failed", extra: { error: "raw provider text", error_code: code, ...extra } });

  it.each([
    ["no_provider", "No model is connected", "Connect"],
    ["provider_auth_failed", "DeepSeek did not accept the key", "Update key"],
    ["provider_no_credit", "DeepSeek has no credit left", "Change model"],
    ["rate_limited", "The usage limit is reached", "Try again"],
    ["provider_timeout", "DeepSeek stopped answering", "Try again"],
    ["model_not_found", "This model is not available", "Change model"],
    ["empty_reply", "The model gave no usable answer", "Try again"],
    ["reply_withheld", "A safety rule stopped this answer", "Edit message"],
    ["doom_loop", "The assistant got stuck", "Try again"],
    ["no_progress", "The assistant got stuck", "Try again"],
    ["restart_loop", "The app restarted during this", "Try again"],
    ["delivery_refused", "The answer could not be delivered", "Try again"],
    ["a_code_from_tomorrow", "This did not finish", "Try again"],
  ])("%s: names the cause and offers the next step", (code, title, action) => {
    show(failed(code), { providers: [{ id: "deepseek", name: "DeepSeek", current: true } as never] });
    const card = screen.getByRole("alert");
    expect(card).toHaveTextContent(title);
    expect(within(card).getAllByRole("button")[0]).toHaveTextContent(action);
    // The provider's own text waits behind Show details.
    expect(card).not.toHaveTextContent("raw provider text");
    fireEvent.click(within(card).getByRole("button", { name: "Show details" }));
    expect(card).toHaveTextContent(`code: ${code}`);
    expect(card).toHaveTextContent("raw provider text");
  });

  it("keeps what was done: Continue goes on instead of starting again", () => {
    show(failed("provider_connection_failed", {}, [ev.speech("1", "Half of it.")]));
    expect(screen.getByRole("alert")).toHaveTextContent("What was already done is kept.");
    expect(within(screen.getByRole("alert")).getAllByRole("button")[0]).toHaveTextContent("Continue");
  });

  it("says when a limit ends, as a time of day", () => {
    show(failed("usage_window_exceeded", { error_detail: "retry_after 1800" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/You can try again at \d{1,2}:\d{2}/);
  });

  it("puts a withheld message back into the composer", () => {
    show(failed("reply_withheld"));
    fireEvent.click(within(screen.getByRole("alert")).getByRole("button", { name: "Edit message" }));
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("go");
  });

  it("offers a hosted account no key, account or raw details", () => {
    show(failed("provider_auth_failed"), { deploymentMode: "managed" });
    expect(within(screen.getByRole("alert")).getAllByRole("button").map((b) => b.textContent)).toEqual(["Change model", "Try again"]);
  });
});

describe("a request", () => {
  const request = (raw: Record<string, unknown> = {}) => normApproval({
    id: "a1", capability_id: "x.run", soul_id: "soul", chat: "web:recent", places: ["cap:x"], human_prompt: "The old build is in the way.",
    kind: "exec", label: "Run Commands", subject: "rm -rf build", arguments: { command: "rm -rf build" }, ...raw,
  });
  const waiting = asstMsg("m1", [ev.approval("a1", "pending")], { status: "requires_action", reason: "approval" });

  it("shows the whole command, quotes the model, and takes no focus", () => {
    const command = `rm -rf build && ${"x".repeat(2_000)}`;
    show(waiting, { approvals: [request({ subject: command, arguments: { command } })] });
    const card = screen.getByTestId("approval-request");
    expect(within(card).getByRole("heading")).toHaveTextContent("Mono: “The old build is in the way.”");
    expect(within(card).getByTestId("approval-facts")).toHaveTextContent("Mono wants to run a command");
    expect(within(card).getByTestId("approval-subject").textContent).toBe(command);
    expect(card).not.toHaveTextContent("x.run");
    expect(card.contains(document.activeElement)).toBe(false);
  });

  it("says before a change that it cannot be put back", () => {
    show(waiting, { approvals: [request({ warning: "file is 60 MB, over the limit" })] });
    expect(screen.getByTestId("approval-warning")).toHaveTextContent("This change cannot be put back afterwards.");
  });

  it("names the assistant that asks when there are several", () => {
    const souls = [{ id: "soul", name: "Home" }, { id: "b", name: "Travel" }] as never;
    show(waiting, { souls, approvals: [request({ soul_id: "b", human_prompt: undefined })] });
    expect(within(screen.getByTestId("approval-request")).getByRole("heading")).toHaveTextContent("Travel wants to run a command");
  });

  it("never hides other arguments: they stand in one line, and all of them behind a button", () => {
    const first = show(waiting, { approvals: [request({ subject: "make", arguments: { command: "make", env: { TARGET: "wipe" } } })] });
    expect(screen.getByTestId("approval-facts")).toHaveTextContent("TARGET: wipe");
    first.unmount();
    show(waiting, { approvals: [request({ kind: "write", subject: "a.md", arguments: { path: "a.md", text: "y".repeat(900) } })] });
    expect(screen.queryByTestId("approval-arguments")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByTestId("approval-arguments")).toHaveTextContent("yyy");
  });

  it("shows every argument when there is no subject", () => {
    show(waiting, { approvals: [request({ subject: undefined, arguments: { path: "a.md", content: "hello" } })] });
    expect(screen.getByTestId("approval-facts")).toHaveTextContent("path: a.md · Text: hello");
  });

  it("calls a schedule by its name, never by its code", () => {
    const schedules = [{ id: "sched-1", soul_id: "soul", place: "web:soul", prompt: "Look", label: "Morning look", timezone: "UTC", status: "active", next_due_ms: 1 }] as never;
    show(waiting, { schedules, approvals: [request({ capability_id: "system.schedule_manage", subject: undefined, arguments: { action: "delete", schedule_id: "sched-1" } })] });
    expect(screen.getByTestId("approval-facts")).toHaveTextContent("Schedule: Morning look");
    expect(screen.getByTestId("approval-facts")).not.toHaveTextContent("sched-1");
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByTestId("approval-arguments")).toHaveTextContent("sched-1");
  });

  it("names the settings of a plugin as its page does", () => {
    const plugins = [{ id: "wa", name: "WhatsApp", enabled: true, status: "running", config_schema: [{ key: "read_only", type: "boolean", label: { en: "Only read" } }] }] as never;
    show(waiting, { plugins, approvals: [request({ capability_id: "system.plugin_config", subject: "WhatsApp", arguments: { action: "set", plugin_id: "wa", patch: { read_only: true } } })] });
    expect(screen.getByTestId("approval-facts")).toHaveTextContent("Only read: On");
    expect(screen.getByTestId("approval-facts")).not.toHaveTextContent(/plugin id|action/);
  });

  it("is answered by the buttons", async () => {
    const resolve = vi.spyOn(defaultApiClient, "resolveApproval").mockResolvedValue();
    show(waiting, { approvals: [request()] });
    fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("a1", "approved", undefined));
  });

  it("cannot be allowed when it cannot be shown", () => {
    const resolve = vi.fn(async () => undefined);
    show(waiting, { resolveApproval: resolve, approvals: [normApproval({ id: "a1", chat: "web:recent", displayable: false })] });
    expect(screen.getByRole("button", { name: "Allow once" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Don’t allow" }));
    expect(resolve).toHaveBeenCalledWith("a1", "denied");
  });

  it("is denied by typed text, which the assistant gets as the reason; Enter alone allows nothing", () => {
    const resolve = vi.fn(async () => undefined);
    show(waiting, { resolveApproval: resolve, approvals: [request()] });
    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(resolve).not.toHaveBeenCalled();
    fireEvent.change(box, { target: { value: "Move it to the bin" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(resolve).toHaveBeenCalledWith("a1", "denied", "Move it to the bin");
    expect(box).toHaveValue("");
  });

  it("shows in the chat that asked; one of no listed chat shows everywhere but never takes the text", () => {
    const other = show(waiting, { approvals: [request({ chat: "web:other" })], conversations: ["web:recent", "web:other"].map((place) => chat({ kind: "other", place, title: place })) });
    expect(screen.queryByTestId("approval-request")).toBeNull();
    other.unmount();
    show(waiting, { approvals: [request({ chat: undefined, places: ["cap:x"] })] });
    expect(screen.getByTestId("approval-request")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveAttribute("placeholder", "Message Mono…");
  });
});

describe("a long message of the person", () => {
  const rows = Array.from({ length: 300 }, (_, i) => `row ${i}`).join("\n");
  const showMessage = (text: string) => renderWithStore(<Chat />, chatStoreState([{ id: "u1", role: "user", text }, asstMsg("a1", [ev.speech("1", "Done.")])]));

  it("shows its beginning, and all of it at a press", () => {
    showMessage(rows);
    expect(screen.queryByText(/row 299/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(screen.getByText(/row 299/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Show less" }));
    expect(screen.queryByText(/row 299/)).toBeNull();
  });

  it("leaves a message of a few lines as it is", () => {
    showMessage("one\ntwo\nthree");
    expect(screen.queryByRole("button", { name: "Show all" })).toBeNull();
  });
});

describe("channel waiting state and headers", () => {
  const SOULS = [
    { id: "soul", name: "Mono", instructions: "", is_default: true },
    { id: "bot-2", name: "Info Peserta", instructions: "", is_default: false },
  ];
  const channel = chat({ place: "web:ch-1", kind: "channel", title: "Panitia", members: ["soul", "bot-2"] });
  const showChannel = (messages: UiMessage[]) =>
    renderWithStore(<Chat />, {
      ...chatStoreState(messages),
      souls: SOULS,
      conversations: [channel],
      activePlace: "web:ch-1",
      messagesByPlace: {},
    });
  const emptyHeaders = (container: HTMLElement) =>
    [...container.querySelectorAll(".mono-msg")].filter((el) => {
      if (!el.querySelector("[data-testid='bot-avatar']")) return false;
      const body = el.querySelector(".flex-1");
      if (!body) return false;
      return [...body.children].slice(1).every((child) => !child.textContent?.trim() && !child.querySelector("img,svg,[data-testid='turn-status']"));
    });

  it("shows one choosing line below the latest message and never an empty assistant name while choosing", () => {
    const { container } = showChannel([
      { id: "u1", role: "user", text: "First question", route: null },
      { id: "u2", role: "user", text: "Second question", route: null },
      { id: "u3", role: "user", text: "Third question", route: null },
      { id: "a-queued", role: "assistant", text: "", status: "queued", pending: false, soul_id: "soul" },
    ]);
    expect(emptyHeaders(container)).toHaveLength(0);
    expect(screen.queryByText("Mono")).toBeNull();
    expect(screen.getAllByText("Finding out whom you mean")).toHaveLength(1);
    const allMsgs = [...container.querySelectorAll(".mono-msg")];
    expect(allMsgs.at(-1)).toHaveTextContent("Third question");
    expect(allMsgs.at(-1)).toHaveTextContent("Finding out whom you mean");
  });

  it("hides the choosing line once an assistant starts answering, while keeping it during an earlier late reply", () => {
    const first = showChannel([
      { id: "u1", role: "user", text: "Fail then retry", route: null },
      asstMsg("a1", [], { status: "running", extra: { soul_id: "soul", pending: true } }),
    ]);
    expect(screen.queryByTestId("route-finding")).toBeNull();
    first.unmount();

    const second = showChannel([
      { id: "u1", role: "user", text: "Old question", route: { to: ["bot-2"], in_turn: false, sure: true, why: "director" } },
      { id: "u2", role: "user", text: "New question", route: null },
      asstMsg("a-late", [], {
        status: "running",
        extra: { soul_id: "bot-2", pending: true, reply_to: { id: "u1", from: "person", text: "Old question" } },
      }),
    ]);
    expect(screen.getAllByTestId("route-finding")).toHaveLength(1);
    second.unmount();
  });

  it("shows two assistants answering at once, each with its own visible content below its name", () => {
    const { container } = showChannel([
      { id: "u1", role: "user", text: "Everyone answer", route: { to: ["soul", "bot-2"], in_turn: false, sure: true, why: "director" } },
      asstMsg("a1", [], { status: "running", extra: { soul_id: "soul", pending: true } }),
      asstMsg("a2", [], { status: "running", extra: { soul_id: "bot-2", pending: true } }),
    ]);
    expect(emptyHeaders(container)).toHaveLength(0);
    expect(screen.getAllByTestId("turn-status")).toHaveLength(2);
    expect(screen.getByText("Mono")).toBeInTheDocument();
    expect(screen.getByText("Info Peserta")).toBeInTheDocument();
  });

  it("shows a plain failure card with a retry button, and leaves nothing behind for an empty completed turn", () => {
    const { container } = showChannel([
      { id: "u1", role: "user", text: "Will fail" },
      { id: "a-fail", role: "assistant", text: "", status: "failed", pending: false, soul_id: "soul", error: "Could not reach provider" },
      { id: "u2", role: "user", text: "Will be empty" },
      { id: "a-empty", role: "assistant", text: "", status: "completed", pending: false, parts: [], soul_id: "soul" },
    ]);
    expect(emptyHeaders(container)).toHaveLength(0);
    expect(screen.getByTestId("turn-failure")).toHaveTextContent(/stopped|provider|again/i);
    expect(screen.getByRole("button", { name: /Retry|Try again|Continue/i })).toBeInTheDocument();
    // Only the failed assistant renders a header; the empty completed one leaves nothing behind.
    expect(container.querySelectorAll("[data-testid='bot-avatar']")).toHaveLength(1);
  });

  it("does not put a joined person message between an assistant name and its status line", () => {
    const { container } = showChannel([
      { id: "u1", role: "user", text: "First" },
      asstMsg("a1", [part("message:2", "done", { kind: "message", text: "Joined before words" })], { status: "running", extra: { soul_id: "soul", pending: true } }),
    ]);
    expect(emptyHeaders(container)).toHaveLength(0);
    const msgs = [...container.querySelectorAll(".mono-msg")];
    const joinedIdx = msgs.findIndex((el) => el.getAttribute("data-testid") === "joined-message");
    const statusIdx = msgs.findIndex((el) => Boolean(el.querySelector("[data-testid='turn-status']")));
    expect(joinedIdx).toBeGreaterThan(-1);
    expect(statusIdx).toBeGreaterThan(joinedIdx);
  });

  it("switches status line from retrying to writing as soon as preview text arrives", () => {
    const retrying = asstMsg(
      "a-retry",
      [part("retry:1", "running", { kind: "retry", attempt: 1, max: 3, state: "waiting" })],
      { status: "running", extra: { pending: true } },
    );
    const view = show(retrying);
    expect(screen.getByTestId("turn-status")).toHaveTextContent(/^Retrying \(1\/3\)/);

    act(() => {
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "go" },
          { ...retrying, preview_text: "Partial backup answer" },
        ],
      });
    });
    expect(screen.getByTestId("turn-status")).toHaveTextContent(/^Writing/);
    expect(screen.getByText("Partial backup answer")).toBeInTheDocument();
    view.unmount();
  });
});
