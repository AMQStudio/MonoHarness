import { act, fireEvent, screen, within } from "@testing-library/react";
import { Profiler } from "react";
import { describe, expect, it, vi } from "vitest";
import type { Session } from "../api/types";
import { listChats } from "../lib/chatGroups";
import { useStore } from "../store";
import { chatStoreState, renderWithStore } from "../test-utils/render";
import { Chat } from "./ChatCanvas";
import { Sidebar } from "./Sidebar";

const NOW = new Date(2026, 5, 15, 12);
const HOUR = 3_600_000;
const chat = (place: string, hoursAgo: number, soul_id = "soul"): Session =>
  ({ place, soul_id, title: place, last_activity_ms: NOW.getTime() - hoursAgo * HOUR });

describe("the chats of one assistant", () => {
  it("those that wait come first, then the pinned ones, then the newest; an unused first chat is left out", () => {
    const sessions = [chat("old", 24 * 30), chat("new", 1), chat("asks", 24 * 40), chat("pin", 2), { place: "web:soul", soul_id: "soul", title: "web:soul" }];
    const listed = listChats(sessions, { waiting: (c) => c.place === "asks", pinned: ["pin", "asks"] });
    expect(listed.map((x) => x.chat.place)).toEqual(["asks", "pin", "new", "old"]);
  });
});

const TWO = { souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "sushi", name: "Sushi", instructions: "", is_default: false }], activeSoulId: "soul" };

