import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { BotAvatar } from "./BotAvatar";
import { Chat } from "./ChatCanvas";
import { InlineDiagram } from "./InlineDiagram";
import { MonoClientProvider } from "./MonoClientProvider";
import { Sidebar } from "./MultiBotSidebar";
import { ScopedSettings } from "./ScopedSettings";
import { LiveTurnActivity, ThinkingTimeline } from "./ThinkingTimeline";
import { RuntimeHub } from "./settings/RuntimeHub";
import { defaultApiClient } from "./client";
import { MAX_ATTACHMENT_BYTES, sortArtifactsPinnedFirst, sortSessionsRecentFirst } from "../lib/utils";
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
      { id: "soul", name: "Mono", instructions: "", is_default: true, memory_events: 128, memory_facts: 42, memory_embeddings: 96 },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false, memory_events: 12, memory_facts: 4, memory_embeddings: 12 },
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
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    processingPlaces: {},
    unreadPlaces: {},
    promiseAlertsByPlace: {},
    providers: [
      {
        id: "openrouter",
        name: "OpenRouter",
        configured: true,
        current: true,
        current_model: "meta/muse-ember-1.1:free",
        models: [
          { id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1 (Free)", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] },
        ],
      },
    ],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
    workspaceArtifactsEnabled: true,
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
    pendingAttachments: [],
    isStreaming: false,
    sidebarCollapsed: false,
    settingsOpen: false,
    settingsScope: "global",
    settingsTab: "appearance",
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    auth: { registered: true, authenticated: true, username: "Pemilik" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
  document.documentElement.classList.remove("dark");
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Wave 1 bug & gap regressions (Bug dan Gap.pdf)", () => {
  it("A1: shows loading skeleton instead of flashing welcome screen while switching chats", async () => {
    let resolveMessages!: (msgs: []) => void;
    const spy = vi.spyOn(defaultApiClient, "listMessages").mockImplementation(
      () => new Promise((r) => { resolveMessages = r; }),
    );
    wrap(<Chat />);
    const switchPromise = useStore.getState().selectSession("web:old", "soul");
    expect(await screen.findByTestId("chat-loading-skeleton")).toBeInTheDocument();
    expect(screen.queryByText("Help me plan my day")).not.toBeInTheDocument();
    resolveMessages([]);
    await switchPromise;
    expect(spy).toHaveBeenCalledWith("web:old");
  });

  it("A2 & A13 (Wave 5.1): header stays Thinking · Ns; retry/tool labels are humanized in the loop status line, never raw capability ids", () => {
    const started = new Date(Date.now() - 4000).toISOString();
    const retryMsg = { id: "a1", role: "assistant" as const, text: "", pending: true, started_at: started, phase: "retry" as const, phase_attempt: 2 };
    const { rerender } = wrap(
      <>
        <ThinkingTimeline running message={retryMsg} />
        <LiveTurnActivity message={retryMsg} />
      </>,
    );
    expect(screen.getByTestId("continuum-loader")).toBeInTheDocument();
    expect(screen.getByTestId("thinking-pill-text")).toHaveTextContent(/Thinking · 4s/);
    const retryBar = screen.getByTestId("live-turn-activity");
    expect(retryBar).toHaveTextContent(/Retrying \(#2\)…/);
    expect(retryBar).toHaveTextContent(/·\s*4s/);

    const toolMsg = { id: "a1", role: "assistant" as const, text: "", pending: true, started_at: started, phase: "tool_call" as const, phase_tool: "pdf.index" };
    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <>
            <ThinkingTimeline running message={toolMsg} />
            <LiveTurnActivity message={toolMsg} />
          </>
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("thinking-pill-text")).toHaveTextContent(/Thinking · 4s/);
    const toolBar = screen.getByTestId("live-turn-activity");
    // No plugin i18n label for pdf.index in this fixture: generic phase
    // status instead of the raw capability id.
    expect(toolBar).toHaveTextContent(/›\s*Thinking · 4s/);
    expect(toolBar.textContent).not.toContain("pdf.index");
  });

  it("A4-b: Delete chat uses a modal dialog with scheduled-task notice and delete-files checkbox", async () => {
    const spy = vi.spyOn(defaultApiClient, "deleteSession").mockResolvedValueOnce(undefined);
    wrap(<Sidebar />);
    const row = screen.getByText("Recent thread").closest("div") as HTMLElement;
    fireEvent.contextMenu(row, { clientX: 80, clientY: 80 });
    const menu = await screen.findByTestId("sidebar-context-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: /Delete chat/i }));

    const modal = await screen.findByTestId("delete-chat-modal");
    expect(modal).toHaveTextContent(/pause any scheduled tasks/i);
    const checkbox = within(modal).getByRole("checkbox");
    fireEvent.click(checkbox);
    fireEvent.click(within(modal).getByRole("button", { name: /Delete chat/i }));

    await waitFor(() => expect(spy).toHaveBeenCalledWith("web:recent", { deleteFiles: true }));
  });

  it("A6 & B8: per-bot + opens an ephemeral draft without persisting empty chats until first message", async () => {
    const createSpy = vi.spyOn(defaultApiClient, "createSession").mockResolvedValue({
      place: "web:sushi-draft-1",
      soul_id: "sushi",
      title: "New chat",
    });
    wrap(<Sidebar />);
    fireEvent.click(screen.getByRole("button", { name: /New chat with this assistant: Sushi/i }));
    expect(createSpy).not.toHaveBeenCalled();
    expect(useStore.getState().activeSoulId).toBe("sushi");
    expect(useStore.getState().activePlace).toBeNull();
  });

  it("A8: InlineDiagram renders sandboxed HTML iframe inline with strict CSP and no allow-same-origin", () => {
    wrap(<InlineDiagram kind="html" code="<!doctype html><html><body><h1>Chart</h1></body></html>" />);
    const frame = screen.getByTestId("inline-html-iframe");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("srcdoc")).toContain("Content-Security-Policy");
    fireEvent.click(screen.getByRole("tab", { name: /Code/i }));
    expect(screen.getByText(/<h1>Chart<\/h1>/)).toBeInTheDocument();
  });

  it("A11 & A12: ArtifactSplitPane sorts pinned artifacts to top, supports pin/unpin, rename, and delete", async () => {
    const initialArtifacts = [
      { id: "a-auto", title: "Auto Notes", kind: "markdown", content: "# auto", current_version: 1, pinned: false, origin: "auto" as const, updated_at_ms: 2000 },
      { id: "a-pin", title: "Pinned Spec", kind: "markdown", content: "# pin", current_version: 1, pinned: true, origin: "manual" as const, updated_at_ms: 1000 },
    ];
    vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({ artifacts: initialArtifacts, workspacePluginEnabled: true });
    const patchSpy = vi.spyOn(defaultApiClient, "patchArtifact").mockImplementation(async (id, patch) => ({
      id,
      title: patch.title ?? "Auto Notes",
      kind: "markdown",
      content: "# hi",
      current_version: 1,
      pinned: patch.pinned ?? true,
      origin: "auto",
    }));
    const delSpy = vi.spyOn(defaultApiClient, "deleteArtifact").mockResolvedValue(undefined);
    useStore.setState({
      artifactOpen: true,
      selectedArtifact: null,
      artifacts: sortArtifactsPinnedFirst(initialArtifacts),
    });
    wrap(<ArtifactSplitPane />);
    await screen.findByText("Pinned Spec");
    const listText = document.body.textContent ?? "";
    expect(listText.indexOf("Pinned Spec")).toBeLessThan(listText.indexOf("Auto Notes"));

    fireEvent.click(screen.getByRole("button", { name: "Pin to top" }));
    await waitFor(() => expect(patchSpy).toHaveBeenCalledWith("a-auto", { pinned: true }));

    fireEvent.click(screen.getByRole("button", { name: /Rename artifact: Pinned Spec/i }));
    const renameInput = screen.getByLabelText("Rename artifact");
    fireEvent.change(renameInput, { target: { value: "Renamed Spec" } });
    fireEvent.submit(renameInput.closest("form") as HTMLFormElement);
    await waitFor(() => expect(patchSpy).toHaveBeenCalledWith("a-pin", { title: "Renamed Spec" }));

    fireEvent.click(screen.getByRole("button", { name: /Delete artifact: Auto Notes/i }));
    await waitFor(() => expect(delSpy).toHaveBeenCalledWith("a-auto"));
  });

  it("A14 & A15: sorts sessions most-recent-first and shows background processing + promise alert indicators", () => {
    const sorted = sortSessionsRecentFirst([
      { place: "a", last_activity_ms: 100 },
      { place: "b", last_activity_ms: 900 },
    ]);
    expect(sorted.map((s) => s.place)).toEqual(["b", "a"]);

    useStore.setState({
      processingPlaces: { "web:recent": true },
      promiseAlertsByPlace: { "web:old": true },
    });
    wrap(<Sidebar />);
    expect(screen.getByLabelText("Processing in background")).toBeInTheDocument();
    expect(screen.getByLabelText("Scheduled update")).toBeInTheDocument();
  });

  it("B2 & B3: Effort dropdown shows descriptions without icons filtered by model; Approval mode shows icons + descriptions", async () => {
    wrap(<Chat />);
    const effortBtn = screen.getByRole("button", { name: /Thinking depth/i });
    fireEvent.click(effortBtn);
    const effortMenu = await screen.findByRole("menu", { name: /Thinking depth/i });
    expect(within(effortMenu).getByText(/Balanced depth and speed/i)).toBeInTheDocument();
    expect(within(effortMenu).queryByText(/Maximum reasoning budget/i)).not.toBeInTheDocument();

    const approvalBtn = screen.getByRole("button", { name: /Approval mode/i });
    fireEvent.click(approvalBtn);
    const approvalMenu = await screen.findByRole("menu", { name: /Approval mode/i });
    expect(within(approvalMenu).getByText(/Asks before risky actions/i)).toBeInTheDocument();
  });

  it("B4: collapsed sidebar shows only Mono logo and expand chevron (hides footerSlot and P profile button)", () => {
    useStore.setState({ sidebarCollapsed: true });
    wrap(<Sidebar footerSlot={<div data-testid="consumer-footer">Operator</div>} />);
    expect(screen.getByRole("button", { name: /Expand sidebar/i })).toBeInTheDocument();
    expect(screen.queryByTestId("consumer-footer")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Owner profile/i })).not.toBeInTheDocument();
  });

  it("B6 & B7: SoulTab renders real embeddings stats, ModelTab saves nested model section, and v0.1.0 icon uses text-fg", async () => {
    const saveSpy = vi.spyOn(defaultApiClient, "patchConfig").mockResolvedValue({});
    useStore.setState({ settingsOpen: true, settingsScope: "soul", settingsTab: "soul" });
    const { unmount } = wrap(<ScopedSettings />);
    const stats = await screen.findByTestId("soul-memory-stats");
    expect(stats).toHaveTextContent("128 events");
    expect(stats).toHaveTextContent("42 facts");
    expect(stats).toHaveTextContent("96 embeddings");

    fireEvent.click(screen.getByRole("tab", { name: /AI Model/i }));
    await waitFor(() => expect(screen.queryByTestId("soul-memory-stats")).not.toBeInTheDocument());
    expect(screen.queryByRole("button", { name: /^Provider$/i })).not.toBeInTheDocument();
    const showAdvCheckboxes = await screen.findAllByRole("checkbox", { name: /Show advanced/i });
    fireEvent.click(showAdvCheckboxes[0]);
    await screen.findByLabelText(/Task routing: reason/i);
    fireEvent.click(await screen.findByRole("button", { name: /^Save$/i }));
    await waitFor(() => expect(saveSpy).toHaveBeenCalled());
    expect(saveSpy.mock.calls[0]?.[0]).toHaveProperty("model");
    unmount();

    wrap(<RuntimeHub />);
    fireEvent.click(await screen.findByRole("tab", { name: /Update checker/i }));
    const ver = await screen.findByText("v0.1.0");
    expect(ver.querySelector("svg")?.getAttribute("class")).toContain("text-fg");
  });

  it("B9: non-Mono bot without avatar renders deterministic GitHub-style identicon SVG", () => {
    wrap(<BotAvatar soul={{ id: "sushi", name: "Sushi", is_default: false }} size={32} />);
    const svg = screen.getByTestId("bot-identicon");
    expect(svg.querySelectorAll("rect").length).toBeGreaterThan(0);
  });

  it("B11: enforces 50 MB limit, offers Retry on failed upload, and disables Send while upload failed or uploading", async () => {
    const bigFile = new File(["x"], "huge.bin", { type: "application/octet-stream" });
    Object.defineProperty(bigFile, "size", { value: MAX_ATTACHMENT_BYTES + 1 });
    useStore.getState().addPendingFiles([bigFile]);
    expect(useStore.getState().pendingAttachments[0]?.error).toBe("File exceeds 50 MB limit");

    useStore.setState({ pendingAttachments: [] });
    let failOnce = true;
    const uploadSpy = vi.spyOn(defaultApiClient, "uploadAttachment").mockImplementation(async () => {
      if (failOnce) {
        failOnce = false;
        throw new Error("network");
      }
      return { handle: "att:web:ok", filename: "doc.pptx", mime_type: "application/vnd.ms-powerpoint", size_bytes: 100, kind: "file" };
    });

    wrap(<Chat />);
    const smallFile = new File(["ok"], "doc.pptx", { type: "application/vnd.ms-powerpoint" });
    useStore.getState().addPendingFiles([smallFile]);
    const retryBtn = await screen.findByRole("button", { name: /^Retry$/i });
    expect(screen.getByRole("button", { name: /^Send message$/i })).toBeDisabled();

    fireEvent.click(retryBtn);
    await waitFor(() => {
      expect(uploadSpy).toHaveBeenCalledTimes(2);
      expect(useStore.getState().pendingAttachments[0]?.handle).toBe("att:web:ok");
    });
    expect(screen.getByRole("button", { name: /^Send message$/i })).not.toBeDisabled();
  });

  it("Artifact drag-and-drop: attaches dragged artifact as composer pill and creates artifact from dropped markdown file", async () => {
    const sampleArt = {
      id: "art-drag-1",
      title: "Architecture Spec",
      kind: "markdown",
      content: "# Arch",
      current_version: 1,
      pinned: false,
      origin: "manual" as const,
    };
    vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({
      artifacts: [sampleArt],
      workspacePluginEnabled: true,
    });
    const createArtSpy = vi.spyOn(defaultApiClient, "createArtifact").mockResolvedValue({
      id: "art-dropped-2",
      title: "notes.md",
      kind: "markdown",
      content: "# Dropped",
      current_version: 1,
      origin: "manual",
    });
    useStore.setState({
      artifactOpen: true,
      selectedArtifact: null,
      artifacts: [sampleArt],
      pendingArtifactRefs: [],
    });

    wrap(
      <>
        <Chat />
        <ArtifactSplitPane />
      </>,
    );

    const row = await screen.findByTestId("artifact-row-art-drag-1");
    const storeMap = new Map<string, string>();
    const dt = {
      types: ["application/x-mono-artifact", "text/plain"],
      files: [] as unknown as FileList,
      effectAllowed: "all",
      dropEffect: "none",
      setData: (k: string, v: string) => storeMap.set(k, v),
      getData: (k: string) => storeMap.get(k) ?? "",
    };
    fireEvent.dragStart(row, { dataTransfer: dt });
    expect(storeMap.get("text/plain")).toBe("art-drag-1");

    const composerZone = screen.getByTestId("chat-composer-dropzone");
    fireEvent.dragOver(composerZone, { dataTransfer: dt });
    expect(screen.getByTestId("artifact-drop-hint")).toBeInTheDocument();
    fireEvent.drop(composerZone, { dataTransfer: dt });

    const refsContainer = await screen.findByTestId("pending-artifact-refs");
    expect(refsContainer).toHaveTextContent("Architecture Spec");

    const mdFile = new File(["# Dropped"], "notes.md", { type: "text/markdown" });
    Object.defineProperty(mdFile, "text", { value: async () => "# Dropped" });
    const fileDt = {
      types: ["Files"],
      files: [mdFile] as unknown as FileList,
      dropEffect: "none",
      getData: () => "",
    };
    const artZone = screen.getByTestId("artifact-library-dropzone");
    fireEvent.dragOver(artZone, { dataTransfer: fileDt });
    fireEvent.drop(artZone, { dataTransfer: fileDt });

    await waitFor(() => expect(createArtSpy).toHaveBeenCalledWith(expect.objectContaining({
      title: "notes.md",
      kind: "markdown",
      content: "# Dropped",
    })));
  });

  it("renders MessageToolbar strictly once per completed assistant message and hides while pending", () => {
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Hi" },
        { id: "a1", role: "assistant", text: "Done reply", pending: false },
        { id: "a2", role: "assistant", text: "Streaming...", pending: true },
      ],
    });
    wrap(<Chat />);
    const toolbars = screen.getAllByTestId("message-toolbar");
    expect(toolbars).toHaveLength(1);
    expect(within(toolbars[0]).getAllByRole("button", { name: /Copy/i })).toHaveLength(1);
  });

  it("shows single bottom Composer Approval Bar for pending approvals and resolves inline", async () => {
    const resolveSpy = vi.spyOn(defaultApiClient, "resolveApproval").mockResolvedValue();
    useStore.setState({
      approvals: [
        {
          id: "ap-other-1",
          soul_id: "sushi",
          soul_name: "Sushi",
          places: ["web:sushi:1"],
          action: "workspace.write",
          human_prompt: "May Sushi write menu.md?",
          status: "pending",
        },
      ],
    });
    wrap(<Chat />);
    expect(screen.queryByTestId("global-approval-banner")).toBeNull();
    const bar = await screen.findByTestId("composer-approval-bar");
    expect(bar).toHaveTextContent("Sushi");
    expect(bar).toHaveTextContent("May Sushi write menu.md?");
    fireEvent.click(within(bar).getByRole("button", { name: /Approve/i }));
    await waitFor(() => expect(resolveSpy).toHaveBeenCalledWith("ap-other-1", "approved"));
  });

  it("RuntimeHub policy tab renders PolicyReport { valve_mode, rules, rbac } shape", async () => {
    vi.spyOn(defaultApiClient, "getPolicy").mockResolvedValue({
      valve_mode: "enforcing",
      rules: [
        { id: "default_cedar_rule_01_permit", kind: "permit", source: "permit(principal, action, resource);" },
      ],
      rbac: { roles: ["owner", "guest"], fallback_role: "guest" },
    });
    wrap(<RuntimeHub />);
    fireEvent.click(screen.getByRole("tab", { name: /Safety rules/i }));
    expect(await screen.findByText(/Cedar · enforcing/i)).toBeInTheDocument();
    expect(screen.getByText("default_cedar_rule_01_permit")).toBeInTheDocument();
    expect(screen.getByText(/owner, guest/i)).toBeInTheDocument();
  });
});
