import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AuthGate } from "./AuthGate";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { Chat } from "./ChatCanvas";
import { Modal } from "./Modal";
import { MonoClientProvider } from "./MonoClientProvider";
import { NewBotModal, Sidebar } from "./MultiBotSidebar";
import { PluginIcon, humanizePluginName } from "./PluginIcon";
import { PluginWebviewHost } from "./PluginWebviewHost";
import { ModelSelect, ProviderLogo, formatModelName, formatProviderName } from "./ProviderBrand";
import { QuickSearch } from "./QuickSearch";
import { ScopedSettings } from "./ScopedSettings";
import { SetupWizard } from "./SetupWizard";
import { defaultApiClient } from "./client";
import { RuntimeHub } from "./settings/RuntimeHub";
import { RbacMatrix } from "./settings/RbacMatrix";
import { SchemaForm } from "./settings/SchemaForm";
import { SourcePills, ThinkingTimeline, sourceDomains } from "./ThinkingTimeline";
import { displaySessionTitle } from "../lib/utils";
import type { UiMessage } from "../api/types";
import { mockConfig } from "../api/mock";
import { useStore } from "../store";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

const baseMsg: UiMessage = {
  id: "m-test",
  role: "assistant",
  text: "Answer.",
  reasoning: "deep thought trace",
  tool_calls: [],
  duration_ms: 7000,
  created_at: new Date().toISOString(),
};

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false },
    ],
    sessionsBySoul: { soul: [{ place: "cli:terminal", soul_id: "soul", title: "Welcome" }] },
    activeSoulId: "soul",
    activePlace: "cli:terminal",
    messages: [],
    providers: [],
    plugins: [
      { id: "plugin-workspace", name: "Workspace", status: "running", enabled: true },
    ],
    contributions: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    settingsOpen: false,
    settingsScope: "global",
    settingsTab: "appearance",
    settingsQuery: "",
    quickSearchOpen: false,
    drawer: null,
    resolvedLocale: "en",
    localeSetting: "auto",
  });
  document.documentElement.classList.remove("dark");
});

describe("AuthGate register → login flow", () => {
  it("first visit: creates the owner account (password >= 8 + confirm), then lands authenticated", async () => {
    localStorage.setItem("mono_mock_auth", JSON.stringify({ registered: false, authenticated: false }));
    useStore.setState({ auth: { registered: false, authenticated: false } });
    const onAuthenticated = vi.fn();
    wrap(<AuthGate onAuthenticated={onAuthenticated} />);
    expect(screen.getByTestId("auth-gate")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /Create owner account/i })).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("auth-username"), { target: { value: "muqsith" } });
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "short" } });
    fireEvent.change(screen.getByTestId("auth-confirm"), { target: { value: "short" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    expect(await screen.findByRole("alert")).toHaveTextContent(/at least 8/i);
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "correct horse battery" } });
    fireEvent.change(screen.getByTestId("auth-confirm"), { target: { value: "correct horse battery" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    await waitFor(() => expect(onAuthenticated).toHaveBeenCalled());
    expect(useStore.getState().auth?.registered).toBe(true);
    expect(useStore.getState().auth?.authenticated).toBe(true);
    expect(useStore.getState().auth?.username).toBe("muqsith");
  });

  it("returning visit: rejects a wrong password, then signs in", async () => {
    localStorage.setItem("mono_mock_auth", JSON.stringify({ registered: true, username: "owner", password: "password123", authenticated: false }));
    useStore.setState({ auth: { registered: true, authenticated: false, username: "owner" } });
    wrap(<AuthGate />);
    expect(screen.getByRole("heading", { name: /^Sign in$/i })).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("auth-username"), { target: { value: "owner" } });
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "wrong-password" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    expect(await screen.findByRole("alert")).toHaveTextContent(/Invalid/i);
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "password123" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    await waitFor(() => expect(useStore.getState().auth?.authenticated).toBe(true));
  });
});

