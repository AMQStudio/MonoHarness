import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { LinkedArtifactCard } from "./TurnActivity";
import { InlineDiagram, buildSandboxedHtmlDoc } from "./InlineDiagram";
import { MonoClientProvider } from "./MonoClientProvider";
import { Sidebar } from "./MultiBotSidebar";
import { ScopedSettings } from "./ScopedSettings";
import { defaultApiClient } from "./client";
import { useStore } from "../store";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    deploymentMode: "local",
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false },
    ],
    sessionsBySoul: {
      soul: [
        { place: "web:old", soul_id: "soul", title: "Old thread", last_activity_ms: 1000 },
        { place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 },
      ],
      sushi: [],
    },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    loadedSessionPlace: "web:recent",
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Existing message" }],
    processingPlaces: {},
    unreadPlaces: {},
    promiseAlertsByPlace: {},
    providers: [
      {
        id: "openrouter",
        name: "OpenRouter",
        display_name: "Mono",
        configured: true,
        enabled: true,
        managed: true,
        current: true,
        current_model: "mono/fast",
        models: [
          { id: "mono/fast", name: "Mono Fast", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
        ],
      },
    ],
    modelPreferences: {},
    plugins: [
      { id: "plugin-workspace", name: "Workspace", status: "running", enabled: true, version: "0.1.0" },
      { id: "plugin-whatsapp", name: "WhatsApp", status: "stopped", enabled: false, version: "0.2.0" },
    ],
    marketplace: [
      { id: "plugin-web-search", name: "Web Search", description: "Search the web", repo: "AMQStudio/mono-web-search", installed: false },
    ],
    workspaceArtifactsEnabled: true,
    artifacts: [
      { id: "art-1", title: "SpecNotes", kind: "markdown", content: "# Spec", current_version: 1 },
      { id: "art-2", title: "LaunchDeck", kind: "html", content: "<h1>Deck</h1>", current_version: 1 },
    ],
    selectedArtifact: null,
    artifactOpen: false,
    pendingAttachments: [],
    pendingArtifactRefs: [],
    isStreaming: false,
    sidebarCollapsed: false,
    mobileSidebarOpen: false,
    settingsOpen: false,
    settingsScope: "global",
    settingsTab: "appearance",
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    error: null,
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Wave 1 UX & Consumer Mode polish", () => {
  it("Item #1: selectSession on already-active chat avoids clearing messages or calling listMessages, while clearing unread/promise alerts", async () => {
    const spy = vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
    useStore.setState({
      unreadPlaces: { "web:recent": 2 },
      promiseAlertsByPlace: { "web:recent": true },
    });

    await useStore.getState().selectSession("web:recent", "soul");

    expect(spy).not.toHaveBeenCalled();
    expect(useStore.getState().messages).toHaveLength(1);
    expect(useStore.getState().messages[0]?.text).toBe("Existing message");
    expect(useStore.getState().unreadPlaces["web:recent"]).toBeUndefined();
    expect(useStore.getState().promiseAlertsByPlace["web:recent"]).toBeUndefined();

    // Switching to another session still loads messages
    await useStore.getState().selectSession("web:old", "soul");
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith("web:old");
  });

  it("Item #2: removes redundant Folder icon next to ProviderLogo in ModelSelect and ModelTab", async () => {
    const { unmount } = wrap(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: /^Model/i }));
    const listbox = await screen.findByRole("listbox", { name: /^Model/i });
    const groupHeader = within(listbox).getByTestId("model-folder-header-openrouter");
    expect(groupHeader.querySelector(".lucide-folder")).toBeNull();
    unmount();

    useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "model" });
    wrap(<ScopedSettings />);
    const settingsHeader = await screen.findByTestId("model-provider-folder-openrouter");
    const toggleBtn = settingsHeader.querySelector("button") as HTMLElement;
    expect(toggleBtn.querySelector(".lucide-folder")).toBeNull();
  });

  it("Item #4: mobile sidebar ignores desktop collapsed=true rail and hides cleanly when mobileOpen=false", () => {
    const originalMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query === "(max-width: 639px)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    try {
      useStore.setState({ sidebarCollapsed: true, mobileSidebarOpen: false });
      const { rerender } = wrap(<Sidebar />);
      const aside = screen.getByTestId("sidebar");
      expect(aside.style.width).toBe("min(85vw, 300px)");
      expect(aside.className).toContain("-translate-x-full");
      expect(aside.className).toContain("pointer-events-none");
      expect(aside.className).toContain("invisible");
      expect(aside).toHaveAttribute("aria-hidden", "true");

      useStore.setState({ mobileSidebarOpen: true });
      rerender(
        <MotionConfig reducedMotion="user">
          <MonoClientProvider>
            <Sidebar />
          </MonoClientProvider>
        </MotionConfig>,
      );
      expect(screen.getByText(/New assistant/i)).toBeInTheDocument();
      expect(aside).not.toHaveAttribute("aria-hidden");
    } finally {
      window.matchMedia = originalMatchMedia;
    }
  });

  it("Item #5: compact inline HTML preview overrides 100vh inflation, starts at 240/160, and caps height at 560px with S2819 checks", () => {
    const doc = buildSandboxedHtmlDoc(
      "<!doctype html><html><head><style>body{min-height:100vh;}</style></head><body><div>Calc</div></body></html>",
      "f1",
      false,
      true,
    );
    expect(doc).toContain("html,body{height:auto!important;min-height:0!important;}");
    expect(doc).toContain("getBoundingClientRect");

    wrap(<InlineDiagram kind="html" code="<div>Hi</div>" />);
    const frame = screen.getByTestId("inline-html-iframe") as HTMLIFrameElement;
    expect(frame.style.height).toBe("240px");
    expect(frame.style.minHeight).toBe("160px");

    const srcDoc = frame.getAttribute("srcdoc") ?? "";
    const idMatch = srcDoc.match(/var id = "([^"]+)"/);
    const frameId = idMatch?.[1] ?? "";
    expect(frameId).not.toBe("");

    // Wrong origin is ignored (S2819)
    const wrongOrigin = new MessageEvent("message", {
      data: { type: "mono:diagram_height", id: frameId, height: 400 },
      origin: "https://evil.example",
    });
    Object.defineProperty(wrongOrigin, "source", { value: frame.contentWindow });
    act(() => { window.dispatchEvent(wrongOrigin); });
    expect(frame.style.height).toBe("240px");

    act(() => { window.dispatchEvent(new MessageEvent("message", {
      origin: "null", source: window, data: { type: "mono:diagram_height", id: frameId, height: 350 },
    })); });
    expect(frame.style.height).toBe("240px");
    expect(srcDoc.indexOf("Content-Security-Policy")).toBeLessThan(srcDoc.indexOf("<div>Hi"));
    expect(srcDoc).not.toContain("unsafe-eval");
    // Valid source & origin caps at 560px
    const tallEvent = new MessageEvent("message", {
      data: { type: "mono:diagram_height", id: frameId, height: 950 },
      origin: "null",
    });
    Object.defineProperty(tallEvent, "source", { value: frame.contentWindow });
    act(() => { window.dispatchEvent(tallEvent); });
    expect(frame.style.height).toBe("560px");
  });

  it("T32 renders and opens the recorded artifact revision, even if the current version changed", async () => {
    const saved = { id: "diagram", title: "diagram.html", kind: "html", content: "new", current_version: 2,
      versions: [{ version: 1, content: "<p>first</p>" }] };
    useStore.setState({ artifacts: [saved], workspaceArtifactsEnabled: true });
    vi.spyOn(defaultApiClient, "getArtifact").mockResolvedValue(saved);
    wrap(<LinkedArtifactCard artifact={{ kind: "artifact", artifact_kind: "html", artifact_id: saved.id, version: 1,
      id: "artifact:diagram", status: "done", seq: 1, step: 1, t0: 1, title: saved.title, inline: { mime: "text/html", eligible: true } }} />);
    const frame = await screen.findByTestId("inline-html-iframe");
    expect(frame.getAttribute("srcdoc")).toContain("<p>first</p>");
    const card = within(screen.getByTestId("linked-artifact-card"));
    expect(card.getByRole("link")).toHaveAttribute("download", "diagram.html");
    fireEvent.click(card.getByRole("button", { name: "Preview" }));
    expect(useStore.getState().selectedArtifact).toMatchObject({ current_version: 1, content: "<p>first</p>" });
  });

  it("Item #11: ScopedSettings in managed mode uses Connectors/Active/Inactive, hides providers/runtime/daemon/Raw TOML/Git repo controls", async () => {
    useStore.setState({
      deploymentMode: "managed",
      settingsOpen: true,
      settingsScope: "global",
      settingsTab: "plugins",
    });
    vi.spyOn(defaultApiClient, "getPluginConfig").mockResolvedValue({
      config: { enabled: true },
      config_schema: [{ key: "enabled", type: "boolean", label: { en: "Enabled" }, default: true }],
    });

    const { unmount } = wrap(<ScopedSettings />);
    const tablist = screen.getAllByRole("tablist")[1];
    expect(within(tablist).getByRole("tab", { name: /^Connectors$/i })).toBeInTheDocument();
    expect(within(tablist).queryByRole("tab", { name: /AI Providers/i })).not.toBeInTheDocument();
    expect(within(tablist).queryByRole("tab", { name: /System & Status/i })).not.toBeInTheDocument();

    const wsCard = await screen.findByTestId("plugin-card-plugin-workspace");
    expect(within(wsCard).getByText("Active")).toBeInTheDocument();
    expect(within(wsCard).queryByText("Running")).not.toBeInTheDocument();
    expect(within(wsCard).queryByText("plugin-workspace")).not.toBeInTheDocument();
    expect(within(wsCard).queryByText("v0.1.0")).not.toBeInTheDocument();
    expect(within(wsCard).queryByRole("button", { name: /Stop|Restart|Remove/i })).not.toBeInTheDocument();

    const waCard = screen.getByTestId("plugin-card-plugin-whatsapp");
    expect(within(waCard).getByText("Inactive")).toBeInTheDocument();
    expect(within(waCard).queryByRole("button", { name: /Start|Restart|Remove/i })).not.toBeInTheDocument();

    fireEvent.click(within(wsCard).getByRole("button", { name: /^Settings$/i }));
    await screen.findByTestId("plugin-schema-form-plugin-workspace");
    expect(within(wsCard).queryByText(/Advanced raw config/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/Install from Git repository/i)).not.toBeInTheDocument();

    // Indonesian labels in managed mode
    act(() => {
      useStore.setState({ resolvedLocale: "id", localeSetting: "id" });
    });
    expect(await within(tablist).findByRole("tab", { name: /^Konektor$/i })).toBeInTheDocument();
    expect(within(wsCard).getByText("Aktif")).toBeInTheDocument();
    expect(within(waCard).getByText("Nonaktif")).toBeInTheDocument();
    unmount();
  });

  it("Item #11: ChatCanvas in managed mode renders friendly error card with Switch Model and Connectors in the + menu", async () => {
    const actionSpy = vi.spyOn(defaultApiClient, "pluginAction").mockResolvedValue(undefined);
    useStore.setState({
      deploymentMode: "managed",
      messages: [
        { id: "u1", role: "user", text: "Hi" },
        {
          id: "a1",
          role: "assistant",
          text: "",
          error: "The configured model was not found at the provider. Pick another model in Settings → AI Providers.",
          error_code: "model_not_found",
          error_upstream_status: 404,
          error_detail: "{\"error\":{\"message\":\"raw upstream stack\"}}",
        },
      ],
    });
    wrap(<Chat />);

    const alert = await screen.findByTestId("chat-inline-error");
    expect(alert).toHaveTextContent(/model is currently unavailable/i);
    expect(alert).not.toHaveTextContent(/Technical details/i);
    expect(alert).not.toHaveTextContent(/raw upstream stack/i);
    expect(within(alert).queryByRole("button", { name: /Open AI Providers/i })).not.toBeInTheDocument();
    expect(within(alert).getByRole("button", { name: /Retry/i })).toBeInTheDocument();

    fireEvent.click(within(alert).getByRole("button", { name: /Switch Model/i }));
    expect(await screen.findByRole("listbox", { name: /^Model/i })).toBeInTheDocument();

    // Connectors live in the composer + menu (U11).
    fireEvent.click(screen.getByRole("button", { name: /^Add$/i }));
    const connMenu = await screen.findByTestId("composer-plus-menu");
    expect(within(connMenu).getByText("Workspace")).toBeInTheDocument();
    expect(within(connMenu).getByText("WhatsApp")).toBeInTheDocument();
    fireEvent.click(within(connMenu).getByRole("menuitemcheckbox", { name: "WhatsApp" }));
    await waitFor(() => expect(actionSpy).toHaveBeenCalledWith("plugin-whatsapp", "enable"));
  });

  it("Item #13: hierarchical @ composer menu shows Artifacts > category row and drills down with search and Back/ArrowLeft", async () => {
    wrap(<Chat />);
    const input = (await screen.findByPlaceholderText(/Message Mono/i)) as HTMLTextAreaElement;
    input.focus();

    fireEvent.change(input, { target: { value: "Check @", selectionStart: 7 } });
    const menu = await screen.findByTestId("composer-mention-popover");
    const catRow = within(menu).getByTestId("mention-category-artifacts");
    expect(within(catRow).getByTestId("mention-artifacts-count")).toHaveTextContent("2");
    expect(menu).not.toHaveTextContent("SpecNotes");
    expect(menu).not.toHaveTextContent("LaunchDeck");

    // Drill down via clicking category row
    fireEvent.click(catRow);
    const submenu = await screen.findByTestId("mention-artifacts-submenu");
    expect(menu).toHaveTextContent("SpecNotes");
    expect(menu).toHaveTextContent("LaunchDeck");

    // Filter inside submenu
    const search = within(submenu).getByTestId("mention-artifacts-search");
    fireEvent.change(search, { target: { value: "Launch" } });
    expect(menu).toHaveTextContent("LaunchDeck");
    expect(menu).not.toHaveTextContent("SpecNotes");

    // ArrowLeft returns to root menu without closing popover
    fireEvent.keyDown(input, { key: "ArrowLeft" });
    await waitFor(() => expect(screen.queryByTestId("mention-artifacts-submenu")).not.toBeInTheDocument());
    expect(screen.getByTestId("mention-category-artifacts")).toBeInTheDocument();

    // ArrowRight on Artifacts category drills back in; selecting inserts @SpecNotes
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowRight" });
    await screen.findByTestId("mention-artifacts-submenu");
    fireEvent.click(within(menu).getByText("SpecNotes"));
    await waitFor(() => expect(input.value).toBe("Check @SpecNotes "));
  });

  it("ScopedSettings hides Approval mode preset cards in per-bot Valve settings when managed and shows them in local mode", () => {
    useStore.setState({
      deploymentMode: "managed",
      settingsOpen: true,
      settingsScope: "mono",
      settingsTab: "valve",
    });
    const managedRender = wrap(<ScopedSettings />);
    expect(screen.getByText("Quiet hours")).toBeInTheDocument();
    expect(screen.queryByTestId("approval-mode-yolo")).not.toBeInTheDocument();
    expect(screen.queryByTestId("approval-mode-auto")).not.toBeInTheDocument();
    expect(screen.queryByText("Approval mode")).not.toBeInTheDocument();
    managedRender.unmount();

    useStore.setState({
      deploymentMode: "local",
      settingsOpen: true,
      settingsScope: "mono",
      settingsTab: "valve",
    });
    const localRender = wrap(<ScopedSettings />);
    expect(screen.getByText("Approval mode")).toBeInTheDocument();
    expect(screen.getByTestId("approval-mode-yolo")).toBeInTheDocument();
    expect(screen.getByTestId("approval-mode-auto")).toBeInTheDocument();
    expect(screen.getByTestId("approval-mode-request")).toBeInTheDocument();
    expect(screen.getByTestId("approval-mode-strict")).toBeInTheDocument();
    localRender.unmount();
  });

  it("ChatCanvas hides Thinking depth dropdown when selected model does not support reasoning and filters exact efforts", async () => {
    useStore.setState({
      providers: [
        {
          id: "openrouter",
          name: "OpenRouter",
          configured: true,
          enabled: true,
          current: true,
          current_model: "qwen/qwen-non-reasoning",
          models: [
            { id: "qwen/qwen-non-reasoning", name: "Qwen Plain", supports_reasoning: false, enabled_in_selector: true },
            { id: "z-ai/glm-5.3:free", name: "GLM 5.3", supports_reasoning: true, supported_efforts: ["low", "medium", "high"], enabled_in_selector: true },
            { id: "reasoning-default", name: "Reasoning Default", supports_reasoning: true, enabled_in_selector: true },
          ],
        },
      ],
      composerModel: "qwen/qwen-non-reasoning",
      composerEffort: "medium",
    });

    const chatRender = wrap(<Chat />);
    expect(screen.queryByRole("button", { name: /^Thinking depth/i })).not.toBeInTheDocument();

    act(() => {
      useStore.setState({ composerModel: "z-ai/glm-5.3:free" });
    });
    const effortBtn = await screen.findByRole("button", { name: /^Thinking depth/i });
    fireEvent.click(effortBtn);
    const effortMenu = await screen.findByRole("menu", { name: /^Thinking depth/i });
    expect(within(effortMenu).getByRole("menuitemradio", { name: /Low/i })).toBeInTheDocument();
    expect(within(effortMenu).getByRole("menuitemradio", { name: /Medium/i })).toBeInTheDocument();
    expect(within(effortMenu).getByRole("menuitemradio", { name: /High/i })).toBeInTheDocument();
    expect(within(effortMenu).queryByRole("menuitemradio", { name: /Off|Minimal|Extra high|Max/i })).not.toBeInTheDocument();

    act(() => {
      useStore.setState({ composerModel: "reasoning-default" });
    });
    const effortMenu2 = await screen.findByRole("menu", { name: /^Thinking depth/i });
    expect(within(effortMenu2).getByRole("menuitemradio", { name: /Medium/i })).toBeInTheDocument();
    expect(within(effortMenu2).queryByRole("menuitemradio", { name: /Off|Minimal|Extra high|Max/i })).not.toBeInTheDocument();

    // Managed mode hides local "Settings -> AI Model" emptyHint in composer ModelSelect
    act(() => {
      useStore.setState({
        deploymentMode: "managed",
        providers: [{ id: "relay", name: "Relay", configured: true, enabled: true, current: true, models: [] }],
        composerModel: "",
      });
    });
    const modelBtn = screen.getByRole("button", { name: /^Model/i });
    fireEvent.click(modelBtn);
    await waitFor(() => expect(screen.queryByText(/Enable a provider or turn on models/i)).not.toBeInTheDocument());
    act(() => {
      useStore.setState({ deploymentMode: "local" });
    });
    expect(await screen.findByText(/Enable a provider or turn on models/i)).toBeInTheDocument();
    chatRender.unmount();
  });

  it("ChatCanvas strips raw [attachment:...] markers from user bubbles, renders images, opens a lightbox, and falls back to a file pill on error", async () => {
    useStore.setState({
      messages: [
        { id: "u-img", role: "user", text: "Look at this [attachment:att:web:abc123] please" },
        { id: "u-only", role: "user", text: "[attachment:att:per_owner:doc9]" },
      ],
    });
    const chatRender = wrap(<Chat />);
    expect(screen.queryByText(/\[attachment:/)).not.toBeInTheDocument();
    expect(screen.getByText(/Look at this/)).toBeInTheDocument();
    const imgs = await screen.findAllByTestId("user-attachment-image");
    expect(imgs).toHaveLength(2);
    expect(imgs[0].getAttribute("src")).toBe("/api/attachments/att%3Aweb%3Aabc123");

    fireEvent.click(imgs[0]);
    const lightbox = await screen.findByTestId("attachment-lightbox");
    expect(within(lightbox).getByRole("link", { name: /Download/i })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("attachment-lightbox")).not.toBeInTheDocument());

    fireEvent.error(imgs[1]);
    const pill = await screen.findByTestId("user-attachment-file");
    expect(pill).toHaveTextContent("att:per_owner:doc9");
    chatRender.unmount();
  });

  it("ChatCanvas user message action bar: copy message, no duplicate share in standalone, and inline edit re-sends with attachments", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const sendSpy = vi.fn().mockResolvedValue(undefined);
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Describe [attachment:att:web:img1]" },
        { id: "a1", role: "assistant", text: "A red square." },
      ],
      sendMessage: sendSpy,
      isStreaming: false,
      toasts: [],
    });
    const chatRender = wrap(<Chat />);

    fireEvent.click(screen.getByRole("button", { name: /Copy message/i }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Describe"));

    const userActions = screen.getByTestId("user-message-actions");
    expect(within(userActions).queryByRole("button", { name: /share/i })).toBeNull();
    expect(screen.queryByTestId("message-share-btn")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /^More actions/i }));
    expect(screen.queryByRole("menuitem", { name: /share/i })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^More actions/i }));

    fireEvent.click(screen.getByRole("button", { name: /Edit message/i }));
    const box = await screen.findByTestId("user-edit-box");
    const textarea = within(box).getByRole("textbox") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Describe");
    expect(screen.getAllByTestId("user-attachment-image")).toHaveLength(1);
    fireEvent.click(within(box).getByRole("button", { name: /^Cancel$/i }));
    expect(screen.queryByTestId("user-edit-box")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Edit message/i }));
    const box2 = await screen.findByTestId("user-edit-box");
    fireEvent.change(within(box2).getByRole("textbox"), { target: { value: "Describe it in detail" } });
    fireEvent.keyDown(within(box2).getByRole("textbox"), { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(sendSpy).toHaveBeenCalledTimes(1));
    expect(sendSpy.mock.calls[0][0]).toBe("Describe it in detail");
    expect(sendSpy.mock.calls[0][1].attachments.map((a: { handle: string }) => a.handle)).toEqual(["att:web:img1"]);
    chatRender.unmount();
  });

  it("ChatCanvas managed mode never shows a stale/disabled model and falls back to the provider default_model", async () => {
    useStore.setState({
      deploymentMode: "managed",
      providers: [
        {
          id: "monosaas-relay",
          name: "Relay",
          display_name: "Mono",
          configured: true,
          enabled: true,
          managed: true,
          current: true,
          current_model: "old/disabled-model",
          default_model: "z-ai/glm-5.3:free",
          models: [
            { id: "qwen/qwen3-coder:free", name: "Qwen Coder", enabled_in_selector: true },
            { id: "z-ai/glm-5.3:free", name: "GLM 5.3", enabled_in_selector: true },
          ],
        },
      ],
      composerModel: "old/disabled-model",
    });
    const chatRender = wrap(<Chat />);
    await waitFor(() => expect(useStore.getState().composerModel).toBe("z-ai/glm-5.3:free"));
    const modelBtn = screen.getByRole("button", { name: /^Model/i });
    fireEvent.click(modelBtn);
    expect(screen.queryByText(/old\/disabled-model/i)).not.toBeInTheDocument();
    expect(screen.queryByText("Old Disabled Model")).not.toBeInTheDocument();
    expect(modelBtn).toHaveTextContent(/GLM/i);
    chatRender.unmount();
  });
});
