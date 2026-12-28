import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { mockResetBoards } from "../api/mock";
import { useStore } from "../store";
import { BoardPanel, type BoardItem } from "./BoardPanel";
import { resetBoards } from "./boardStore";
import { MonoApp } from "./MonoApp";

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
    const buttons = contacts.getAllByRole("button");
    expect(buttons.every((b) => b.getAttribute("aria-current") === null)).toBe(true);
    fireEvent.click(buttons[0]);
    expect(onSelectNativeChat).toHaveBeenCalledTimes(1);
  });
});

describe("BoardPanel & native ChatHeader Board toggle", () => {
  it("starts closed in MonoApp, adds/edits/filters/deletes items, and updates the header dot", async () => {
    render(<MonoApp />);
    const toggle = await screen.findByTestId("board-toggle-button");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("board-panel")).not.toBeInTheDocument();
    expect(screen.queryByTestId("board-count-dot")).not.toBeInTheDocument();

    fireEvent.click(toggle);
    const panel = await screen.findByTestId("board-panel");
    expect(panel).toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-expanded", "true");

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
    expect(await screen.findByTestId("board-count-dot")).toBeInTheDocument();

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
    await waitFor(() => expect(screen.queryByTestId("board-count-dot")).not.toBeInTheDocument());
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

    const handle = within(panel).getByRole("separator", { name: "Ubah lebar panel board" });
    fireEvent.keyDown(handle, { key: "ArrowLeft" });
    expect(onResize).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(panel, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