describe("ThinkingTimeline", () => {
  it("live: ticking elapsed + Continuum loader while running", () => {
    const started = new Date(Date.now() - 10_000).toISOString();
    wrap(<ThinkingTimeline message={{ ...baseMsg, pending: true, started_at: started, duration_ms: undefined }} running />);
    expect(screen.getByTestId("continuum-loader")).toBeInTheDocument();
    expect(screen.getByText(/Thinking · 1\d?s/)).toBeInTheDocument();
  });
  it("live: reasoning auto-opens while running without a click", async () => {
    wrap(<ThinkingTimeline message={{ ...baseMsg, pending: true, reasoning: "live reasoning trace" }} running />);
    expect(await screen.findByText(/live reasoning trace/)).toBeInTheDocument();
  });

  it("completed: collapses to Thought for 7s, expands to the reasoning stream", async () => {
    wrap(<ThinkingTimeline message={baseMsg} running={false} />);
    const block = screen.getByTestId("reasoning-block");
    expect(block).toHaveTextContent(/Thought for 7s/);
    expect(screen.queryByText(/deep thought trace/)).not.toBeInTheDocument();
    fireEvent.click(block.querySelector("button") as HTMLElement);
    expect(await screen.findByText(/deep thought trace/)).toBeInTheDocument();
  });

  it("tools with plugin completed_label_i18n show localized label as expanded step line and surface source domain pills", async () => {
    const msg: UiMessage = {
      ...baseMsg,
      reasoning: undefined,
      tool_calls: [
        {
          id: "tc1",
          name: "web.search",
          completed_label_i18n: { en: "Searched the web" },
          result: { urls: ["https://docs.amqs.net/guide", "https://example.com/x"] },
        },
      ],
    };
    expect(sourceDomains(msg)).toEqual(["docs.amqs.net", "example.com"]);
    wrap(
      <>
        <ThinkingTimeline message={msg} running={false} />
        <SourcePills message={msg} />
      </>,
    );
    // Wave 5.1: header collapses to total duration; completed label is a plain step line when expanded.
    expect(screen.getByTestId("reasoning-block")).toHaveTextContent(/Thought for 7s/);
    fireEvent.click(screen.getByTestId("reasoning-block").querySelector("button") as HTMLElement);
    expect(await screen.findByText(/›\s*Searched the web/)).toBeInTheDocument();
    expect(screen.getByText("docs.amqs.net")).toBeInTheDocument();
  });
});

describe("portal Modal + EditBot avatar", () => {
  it("renders the dialog outside any <aside> (portal to body)", async () => {
    render(
      <MotionConfig reducedMotion="user">
        <aside data-testid="sidebar-shell">
          <Modal open title="Settings" onClose={() => undefined}>Body</Modal>
        </aside>
      </MotionConfig>,
    );
    const dialog = await screen.findByRole("dialog", { name: /Settings/i });
    expect(dialog.closest("aside")).toBeNull();
    expect(document.body.contains(dialog)).toBe(true);
  });

  it("EditBotModal: photo upload shows Remove photo and the new avatar preview", async () => {
    const { container } = wrap(
      <aside>
        <NewBotModal open editing={{ id: "sushi", name: "Sushi", instructions: "food", is_default: false }} onClose={() => undefined} />
      </aside>,
    );
    const dialog = await screen.findByRole("dialog", { name: /Edit assistant/i });
    expect(dialog.closest("aside")).toBeNull();
    const input = container.querySelector<HTMLInputElement>('[data-testid="bot-avatar-input"]')
      ?? document.querySelector<HTMLInputElement>('[data-testid="bot-avatar-input"]');
    expect(input).not.toBeNull();
    const file = new File(["fake-png-bytes"], "avatar.png", { type: "image/png" });
    fireEvent.change(input as HTMLInputElement, { target: { files: [file] } });
    expect(await screen.findByRole("button", { name: /Remove photo/i })).toBeInTheDocument();
  });
});

