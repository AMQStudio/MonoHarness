import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { Profiler } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defaultApiClient } from "./client";
import { chatName, shortWhen, sortChats } from "../lib/chats";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { mockApi } from "../test-utils/mockApi";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { Chat } from "./ChatCanvas";
import { Sidebar } from "./Sidebar";

const NOW = new Date(2026, 5, 15, 12).getTime();
const HOUR = 3_600_000;
const said = (hoursAgo: number, from = "soul", text = "Done.") => ({ text, from, timestamp_ms: NOW - hoursAgo * HOUR });
const SOULS = [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "sushi", name: "Sushi", instructions: "", is_default: false, bio: "Cooks" }];
const HOUSE = [
  chat({ last_message: said(5) }),
  chat({ main: "sushi", last_message: said(1, "sushi", "Soup?") }),
  chat({ place: "web:ch-1", kind: "channel", title: "Dinner", members: ["soul", "sushi"], last_message: said(2, "person", "Saturday") }),
  chat({ place: "web:pair-soul+sushi", kind: "pair", members: ["soul", "sushi"], last_message: said(3, "sushi", "320 g") }),
  chat({ place: "web:soul:old", kind: "other", title: "Trip", last_message: said(90) }),
];
const show = (state = {}) => renderWithStore(<Sidebar />, { ...chatStoreState([]), souls: SOULS, conversations: HOUSE, activePlace: "web:soul", sidebarCollapsed: false, waitingPlaces: {}, processingPlaces: {}, unreadPlaces: {}, pinnedPlaces: [], approvals: [], drafts: {}, ...state });
const places = (scope: HTMLElement = document.body) => within(scope).getAllByTestId(/^session-row-/).map((x) => x.dataset.testid?.replace("session-row-", ""));
const row = (place: string) => within(screen.getByTestId(`session-row-${place}`));

beforeEach(() => localStorage.clear());
afterEach(() => { vi.restoreAllMocks(); act(() => useStore.setState({ waitingPlaces: {}, processingPlaces: {}, unreadPlaces: {}, assistantForm: null, channelForm: false, settingsOpen: false, panel: null, contributions: null, pinnedPlaces: [], drafts: {} })); });

