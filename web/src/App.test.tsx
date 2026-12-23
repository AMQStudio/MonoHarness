import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { beforeEach, describe, expect, it } from "vitest";
import App from "./App";
import { resolveLocaleSetting } from "./i18n";
import { bucketForHour } from "./lib/greetings";
import { useStore } from "./store";

function renderApp() {
  return render(
    <MotionConfig reducedMotion="user">
      <App />
    </MotionConfig>,
  );
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [],
    sessionsBySoul: {},
    activeSoulId: null,
    activePlace: null,
    messages: [],
    approvals: [],
    providers: [],
    plugins: [],
    marketplace: [],
    settingsOpen: false,
    drawer: null,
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
    settingsQuery: "",
    status: null,
    localeSetting: "auto",
    resolvedLocale: "en",
    theme: "system",
  });
  document.documentElement.classList.remove("dark");
});

describe("chat list with several assistants", () => {
  it("lists the chats of all assistants together and filters by one", async () => {
    renderApp();
    const list = within(await screen.findByTestId("sidebar"));
    expect(await list.findByText("Welcome")).toBeInTheDocument();
    expect(list.getByText("Dinner ideas")).toBeInTheDocument();
    fireEvent.click(list.getByRole("button", { name: "Show chats of: All assistants" }));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Sushi" }));
    expect(list.getByText("Dinner ideas")).toBeInTheDocument();
    expect(list.queryByText("Welcome")).not.toBeInTheDocument();
  });

  it("New chat pressed while the app still loads opens a new chat, not the last one", async () => {
    renderApp();
    act(() => useStore.setState({ souls: [], sessionsBySoul: {}, activeSoulId: null, activePlace: null }));
    fireEvent.click(within(await screen.findByTestId("sidebar")).getByRole("button", { name: "New chat" }));
    await act(() => useStore.getState().loadSoulsAndSessions());
    expect(useStore.getState()).toMatchObject({ activeSoulId: "soul", activePlace: null });
    // Only once: the next refresh keeps the chat that is open by then.
    await act(() => useStore.getState().selectSession("cli:terminal", "soul"));
    await act(() => useStore.getState().loadSoulsAndSessions());
    expect(useStore.getState().activePlace).toBe("cli:terminal");
  });

  it("offers to delete an assistant, asks first, and never offers it for the main one", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    act(() => useStore.getState().setAssistantForm("soul"));
    const main = await screen.findByRole("dialog", { name: "Edit assistant" });
    expect(within(main).queryByRole("button", { name: "Delete assistant" })).not.toBeInTheDocument();
    act(() => useStore.getState().setAssistantForm("sushi"));
    fireEvent.click(await screen.findByRole("button", { name: "Delete assistant" }));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Delete assistant" }));
    await waitFor(() => expect(useStore.getState().souls.map((x) => x.id)).not.toContain("sushi"));
    // One assistant left: no filter.
    await waitFor(() => expect(screen.queryByRole("button", { name: /^Show chats of/ })).not.toBeInTheDocument());
  });
});

describe("i18n EN/ID", () => {
  it("defaults to English and toggles to Indonesian", async () => {
    renderApp();
    expect(await screen.findByPlaceholderText("Message Mono…")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Account menu/ }));
    fireEvent.click(screen.getByRole("radio", { name: /^ID$/i }));
    expect(await screen.findByPlaceholderText("Kirim pesan ke Mono…")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /^ID$/i })).toHaveAttribute("aria-checked", "true");
  });

  it("resolves auto locale from the browser language, defaulting to English", () => {
    expect(resolveLocaleSetting("auto", "id-ID")).toBe("id");
    expect(resolveLocaleSetting("auto", "de-DE")).toBe("en");
    expect(resolveLocaleSetting("en", "id-ID")).toBe("en");
  });

  it("buckets greeting hours like the TUI (04-10 pagi, 11-14 siang, 15-18 sore)", () => {
    expect(bucketForHour(4)).toBe("pagi");
    expect(bucketForHour(11)).toBe("siang");
    expect(bucketForHour(15)).toBe("sore");
    expect(bucketForHour(23)).toBe("malam");
  });
});

