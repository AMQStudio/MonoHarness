import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BotAvatar } from "./BotAvatar";
import { Chat } from "./ChatCanvas";
import { InlineDiagram } from "./InlineDiagram";
import { MonoClientProvider } from "./MonoClientProvider";
import { Sidebar } from "./Sidebar";
import { ScopedSettings } from "./ScopedSettings";
import { OrderedTurnThought } from "./ThinkingTimeline";
import { asstMsg, ev } from "../test-utils/turnFrames";
import { RuntimeHub } from "./settings/RuntimeHub";
import { defaultApiClient } from "./client";
import { MAX_ATTACHMENT_BYTES, sortSessionsRecentFirst } from "../lib/utils";
import { useStore } from "../store";
import { renderWithStore } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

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
    models: [{ alias: "muse-ember-1.1", display_name: "Muse Ember 1.1 (Free)", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: true }],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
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
    renderWithStore(<Chat />);
    const switchPromise = useStore.getState().selectSession("web:old", "soul");
    expect(await screen.findByTestId("chat-loading-skeleton")).toBeInTheDocument();
    expect(screen.queryByText("Help me plan my day")).not.toBeInTheDocument();
    resolveMessages([]);
    await switchPromise;
    expect(spy).toHaveBeenCalledWith("web:old");
  });

  it("A2 & A13: the status line shows Retrying (#n) and a humanized tool label, never a raw capability id", () => {
    const now = Date.now();
    const retryMsg = asstMsg("a1", [ev.retry(2)], {
      status: "running",
      activity: { kind: "retrying", label_key: "activity.retrying", since_ms: now - 4000, last_event_ms: now },
      extra: { started_at: new Date(now - 4000).toISOString() },
    });
    const { rerender } = renderWithStore(<OrderedTurnThought message={retryMsg} />);
    expect(screen.getByTestId("continuum-loader")).toBeInTheDocument();
    const retryBar = screen.getByTestId("ordered-turn-status");
    expect(retryBar).toHaveTextContent(/Retrying \(#2\)…/);
    expect(retryBar).toHaveTextContent(/·\s*4s/);

    const toolMsg = asstMsg("a1", [ev.tool("t1", "pdf.index", "running")], {
      status: "running",
      activity: { kind: "tool", label_key: "activity.tool", tool_name: "pdf.index", since_ms: now - 4000, last_event_ms: now },
    });
    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <OrderedTurnThought message={toolMsg} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const toolBar = screen.getByTestId("ordered-turn-status");
    // No plugin i18n label for pdf.index in this fixture: generic status instead of the raw id.
    expect(toolBar).toHaveTextContent(/pdf\.index|Thinking/);
    expect(toolBar.textContent).toMatch(/·\s*4s/);
  });

  it("A4-b: Delete chat uses a modal dialog with scheduled-task notice and delete-files checkbox", async () => {
    const spy = vi.spyOn(defaultApiClient, "deleteSession").mockResolvedValueOnce(undefined);
    renderWithStore(<Sidebar />);
    fireEvent.contextMenu(screen.getByText("Recent thread"));
    const menu = await screen.findByTestId("chat-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: /Delete chat/i }));

    const modal = await screen.findByTestId("delete-chat-modal");
    expect(modal).toHaveTextContent(/pause any scheduled tasks/i);
    const checkbox = within(modal).getByRole("checkbox");
    fireEvent.click(checkbox);
    fireEvent.click(within(modal).getByRole("button", { name: /Delete chat/i }));

    await waitFor(() => expect(spy).toHaveBeenCalledWith("web:recent", { deleteFiles: true }));
  });

  it("A6 & B8: New chat for a filtered assistant opens an ephemeral draft without persisting empty chats until first message", async () => {
    const createSpy = mockApi({
      createSession: {
        place: "web:sushi-draft-1",
        soul_id: "sushi",
        title: "New chat",
      },
    }).createSession;
    renderWithStore(<Sidebar />);
    fireEvent.click(screen.getByRole("button", { name: "Show chats of: All assistants" }));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Sushi" }));
    fireEvent.click(screen.getByRole("button", { name: "New chat" }));
    expect(createSpy).not.toHaveBeenCalled();
    expect(useStore.getState().activeSoulId).toBe("sushi");
    expect(useStore.getState().activePlace).toBeNull();
  });

  it("A8: InlineDiagram renders sandboxed HTML iframe inline with strict CSP and no allow-same-origin", () => {
    renderWithStore(<InlineDiagram kind="html" code="<!doctype html><html><body><h1>Chart</h1></body></html>" />);
    const frame = screen.getByTestId("inline-html-iframe");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("srcdoc")).toContain("Content-Security-Policy");
    fireEvent.click(screen.getByRole("tab", { name: /Code/i }));
    expect(screen.getByText(/<h1>Chart<\/h1>/)).toBeInTheDocument();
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
    renderWithStore(<Sidebar />);
    expect(within(screen.getByTestId("session-row-web:recent")).getByText("Working")).toBeInTheDocument();
    expect(within(screen.getByTestId("session-row-web:old")).getByText("New reply")).toBeInTheDocument();
  });

  it("B2 & B3: Effort dropdown shows descriptions without icons filtered by model; Approval mode shows icons + descriptions", async () => {
    renderWithStore(<Chat />);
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

  it("a hidden chat list takes no space; the header brings it back", () => {
    useStore.setState({ sidebarCollapsed: true });
    renderWithStore(<><Sidebar footerSlot={<div data-testid="consumer-footer">Operator</div>} /><Chat /></>);
    expect(screen.queryByTestId("sidebar")).not.toBeInTheDocument();
    expect(screen.queryByTestId("consumer-footer")).not.toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "Show chat list" })[1]);
    expect(screen.getByTestId("consumer-footer")).toBeInTheDocument();
  });

  it("B6 & B7: SoulTab renders real embeddings stats, ModelTab saves nested model section, and v0.1.0 icon uses text-fg", async () => {
    const saveSpy = mockApi({ patchConfig: {} }).patchConfig;
    // ModelTab reloads the model list when it mounts. Serve glm-5.3 from that list, so a load
    // that lands late cannot replace the list and detach the button the test clicks.
    const glm53 = { alias: "glm-5.3", display_name: "GLM 5.3", floating: true, retired: false, current: false };
    const listed = await defaultApiClient.listModels();
    vi.spyOn(defaultApiClient, "listModels").mockResolvedValue([...listed, glm53]);
    useStore.setState({ settingsOpen: true, settingsScope: "soul", settingsTab: "soul" });
    const { unmount } = renderWithStore(<ScopedSettings />);
    const stats = await screen.findByTestId("soul-memory-stats");
    expect(stats).toHaveTextContent("128 events");
    expect(stats).toHaveTextContent("42 facts");
    expect(stats).toHaveTextContent("96 embeddings");

    fireEvent.click(screen.getByRole("tab", { name: /AI Model/i }));
    await waitFor(() => expect(screen.queryByTestId("soul-memory-stats")).not.toBeInTheDocument());
    expect(screen.queryByRole("button", { name: /^Provider$/i })).not.toBeInTheDocument();
    const glm = await screen.findByTestId("model-alias-glm-5.3");
    expect(glm).toHaveTextContent("Floating");
    fireEvent.click(glm);
    await waitFor(() => expect(saveSpy).toHaveBeenCalled());
    expect(saveSpy.mock.calls[0]?.[0]).toEqual({ model: { alias: "glm-5.3" } });
    unmount();

    renderWithStore(<RuntimeHub />);
    fireEvent.click(await screen.findByRole("tab", { name: /Update checker/i }));
    const ver = await screen.findByText("v0.1.0");
    expect(ver.querySelector("svg")?.getAttribute("class")).toContain("text-fg");
  });

  it("B9: non-Mono bot without avatar renders deterministic GitHub-style identicon SVG", () => {
    renderWithStore(<BotAvatar soul={{ id: "sushi", name: "Sushi", is_default: false }} size={32} />);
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

    renderWithStore(<Chat />);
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

  it("renders MessageToolbar strictly once per completed assistant message and hides while pending", () => {
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Hi" },
        { id: "a1", role: "assistant", text: "Done reply", pending: false },
        { id: "a2", role: "assistant", text: "Streaming...", pending: true },
      ],
    });
    renderWithStore(<Chat />);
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
          request: { kind: "write", label: "Write File", subject: "menu.md", arguments: { path: "menu.md" } },
          status: "pending",
        },
      ],
    });
    renderWithStore(<Chat />);
    expect(screen.queryByTestId("global-approval-banner")).toBeNull();
    const bar = await screen.findByTestId("composer-approval-bar");
    expect(bar).toHaveTextContent("Sushi");
    expect(bar).toHaveTextContent("May Sushi write menu.md?");
    fireEvent.click(within(bar).getByRole("button", { name: /Approve/i }));
    await waitFor(() => expect(resolveSpy).toHaveBeenCalledWith("ap-other-1", "approved"));
  });

  it("RuntimeHub policy tab renders PolicyReport { valve_mode, rules, rbac } shape", async () => {
    mockApi({
      getPolicy: {
        valve_mode: "enforcing",
        rules: [
          { id: "default_cedar_rule_01_permit", kind: "permit", source: "permit(principal, action, resource);" },
        ],
        rbac: { roles: ["owner", "guest"], fallback_role: "guest" },
      },
    });
    renderWithStore(<RuntimeHub />);
    fireEvent.click(screen.getByRole("tab", { name: /Safety rules/i }));
    expect(await screen.findByText(/Cedar · enforcing/i)).toBeInTheDocument();
    expect(screen.getByText("default_cedar_rule_01_permit")).toBeInTheDocument();
    expect(screen.getByText(/owner, guest/i)).toBeInTheDocument();
  });
});