describe("the list of conversations", () => {
  it("pinned ones come first, then the one with the newest message", () => {
    expect(sortChats(HOUSE, ["web:soul:old"]).map((c) => c.place)).toEqual(["web:soul:old", "web:sushi", "web:ch-1", "web:pair-soul+sushi", "web:soul"]);
  });

  it("a contact is called like its assistant, a pair like both, a channel without a name like its members", () => {
    expect(HOUSE.map((c) => chatName(c, SOULS, DICTS.en))).toEqual(["Mono", "Sushi", "Dinner", "Mono & Sushi", "Trip"]);
    expect(chatName(chat({ kind: "channel", title: "", members: ["soul", "sushi"] }), SOULS, DICTS.en)).toBe("Mono, Sushi");
  });

  it("the time gets coarser with age", () => {
    expect(shortWhen(NOW - HOUR, "id", NOW)).toMatch(/^11[.:]00$/);
    expect(shortWhen(NOW - 24 * HOUR, "id", NOW)).toBe("Kemarin");
    expect(shortWhen(NOW - 72 * HOUR, "en", NOW)).toBe("Fri");
    expect(shortWhen(NOW - 400 * HOUR, "en", NOW)).toMatch(/May/);
  });

  it("assistants, channels, pairs and earlier chats are sections of their own", () => {
    show();
    expect(places(screen.getByTestId("chats-contact"))).toEqual(["web:sushi", "web:soul"]);
    expect(places(screen.getByTestId("chats-channel"))).toEqual(["web:ch-1"]);
    expect(places(screen.getByTestId("chats-pair"))).toEqual(["web:pair-soul+sushi"]);
    expect(places(screen.getByTestId("chats-other"))).toEqual(["web:soul:old"]);
    expect(row("web:ch-1").getByText("You: Saturday")).toBeInTheDocument();
    expect(row("web:pair-soul+sushi").getByText("Sushi: 320 g")).toBeInTheDocument();
    expect(row("web:sushi").getByText("Soup?")).toBeInTheDocument();
  });

  it("offers no way to start a new topic with an assistant", () => {
    show();
    expect(screen.queryByRole("button", { name: /new chat/i })).toBeNull();
  });

  it("what waits is listed on top with its question, except the conversation that is open", () => {
    show({ waitingPlaces: { "web:sushi": true, "web:soul": true }, approvals: [{ id: "a", status: "pending", soul_id: "sushi", chat: "web:sushi", summary: "Delete the old list?" }] });
    const needs = within(screen.getByTestId("needs-you"));
    expect(needs.getAllByRole("button")).toHaveLength(1);
    expect(needs.getByText("Delete the old list?")).toBeInTheDocument();
    expect(row("web:soul").getByTestId("chat-state-waiting")).toHaveTextContent("Waiting for you");
    act(() => useStore.setState({ waitingPlaces: {}, approvals: [] }));
    expect(screen.queryByTestId("needs-you")).toBeNull();
  });

  it("a row says that work goes on, how much is unread, and what was left unsent", () => {
    show({ processingPlaces: { "web:sushi": true }, unreadPlaces: { "web:ch-1": 3, "web:soul": 2 }, drafts: { "web:soul:old": "and then" } });
    expect(row("web:sushi").getByTestId("chat-state-working")).toHaveTextContent("Working");
    expect(row("web:ch-1").getByTestId("chat-state-new")).toHaveTextContent("3 New reply");
    // What is open is read.
    expect(row("web:soul").queryByTestId("chat-state-new")).toBeNull();
    expect(screen.getByTestId("session-row-web:soul:old")).toHaveTextContent("Draft: and then");
  });

  it("a right-click offers what fits: an assistant is edited, only a channel or an earlier chat is deleted", async () => {
    show();
    const actions = async (place: string) => {
      const button = row(place).getByRole("button");
      button.focus();
      fireEvent.contextMenu(button);
      const items = (await screen.findAllByRole("menuitem")).map((x) => x.textContent);
      fireEvent.keyDown(screen.getByTestId("chat-menu"), { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      expect(button).toHaveFocus();
      return items;
    };
    expect(await actions("web:soul")).toEqual(["Pin chat", "Edit assistant", "Duplicate chat"]);
    expect(await actions("web:ch-1")).toEqual(["Pin chat", "Rename chat", "Delete channel"]);
    expect(await actions("web:pair-soul+sushi")).toEqual(["Pin chat"]);
    expect(await actions("web:soul:old")).toEqual(["Pin chat", "Rename chat", "Duplicate chat", "Delete chat"]);
  });

  it("a channel is renamed and deleted as a channel; a pin is kept", async () => {
    const api = mockApi({ updateChannel: { place: "web:ch-1" }, deleteChannel: undefined });
    show();
    const choose = async (place: string, name: string) => { fireEvent.contextMenu(row(place).getByRole("button")); fireEvent.click(await screen.findByRole("menuitem", { name })); };
    await choose("web:soul", "Pin chat");
    expect(places(screen.getByTestId("chats-contact"))).toEqual(["web:soul", "web:sushi"]);
    expect(JSON.parse(localStorage.getItem("mono_pinned_places") ?? "[]")).toEqual(["web:soul"]);
    await choose("web:ch-1", "Rename chat");
    fireEvent.change(screen.getByLabelText("Rename chat", { selector: "input" }), { target: { value: "Supper" } });
    fireEvent.submit(screen.getByLabelText("Rename chat", { selector: "input" }));
    await waitFor(() => expect(api.updateChannel).toHaveBeenCalledWith("1", { title: "Supper" }));
    expect(await screen.findByText("Supper")).toBeInTheDocument();
    await choose("web:ch-1", "Delete channel");
    const modal = await screen.findByTestId("delete-chat-modal");
    expect(within(modal).getByRole("checkbox", { name: "Also delete the documents created in this chat" })).not.toBeChecked();
    fireEvent.click(within(modal).getByRole("button", { name: /Delete/ }));
    await waitFor(() => expect(api.deleteChannel).toHaveBeenCalledWith("1", { deleteFiles: false }));
    await waitFor(() => expect(screen.queryByTestId("session-row-web:ch-1")).toBeNull());
  });

  it("deleting a channel with the documents box ticked forwards deleteFiles: true", async () => {
    const api = mockApi({ deleteChannel: undefined });
    show();
    fireEvent.contextMenu(row("web:ch-1").getByRole("button"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete channel" }));
    const modal = await screen.findByTestId("delete-chat-modal");
    const checkbox = within(modal).getByRole("checkbox", { name: "Also delete the documents created in this chat" });
    fireEvent.click(checkbox);
    expect(checkbox).toBeChecked();
    fireEvent.click(within(modal).getByRole("button", { name: /Delete/ }));
    await waitFor(() => expect(api.deleteChannel).toHaveBeenCalledWith("1", { deleteFiles: true }));
    await waitFor(() => expect(screen.queryByTestId("session-row-web:ch-1")).toBeNull());
  });

  it("an app that was just connected gets its logo without opening the page again", async () => {
    const app = chat({ kind: "app", place: "tg:group:1", title: "Class", plugin: "telegram", last_message: said(1, "person", "Hi") });
    const icon = '<svg xmlns="http://www.w3.org/2000/svg"><circle r="1" fill="#123456"/></svg>';
    const plugin = { id: "telegram", name: "Telegram", enabled: true, status: "running" as const };
    mockApi({ listConversations: [...HOUSE, app], listMarketplace: [], listPlugins: [{ ...plugin, icon_svg: icon }] });
    show({ plugins: [plugin] });
    await act(() => useStore.getState().loadConversations());
    const badge = await screen.findByTestId("app-badge");
    await waitFor(() => expect(within(badge).getByTestId("plugin-icon-img")).toBeInTheDocument());
  });

  it("the plus makes an assistant or a channel; a channel opens at once", async () => {
    const create = vi.spyOn(defaultApiClient, "createChannel").mockResolvedValue({ place: "web:ch-1" });
    mockApi({ listConversations: HOUSE, listMessages: { messages: [] } });
    show();
    fireEvent.click(screen.getByRole("button", { name: "New assistant or channel" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "New assistant" }));
    expect(useStore.getState().assistantForm).toBe("new");
    act(() => useStore.setState({ assistantForm: null }));
    fireEvent.click(screen.getByRole("button", { name: "New assistant or channel" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "New channel" }));
    const form = within(await screen.findByRole("dialog", { name: "New channel" }));
    fireEvent.click(form.getByRole("checkbox", { name: "Sushi" }));
    fireEvent.click(form.getByRole("button", { name: "Make main" }));
    fireEvent.click(form.getByRole("button", { name: "Create" }));
    // Without a name it is called like its members.
    await waitFor(() => expect(create).toHaveBeenCalledWith({ title: "Mono, Sushi", members: ["soul", "sushi"], main: "sushi" }));
    await waitFor(() => expect(useStore.getState()).toMatchObject({ activePlace: "web:ch-1", channelForm: false }));
  });

  it("schedules, plugins and settings are always one click away; views of plugins too", async () => {
    const view = (i: number) => ({ id: `v${i}`, plugin_id: "demo", title: `View ${i}`, entry: "v.html" });
    const contributions = { sidebar_views: [view(0)], chat_panels: [], message_parts: [], composer_actions: [], status_bar: [], settings_sections: [], commands: [] };
    show({ contributions });
    expect(screen.getByRole("button", { name: "Scheduled" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Apps" }));
    expect(useStore.getState()).toMatchObject({ settingsOpen: true, settingsSection: "plugins" });
    fireEvent.click(screen.getByRole("button", { name: "View 0" }));
    expect(useStore.getState().panel).toBe("demo:v0");
    act(() => useStore.setState({ contributions: { ...contributions, chat_panels: [view(1)] } }));
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "View 1" }));
    expect(useStore.getState().panel).toBe("demo:v1");
  });

  it("typing and streaming do not render a list of 500 chats", () => {
    const commit = vi.fn();
    renderWithStore(<><Profiler id="list" onRender={commit}><Sidebar /></Profiler><Chat /></>, {
      ...chatStoreState([]), sidebarCollapsed: false, activePlace: "web:soul",
      conversations: [chat(), ...Array.from({ length: 499 }, (_, i) => chat({ place: `web:${i}`, kind: "other", title: `Chat ${i}` }))],
    });
    // Query before expanding all 500 rows so accessible-name resolution does not scan 500 sidebar items.
    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.click(screen.getByRole("button", { name: "Show 494 more" }));
    expect(screen.getAllByTestId(/^session-row-/)).toHaveLength(500);
    commit.mockClear();
    for (const value of ["H", "He", "Hel"]) fireEvent.change(box, { target: { value } });
    act(() => useStore.setState({ messages: [{ id: "a", role: "assistant", text: "part", pending: true }] }));
    expect(commit).not.toHaveBeenCalled();
  }, 15_000);

  it("says what was finished while the person was away, once", async () => {
    localStorage.setItem("mono_seen_at", String(Date.now() - 3 * HOUR));
    const now = Date.now();
    mockApi({ listJobs: [
      { id: "1", title: "Compared offers", state: "done", soul_id: "sushi", place: "web:ch-1", ended_ms: now - HOUR },
      { id: "2", title: "Long ago", state: "done", soul_id: "soul", ended_ms: now - 9 * HOUR },
      { id: "3", title: "Still busy", state: "running", soul_id: "soul" },
    ] });
    const select = vi.fn(async () => undefined);
    show({ selectSession: select });
    fireEvent.click(await screen.findByRole("button", { name: "1 finished while you were away" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Compared offers/ }));
    expect(select).toHaveBeenCalledWith("web:ch-1");
    expect(screen.queryByTestId("away-note")).toBeNull();
  });

  it("says nothing after a short absence", async () => {
    localStorage.setItem("mono_seen_at", String(Date.now() - 60_000));
    const api = mockApi({ listJobs: [] });
    show();
    expect(api.listJobs).not.toHaveBeenCalled();
  });

  it("orders groups contact -> channel -> pair -> app -> other and persists collapse with unread/total badges", () => {
    const appChats = Array.from({ length: 1_000 }, (_, i) =>
      chat({ kind: "app", place: `wa:c:${i}`, title: `Customer ${i}`, plugin: "whatsapp", last_message: said(1, "person", "Hi") }),
    );
    const view = show({
      conversations: [...HOUSE, ...appChats],
      plugins: [{ id: "whatsapp", name: "whatsapp", display_name: "WhatsApp", enabled: true, status: "running" as const }],
      unreadPlaces: { "wa:c:0": 2, "wa:c:1": 3 },
    });
    const order = within(screen.getByTestId("sidebar")).getAllByTestId(/^chats-/).map((el) => el.dataset.testid);
    expect(order).toEqual(["chats-contact", "chats-channel", "chats-pair", "chats-app", "chats-other"]);

    const toggle = screen.getByTestId("group-toggle-app-whatsapp@soul");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("group-unread-app-whatsapp@soul")).toHaveTextContent("5");
    expect(screen.getByTestId("group-count-app-whatsapp@soul")).toHaveTextContent("1,000");
    expect(JSON.parse(localStorage.getItem("mono.sidebar.collapsedGroups") ?? "[]")).toEqual(["app-whatsapp@soul"]);
    expect(within(screen.getByTestId("chats-app")).queryByTestId(/^session-row-/)).toBeNull();

    view.unmount();
    show({
      conversations: [...HOUSE, ...appChats],
      plugins: [{ id: "whatsapp", name: "whatsapp", display_name: "WhatsApp", enabled: true, status: "running" as const }],
    });
    expect(screen.getByTestId("group-toggle-app-whatsapp@soul")).toHaveAttribute("aria-expanded", "false");
  });

  it("never renders a speaker name with nothing after it when last_message text is empty", () => {
    show({
      conversations: [
        chat({
          place: "web:ch-empty",
          kind: "channel",
          title: "Ops Room",
          members: ["soul", "sushi"],
          last_message: { text: "", from: "soul", timestamp_ms: Date.now() },
        }),
      ],
    });
    const row = screen.getByTestId("session-row-web:ch-empty");
    expect(row).not.toHaveTextContent("Mono:");
    expect(row).toHaveTextContent("No messages yet");
  });

  it("renders empty contact and pair groups only when topChatsExtra or peerAssistantsExtra are provided", () => {
    const view = renderWithStore(<Sidebar />, { ...chatStoreState([]), souls: SOULS, conversations: [], sidebarCollapsed: false });
    expect(screen.queryByTestId("chats-contact")).not.toBeInTheDocument();
    expect(screen.queryByTestId("chats-pair")).not.toBeInTheDocument();
    view.unmount();

    renderWithStore(
      <Sidebar
        topChatsExtra={<div data-testid="dm-slot">DM Alice</div>}
        peerAssistantsExtra={<div data-testid="peer-slot">Mono &lt;-&gt; Nadia</div>}
      />,
      { ...chatStoreState([]), souls: SOULS, conversations: [], sidebarCollapsed: false },
    );
    expect(within(screen.getByTestId("chats-contact")).getByTestId("dm-slot")).toHaveTextContent("DM Alice");
    expect(within(screen.getByTestId("chats-pair")).getByTestId("peer-slot")).toHaveTextContent("Mono <-> Nadia");
  });
});