describe("chat list", () => {
  it("a chat that asks something moves up and is marked, also when its section is closed", () => {
    localStorage.clear();
    renderWithStore(<Sidebar />, { ...chatStoreState([]), waitingPlaces: {}, sidebarCollapsed: false, sessionsBySoul: { soul: [chat("web:a", 1), chat("web:b", 2)] } });
    const places = () => screen.getAllByTestId(/^session-row-/).map((x) => x.dataset.testid);
    expect(places()).toEqual(["session-row-web:a", "session-row-web:b"]);
    act(() => useStore.setState({ waitingPlaces: { "web:b": true }, processingPlaces: { "web:b": true } }));
    expect(places()).toEqual(["session-row-web:b", "session-row-web:a"]);
    const row = screen.getByTestId("session-row-web:b");
    expect(within(row).getByTestId("chat-state-waiting")).toHaveTextContent("Waiting for you");
    expect(within(row).queryByTestId("chat-state-working")).toBeNull();
    fireEvent.click(screen.getByRole("button", { expanded: true }));
    expect(screen.queryByTestId("session-row-web:b")).toBeNull();
    expect(screen.getByRole("img", { name: "Waiting for you" })).toBeInTheDocument();
    act(() => useStore.setState({ waitingPlaces: {}, processingPlaces: {} }));
    localStorage.clear();
  });

  it("every assistant is a section with its own chats and its own New chat", () => {
    localStorage.clear();
    renderWithStore(<Sidebar />, { ...chatStoreState([]), ...TWO, sidebarCollapsed: false, sessionsBySoul: { soul: [chat("web:a", 1)], sushi: [chat("web:s", 2, "sushi")] } });
    const sushi = within(screen.getByRole("region", { name: "Sushi" }));
    expect(sushi.getByTestId("session-row-web:s")).toBeInTheDocument();
    expect(sushi.queryByTestId("session-row-web:a")).toBeNull();
    fireEvent.click(sushi.getByRole("button", { name: "New chat: Sushi" }));
    expect(useStore.getState()).toMatchObject({ activeSoulId: "sushi", activePlace: null });
    fireEvent.click(sushi.getByRole("button", { name: "Edit assistant: Sushi" }));
    expect(useStore.getState().assistantForm).toBe("sushi");
    act(() => useStore.setState({ assistantForm: null }));
    // A closed section stays closed after a reload, and closes no other.
    fireEvent.click(sushi.getByRole("button", { expanded: true }));
    expect(JSON.parse(localStorage.getItem("mono_closed_assistants") ?? "")).toEqual(["sushi"]);
    expect(sushi.queryByTestId("session-row-web:s")).toBeNull();
    expect(screen.getByTestId("session-row-web:a")).toBeInTheDocument();
    localStorage.clear();
  });

  it("a long section lists its newest chats and shows the rest on demand", () => {
    renderWithStore(<Sidebar />, { ...chatStoreState([]), sidebarCollapsed: false, sessionsBySoul: { soul: Array.from({ length: 11 }, (_, i) => chat(`web:${i}`, i)) } });
    expect(screen.getAllByTestId(/^session-row-/)).toHaveLength(8);
    fireEvent.click(screen.getByRole("button", { name: "Show 3 more" }));
    expect(screen.getAllByTestId(/^session-row-/)).toHaveLength(11);
  });

  it("a new assistant and Plugins are always one click away", () => {
    renderWithStore(<Sidebar />, { ...chatStoreState([]), sidebarCollapsed: false, settingsOpen: false });
    fireEvent.click(screen.getByRole("button", { name: "New assistant" }));
    expect(useStore.getState().assistantForm).toBe("new");
    act(() => useStore.setState({ assistantForm: null }));
    fireEvent.click(screen.getByRole("button", { name: "Plugins" }));
    expect(useStore.getState()).toMatchObject({ settingsOpen: true, settingsSection: "plugins" });
    act(() => useStore.setState({ settingsOpen: false }));
  });

  it("at most four plugin views show; the rest are under More", async () => {
    const views = Array.from({ length: 6 }, (_, i) => ({ id: `v${i}`, plugin_id: "demo", title: `View ${i}`, entry: "v.html" }));
    renderWithStore(<Sidebar />, {
      ...chatStoreState([]), panel: null, sidebarCollapsed: false,
      contributions: { sidebar_views: views, chat_panels: [], message_parts: [], composer_actions: [], status_bar: [], settings_sections: [], commands: [] },
    });
    expect(screen.getAllByRole("button", { name: /^View/ })).toHaveLength(4);
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "View 5" }));
    expect(useStore.getState().panel).toBe("demo:v5");
    act(() => useStore.setState({ panel: null, contributions: null }));
  });

  it("schedules and the panels of plugins are in the sidebar, also when they are empty", () => {
    const files = { plugin_id: "work", plugin_name: "Work", id: "files", title: "Files", entry: "files.html" };
    renderWithStore(<Sidebar />, {
      ...chatStoreState([]), sidebarCollapsed: false, schedules: [], panel: null,
      contributions: { sidebar_views: [], chat_panels: [files], message_parts: [], composer_actions: [], status_bar: [], settings_sections: [], commands: [] },
    });
    expect(screen.getByRole("button", { name: "Scheduled" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Files" }));
    expect(useStore.getState().panel).toBe("work:files");
    act(() => useStore.setState({ panel: null, contributions: null }));
  });

  it("typing and streaming do not render a list of 500 chats", () => {
    const commit = vi.fn();
    renderWithStore(<><Profiler id="list" onRender={commit}><Sidebar /></Profiler><Chat /></>, {
      ...chatStoreState([]), sidebarCollapsed: false,
      sessionsBySoul: { soul: [{ place: "web:recent", soul_id: "soul", title: "Recent" }, ...Array.from({ length: 499 }, (_, i) => chat(`web:${i}`, i))] },
    });
    fireEvent.click(screen.getByRole("button", { name: "Show 492 more" }));
    expect(screen.getAllByTestId(/^session-row-/)).toHaveLength(500);
    commit.mockClear();
    const box = screen.getByPlaceholderText(/Message Mono/);
    for (const value of ["H", "He", "Hel"]) fireEvent.change(box, { target: { value } });
    act(() => useStore.setState({ messages: [{ id: "a", role: "assistant", text: "part", pending: true }] }));
    expect(commit).not.toHaveBeenCalled();
  });
});