describe("settings parity pieces", () => {
  it("SchemaForm gates all raw schema rows behind Show advanced or search query", async () => {
    wrap(<SchemaForm sections={["model"]} config={{}} />);
    const checkbox = await screen.findByRole("checkbox", { name: /Show advanced/i });
    expect(checkbox).not.toBeChecked();
    expect(screen.queryByLabelText(/Reasoning effort/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/Max output tokens/i)).not.toBeInTheDocument();
    fireEvent.click(checkbox);
    expect(await screen.findByLabelText(/Reasoning effort/i)).toBeInTheDocument();
    expect(screen.getAllByText(/Live/i).length).toBeGreaterThan(0);
    expect(await screen.findByLabelText(/Max output tokens/i)).toBeInTheDocument();
  });

  it("SchemaForm reveals matching rows when settingsQuery is non-empty", async () => {
    useStore.setState({ settingsQuery: "tokens" });
    wrap(<SchemaForm sections={["model"]} config={{}} />);
    expect(await screen.findByLabelText(/Max output tokens/i)).toBeInTheDocument();
  });

  it("RbacMatrix lists core domains and persists Allow/Deny/Fallback per role", async () => {
    wrap(<RbacMatrix />);
    expect(await screen.findByText(/chat.converse/)).toBeInTheDocument();
    const deny = (await screen.findAllByRole("button", { name: /^Deny$/i }))[0] as HTMLElement;
    fireEvent.click(deny);
    await waitFor(() => expect(deny).toHaveAttribute("aria-pressed", "true"));
  });

  it("RuntimeHub shows Doctor checks and switches to Usage & cost", async () => {
    wrap(<RuntimeHub />);
    expect(await screen.findByTestId("doctor-summary-banner")).toHaveTextContent(/Attention needed/i);
    expect(screen.getAllByText(/^healthy$/i).length).toBeGreaterThan(0);
    expect(screen.queryByText(/hint:/i)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /Usage & cost/i }));
    expect((await screen.findAllByText(/128,?400/)).length).toBeGreaterThan(0);
    fireEvent.click(screen.getByRole("tab", { name: /Safety rules/i }));
    expect(await screen.findByText(/pol-owner/)).toBeInTheDocument();
  });

  it("RuntimeHub Doctor shows Open AI Providers button on provider failure", async () => {
    const spy = vi.spyOn(defaultApiClient, "getDoctor").mockResolvedValueOnce({
      ok: false,
      checks: [
        { name: "gateway", status: "pass", detail: "gateway online", hint: "" },
        { name: "providers", status: "fail", detail: "no provider configured", hint: "add an API key" },
      ],
    });
    try {
      wrap(<RuntimeHub />);
      expect(await screen.findByTestId("doctor-summary-banner")).toHaveTextContent(/Attention needed \(1 issue\)/i);
      const btn = screen.getByRole("button", { name: /Open AI Providers/i });
      fireEvent.click(btn);
      expect(useStore.getState().settingsOpen).toBe(true);
      expect(useStore.getState().settingsTab).toBe("providers");
    } finally {
      spy.mockRestore();
    }
  });

  it("Safety & Permissions Approval mode selector switches between YOLO, Auto, Request, and Strict", async () => {
    useStore.setState({ settingsOpen: true, settingsScope: "soul", settingsTab: "valve" });
    wrap(<ScopedSettings />);
    const autoCard = await screen.findByTestId("approval-mode-auto");
    expect(autoCard).toHaveAttribute("aria-checked", "true");
    const strictCard = screen.getByTestId("approval-mode-strict");
    fireEvent.click(strictCard);
    await waitFor(() => expect(strictCard).toHaveAttribute("aria-checked", "true"));
    // Presets compile to real nested valve.* keys — no flat fiction keys.
    expect(mockConfig.valve).toMatchObject({ mode: "enforcing", pending_approval: true, chain_brake: true });
    expect(mockConfig).not.toHaveProperty("approval_mode");
    expect(mockConfig).not.toHaveProperty("hitl_r0");
    const yoloCard = screen.getByTestId("approval-mode-yolo");
    fireEvent.click(yoloCard);
    await waitFor(() => expect(yoloCard).toHaveAttribute("aria-checked", "true"));
    expect(mockConfig.valve).toMatchObject({ mode: "off", pending_approval: false, chain_brake: false });
    const requestCard = screen.getByTestId("approval-mode-request");
    fireEvent.click(requestCard);
    await waitFor(() => expect(requestCard).toHaveAttribute("aria-checked", "true"));
    expect(mockConfig.valve).toMatchObject({ mode: "enforcing", pending_approval: true, chain_brake: false });
  });

  it("displaySessionTitle hides raw internal place IDs like web:soul and cli:terminal", () => {
    expect(displaySessionTitle({ place: "web:soul", title: "web:soul" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "cli:terminal", title: "cli:terminal" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "tui:main", title: "tui:main" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "web:soul", title: "" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "web:soul", title: "Project planning" }, "New chat")).toBe("Project planning");
  });

  it("ArtifactSplitPane opens empty state with + New scratch artifact when selectedArtifact is null", async () => {
    const spy = vi
      .spyOn(defaultApiClient, "listArtifactsState")
      .mockResolvedValueOnce({ artifacts: [], workspacePluginEnabled: true });
    try {
      useStore.setState({
        selectedArtifact: null,
        artifacts: [],
        workspaceArtifactsEnabled: true,
        artifactOpen: true,
      });
      wrap(<ArtifactSplitPane />);
      const btn = await screen.findByRole("button", { name: /New scratch artifact/i });
      expect(btn).toBeInTheDocument();
      fireEvent.click(btn);
      await waitFor(() => {
        expect(useStore.getState().selectedArtifact).not.toBeNull();
      });
    } finally {
      spy.mockRestore();
    }
  });

  it("hides ArtifactSplitPane and workspace artifact menus when workspace_plugin_enabled is false", async () => {
    const spy = vi
      .spyOn(defaultApiClient, "listArtifactsState")
      .mockResolvedValueOnce({ artifacts: [], workspacePluginEnabled: false });
    try {
      useStore.setState({
        plugins: [{ id: "mono-workspace", name: "Workspace", enabled: true, status: "stopped" }],
        workspaceArtifactsEnabled: null,
        selectedArtifact: null,
        artifacts: [],
        artifactOpen: true,
      });
      await useStore.getState().loadArtifacts();
      expect(useStore.getState().workspaceArtifactsEnabled).toBe(false);
      expect(useStore.getState().artifactOpen).toBe(false);
      wrap(<ArtifactSplitPane />);
      expect(screen.queryByRole("button", { name: /New scratch artifact/i })).toBeNull();
    } finally {
      spy.mockRestore();
      useStore.setState({ workspaceArtifactsEnabled: null, plugins: [] });
    }
  });

  it("ProviderBrand formats provider and model names cleanly and uses official provider SVGs", () => {
    expect(formatProviderName("openai")).toBe("OpenAI");
    expect(formatProviderName("xai")).toBe("xAI");
    expect(formatProviderName("huggingface")).toBe("Hugging Face");
    expect(formatProviderName("nvidia")).toBe("NVIDIA NIM");
    expect(formatProviderName("deepseek")).toBe("DeepSeek");
    expect(formatModelName("openai/gpt-4o")).toBe("GPT-4o");

    const { container } = wrap(
      <div>
        <ProviderLogo id="openai" />
        <ProviderLogo id="gemini" />
        <ProviderLogo id="bedrock" />
        <ProviderLogo id="my-custom-provider" name="Custom AI" />
      </div>,
    );
    const imgs = Array.from(container.querySelectorAll("img"));
    expect(imgs.map((el) => el.getAttribute("src"))).toEqual([
      "/providers/openai.svg",
      "/providers/gemini.svg",
      "/providers/bedrock.svg",
    ]);
    expect(imgs[0]?.className).toContain("dark:invert");
    expect(imgs[1]?.className).not.toContain("dark:invert");
    expect(imgs[2]?.className).not.toContain("dark:invert");
    expect(container.textContent).toContain("C");
  });

  it("Sidebar opens session and bot context menus in a body portal on click and right-click", async () => {
    wrap(<Sidebar />);
    const sessionBtn = await screen.findByText("Welcome");
    const sessionRow = sessionBtn.closest("div") as HTMLElement;
    fireEvent.contextMenu(sessionRow, { clientX: 120, clientY: 160 });
    const menu = await screen.findByTestId("sidebar-context-menu");
    expect(menu.closest("aside")).toBeNull();
    expect(document.body.contains(menu)).toBe(true);
    expect(menu).toHaveTextContent(/Rename chat/i);
    expect(menu).toHaveTextContent(/Delete chat/i);
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("sidebar-context-menu")).not.toBeInTheDocument());

    const moreBot = screen.getByRole("button", { name: /More actions: Sushi/i });
    fireEvent.click(moreBot);
    const botMenu = await screen.findByTestId("sidebar-context-menu");
    expect(botMenu.closest("aside")).toBeNull();
    expect(botMenu).toHaveTextContent(/Edit assistant/i);
    expect(botMenu).toHaveTextContent(/Delete assistant/i);
  });

  it("PluginsTab shows Start & Pair when a plugin needing pairing is stopped and visual settings toggles", async () => {
    const pluginList = [
      { id: "whatsapp", name: "whatsapp", status: "stopped" as const, enabled: false, needs: ["pairing"], needs_pairing: true, config_toml: "auto_reply = true\nmax_len = 500" },
    ];
    const spy = vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValueOnce(pluginList);
    try {
      useStore.setState({
        plugins: pluginList,
        settingsOpen: true,
        settingsScope: "global",
        settingsTab: "plugins",
      });
      wrap(<ScopedSettings />);
      // Slug humanizes generically ("Whatsapp"); brand spellings come from
      // server/manifest display names, not a client brand map.
      expect(await screen.findByText("Whatsapp")).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: /Pair plugin/i }));
      expect(await screen.findByText(/Plugin is stopped/i)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Start & Pair/i })).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: /Visual settings/i }));
      expect(await screen.findByRole("switch", { name: "auto_reply" })).toHaveAttribute("aria-checked", "true");
    } finally {
      spy.mockRestore();
    }
  });

  it("PluginsTab menu toggler hides and re-shows a plugin contribution (persisted preference)", async () => {
    useStore.setState({
      plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
      settingsOpen: true, settingsScope: "global", settingsTab: "plugins",
      hiddenPluginUi: [], allContributions: null, contributions: null,
    });
    wrap(<ScopedSettings />);
    const toggle = await screen.findByTestId("menu-toggle-plugin-workspace:sidebar_views:ws-explorer");
    expect(toggle).toHaveAttribute("aria-checked", "true");
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(useStore.getState().hiddenPluginUi).toContain("plugin-workspace:sidebar_views:ws-explorer");
    });
    expect(useStore.getState().contributions?.sidebar_views).toEqual([]);
    // Toggle back on: contribution returns, preference cleared.
    fireEvent.click(screen.getByTestId("menu-toggle-plugin-workspace:sidebar_views:ws-explorer"));
    await waitFor(() => {
      expect(useStore.getState().hiddenPluginUi).not.toContain("plugin-workspace:sidebar_views:ws-explorer");
    });
    expect(useStore.getState().contributions?.sidebar_views.map((c) => c.id)).toEqual(["ws-explorer"]);
  });

  it("ChatCanvas renders inline error card with Retry and Open AI Providers on assistant error", async () => {
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Hello" },
        { id: "a1", role: "assistant", text: "", error: "No AI provider is configured yet." },
      ],
    });
    wrap(<Chat />);
    const alert = await screen.findByTestId("chat-inline-error");
    expect(alert).toHaveTextContent(/No AI provider is configured yet/i);
    expect(screen.getByRole("button", { name: /Retry/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Open AI Providers/i }));
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(useStore.getState().settingsTab).toBe("providers");
  });

  it("ChatCanvas composer supports / slash commands and @ mentions popovers with keyboard navigation", async () => {
    useStore.setState({
      artifacts: [
        { id: "art-1", title: "SpecNotes", kind: "markdown", content: "# Spec", current_version: 1, created_at: "2026-12-14T00:00:00Z" },
      ],
      contributions: {
        sidebar_views: [],
        right_panels: [],
        status_bar: [],
        settings_sections: [],
        commands: [{ id: "ws-search", plugin_id: "plugin-workspace", title: "Workspace: Search files", entry: "search-files" }],
      },
    });
    wrap(<Chat />);
    const input = await screen.findByPlaceholderText(/Message Mono/i) as HTMLTextAreaElement;
    input.focus();

    fireEvent.change(input, { target: { value: "/ap", selectionStart: 3 } });
    const slashMenu = await screen.findByTestId("composer-slash-popover");
    expect(slashMenu).toHaveTextContent(/\/approvals/i);
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(useStore.getState().drawer).toBe("approvals"));
    expect(input.value).toBe("");

    fireEvent.change(input, { target: { value: "/", selectionStart: 1 } });
    const allSlash = await screen.findByTestId("composer-slash-popover");
    expect(allSlash).toHaveTextContent(/\/search-files/i);
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("composer-slash-popover")).not.toBeInTheDocument());

    fireEvent.change(input, { target: { value: "Ask @", selectionStart: 5 } });
    const mentionMenu = await screen.findByTestId("composer-mention-popover");
    expect(mentionMenu).toHaveTextContent(/@Mono/i);
    expect(mentionMenu).toHaveTextContent(/Workspace/i);
    expect(mentionMenu).toHaveTextContent(/Artifacts/i);
    expect(mentionMenu).not.toHaveTextContent(/SpecNotes/i);
    // Drill into Artifacts submenu via click -> see SpecNotes -> Back to root -> select @Mono
    fireEvent.click(within(mentionMenu).getByTestId("mention-category-artifacts"));
    const submenu = await screen.findByTestId("mention-artifacts-submenu");
    expect(submenu).toBeInTheDocument();
    expect(mentionMenu).toHaveTextContent(/SpecNotes/i);
    fireEvent.click(within(submenu).getByTestId("mention-artifacts-back"));
    await waitFor(() => expect(screen.queryByTestId("mention-artifacts-submenu")).not.toBeInTheDocument());
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(input.value).toBe("Ask @Mono "));
  });
});

