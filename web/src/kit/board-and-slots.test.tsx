import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/client";
import { mockResetBoards } from "../api/mock";
import { useStore } from "../store";
import { BoardPanel, type BoardItem } from "./BoardPanel";
import { resetBoards, useBoard } from "./boardStore";
import { MonoApp } from "./MonoApp";
import { SidePanelToggleButton } from "./SidePanel";

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  localStorage.setItem("mono_mock_api", "1");
  mockResetBoards();
  resetBoards();
  useStore.setState({
    souls: [],
    conversations: [],
    activeSoulId: null,
    activePlace: null,
    messages: [],
    approvals: [],
    providers: [],
    plugins: [],
    marketplace: [],
    settingsOpen: false,
    scheduledPage: null,
    quickSearchOpen: false,
    pendingAttachments: [],
    isStreaming: false,
    needsSetup: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    connectModelOpen: false,
    contributions: null,
    panel: null,
    pluginPreview: null,
    assistantForm: null,
    waitingPlaces: {},
    status: null,
    localeSetting: "auto",
    resolvedLocale: "en",
    theme: "system",
    sidebarCollapsed: false,
  });
  document.documentElement.classList.remove("dark");
});

describe("MonoKitComposition host slots", () => {
  it("renders zero extra slot DOM when optional host slots are omitted", async () => {
    render(<MonoApp />);
    await screen.findByTestId("chats-contact");
    expect(screen.queryByTestId("sidebar-footer-extra")).not.toBeInTheDocument();
    expect(screen.queryByTestId("custom-main-view")).not.toBeInTheDocument();
  });

  it("mounts sidebarExtra, sidebarFooterExtra, and customMainView and calls onSelectNativeChat", async () => {
    const onSelectNativeChat = vi.fn();
    render(
      <MonoApp
        sidebarExtra={<section data-testid="host-extra">Teamspaces</section>}
        sidebarFooterExtra={<button type="button">Contacts &amp; ID</button>}
        customMainView={<div>Hosted Teamspace Canvas</div>}
        onSelectNativeChat={onSelectNativeChat}
      />,
    );
    const sidebar = await screen.findByTestId("sidebar");
    expect(within(sidebar).getByTestId("host-extra")).toHaveTextContent("Teamspaces");
    expect(within(sidebar).getByTestId("sidebar-footer-extra")).toHaveTextContent("Contacts & ID");
    expect(screen.getByTestId("custom-main-view")).toHaveTextContent("Hosted Teamspace Canvas");

    const contacts = within(await screen.findByTestId("chats-contact"));
    const buttons = contacts.getAllByTestId(/^session-row-/).map((el) => within(el).getByRole("button"));
    expect(buttons.every((b) => b.getAttribute("aria-current") === null)).toBe(true);
    fireEvent.click(buttons[0]);
    expect(onSelectNativeChat).toHaveBeenCalledTimes(1);
  });

  it("renders addMenuItems inside the single + popover and omits extras when absent", async () => {
    const onChatById = vi.fn();
    const onNewTeam = vi.fn();
    const { rerender } = render(<MonoApp />);
    await screen.findByTestId("chats-contact");
    fireEvent.click(screen.getByRole("button", { name: "New assistant or channel" }));
    let menu = await screen.findByRole("menu");
    expect(within(menu).getAllByRole("menuitem").map((x) => x.textContent)).toEqual(["New assistant", "New channel"]);
    fireEvent.keyDown(menu, { key: "Escape" });

    rerender(
      <MonoApp
        addMenuItems={[
          { id: "mono-id", label: "Chat via Mono ID", onSelect: onChatById },
          { id: "teamspace", label: "New Teamspace", onSelect: onNewTeam },
        ]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "New assistant or channel" }));
    menu = await screen.findByRole("menu");
    expect(within(menu).getAllByRole("menuitem").map((x) => x.textContent)).toEqual([
      "New assistant",
      "New channel",
      "Chat via Mono ID",
      "New Teamspace",
    ]);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Chat via Mono ID" }));
    expect(onChatById).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
  });

  it("reuses the shared SidePanel for customMainView with customSidePanelTabs and resets cleanly on switch", async () => {
    const origMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn((query: string) => ({
      matches: query.includes("1200px") ? true : false,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }));
    try {
      const tabs = [
        { id: "team:board", label: "Board", content: <div data-testid="custom-board-tab">Team Board</div> },
        { id: "team:members", label: "Members", content: <div data-testid="custom-members-tab">Team Members</div> },
      ];
      const view = (
        <div>
          <header><SidePanelToggleButton /></header>
          <div>Hosted Teamspace Canvas</div>
        </div>
      );
      const { rerender } = render(<MonoApp customMainView={view} customSidePanelTabs={tabs} />);
      await screen.findByTestId("custom-main-view");
      const toggles = screen.getAllByTestId("side-panel-button");
      expect(toggles).toHaveLength(1);
      expect(toggles[0]).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument();

      fireEvent.click(toggles[0]);
      const sidePanel = await screen.findByTestId("side-panel");
      expect(screen.getByTestId("app-shell")).toHaveAttribute("data-right-open", "true");
      expect(within(sidePanel).getAllByRole("tab").map((x) => x.textContent)).toEqual(["Board", "Members"]);
      expect(within(sidePanel).getByTestId("custom-board-tab")).toHaveTextContent("Team Board");

      fireEvent.click(within(sidePanel).getByRole("tab", { name: "Members" }));
      expect(await within(sidePanel).findByTestId("custom-members-tab")).toHaveTextContent("Team Members");

      const handle = within(sidePanel).getByRole("separator", { name: "Resize the side panel" });
      Object.defineProperty(sidePanel, "getBoundingClientRect", {
        configurable: true,
        value: () => ({ width: 348, height: 800, top: 0, left: 0, right: 348, bottom: 800, x: 0, y: 0, toJSON: () => ({}) }),
      });
      if (sidePanel.parentElement) {
        Object.defineProperty(sidePanel.parentElement, "clientWidth", { configurable: true, value: 1400 });
      }
      fireEvent.keyDown(handle, { key: "ArrowLeft" });
      expect(useStore.getState().paneWidths.panel).toBe(364);

      // Switching back to native chat clears the custom tab cleanly.
      rerender(<MonoApp customMainView={null} customSidePanelTabs={tabs} />);
      await waitFor(() => expect(useStore.getState().panel).toBeNull());
      await waitFor(() => expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument());

      // Switching into a custom view with incompatible tabs resets the panel cleanly.
      rerender(<MonoApp customMainView={view} customSidePanelTabs={tabs} />);
      fireEvent.click(await screen.findByTestId("side-panel-button"));
      await screen.findByTestId("side-panel");
      rerender(
        <MonoApp
          customMainView={view}
          customSidePanelTabs={[{ id: "other:info", label: "Info", content: <div>Other Info</div> }]}
        />,
      );
      await waitFor(() => expect(useStore.getState().panel).toBeNull());
    } finally {
      window.matchMedia = origMatchMedia;
    }
  });
});

