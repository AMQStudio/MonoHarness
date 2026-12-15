import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ArtifactSplitPane, buildProjectSrcDoc } from "./ArtifactSplitPane";
import { Chat } from "./ChatCanvas";
import { MonoClientProvider } from "./MonoClientProvider";
import { NewBotModal, Sidebar } from "./MultiBotSidebar";
import { sanitizeSvgToDataUri } from "./PluginIcon";
import { ScopedSettings } from "./ScopedSettings";
import { ThinkingTimeline } from "./ThinkingTimeline";
import { TimezonePicker } from "./TimezonePicker";
import { defaultApiClient } from "./client";
import { DICTS } from "../i18n";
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
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true, timezone: "Asia/Jakarta" },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false, timezone: "Asia/Tokyo" },
    ],
    sessionsBySoul: {
      soul: [{ place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 }],
      sushi: [],
    },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    providers: [
      {
        id: "openrouter",
        name: "OpenRouter",
        configured: true,
        enabled: true,
        current: true,
        current_model: "meta/muse-ember-1.1:free",
        models: [
          { id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
          { id: "openai/gpt-4o", name: "GPT-4o", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
        ],
      },
    ],
    modelPreferences: {},
    plugins: [{ id: "workspace", name: "Workspace", status: "running", enabled: true }],
    workspaceArtifactsEnabled: true,
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
    pendingAttachments: [],
    pendingArtifactRefs: [],
    isStreaming: false,
    settingsOpen: false,
    settingsScope: "global",
    settingsTab: "appearance",
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Wave 3-5 WebUI features", () => {
  it("#1 & #5: drag-drop hint has proper padding inside rounded-[28px] and ThinkingTimeline renders waiting_model pill", () => {
    const sampleArt = { id: "a1", title: "Spec", kind: "markdown", content: "# Spec", current_version: 1 };
    useStore.setState({ artifacts: [sampleArt] });
    wrap(
      <>
        <Chat />
        <ThinkingTimeline
          running
          message={{ id: "a-wait", role: "assistant", text: "", pending: true, started_at: new Date(Date.now() - 2000).toISOString(), phase: "waiting_model" }}
        />
      </>,
    );

    const dropzone = screen.getByTestId("chat-composer-dropzone");
    const dt = {
      types: ["application/x-mono-artifact"],
      files: [] as unknown as FileList,
      dropEffect: "none",
      getData: () => JSON.stringify(sampleArt),
    };
    fireEvent.dragEnter(dropzone, { dataTransfer: dt });
    fireEvent.dragEnter(dropzone, { dataTransfer: dt });
    fireEvent.dragLeave(dropzone, { dataTransfer: dt });
    // Still active because depth > 0
    const hint = screen.getByTestId("artifact-drop-hint");
    expect(hint.className).toContain("px-5");
    expect(hint.className).toContain("pt-2.5");
    expect(hint.className).toContain("pb-1");

    const pillText = screen.getByTestId("thinking-pill-text");
    expect(pillText).toHaveTextContent(/Waiting for model…/);
    expect(pillText.querySelector(".mono-thinking-shimmer")).toBeTruthy();
  });

  it("#9, #10, #16: PluginsTab supports icon_svg sanitization, managed locks, runtime lifecycle, per_assistant scope, and schema form", async () => {
    expect(sanitizeSvgToDataUri('<svg viewBox="0 0 24 24"><path d="M0 0"/></svg>')).toContain("data:image/svg+xml");
    expect(sanitizeSvgToDataUri('<svg><script>alert(1)</script></svg>')).toBeNull();
    expect(sanitizeSvgToDataUri('<svg onload="alert(1)"></svg>')).toBeNull();

    const pluginsFixture = [
      {
        id: "workspace",
        name: "Workspace",
        status: "running",
        enabled: true,
        managed: true,
        runtime_managed_lifecycle: true,
        assistant_scope: "all_assistants" as const,
        icon_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="20" height="20"/></svg>',
        config_schema: [
          { key: "run_enabled", type: "boolean", label: { en: "Run enabled" }, default: false },
          { key: "api_token", type: "secret", label: { en: "API Token" }, secret: true },
          { key: "mode", type: "select", label: { en: "Mode" }, options: ["sandbox", "readonly"] },
          { key: "allowed_dirs", type: "string_list", label: { en: "Allowed dirs" } },
        ],
      },
      {
        id: "whatsapp",
        name: "WhatsApp",
        status: "stopped",
        enabled: false,
        managed: false,
        runtime_managed_lifecycle: true,
        assistant_scope: "per_assistant" as const,
        needs: ["pairing"],
        needs_pairing: true,
      },
    ];
    const listSpy = vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue(pluginsFixture);
    const getCfgSpy = vi.spyOn(defaultApiClient, "getPluginConfig").mockResolvedValue({
      config: { run_enabled: true, api_token: "[REDACTED]", mode: "sandbox", allowed_dirs: ["src"] },
      config_schema: pluginsFixture[0].config_schema,
    });
    const saveCfgSpy = vi.spyOn(defaultApiClient, "savePluginConfig").mockResolvedValue();

    useStore.setState({ plugins: pluginsFixture, settingsOpen: true, settingsScope: "global", settingsTab: "plugins" });
    wrap(<ScopedSettings />);

    // Managed plugin: ONLY Settings button
    const wsCard = await screen.findByTestId("plugin-card-workspace");
    expect(within(wsCard).getByRole("button", { name: /^Settings$/i })).toBeInTheDocument();
    expect(within(wsCard).queryByRole("button", { name: /Remove|Disable|Stop|Restart/i })).not.toBeInTheDocument();
    expect(within(wsCard).getByTestId("plugin-icon-img").getAttribute("src")).toContain("data:image/svg+xml");

    // Per-assistant plugin in global scope: badged and global Enable disabled
    const waCard = screen.getByTestId("plugin-card-whatsapp");
    expect(within(waCard).getByText("Configure per assistant")).toBeInTheDocument();
    expect(within(waCard).getByRole("button", { name: /^Enable$/i })).toBeDisabled();
    // runtime_managed_lifecycle: hides Start/Stop/Restart
    expect(within(waCard).queryByRole("button", { name: /Restart|Stop|Start/i })).not.toBeInTheDocument();
    expect(within(waCard).getByRole("button", { name: /^Remove$/i })).toBeInTheDocument();

    // Open schema-driven settings on Workspace
    fireEvent.click(within(wsCard).getByRole("button", { name: /^Settings$/i }));
    await waitFor(() => expect(getCfgSpy).toHaveBeenCalledWith("workspace", undefined));
    const schemaForm = await screen.findByTestId("plugin-schema-form-workspace");
    expect(within(schemaForm).getByRole("switch", { name: "Run enabled" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(within(schemaForm).getByRole("switch", { name: "Run enabled" }));
    fireEvent.click(within(wsCard).getByRole("button", { name: /^Save$/i }));
    await waitFor(() =>
      expect(saveCfgSpy).toHaveBeenCalledWith(
        "workspace",
        expect.objectContaining({ run_enabled: false, mode: "sandbox", allowed_dirs: ["src"] }),
        undefined,
      ),
    );

    // Switch to per-assistant scope ("Sushi") -> listPlugins called with soulId="sushi"
    fireEvent.click(screen.getByRole("tab", { name: "Sushi" }));
    fireEvent.click(screen.getByRole("tab", { name: "Plugins" }));
    await waitFor(() => expect(listSpy).toHaveBeenCalledWith("sushi"));
  });

  it("#11, #13, #15, #17: ProvidersTab managed card + toggle, ModelTab provider folders + prefs, Chat selector groups + effort sync", async () => {
    const providersFixture = [
      {
        id: "monosaas-relay",
        name: "monosaas-relay (custom)",
        display_name: "Mono",
        configured: true,
        enabled: true,
        managed: true,
        current: true,
        model_count: 2,
        models: [
          { id: "mono/fast", name: "Mono Fast", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
          { id: "mono/deep", name: "Mono Deep", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
        ],
      },
      {
        id: "openai",
        name: "OpenAI",
        configured: false,
        enabled: false,
        managed: false,
        model_count: 1,
        models: [{ id: "gpt-4o", name: "GPT-4o", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] }],
      },
    ];
    vi.spyOn(defaultApiClient, "listProviders").mockResolvedValue(providersFixture);
    vi.spyOn(defaultApiClient, "getModelPreferences").mockResolvedValue({
      "monosaas-relay/mono/fast": { enabled_in_selector: true, default_effort: "high" },
      "monosaas-relay/mono/deep": { enabled_in_selector: false, default_effort: "low" },
    });
    const toggleSpy = vi.spyOn(defaultApiClient, "toggleProvider").mockResolvedValue();
    const savePrefsSpy = vi.spyOn(defaultApiClient, "saveModelPreferences").mockResolvedValue({});

    useStore.setState({
      providers: providersFixture,
      modelPreferences: {
        "monosaas-relay/mono/fast": { enabled_in_selector: true, default_effort: "high" },
        "monosaas-relay/mono/deep": { enabled_in_selector: false, default_effort: "low" },
      },
      settingsOpen: true,
      settingsScope: "global",
      settingsTab: "providers",
    });

    const { unmount } = wrap(<ScopedSettings />);
    const managedCard = await screen.findByTestId("managed-provider-card-monosaas-relay");
    expect(managedCard).toHaveTextContent("Mono");
    expect(managedCard).not.toHaveTextContent("monosaas-relay (custom)");
    expect(managedCard).toHaveTextContent("2 Models");
    expect(within(managedCard).queryByRole("button", { name: /Update key|Delete/i })).not.toBeInTheDocument();

    const openaiCard = screen.getByTestId("provider-card-openai");
    fireEvent.click(within(openaiCard).getByRole("switch", { name: /Enable provider: OpenAI/i }));
    await waitFor(() => expect(toggleSpy).toHaveBeenCalledWith("openai", true));

    // Switch to AI Model tab -> Provider Folders + preferences
    fireEvent.click(screen.getByRole("tab", { name: "AI Model" }));
    const folder = await screen.findByTestId("model-provider-folder-monosaas-relay");
    expect(folder).toHaveTextContent("Mono");
    const fastCard = within(folder).getByTestId("model-pref-card-monosaas-relay-mono/fast");
    fireEvent.change(within(fastCard).getByLabelText(/Default thinking effort/i), { target: { value: "low" } });
    await waitFor(() =>
      expect(savePrefsSpy).toHaveBeenCalledWith({
        "monosaas-relay/mono/fast": { enabled_in_selector: true, default_effort: "low" },
      }),
    );
    unmount();

    // Chat Model Selector: grouped under folder headers, filters out disabled model, syncs effort
    useStore.setState({
      composerModel: "",
      composerEffort: "medium",
      modelPreferences: {
        "monosaas-relay/mono/fast": { enabled_in_selector: true, default_effort: "high" },
        "monosaas-relay/mono/deep": { enabled_in_selector: false, default_effort: "low" },
      },
    });
    wrap(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: /^Model/i }));
    const listbox = await screen.findByRole("listbox", { name: /^Model/i });
    expect(within(listbox).getByTestId("model-folder-header-monosaas-relay")).toHaveTextContent("Mono");
    expect(within(listbox).getByText("Mono Fast")).toBeInTheDocument();
    expect(within(listbox).queryByText("Mono Deep")).not.toBeInTheDocument();
    fireEvent.click(within(listbox).getByText("Mono Fast"));
    expect(useStore.getState().composerModel).toBe("mono/fast");
    expect(useStore.getState().composerEffort).toBe("high");
  });

  it("#12, #22, #31, #32: TimezonePicker searches, shows live time, auto-detects, and cleans branding", async () => {
    const onChange = vi.fn();
    const realResolvedOptions = Intl.DateTimeFormat.prototype.resolvedOptions;
    const tzSpy = vi
      .spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions")
      .mockImplementation(function (this: Intl.DateTimeFormat) {
        return { ...realResolvedOptions.call(this), timeZone: "Asia/Jakarta" };
      });
    try {
      const { unmount } = wrap(<TimezonePicker value="UTC" onChange={onChange} autoDetect />);
      expect(onChange).toHaveBeenCalledWith("Asia/Jakarta");
      fireEvent.click(screen.getByTestId("timezone-picker-trigger"));
      const search = await screen.findByTestId("timezone-search");
      fireEvent.change(search, { target: { value: "Jakarta" } });
      expect(screen.getByText("Asia/Jakarta")).toBeInTheDocument();
      fireEvent.click(screen.getByText("Asia/Jakarta"));
      expect(onChange).toHaveBeenCalledWith("Asia/Jakarta");
      unmount();
    } finally {
      tzSpy.mockRestore();
    }

    // Mounted in NewBotModal & AppearanceTab
    const { unmount: unmountBot } = wrap(<NewBotModal open onClose={() => undefined} />);
    expect(screen.getByTestId("timezone-picker-trigger")).toBeInTheDocument();
    unmountBot();

    // Branding cleanup check
    expect(DICTS.en.workspaceArtifacts).toBe("Workspace");
    expect(DICTS.id.workspaceArtifacts).toBe("Workspace");
    for (const dict of [DICTS.en, DICTS.id]) {
      const joined = Object.values(dict).join("\n");
      expect(joined).not.toMatch(/MonoSaaS|WebUI|\bSaaS\b/i);
    }

    wrap(<Sidebar />);
    expect(screen.getByRole("button", { name: "Workspace" })).toBeInTheDocument();
  });

  it("#25 & #26: Unified Workspace pane supports multi-file project bundles and interactive Files manager", async () => {
    const compiled = buildProjectSrcDoc(
      '<html><head><link rel="stylesheet" href="style.css"></head><body><script src="./main.js"></script></body></html>',
      [
        { path: "index.html", content: "..." },
        { path: "style.css", content: "body{color:red}" },
        { path: "main.js", content: "console.log(1)" },
      ],
    );
    expect(compiled).toContain("body{color:red}");
    expect(compiled).toContain("console.log(1)");

    const projectArtifact = {
      id: "art-proj-1",
      title: "3D Cube Game",
      kind: "project",
      bundle_kind: "project" as const,
      entry_file: "index.html",
      content: "<!doctype html><html><body><canvas></canvas><script src=\"game.js\"></script></body></html>",
      files: [
        { path: "index.html", content: "<!doctype html><html><body><canvas></canvas><script src=\"game.js\"></script></body></html>" },
        { path: "game.js", content: "const cube = true;" },
      ],
      current_version: 1,
      pinned: true,
    };

    const listDirSpy = vi.spyOn(defaultApiClient, "workspaceListDir").mockResolvedValue({
      path: "",
      entries: [
        { name: "assets", path: "assets", kind: "dir" },
        { name: "README.md", path: "README.md", kind: "file", size_bytes: 12, mime: "text/markdown" },
      ],
    });
    const mkdirSpy = vi.spyOn(defaultApiClient, "workspaceMkdir").mockResolvedValue();
    const deleteSpy = vi.spyOn(defaultApiClient, "workspaceDelete").mockResolvedValue();
    const readSpy = vi.spyOn(defaultApiClient, "workspaceReadBinary").mockResolvedValue({
      path: "README.md",
      size_bytes: 12,
      mime: "text/markdown",
      content_base64: btoa("# Hello File"),
    });

    useStore.setState({
      artifactOpen: true,
      selectedArtifact: projectArtifact,
      artifacts: [projectArtifact],
    });
    wrap(<ArtifactSplitPane />);

    expect(await screen.findByTestId("project-file-tree")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /game\.js/i }));
    expect(screen.getByText(/const cube = true;/)).toBeInTheDocument();

    // Switch to Files tab
    fireEvent.click(screen.getByRole("tab", { name: "Files" }));
    await waitFor(() => expect(listDirSpy).toHaveBeenCalled());
    expect(await screen.findByText("README.md")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /New folder/i }));
    fireEvent.change(screen.getByLabelText(/New folder/i), { target: { value: "sprites" } });
    fireEvent.click(screen.getByRole("button", { name: /^Create$/i }));
    await waitFor(() => expect(mkdirSpy).toHaveBeenCalledWith("sprites", "soul", "workspace"));

    fireEvent.click(screen.getByRole("button", { name: /Preview: README\.md/i }));
    await waitFor(() => expect(readSpy).toHaveBeenCalledWith("README.md", "soul", "workspace"));
    const previewPane = await screen.findByTestId("workspace-file-preview");
    expect(within(previewPane).getByText("Hello File")).toBeInTheDocument();
    fireEvent.click(within(previewPane).getByRole("button", { name: /^Close$/i }));

    fireEvent.click(await screen.findByRole("button", { name: /Delete: README\.md/i }));
    await waitFor(() => expect(deleteSpy).toHaveBeenCalledWith("README.md", true, "soul", "workspace"));
  });
});