describe("PluginWebviewHost", () => {
  it("sandboxed iframe + mono:invoke bridge replies mono:invoke_result", async () => {
    wrap(
      <PluginWebviewHost
        embedded
        contribution={{ id: "ws-explorer", plugin_id: "plugin-workspace", title: "Workspace Explorer", entry: "explorer.html" }}
      />,
    );
    const frame = await screen.findByTestId("plugin-webview-frame");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("src")).toBe("/api/plugins/plugin-workspace/ui/explorer.html");

    const win = (frame as HTMLIFrameElement).contentWindow;
    expect(win).not.toBeNull();
    const postSpy = vi.spyOn(win as Window, "postMessage");
    const wrongOrigin = new MessageEvent("message", {
      data: { type: "mono:invoke", reqId: "wrong", capability: "workspace.search", payload: { q: "notes" } },
      origin: "https://evil.example",
    });
    Object.defineProperty(wrongOrigin, "source", { value: win });
    act(() => { window.dispatchEvent(wrongOrigin); });
    const ev = new MessageEvent("message", {
      data: { type: "mono:invoke", reqId: "r1", capability: "workspace.search", payload: { q: "notes" } },
      origin: "null",
    });
    Object.defineProperty(ev, "source", { value: win });
    act(() => { window.dispatchEvent(ev); });
    await waitFor(() => {
      const calls = postSpy.mock.calls.filter((c) => JSON.stringify(c[0]).includes("mono:invoke_result"));
      expect(calls).toHaveLength(1);
      const payload: unknown = calls[0]?.[0];
      expect(payload).toMatchObject({ type: "mono:invoke_result", reqId: "r1", ok: true });
      expect(calls[0]?.[1]).toBe("*");
    });
  });
});