describe("BoardPanel & single SidePanel toggle in ChatHeader", () => {
  it("renders only one PanelRight toggle (no board-toggle-button) and manages Board inside SidePanel", async () => {
    render(<MonoApp />);
    const toggle = await screen.findByTestId("side-panel-button");
    expect(screen.getAllByTestId("side-panel-button")).toHaveLength(1);
    expect(screen.queryByTestId("board-toggle-button")).not.toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument();

    fireEvent.click(toggle);
    const sidePanel = await screen.findByTestId("side-panel");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(within(sidePanel).getAllByRole("tab").map((x) => x.textContent)).toEqual([
      "Tasks",
      "Board",
      "Files",
      "Workspace Preview",
      "Profile",
    ]);

    fireEvent.click(within(sidePanel).getByRole("tab", { name: "Board" }));
    const panel = await within(sidePanel).findByTestId("board-panel");
    expect(panel).toBeInTheDocument();

    // Empty state explains distinction from scheduled tasks.
    expect(within(panel).getByText(/distinct from scheduled tasks/i)).toBeInTheDocument();

    // Validation catches empty title.
    fireEvent.click(within(panel).getByRole("button", { name: "Add to board" }));
    fireEvent.click(within(panel).getByRole("button", { name: "Save" }));
    expect(await within(panel).findByText("Please add a title.")).toBeInTheDocument();

    // Create a Decision item.
    const form = within(within(panel).getByTestId("board-form"));
    fireEvent.click(form.getByRole("radio", { name: "Decision" }));
    fireEvent.change(form.getByPlaceholderText("Short title…"), { target: { value: "Use calm tones" } });
    fireEvent.change(form.getByPlaceholderText(/Context, reasoning/i), { target: { value: "See https://example.com/spec" } });
    fireEvent.click(form.getByRole("button", { name: "Save" }));

    const item = await within(panel).findByTestId("board-item");
    expect(item).toHaveAttribute("data-kind", "decision");
    expect(within(item).getByText("Use calm tones")).toBeInTheDocument();
    expect(within(item).getByRole("link", { name: "https://example.com/spec" })).toHaveAttribute("href", "https://example.com/spec");

    // Edit item title.
    fireEvent.click(within(item).getByRole("button", { name: "Edit item" }));
    fireEvent.change(within(panel).getByPlaceholderText("Short title…"), { target: { value: "Use calm editorial tones" } });
    fireEvent.click(within(panel).getByRole("button", { name: "Save" }));
    expect(await within(panel).findByText("Use calm editorial tones")).toBeInTheDocument();

    // Filter to Note shows empty filtered state.
    fireEvent.click(within(panel).getByRole("radio", { name: /^Note/ }));
    expect(within(panel).getByText("No items match this filter.")).toBeInTheDocument();
    fireEvent.click(within(panel).getByRole("radio", { name: /^Decision/ }));
    const edited = await within(panel).findByTestId("board-item");

    // Delete requires inline confirm.
    fireEvent.click(within(edited).getByRole("button", { name: "Delete item" }));
    fireEvent.click(within(edited).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(within(panel).queryByTestId("board-item")).not.toBeInTheDocument());
  });

  it("supports standalone resize, Escape close, and Indonesian labels", () => {
    const onResize = vi.fn();
    const onClose = vi.fn();
    const items: BoardItem[] = [
      { id: "brd_1", kind: "note", title: "Ringkasan", body: "Catatan penting", created_at_ms: Date.now(), updated_at_ms: Date.now() },
      { id: "brd_2", kind: "decision", title: "Rilis Senin", body: "", created_at_ms: Date.now(), updated_at_ms: Date.now() },
      { id: "brd_3", kind: "reference", title: "Dokumen API", body: "", created_at_ms: Date.now(), updated_at_ms: Date.now() },
    ];
    render(
      <BoardPanel
        items={items}
        locale="id"
        width={380}
        onAdd={vi.fn()}
        onUpdate={vi.fn()}
        onDelete={vi.fn()}
        onResize={onResize}
        onClose={onClose}
      />,
    );
    const panel = screen.getByTestId("board-panel");
    expect(within(panel).getByRole("radio", { name: "Catatan 1" })).toBeInTheDocument();
    expect(within(panel).getByRole("radio", { name: "Keputusan 1" })).toBeInTheDocument();
    expect(within(panel).getByRole("radio", { name: "Referensi 1" })).toBeInTheDocument();

    const handle = within(panel).getByRole("separator", { name: "Ubah lebar panel papan" });
    fireEvent.keyDown(handle, { key: "ArrowLeft" });
    expect(onResize).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(panel, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("renders optional attribution badges and scopeFilter control", () => {
    const onScopeChange = vi.fn();
    const items: BoardItem[] = [
      {
        id: "brd_attr",
        kind: "decision",
        title: "Buka pukul 08.00",
        body: "Setiap hari kerja",
        created_at_ms: Date.now(),
        updated_at_ms: Date.now(),
        source_channel: "operasional",
        author_name: "nadia",
      },
      {
        id: "brd_plain",
        kind: "note",
        title: "Tanpa atribut",
        body: "",
        created_at_ms: Date.now(),
        updated_at_ms: Date.now(),
      },
    ];
    render(
      <BoardPanel
        items={items}
        locale="id"
        scopeFilter={{
          value: "all",
          channelLabel: "Channel ini",
          allLabel: "Semua di Teamspace",
          onChange: onScopeChange,
        }}
        onAdd={vi.fn()}
        onUpdate={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    const panel = screen.getByTestId("board-panel");
    expect(within(panel).getByText("Papan")).toBeInTheDocument();
    expect(within(panel).getByText("Catatan & keputusan bersama")).toBeInTheDocument();
    expect(within(panel).getByTestId("board-item-attribution")).toHaveTextContent("#operasional · @nadia");
    fireEvent.click(within(panel).getByRole("radio", { name: "Channel ini" }));
    expect(onScopeChange).toHaveBeenCalledWith("channel");
  });

  it("refreshes an open Board live when a board.changed SSE event arrives", async () => {
    let emitEvent: ((ev: { type: string; [key: string]: unknown }) => void) | undefined;
    const origSubscribe = api.subscribeEvents.bind(api);
    const origListBoard = api.listBoard.bind(api);
    const boardItems: BoardItem[] = [
      { id: "brd_1", kind: "note", title: "Initial", body: "", created_at_ms: 1, updated_at_ms: 1 },
    ];
    vi.spyOn(api, "subscribeEvents").mockImplementation((cb) => {
      emitEvent = cb;
      return origSubscribe(() => undefined);
    });
    vi.spyOn(api, "listBoard").mockImplementation(async () => [...boardItems]);
    function LiveBoard() {
      const { items } = useBoard("soul", "web:soul");
      return <BoardPanel items={items} onAdd={vi.fn()} onUpdate={vi.fn()} onDelete={vi.fn()} />;
    }
    try {
      await useStore.getState().init();
      render(<LiveBoard />);
      expect(await screen.findByText("Initial")).toBeInTheDocument();
      boardItems.unshift({
        id: "brd_2",
        kind: "decision",
        title: "Added via chat",
        body: "",
        created_at_ms: 2,
        updated_at_ms: 2,
      });
      emitEvent?.({ type: "board.changed", soul_id: "soul", place: "web:soul" });
      expect(await screen.findByText("Added via chat")).toBeInTheDocument();
    } finally {
      vi.restoreAllMocks();
      vi.spyOn(api, "listBoard").mockImplementation(origListBoard);
    }
  });
});
