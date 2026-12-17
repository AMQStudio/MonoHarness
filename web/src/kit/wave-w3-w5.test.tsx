import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ArtifactSplitPane, buildProjectSrcDoc } from "./ArtifactSplitPane";
import { Chat } from "./ChatCanvas";
import { InlineDiagram, stripCodeFences } from "./InlineDiagram";
import { MonoClientProvider } from "./MonoClientProvider";
import { NewBotModal, Sidebar } from "./MultiBotSidebar";
import { sanitizeSvgToDataUri } from "./PluginIcon";
import { ScopedSettings } from "./ScopedSettings";
import { ThinkingTimeline } from "./ThinkingTimeline";
import { TimezonePicker } from "./TimezonePicker";
import { WorkspaceFilesPanel } from "./WorkspaceFilesPanel";
import { MarkdownErrorBoundary, sharedMarkdownElements } from "./assistant-ui/markdown-text";
import { defaultApiClient } from "./client";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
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
    // Wave 5.1: header pill is `Thinking · <total>s` (phase label moved to the loop status line).
    expect(pillText).toHaveTextContent(/Thinking · \d+s/);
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
    const wsIcon = within(wsCard).getByTestId("plugin-icon-img");
    expect(wsIcon.getAttribute("data-icon-src")).toContain("data:image/svg+xml");
    expect(wsIcon.className).toContain("bg-current");
    expect(wsIcon.className).toContain("text-fg");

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

  it("Bug & Gap 3: ThinkingTimeline hides phase_detail/slugs, omits chevron without trace, and uses clean left-border trace", () => {
    const { rerender } = wrap(
      <ThinkingTimeline
        running
        message={{
          id: "a-run",
          role: "assistant",
          text: "",
          pending: true,
          started_at: new Date(Date.now() - 1000).toISOString(),
          phase: "waiting_model",
          phase_detail: "meta/muse-ember-1.1:free",
        }}
      />,
    );
    const block = screen.getByTestId("reasoning-block");
    expect(block).not.toHaveTextContent("meta/muse-ember-1.1:free");
    const trigger = block.querySelector("button") as HTMLButtonElement;
    expect(trigger.className).not.toContain("rounded-full");
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger.querySelector("svg")).not.toBeNull();
    // Brandkit Mono Continuum SVG infinity ribbon instead of 4-dot carnival
    const loader = screen.getByTestId("continuum-loader");
    expect(loader.querySelectorAll("svg path").length).toBeGreaterThanOrEqual(1);
    expect(loader.querySelectorAll("span")).toHaveLength(0);

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <ThinkingTimeline
            running={false}
            message={{
              id: "a-done",
              role: "assistant",
              text: "Answer",
              reasoning: "Step by step",
              duration_ms: 4000,
              phase_detail: "meta/muse-ember-1.1:free",
            }}
          />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const doneBtn = screen.getByTestId("reasoning-block").querySelector("button") as HTMLButtonElement;
    expect(doneBtn).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(doneBtn);
    expect(screen.getByText("Step by step")).toBeInTheDocument();
    expect(screen.getByTestId("reasoning-block")).not.toHaveTextContent("meta/muse-ember-1.1:free");
  });

  it("Bug & Gap 3: clicking bot row starts New Chat draft even with existing sessions, and auto-fetches empty managed models", async () => {
    wrap(<Sidebar />);
    expect(useStore.getState().activePlace).toBe("web:recent");
    fireEvent.click(screen.getByRole("button", { name: /^Mono/i }));
    expect(useStore.getState().activeSoulId).toBe("soul");
    expect(useStore.getState().activePlace).toBeNull();

    const managedEmpty = [
      {
        id: "monosaas-relay",
        name: "Mono",
        display_name: "Mono",
        configured: true,
        enabled: true,
        managed: true,
        current: true,
        model_count: 0,
        models: [],
      },
    ];
    vi.spyOn(defaultApiClient, "listProviders").mockResolvedValue(managedEmpty);
    const listModelsSpy = vi.spyOn(defaultApiClient, "listProviderModels").mockResolvedValue([
      { id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
    ]);
    vi.spyOn(defaultApiClient, "getModelPreferences").mockResolvedValue({});

    useStore.setState({
      providers: managedEmpty,
      settingsOpen: true,
      settingsScope: "global",
      settingsTab: "providers",
    });
    wrap(<ScopedSettings />);
    const managedCard = await screen.findByTestId("managed-provider-card-monosaas-relay");
    await waitFor(() => expect(listModelsSpy).toHaveBeenCalledWith("monosaas-relay"));
    await waitFor(() => expect(managedCard).toHaveTextContent("1 Model"));
    expect(managedCard).not.toHaveTextContent("1 Models");
  });

  it("Bug & Gap 3: client request() handles non-JSON/empty responses, loadSession restores error/duration, and regenerate cancels lingering turn", async () => {
    localStorage.removeItem("mono_mock_api");
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response("<html><body>Bad Gateway</body></html>", { status: 502, headers: { "content-type": "text/html" } }),
    );
    await expect(defaultApiClient.listProviders()).rejects.toThrow(/Request failed \(502\)/);

    fetchSpy.mockResolvedValueOnce(
      new Response("<html><body>Login</body></html>", { status: 200, headers: { "content-type": "text/html" } }),
    );
    await expect(defaultApiClient.listProviders()).rejects.toThrow(/Unexpected non-JSON response \(200\)/);

    fetchSpy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          place: "web:s1",
          messages: [
            { id: "u1", role: "user", text: "Hi", timestamp_ms: 1000 },
            {
              id: "trace-t1",
              role: "assistant",
              text: "",
              reasoning: "Persisted trace",
              duration_ms: 12000,
              error: "The AI provider timed out.",
              error_code: "provider_timeout",
              error_upstream_status: 504,
              error_detail: "idle read timeout",
              timestamp_ms: 13000,
            },
          ],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );
    const msgs = await defaultApiClient.listMessages("web:s1");
    expect(msgs[1].reasoning).toBe("Persisted trace");
    expect(msgs[1].duration_ms).toBe(12000);
    expect(msgs[1].error_code).toBe("provider_timeout");
    expect(msgs[1].error_upstream_status).toBe(504);

    localStorage.setItem("mono_mock_api", "1");
    const cancelSpy = vi.spyOn(defaultApiClient, "cancelChat").mockResolvedValue(undefined);
    useStore.setState({
      activePlace: "web:recent",
      isStreaming: false,
      messages: [
        { id: "u1", role: "user", text: "build 3d game" },
        { id: "a1", role: "assistant", text: "", error: "Timed out", error_code: "provider_timeout" },
      ],
    });
    await useStore.getState().regenerate();
    expect(cancelSpy).toHaveBeenCalledWith("web:recent");
  });

  it("Addendum #1 & #2: Mermaid strips fences + suppresses document.body bomb SVGs, HTML preview is unified, and tricky markdown renders safely", async () => {
    expect(stripCodeFences("```mermaid\nflowchart TD\nA-->B\n```")).toBe("flowchart TD\nA-->B");

    const rogue = document.createElement("svg");
    rogue.id = "dmermaid-test";
    document.body.appendChild(rogue);

    wrap(<InlineDiagram kind="mermaid" code={"```mermaid\ninvalid %%% syntax\n```"} />);
    await waitFor(() => expect(screen.getByTestId("mermaid-fallback")).toBeInTheDocument(), { timeout: 2000 });
    // Fallback renders cleanly inline without leaking bomb SVG into document.body
    expect(document.body.textContent).not.toContain("Syntax error in text");
    rogue.remove();

    // Unified HTML preview between InlineDiagram and ArtifactSplitPane
    const htmlArt = {
      id: "art-3d",
      title: "3D Game",
      kind: "html",
      content: '<!doctype html><html><head><script src="https://unpkg.com/three@0.160.0/build/three.min.js"></script></head><body><canvas id="c"></canvas></body></html>',
      current_version: 1,
    };
    useStore.setState({ artifactOpen: true, selectedArtifact: htmlArt, artifacts: [htmlArt] });
    wrap(
      <>
        <InlineDiagram kind="html" code={htmlArt.content} />
        <ArtifactSplitPane />
      </>,
    );
    const inlineFrame = screen.getByTestId("inline-html-iframe");
    const artifactFrame = screen.getByTestId("artifact-html-iframe");
    expect(inlineFrame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(artifactFrame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(inlineFrame.getAttribute("srcdoc")).toContain("https:");
    expect(artifactFrame.getAttribute("srcdoc")).toContain("https:");
    expect(artifactFrame.className).toContain("bg-canvas");
    expect(artifactFrame.className).not.toContain("bg-white");

    // Tricky Markdown: tables, fenced code, inline code, links (blocking javascript:), partial streaming fence, ErrorBoundary
    const trickyMd = [
      "# Title",
      "",
      "| Col A | Col B |",
      "| --- | --- |",
      "| `inline` | [safe](https://example.com) [xss](javascript:alert(1)) |",
      "",
      "```ts",
      "const partial = true;",
    ].join("\n");
    const { container } = wrap(
      <div className="md">
        <MarkdownErrorBoundary fallback={trickyMd}>
          <ReactMarkdown remarkPlugins={[remarkGfm]} components={sharedMarkdownElements}>
            {trickyMd}
          </ReactMarkdown>
        </MarkdownErrorBoundary>
      </div>,
    );
    expect(container.querySelector("table")).toBeInTheDocument();
    expect(container.querySelector("a[href='https://example.com']")).toHaveAttribute("rel", "noopener noreferrer");
    expect(container.querySelector("a[href^='javascript:']")).toBeNull();
    expect(container.textContent).toContain("const partial = true;");
  });

  it("QA polish: 403 artifact_writes_disabled opens ephemeral preview, PluginIcon uses CSS mask, composer + closes on textarea focus, and Concierge soul_manage refreshes souls", async () => {
    localStorage.setItem("mono_mock_api", "1");
    // 1. 403 artifact_writes_disabled -> ephemeral in-memory preview + quiet info toast
    const err403 = Object.assign(new Error("Artifact writes disabled"), {
      status: 403,
      code: "artifact_writes_disabled",
    });
    const createArtSpy = vi.spyOn(defaultApiClient, "createArtifact").mockRejectedValueOnce(err403);
    useStore.setState({
      workspaceArtifactsEnabled: true,
      artifactOpen: false,
      selectedArtifact: null,
      toasts: [],
    });
    const created = await useStore
      .getState()
      .createArtifactFromCode("<div>Hello</div>", "html", "Ephemeral Demo", { open: true, origin: "manual" });
    expect(created).not.toBeNull();
    expect(created?.id).toMatch(/^ephemeral-/);
    expect(useStore.getState().artifactOpen).toBe(true);
    expect(useStore.getState().selectedArtifact?.title).toBe("Ephemeral Demo");
    expect(useStore.getState().toasts.some((t) => t.kind === "info")).toBe(true);
    createArtSpy.mockRestore();

    // 2. Composer + menu closes when focusing/clicking into chat textarea
    const { unmount } = wrap(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: /^Add$/i }));
    expect(await screen.findByTestId("composer-plus-menu")).toBeInTheDocument();
    const textarea = screen.getByPlaceholderText(/Message/i);
    fireEvent.focus(textarea);
    await waitFor(() => expect(screen.queryByTestId("composer-plus-menu")).not.toBeInTheDocument());
    unmount();

    // 3. Concierge system.soul_manage tool result triggers loadSoulsAndSessions()
    const loadSoulsSpy = vi.spyOn(useStore.getState(), "loadSoulsAndSessions").mockResolvedValue(undefined);
    const streamSpy = vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
      yield {
        type: "tool_result",
        tool_call: {
          id: "tc-soul",
          name: "system.soul_manage",
          result: { ok: true, action: "create", soul: { soul_id: "assistant-riset", routable: true } },
          status: "ok",
          is_error: false,
        },
      };
      yield { type: "delta", text: "Created Assistant Riset." };
      yield { type: "done" };
    });
    useStore.setState({ activePlace: "web:soul", isStreaming: false, messages: [] });
    await useStore.getState().sendMessage("create Assistant Riset");
    expect(loadSoulsSpy).toHaveBeenCalled();
    streamSpy.mockRestore();
    loadSoulsSpy.mockRestore();
  });

  it("Live cross-check fixes: no duplicate Copy/model, no dropHint, full XHigh/Max efforts, Brandkit loader, no cross-soul session leak, no chat ghosting, and WorkspaceFilesPanel clicks", async () => {
    // 1. ModelSelect deduplicates inheritedModel from grouped folder (no double Muse Ember entry)
    useStore.setState({
      composerModel: "",
      composerEffort: "medium",
      providers: [
        {
          id: "monosaas-relay",
          name: "Mono",
          display_name: "Mono",
          configured: true,
          enabled: true,
          managed: true,
          current: true,
          current_model: "meta/muse-ember-1.1:free",
          models: [
            {
              id: "meta/muse-ember-1.1:free",
              name: "Muse Ember 1.1 (Free)",
              supports_reasoning: true,
              supported_efforts: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
            },
          ],
        },
      ],
      modelPreferences: {},
    });
    const chatRender = wrap(<Chat />);
    // Drop hint removed from composer bar
    expect(screen.queryByText(/Drop files to attach, or paste images/i)).not.toBeInTheDocument();

    // Model selector shows Muse Ember strictly ONCE inside MONO folder
    fireEvent.click(screen.getByRole("button", { name: /^Model/i }));
    const listbox = await screen.findByRole("listbox", { name: /^Model/i });
    expect(within(listbox).getAllByText(/Muse Ember/i)).toHaveLength(1);
    fireEvent.click(within(listbox).getByText(/Muse Ember/i));

    // Effort selector includes XHigh and Max
    fireEvent.click(screen.getByRole("button", { name: /^Thinking depth/i }));
    const effortMenu = await screen.findByRole("menu", { name: /^Thinking depth/i });
    expect(within(effortMenu).getByRole("menuitemradio", { name: /Extra high|XHigh/i })).toBeInTheDocument();
    expect(within(effortMenu).getByRole("menuitemradio", { name: /Maximum/i })).toBeInTheDocument();
    chatRender.unmount();

    // 2. Brandkit ThinkingTimeline SVG infinity ribbon + seamless shimmer
    const tl = wrap(
      <ThinkingTimeline
        message={{ id: "a-run", role: "assistant", text: "", started_at: new Date().toISOString() }}
        running={true}
      />,
    );
    const loader = screen.getByTestId("continuum-loader");
    expect(loader.querySelector("svg path")).toBeTruthy();
    expect(screen.getByTestId("thinking-pill-text").querySelector(".mono-thinking-shimmer")).toBeTruthy();
    tl.unmount();

    // 3. Cross-soul scoping & non-ghosting fallback when stream ends empty/aborted
    const listSessionsSpy = vi.spyOn(defaultApiClient, "listSessions").mockImplementation(async (sid) => {
      if (sid === "soul") {
        return [
          { place: "web:soul:s1", soul_id: "soul", title: "Mono chat" },
          { place: "web:coding:leak", soul_id: "coding", title: "Edit html ini" },
        ];
      }
      return [{ place: "web:coding:leak", soul_id: "coding", title: "Edit html ini" }];
    });
    const listSoulsSpy = vi.spyOn(defaultApiClient, "listSouls").mockResolvedValue([
      { id: "soul", name: "Mono", instructions: "", is_default: true },
      { id: "coding", name: "Coding", instructions: "", is_default: false },
    ]);
    vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
    await useStore.getState().loadSoulsAndSessions();
    expect(useStore.getState().sessionsBySoul.soul.map((s) => s.place)).toEqual(["web:soul:s1"]);
    expect(useStore.getState().sessionsBySoul.coding.map((s) => s.place)).toEqual(["web:coding:leak"]);
    listSessionsSpy.mockRestore();
    listSoulsSpy.mockRestore();

    // Aborted/empty stream never leaves a blank ghost message
    const emptyStreamSpy = vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
      yield { type: "done" };
    });
    useStore.setState({ activeSoulId: "soul", activePlace: "web:soul:s1", isStreaming: false, messages: [] });
    await useStore.getState().sendMessage("Ya edit apapun");
    const lastAfterEmpty = useStore.getState().messages.at(-1);
    expect(lastAfterEmpty?.role).toBe("assistant");
    expect(lastAfterEmpty?.error_code).toBe("empty_reply");
    expect(useStore.getState().isStreaming).toBe(false);
    emptyStreamSpy.mockRestore();

    // 4. WorkspaceFilesPanel clicks: folder navigation, file preview, stopPropagation on action buttons, activeSoulId reset
    const listDirSpy = vi.spyOn(defaultApiClient, "workspaceListDir").mockImplementation(async (dirPath) => {
      if (dirPath === "src") {
        return {
          path: "/src/",
          entries: [{ name: "app.ts", path: "src/app.ts", kind: "file", size_bytes: 42, mime: "text/typescript" }],
        };
      }
      return {
        path: "",
        entries: [
          { name: "src", path: "src", kind: "dir" },
          { name: "readme.md", path: "readme.md", kind: "file", size_bytes: 12, mime: "text/markdown" },
        ],
      };
    });
    const readBinSpy = vi.spyOn(defaultApiClient, "workspaceReadBinary").mockResolvedValue({
      path: "src/app.ts",
      mime: "text/typescript",
      content_base64: btoa("console.log(1);"),
      size_bytes: 15,
    });
    useStore.setState({ activeSoulId: "soul" });
    const filesRender = wrap(<WorkspaceFilesPanel workspacePluginId="workspace" />);
    const srcFolderBtn = await screen.findByRole("button", { name: /^src\b/i });
    // Clicking Rename on readme.md does NOT trigger row preview
    fireEvent.click(screen.getByRole("button", { name: /Rename: readme\.md/i }));
    expect(readBinSpy).not.toHaveBeenCalled();
    expect(screen.getByDisplayValue("readme.md")).toBeInTheDocument();
    fireEvent.keyDown(screen.getByDisplayValue("readme.md"), { key: "Escape" });
    expect(screen.queryByDisplayValue("readme.md")).not.toBeInTheDocument();

    // Navigate into folder -> click file -> opens preview
    fireEvent.click(srcFolderBtn);
    const appBtn = await screen.findByRole("button", { name: /^app\.ts/i });
    fireEvent.click(appBtn);
    expect(await screen.findByTestId("workspace-file-preview")).toHaveTextContent("console.log(1);");
    filesRender.unmount();
    listDirSpy.mockRestore();
    readBinSpy.mockRestore();
  });

  it("REG-021: resolveApproval prunes stale/expired approvals and emits quiet info toast", async () => {
    const resolveSpy = vi
      .spyOn(defaultApiClient, "resolveApproval")
      .mockRejectedValueOnce(new Error("ERR_INVALID_RECEIPT_TRANSITION: approval_resolve_rejected_unknown_or_settled_action"));
    const listSpy = vi.spyOn(defaultApiClient, "listApprovals").mockResolvedValue([]);
    useStore.setState({
      approvals: [{ id: "act-stale-1", status: "pending", human_prompt: "Enable WhatsApp?" }],
      toasts: [],
    });

    await useStore.getState().resolveApproval("act-stale-1", "approved");

    expect(useStore.getState().approvals).toEqual([]);
    const toasts = useStore.getState().toasts;
    expect(toasts.some((t) => t.kind === "info" && t.text.includes("expired or been resolved"))).toBe(true);
    expect(toasts.some((t) => t.kind === "err")).toBe(false);

    resolveSpy.mockRestore();
    listSpy.mockRestore();
  });
});