describe("Ctrl+K palette", () => {
  it("fuzzy-searches settings rows and jumps to that tab", async () => {
    useStore.setState({ quickSearchOpen: true });
    wrap(<QuickSearch />);
    const input = await screen.findByPlaceholderText(/Search chats, settings/i);
    fireEvent.change(input, { target: { value: "quiet" } });
    const row = await screen.findByText(/Quiet hours/i);
    fireEvent.click(row.closest("button") as HTMLElement);
    await waitFor(() => {
      const s = useStore.getState();
      expect(s.settingsOpen).toBe(true);
      expect(s.settingsTab).toBe("valve");
      expect(s.settingsQuery).toBe("Quiet hours");
    });
  });
});

describe("PluginIcon, humanization, and SetupWizard carousel", () => {
  it("humanizes kebab-case ids and falls back gracefully on image error", () => {
    expect(humanizePluginName("home-guard-prototype")).toBe("Home Guard Prototype");
    expect(humanizePluginName("Alpha Sensor Pro")).toBe("Alpha Sensor Pro");

    render(
      <PluginIcon
        id="alpha-sensor"
        displayName="Alpha Sensor Pro"
        iconUrl="/api/plugins/alpha-sensor/icon"
        size={20}
      />,
    );
    const img = screen.getByTestId("plugin-icon-img");
    expect(img.getAttribute("src")).toBe("/api/plugins/alpha-sensor/icon");
    fireEvent.error(img);
    expect(screen.getByTestId("plugin-icon-fallback")).toHaveTextContent("A");
  });

  it("renders PluginIcon + humanized display_name across Composer +, RbacMatrix, and Marketplace", async () => {
    const customPlugin = {
      id: "home-guard-prototype",
      name: "home-guard-prototype",
      display_name: "Home Guard Prototype",
      icon_url: "/api/plugins/home-guard-prototype/icon",
      status: "running",
      enabled: true,
    };
    const spy = vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue([customPlugin]);
    const mktSpy = vi.spyOn(defaultApiClient, "listMarketplace").mockResolvedValue([
      {
        id: "alpha-sensor",
        name: "Alpha Sensor",
        display_name: "Alpha Sensor",
        icon_url: "/api/plugins/alpha-sensor/icon",
      },
    ]);
    try {
      useStore.setState({
        plugins: [customPlugin],
        marketplace: [
          {
            id: "alpha-sensor",
            name: "Alpha Sensor",
            display_name: "Alpha Sensor",
            icon_url: "/api/plugins/alpha-sensor/icon",
          },
        ],
      });

      const { unmount } = wrap(<Chat />);
      fireEvent.click(await screen.findByRole("button", { name: /^Add$/i }));
      const plusMenu = await screen.findByTestId("composer-plus-menu");
      expect(plusMenu).toHaveTextContent("Home Guard Prototype");
      expect(plusMenu.querySelector('img[src="/api/plugins/home-guard-prototype/icon"]')).toBeTruthy();
      unmount();

      const { unmount: unmountRbac } = wrap(<RbacMatrix />);
      const rbac = await screen.findByTestId("rbac-matrix");
      expect(rbac).toHaveTextContent("Home Guard Prototype");
      expect(rbac.querySelector('img[src="/api/plugins/home-guard-prototype/icon"]')).toBeTruthy();
      unmountRbac();

      useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "plugins" });
      wrap(<ScopedSettings />);
      expect(await screen.findByText("Home Guard Prototype")).toBeInTheDocument();
      expect(await screen.findByText("Alpha Sensor")).toBeInTheDocument();
      expect(document.querySelector('img[src="/api/plugins/alpha-sensor/icon"]')).toBeTruthy();
    } finally {
      spy.mockRestore();
      mktSpy.mockRestore();
    }
  });

  it("SetupWizard carousel updates visible slide and pagination pill dot in sync", async () => {
    wrap(<SetupWizard />);
    const tabs = await screen.findAllByRole("tab");
    expect(tabs).toHaveLength(4);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByRole("button", { name: /Next/i }));
    expect(tabs[1]).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText(/Multiple assistants, one workspace/i)).toBeInTheDocument();
    fireEvent.click(tabs[3]);
    expect(tabs[3]).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText(/Plugins & artifacts/i)).toBeInTheDocument();
  });
});