describe("scoped settings", () => {
  it("opens exact TUI scope tabs: All assistants has System & Status, per-bot has Assistant & Memory / Safety & Permissions / Access Control", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    fireEvent.click(screen.getByRole("button", { name: /Account menu/ }));
    fireEvent.click(screen.getAllByRole("button", { name: "Settings" })[0]);
    expect(await screen.findByRole("tab", { name: /^Appearance$/i })).toBeInTheDocument();
    for (const label of ["AI Model", "AI Providers", "Plugins", "System & Status"]) {
      expect(screen.getByRole("tab", { name: new RegExp(`^${label}$`, "i") })).toBeInTheDocument();
    }
    expect(screen.queryByRole("tab", { name: /Assistant & Memory/i })).not.toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^All assistants$/i })).toBeInTheDocument();
    // Lightbulb explainer opens the tab.
    expect(screen.getByTestId("lightbulb-guide")).toBeInTheDocument();
    // Per-bot scope swaps the tab set (TUI parity).
    fireEvent.click(screen.getByRole("tab", { name: /^Mono$/i }));
    for (const label of ["Assistant & Memory", "Safety & Permissions", "Access Control"]) {
      expect(screen.getByRole("tab", { name: new RegExp(label, "i") })).toBeInTheDocument();
    }
    expect(screen.queryByRole("tab", { name: /^System & Status$/i })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /Assistant & Memory/i }));
    expect(await screen.findByLabelText(/Display name/i)).toBeInTheDocument();
  });
});

describe("chat streaming + attachments", () => {
  it("streams a reply with collapsible thinking and tool receipt", async () => {
    renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Welcome");
    fireEvent.click(within(screen.getByTestId("sidebar")).getByRole("button", { name: "New chat" }));
    fireEvent.click(await screen.findByText("Create an interactive architecture diagram in Workspace"));
    const input = screen.getByRole("textbox");
    expect((input as HTMLTextAreaElement).value).toBe("Create an interactive architecture diagram in Workspace");
    fireEvent.click(screen.getByRole("button", { name: /Send message/i }));
    expect(await screen.findByText(/You said: Create an interactive architecture diagram/i, undefined, { timeout: 5000 })).toBeInTheDocument();
    const thinking = await screen.findByTestId("reasoning-block", undefined, { timeout: 5000 });
    expect(thinking).toBeInTheDocument();
    fireEvent.click(thinking.querySelector("summary") as HTMLElement);
    expect(await screen.findByText(/Thinking through the request/i)).toBeInTheDocument();
  }, 15000);

  it("adds a pending attachment chip from the file input", async () => {
    const { container } = renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Welcome");
    const input = container.querySelector<HTMLInputElement>('input[type="file"]');
    expect(input).not.toBeNull();
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    fireEvent.change(input as HTMLInputElement, { target: { files: [file] } });
    expect(await screen.findByText("notes.txt")).toBeInTheDocument();
  });
});

