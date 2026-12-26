import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Proposal, UiMessage } from "../api/types";
import { useStore } from "../store";
import { mockApi } from "../test-utils/mockApi";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { limitChoices, money, shareOfAll, spent, usedShare } from "../lib/money";
import { changedLines } from "./MessageNotes";
import { Chat } from "./ChatCanvas";

const SOULS = [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "sushi", name: "Sushi", instructions: "", is_default: false }];
const channel = chat({ place: "web:ch-1", kind: "channel", title: "Dinner", members: ["soul", "sushi"] });
const pair = chat({ place: "web:pair-soul+sushi", kind: "pair", members: ["soul", "sushi"] });
const show = (messages: UiMessage[], state = {}) => renderWithStore(<Chat />, { ...chatStoreState(messages), souls: SOULS, conversations: [chat(), channel, pair], activePlace: "web:ch-1", messagesByPlace: {}, ...state });
const mine = (route: UiMessage["route"]): UiMessage => ({ id: "u1", role: "user", text: "How much rice?", route });

afterEach(() => vi.restoreAllMocks());

describe("whom a message was for", () => {
  it("says it is being found out, then who and why; one tap sends it to somebody else", async () => {
    const api = mockApi({ routeMessage: undefined });
    show([mine(null)]);
    expect(screen.getByText("Finding out whom you mean")).toBeInTheDocument();
    act(() => useStore.setState({ messages: [mine({ to: ["sushi"], in_turn: false, sure: true, why: "director" })] }));
    fireEvent.click(screen.getByTitle("This fits what they do"));
    fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: "Mono" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Sushi" }));
    fireEvent.click(screen.getByRole("button", { name: "Let them answer" }));
    expect(api.routeMessage).toHaveBeenCalledWith("u1", { to: ["soul"] });
    expect(await screen.findByTitle("You chose this")).toHaveTextContent("toMono");
  });

  it("asks when it is not sure, and keeps the question when the server refuses", async () => {
    const api = mockApi({ routeMessage: undefined });
    api.routeMessage.mockRejectedValueOnce(new Error("busy"));
    show([mine({ to: ["soul"], in_turn: false, sure: false, why: "unsure" })]);
    const everybody = async () => { fireEvent.click(screen.getByRole("button", { name: "Who is this for?" })); fireEvent.click(await screen.findByRole("button", { name: "Everybody" })); };
    await everybody();
    await waitFor(() => expect(useStore.getState().toasts.at(-1)?.text).toBe("busy"));
    await everybody();
    expect(api.routeMessage).toHaveBeenLastCalledWith("u1", { to: ["soul", "sushi"] });
    await waitFor(() => expect(screen.queryByRole("button", { name: "Who is this for?" })).toBeNull());
  });

  it("says that nobody answers, and several can be asked after all", async () => {
    const api = mockApi({ routeMessage: undefined });
    show([mine({ to: [], in_turn: false, sure: true, why: "nobody" })], { conversations: [{ ...channel, members: ["soul", "sushi", "x"] }], souls: [...SOULS, { id: "x", name: "Third", instructions: "", is_default: false }] });
    fireEvent.click(screen.getByRole("button", { name: "No answer needed" }));
    expect(await screen.findByRole("button", { name: "Let them answer" })).toBeDisabled();
    for (const name of ["Third", "Sushi"]) fireEvent.click(screen.getByRole("menuitemcheckbox", { name }));
    fireEvent.click(screen.getByRole("button", { name: "Let them answer" }));
    expect(api.routeMessage).toHaveBeenCalledWith("u1", { to: ["x", "sushi"] });
  });

  it("names several in their order and all of them as everybody", () => {
    const both = (in_turn: boolean) => mine({ to: ["soul", "sushi"], in_turn, sure: true, why: "director" });
    show([both(true)], { conversations: [{ ...channel, members: ["soul", "sushi", "x"] }] });
    expect(screen.getByTitle("This fits what they do")).toHaveTextContent("Mono, then Sushi");
    act(() => useStore.setState({ conversations: [channel], messages: [both(false)] }));
    expect(screen.getByTitle("This fits what they do")).toHaveTextContent(/Everyone|everybody|All/i);
  });
});

it("a message to one assistant says which work it was taken for, and can become a new request", async () => {
  const api = mockApi({ routeMessage: undefined, listJobs: [{ id: "j1", title: "Compare offers", state: "running", soul_id: "soul" }] });
  show([{ id: "u1", role: "user", text: "Also the third one", about: { task_id: "j1", title: "Compare offers" } }], { activePlace: "web:soul" });
  fireEvent.click(screen.getByRole("button", { name: /Compare offers/ }));
  fireEvent.click(await screen.findByRole("menuitemradio", { name: "A new request" }));
  expect(api.routeMessage).toHaveBeenCalledWith("u1", { task: null });
  await waitFor(() => expect(screen.queryByText("Compare offers")).toBeNull());
});