describe("waiting status, per-bot new chat, inherited model", () => {
  it("hides removed Concierge menu and renders per-bot + new-chat buttons", () => {
    wrap(<Sidebar />);
    expect(screen.queryByRole("button", { name: /Concierge/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /New chat with this assistant: Mono/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /New chat with this assistant: Sushi/i })).toBeInTheDocument();
  });

  it("shortcut hint stays a kbd chip without a tooltip bubble", () => {
    wrap(<Sidebar />);
    const search = screen.getByRole("button", { name: "Search" });
    expect(search).toHaveTextContent(/Ctrl\+K/);
    fireEvent.mouseEnter(search);
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("ModelSelect labels the inherit option with the inherited model", () => {
    wrap(<ModelSelect models={[]} value="" onChange={() => undefined} ariaLabel="Model" emptyLabel="Auto" inheritedModel="meta/muse-ember-1.1:free" />);
    const trigger = screen.getByLabelText(/Model:/);
    expect(trigger).toHaveTextContent(/Muse Ember/);
    expect(trigger).not.toHaveTextContent(/^Auto$/);
  });

  it("loadProviders does not auto-pick a composer model override", async () => {
    useStore.setState({ composerModel: "" });
    await useStore.getState().loadProviders();
    expect(useStore.getState().composerModel).toBe("");
    expect(useStore.getState().providers.find((p) => p.current)?.current_model).toBe("meta/muse-ember-1.1:free");
  });
});