describe("setup without a model", () => {
  it("opens on the connect screen; skipping leads to a chat that offers to connect", async () => {
    localStorage.setItem("mono_mock_needs_setup", "1");
    renderApp();
    expect(await screen.findByTestId("connect-model")).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Skip for now" }));
    const card = await screen.findByTestId("connect-card");
    expect(screen.getByRole("button", { name: "Send message" })).toBeDisabled();
    fireEvent.click(within(card).getByRole("button", { name: "Connect" }));
    const dialog = await screen.findByRole("dialog", { name: "Connect a model" });
    fireEvent.click(await within(dialog).findByRole("button", { name: "OpenAI" }));
    fireEvent.change(within(dialog).getByLabelText("OpenAI key"), { target: { value: "sk-1" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.queryByTestId("connect-card")).not.toBeInTheDocument());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("approvals drawer", () => {
  it("renders the agent's natural human_prompt and soul_name as the headline, keeping H_act in technical details", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    act(() => useStore.getState().setDrawer("approvals"));
    const dialog = await screen.findByRole("dialog", { name: /Approvals/i });
    const prompt = "May I write the project summary to notes.md?";
    const headline = await within(dialog).findByText(prompt);
    expect(within(dialog).getByText("Mono")).toBeInTheDocument();
    expect(within(dialog).getByText("R2")).toBeInTheDocument();
    expect(headline.closest("details")).toBeNull();
    expect(within(dialog).getByText("Technical details")).toBeInTheDocument();
    const details = dialog.querySelector("details");
    expect(details).not.toBeNull();
    expect(details?.hasAttribute("open")).toBe(false);
    expect(details?.textContent).toContain("H_act:files.write:notes.md");
    expect(details?.textContent).toContain("files.write");
    expect(details?.textContent).toContain("notes.md");
    expect(within(dialog).getByRole("button", { name: /^Approve$/ })).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: /^Deny$/ })).toBeInTheDocument();
  });

  it("falls back to a natural permission question when a legacy approval has no human_prompt", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    act(() => useStore.getState().setDrawer("approvals"));
    const dialog = await screen.findByRole("dialog", { name: /Approvals/i });
    await within(dialog).findByText("May I write the project summary to notes.md?");
    act(() => {
      useStore.setState({
        approvals: [
          {
            id: "ap-legacy",
            soul_id: "soul",
            soul_name: "Mono",
            action: "workspace.write",
            risk_tier: "R2",
            h_act: "H_act:workspace.write:notes.md",
            status: "pending",
            created_at: "2026-12-14T09:00:00Z",
          },
        ],
      });
    });
    expect(await within(dialog).findByText("May Mono run workspace.write?")).toBeInTheDocument();
  });
});

describe("side panel", () => {
  const openChat = async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    await screen.findByTestId("side-panel-button");
  };

  it("opens the plugin's panel; the address names it and Back closes it", async () => {
    await openChat();
    fireEvent.click(screen.getByTestId("side-panel-button"));
    const panel = await screen.findByTestId("side-panel");
    expect(within(panel).getByRole("tab", { name: "Workspace Preview" })).toHaveAttribute("aria-selected", "true");
    expect(new URLSearchParams(window.location.search).get("panel")).toBe("plugin-workspace:ws-preview");
    act(() => window.history.back());
    await waitFor(() => expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument());
    expect(window.location.search).not.toContain("panel");
  });

  it("shows a file from a plugin as a tab, closes on Escape, and drops the file with the chat", async () => {
    await openChat();
    act(() => useStore.getState().setPluginPreview({ name: "notes.txt", mime: "text/plain", text: "hello" }));
    const panel = await screen.findByTestId("side-panel");
    expect(within(panel).getByRole("tab", { name: "notes.txt" })).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(panel, { key: "Escape" });
    expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument();
    await waitFor(() => expect(window.location.search).not.toContain("panel"));
    act(() => useStore.getState().setPluginPreview({ name: "notes.txt", mime: "text/plain", text: "hello" }));
    act(() => useStore.getState().startDraftSession());
    expect(useStore.getState()).toMatchObject({ pluginPreview: null, panel: null });
  });

  it("a link to a chat, a settings section and a panel opens all three", async () => {
    window.history.replaceState(null, "", "/?keep=1&panel=plugin-workspace:ws-explorer");
    await openChat();
    expect(await screen.findByRole("tab", { name: "Workspace Explorer" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("app-shell")).not.toHaveAttribute("inert");
    act(() => useStore.getState().setSettings(true, "global", "model"));
    expect(screen.getByTestId("app-shell")).toHaveAttribute("inert");
    const params = new URLSearchParams(window.location.search);
    expect(Object.fromEntries(params)).toMatchObject({ keep: "1", settings: "model", panel: "plugin-workspace:ws-explorer" });
    expect(params.get("place")).toBe(useStore.getState().activePlace);
  });

  it("a panel of a plugin that is gone closes itself", async () => {
    window.history.replaceState(null, "", "/?panel=gone:view");
    await openChat();
    await waitFor(() => expect(useStore.getState().panel).toBeNull());
  });
});

describe("lost connection", () => {
  it("says so above the composer and nothing when all is well", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Welcome");
    expect(screen.queryByTestId("connection-lost")).not.toBeInTheDocument();
    act(() => useStore.setState({ connectionLost: true }));
    expect(screen.getByTestId("connection-lost")).toHaveTextContent("Connection lost");
  });
});
