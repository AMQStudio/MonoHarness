import { act, fireEvent, screen, within } from "@testing-library/react";
import { Profiler } from "react";
import { describe, expect, it, vi } from "vitest";
import type { Session } from "../api/types";
import { groupChats } from "../lib/chatGroups";
import { useStore } from "../store";
import { chatStoreState, renderWithStore } from "../test-utils/render";
import { Chat } from "./ChatCanvas";
import { Sidebar } from "./Sidebar";

const NOW = new Date(2026, 5, 15, 12);
const HOUR = 3_600_000;
const chat = (place: string, hoursAgo: number, soul_id = "soul"): Session =>
  ({ place, soul_id, title: place, last_activity_ms: NOW.getTime() - hoursAgo * HOUR });

describe("groupChats", () => {
  it("puts waiting first, then pinned, then time; each chat appears once and empty groups are gone", () => {
    const sessions = { soul: [chat("old", 24 * 30), chat("today", 1), chat("asks", 24 * 40), chat("pin", 2)], sushi: [chat("week", 13, "sushi"), chat("edge", 24 * 7, "sushi")] };
    const groups = groupChats(sessions, { waiting: (c) => c.place === "asks", pinned: { soul: ["pin", "asks"] }, now: NOW });
    expect(groups.map((g) => [g.id, g.chats.map((c) => c.place)])).toEqual([
      ["waiting", ["asks"]], ["pinned", ["pin"]], ["today", ["today"]], ["week", ["week", "edge"]], ["older", ["old"]],
    ]);
    expect(groupChats({ soul: [{ place: "web:soul", soul_id: "soul", title: "web:soul" }] }, { waiting: () => false, pinned: {} })).toEqual([]);
    expect(groupChats({ soul: [] }, { waiting: () => false, pinned: {} })).toEqual([]);
  });
});

describe("chat list", () => {
  it("a chat that asks something moves to Waiting for you, and the group goes when it is answered", () => {
    renderWithStore(<Sidebar />, { ...chatStoreState([]), waitingPlaces: {}, sidebarCollapsed: false, sessionsBySoul: { soul: [chat("web:a", 1), chat("web:b", 2)] } });
    expect(screen.queryByRole("region", { name: "Waiting for you" })).toBeNull();
    act(() => useStore.setState({ waitingPlaces: { "web:b": true }, processingPlaces: { "web:b": true } }));
    const group = screen.getByRole("region", { name: "Waiting for you" });
    const row = within(group).getByTestId("session-row-web:b");
    expect(within(row).getByTestId("chat-state-waiting")).toHaveTextContent("Waiting for you");
    expect(within(row).queryByTestId("chat-state-working")).toBeNull();
    act(() => useStore.setState({ waitingPlaces: {} }));
    expect(screen.queryByRole("region", { name: "Waiting for you" })).toBeNull();
    act(() => useStore.setState({ processingPlaces: {} }));
  });

  it("one assistant: no filter and no avatar", () => {
    renderWithStore(<Sidebar />, { ...chatStoreState([]), sidebarCollapsed: false });
    expect(screen.queryByRole("button", { name: /^Assistant: All/ })).toBeNull();
    expect(screen.getByTestId("session-row-web:recent").querySelector("img, svg:not(.lucide)")).toBeNull();
  });

  it("one assistant: its menu offers a second one, and Plugins is always one click away", () => {
    renderWithStore(<Sidebar />, { ...chatStoreState([]), sidebarCollapsed: false, settingsOpen: false });
    const name = useStore.getState().souls[0].name;
    fireEvent.click(screen.getByRole("button", { name: `Assistant: ${name}` }));
    expect(screen.getAllByRole("menuitemradio").map((x) => x.textContent)).toEqual([name]);
    fireEvent.click(screen.getByRole("menuitem", { name: "New assistant" }));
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

  it("typing and streaming do not render a list of 500 chats", () => {
    const commit = vi.fn();
    renderWithStore(<><Profiler id="list" onRender={commit}><Sidebar /></Profiler><Chat /></>, {
      ...chatStoreState([]), sidebarCollapsed: false,
      sessionsBySoul: { soul: [{ place: "web:recent", soul_id: "soul", title: "Recent" }, ...Array.from({ length: 499 }, (_, i) => chat(`web:${i}`, i))] },
    });
    expect(screen.getAllByTestId(/^session-row-/)).toHaveLength(500);
    commit.mockClear();
    const box = screen.getByPlaceholderText(/Message Mono/);
    for (const value of ["H", "He", "Hel"]) fireEvent.change(box, { target: { value } });
    act(() => useStore.setState({ messages: [{ id: "a", role: "assistant", text: "part", pending: true }] }));
    expect(commit).not.toHaveBeenCalled();
  });
});