it("a question to another assistant is one line; it opens to what was said and leads there", async () => {
  mockApi({ wholeChat: [{ id: "1", role: "assistant", soul_id: "soul", text: "Earlier" }, { id: "2", role: "assistant", soul_id: "sushi", text: "320 g" }] });
  const open = vi.fn(async () => undefined);
  const asked = { pair_place: pair.place, to: "sushi", message_ids: ["2"], reused: false, cost_usd: 0.02, state: "done" as const };
  show([{ id: "a1", role: "assistant", soul_id: "soul", text: "320 g.", asked: [asked] }], { selectSession: open });
  fireEvent.click(screen.getByRole("button", { name: "Asked Sushi, $0.02" }));
  expect(await screen.findByText("320 g")).toBeInTheDocument();
  expect(screen.queryByText("Earlier")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open Mono & Sushi" }));
  expect(open).toHaveBeenCalledWith(pair.place);
  act(() => useStore.setState({ messages: [{ id: "a1", role: "assistant", soul_id: "soul", text: "320 g.", asked: [{ ...asked, reused: true, cost_usd: 0 }] }] }));
  expect(screen.getByRole("button", { name: "Used what Sushi said earlier, at no cost" })).toBeInTheDocument();
});

it("what was remembered can be taken back", async () => {
  const api = mockApi({ forgetKept: undefined });
  show([{ id: "a1", role: "assistant", soul_id: "soul", text: "Noted.", kept: { id: "k", text: "Four people" } }]);
  fireEvent.click(within(screen.getByTestId("kept-line")).getByRole("button", { name: "Take back" }));
  expect(api.forgetKept).toHaveBeenCalledWith("a1");
  await waitFor(() => expect(screen.queryByTestId("kept-line")).toBeNull());
});

describe("a suggested change", () => {
  const proposal: Proposal = { proposal_id: "p", title: "Delete Sushi", risk: "risky", consequence: "Its memory goes too.", rows: [{ name: "Assistant", from: "Sushi", to: "none" }], state: "open" };
  const item = (over: Partial<Proposal> = {}): UiMessage => ({ id: "s1", role: "system", soul_id: "soul", text: "", proposal: { ...proposal, ...over } });

  it("shows what changes and what follows; the person applies it and can undo it", async () => {
    const api = mockApi({ decideProposal: { state: "undone" } });
    api.decideProposal.mockResolvedValueOnce({ state: "applied", undoable: true });
    show([item()], { loadAssistants: vi.fn(async () => undefined) });
    const card = within(screen.getByTestId("proposal-card"));
    expect(card.getByText("Its memory goes too.")).toBeInTheDocument();
    fireEvent.click(card.getByRole("button", { name: "Apply" }));
    expect(api.decideProposal).toHaveBeenCalledWith("p", "apply", "");
    fireEvent.click(await card.findByRole("button", { name: "Undo" }));
    expect(await card.findByText("Changed back")).toBeInTheDocument();
    expect(api.decideProposal).toHaveBeenLastCalledWith("p", "undo", undefined);
  });

  it("several changes are one card, in the words of the settings pages", () => {
    mockApi({});
    show([item({ title: "Rename assistant, Change approval mode", rows: [
      { id: "soul.approval_mode", name: "Approvals", of: "Riset", from: "ask", to: "never" },
      { id: "soul.look", name: "Look", of: "Mono", to: "#c4412a" },
    ] })]);
    const card = within(screen.getByTestId("proposal-card"));
    expect(card.getByText("2 changes")).toBeInTheDocument();
    expect(card.getByText("Strict")).toBeInTheDocument();
    expect(card.getByText("Always approve")).toBeInTheDocument();
    expect(card.getByRole("img", { name: "#c4412a" })).toBeInTheDocument();
  });

  it("a change with several parts names each of them", () => {
    mockApi({});
    show([item({ rows: [{ id: "channel.create", name: "Create channel", to: { title: "Kitchen", members: ["Koki", "Mono"], main: "Koki", level: "called", folder: null } }] })]);
    const card = screen.getByTestId("proposal-card");
    expect(card).toHaveTextContent("Name: Kitchen");
    expect(card).toHaveTextContent("Members: Koki, Mono");
    expect(card).toHaveTextContent("When to speak: Only when called");
    expect(card).not.toHaveTextContent("folder");
  });

  it("a deletion names what goes, and offers no way back when there is none", async () => {
    mockApi({ decideProposal: { state: "applied", undoable: false } });
    show([item({ rows: [{ id: "soul.delete", name: "Delete assistant", of: "Koki" }] })], { loadAssistants: vi.fn(async () => undefined) });
    const card = within(screen.getByTestId("proposal-card"));
    expect(card.getByText("Delete assistant · Koki")).toBeInTheDocument();
    expect(card.queryByRole("definition")).toBeNull();
    fireEvent.click(card.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(card.queryByRole("button", { name: "Apply" })).toBeNull());
    expect(card.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("a secret has its own field and goes only with the decision", async () => {
    const api = mockApi({ decideProposal: { state: "applied" } });
    show([item({ secret: { name: "OpenRouter key", hint: "sk-…" } })], { loadAssistants: vi.fn(async () => undefined) });
    const field = screen.getByLabelText(/OpenRouter key/);
    expect(field).toHaveAttribute("type", "password");
    fireEvent.change(field, { target: { value: "sk-1" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(api.decideProposal).toHaveBeenCalledWith("p", "apply", "sk-1"));
    expect(JSON.stringify(useStore.getState().messages)).not.toContain("sk-1");
  });

  it("can be turned down", async () => {
    const api = mockApi({ decideProposal: { state: "cancelled" } });
    show([item()]);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.decideProposal).toHaveBeenCalledWith("p", "cancel", undefined);
    expect(await screen.findByText("Not changed")).toBeInTheDocument();
  });
});

describe("the state of an assistant", () => {
  const at = (over: object) => ({ activePlace: "web:soul", souls: [{ ...SOULS[0], ...over }] });

  it("says why it cannot answer and leads to the account or to another model", () => {
    show([], at({ trouble: { code: "key_refused", provider: "openrouter" } }));
    const banner = within(screen.getByTestId("assistant-trouble"));
    expect(banner.getByText("Mono cannot answer: OpenRouter did not accept the key.")).toBeInTheDocument();
    fireEvent.click(banner.getByRole("button", { name: "Fix the account" }));
    expect(useStore.getState().connectModelOpen).toBe("openrouter");
    act(() => useStore.setState({ connectModelOpen: false }));
  });

  it("offers no repair of the account in a hosted version, where it belongs to the host", () => {
    show([], { ...at({ trouble: { code: "other", provider: "relay" } }), deploymentMode: "managed" });
    const banner = within(screen.getByTestId("assistant-trouble"));
    expect(banner.queryByRole("button", { name: "Fix the account" })).toBeNull();
    expect(banner.getByRole("button", { name: "Use another model" })).toBeInTheDocument();
    act(() => useStore.setState({ deploymentMode: "local" }));
  });

  it("counts tokens where a model has no known price", () => {
    const free = { today: 0, month: 0, limit: null, tokens_today: 1_300_000, tokens_month: 2_000_000, unpriced: true };
    const paid = { today: 0.5, month: 1, limit: null, tokens_today: 700_000, tokens_month: 700_000 };
    expect(shareOfAll(free, [free, paid, undefined])).toBe(65);
    expect(shareOfAll(paid, [paid, undefined])).toBe(100);
    expect(spent(0, 1_300_000, free, "en")).toBe("1.3M tokens");
    expect(spent(0, 1_300_000, free, "id")).toMatch(/^1,3\sjt token$/);
    expect(spent(0.5, 700_000, paid, "en")).toBe("$0.50");
  });

  it("warns from 80% of the daily limit on, never without a limit", () => {
    show([], at({ usage: { today: 0.79, month: 1, limit: 1 } }));
    expect(screen.queryByTestId("usage-warning")).toBeNull();
    act(() => useStore.setState(at({ usage: { today: 0.8, month: 1, limit: 1 } })));
    expect(screen.getByTestId("usage-warning")).toHaveTextContent("80% of today’s limit is used: $0.80 of $1.00.");
    act(() => useStore.setState(at({ usage: { today: 50, month: 90, limit: null } })));
    expect(usedShare({ today: 50, limit: null })).toBeNull();
  });

  it("amounts are whole rupiah in Indonesian and survive being chosen", () => {
    expect(limitChoices("id").map((x) => money(x, "id").replace(/\s/g, " "))).toEqual(["Rp 5.000", "Rp 10.000", "Rp 25.000", "Rp 50.000", "Rp 100.000"]);
    expect(money(0.002, "en")).toBe("$0.002");
    expect(money(2, "en")).toBe("$2.00");
  });
});

describe("a suggestion that failed", () => {
  it("says that nothing was changed, and why", () => {
    const proposal: Proposal = { proposal_id: "p", title: "Install Telegram", risk: "normal", rows: [{ name: "Telegram", to: "on" }], state: "failed", reason: "The download was refused." };
    show([{ id: "a1", role: "assistant", text: "", proposal, soul_id: "soul" }]);
    const card = screen.getByTestId("proposal-card");
    expect(card).toHaveTextContent("nothing was changed");
    expect(card).toHaveTextContent("The download was refused.");
    expect(within(card).queryByRole("button", { name: "Apply" })).toBeNull();
  });
});

describe("changedLines", () => {
  it("names what is new and what is gone in a long text", () => {
    expect(changedLines("Rapat Minggu\nIuran 20.000", "Rapat Minggu\n\nIuran 25.000\nKetua Rudi")).toEqual({ gone: ["Iuran 20.000"], added: ["Iuran 25.000", "Ketua Rudi"] });
    expect(changedLines("", "Rapat Minggu"), "all of it is new").toBeNull();
    expect(changedLines("Lain sama sekali", "Rapat Minggu"), "nothing stayed").toBeNull();
  });
});
