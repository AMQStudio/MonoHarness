import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UiMessage } from "../api/types";
import {
  appendReasoningChunk,
  displaySessionTitle,
  effortOptionsForModel,
  formatBytes,
  sortSessionsRecentFirst,
} from "../lib/utils";
import { useStore } from "../store";
import { asstMsg, completedTurn, ev, frames } from "../test-utils/turnFrames";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { Chat, extractReferencedWorkspaceAssets } from "./ChatCanvas";
import { MonoClientProvider } from "./MonoClientProvider";
import { Sidebar } from "./MultiBotSidebar";
import { PluginsDirectoryPage } from "./PluginsDirectoryPage";
import { SchedulesButton } from "./SchedulesMenu";
import { ScopedSettings } from "./ScopedSettings";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { WorkspaceFilesPanel } from "./WorkspaceFilesPanel";
import { evaluateFormulaExpression } from "./viewers/SpreadsheetViewer";
import { RuntimeHub } from "./settings/RuntimeHub";
import { defaultApiClient } from "./client";

const ORIGINAL_SEND_MESSAGE = useStore.getState().sendMessage;

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

function renderManagedError(msg: Partial<UiMessage> & Pick<UiMessage, "error">, deploymentMode: "managed" | "local" = "managed") {
  useStore.setState({
    deploymentMode,
    messages: [
      { id: "u1", role: "user", text: "Run task" },
      {
        id: "a1",
        role: "assistant",
        text: "",
        ...msg,
      },
    ],
  });
  return wrap(<Chat />);
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    sendMessage: ORIGINAL_SEND_MESSAGE,
    deploymentMode: "local",
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true },
    ],
    sessionsBySoul: {
      soul: [
        { place: "web:old", soul_id: "soul", title: "Old thread", last_activity_ms: 1000 },
        { place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 },
      ],
    },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadedSessionPlace: "web:recent",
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
        enabled: true,
        current: true,
        current_model: "meta/muse-ember-1.1:free",
        models: [
          {
            id: "meta/muse-ember-1.1:free",
            name: "Muse Ember 1.1 (Free)",
            supports_reasoning: true,
            supported_efforts: ["low", "medium", "high"],
          },
        ],
      },
    ],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
    workspaceArtifactsEnabled: true,
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
    previewWorkspaceFile: null,
    pendingAttachments: [],
    pendingArtifactRefs: [],
    isStreaming: false,
    sidebarCollapsed: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    composerEffortTouched: false,
    jobs: [],
    approvals: [],
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: {
      version: "0.1.0",
      csrf_token: "tok",
      default_soul_id: "soul",
      needs_setup: false,
      gateway_online: true,
      pending_approvals: 0,
    },
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Consolidated E2E report (2026-12-16) Appendix C & D regressions", () => {
  describe("Appendix C #1 & #2: Streaming skeleton suppression & turn status line", () => {
    it("renders user prompt immediately without chat-loading-skeleton when streaming with loadingSessionPlace=null", () => {
      // Freeze only Date so the elapsed counter is deterministic (5.2s -> "5s").
      vi.useFakeTimers({ toFake: ["Date"] });
      vi.setSystemTime(new Date("2026-12-16T10:00:00.000Z"));
      const started = new Date(Date.now() - 5200).toISOString();
      useStore.setState({
        isStreaming: true,
        loadingSessionPlace: null,
        initialLoading: false,
        messages: [
          { id: "u1", role: "user", text: "Build a clean summary report" },
          { id: "a1", role: "assistant", text: "", pending: true, status: "running", started_at: started },
        ],
      });

      wrap(<Chat />);

      expect(screen.queryByTestId("chat-loading-skeleton")).toBeNull();
      expect(screen.getByText("Build a clean summary report")).toBeInTheDocument();
      // One status line from real activity: Thinking · <elapsed>s (no parts needed yet).
      expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Thinking\s*·\s*5s/);
    });

    it("never shows chat-loading-skeleton when streaming or messages exist even if loadingSessionPlace matches activePlace, and selectSession clears loadingSessionPlace on error", async () => {
      useStore.setState({
        isStreaming: true,
        loadingSessionPlace: "web:recent",
        initialLoading: true,
        messages: [{ id: "u1", role: "user", text: "Keep prompt visible" }],
      });
      wrap(<Chat />);
      expect(screen.queryByTestId("chat-loading-skeleton")).toBeNull();
      expect(screen.getByText("Keep prompt visible")).toBeInTheDocument();

      vi.spyOn(defaultApiClient, "listMessages").mockRejectedValueOnce(new Error("boom"));
      useStore.setState({ isStreaming: false, activePlace: "web:recent", messages: [] });
      await useStore.getState().selectSession("web:old", "soul");
      expect(useStore.getState().loadingSessionPlace).toBeNull();
    });

    it("a stalled turn (no event for 45s) shows the still-working variant with its timer", () => {
      const now = Date.now();
      useStore.setState({
        isStreaming: true,
        messages: [
          { id: "u1", role: "user", text: "Slow one" },
          asstMsg("a1", [], {
            status: "running",
            activity: { kind: "model", label_key: "activity.thinking", since_ms: now - 80_000, last_event_ms: now - 60_000 },
            extra: { started_at: new Date(now - 80_000).toISOString() },
          }),
        ],
      });
      wrap(<Chat />);
      expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Still working, waiting for the model/);
    });

    it("ALL-IS-PLUGIN: localized en/id activity labels render as plain text in the status line and completed label in expanded Thought", async () => {
      const now = Date.now();
      useStore.setState({
        resolvedLocale: "en",
        localeSetting: "en",
        isStreaming: true,
        plugins: [
          {
            id: "mono-acme-oracle",
            name: "Acme Oracle",
            status: "running",
            enabled: true,
            capabilities: ["oracle.query"],
            capability_meta: {
              "oracle.query": {
                activity_label_i18n: { en: "Querying Oracle…", id: "Memeriksa Oracle…" },
                completed_label_i18n: { en: "Queried Oracle", id: "Selesai memeriksa Oracle" },
              },
            },
          },
        ],
        messages: [
          { id: "u1", role: "user", text: "Ask oracle" },
          asstMsg("a1", [ev.speech("s1", "Checking oracle records.", "opening"), ev.tool("tc-ora", "oracle.query", "running", { plugin_id: "mono-acme-oracle" })], {
            status: "running",
            activity: { kind: "tool", label_key: "activity.tool", tool_name: "oracle.query", since_ms: now - 3200, last_event_ms: now },
          }),
        ],
      });

      wrap(<Chat />);
      const line = screen.getByTestId("ordered-turn-status");
      expect(line).toHaveTextContent(/Querying Oracle…/);
      expect(within(line).getByTestId("continuum-loader")).toBeInTheDocument();
      expect(line.querySelector("svg[data-plugin-icon]")).toBeNull();

      await act(async () => {
        useStore.setState({ resolvedLocale: "id", localeSetting: "id" });
      });
      expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Memeriksa Oracle…/);

      await act(async () => {
        useStore.setState({
          isStreaming: false,
          messages: [
            { id: "u1", role: "user", text: "Ask oracle" },
            asstMsg("a1", [
              ev.reasoning(1, "Need the oracle.", 4000),
              ev.speech("s1", "Checking oracle records.", "opening"),
              ev.tool("tc-ora", "oracle.query", "completed", { plugin_id: "mono-acme-oracle", result: "42" }),
              ev.speech("s2", "Oracle answered 42."),
            ]),
          ],
        });
      });
      expect(screen.queryByTestId("ordered-turn-status")).toBeNull();
      expect(screen.getByTestId("reasoning-block")).toHaveTextContent(/Berpikir selama 4 dtk/);
    });

    it("task parts flow into store state and render pinned while active, not on the turn surface", async () => {
      vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
        yield* frames("turn-tasks", [
          ev.status("running"),
          ev.speech("s0", "Working on it.", "opening"),
          ev.tasks([{ id: "t-1", title: "Fetch rates", status: "in_progress" }]),
          ev.tasks([{ id: "t-1", title: "Fetch rates", status: "completed" }, { id: "t-2", title: "Write reply", status: "in_progress" }]),
          ev.status("completed"),
        ]);
      });
      useStore.setState({ messages: [] });
      await useStore.getState().sendMessage("Run tracked tasks");
      const lastMsg = useStore.getState().messages.at(-1);
      expect(lastMsg?.tasks).toEqual([
        { id: "t-1", title: "Fetch rates", status: "completed" },
        { id: "t-2", title: "Write reply", status: "in_progress" },
      ]);
      expect(lastMsg?.status).toBe("completed");
      expect(lastMsg?.parts?.filter((p) => p.kind === "tasks")).toHaveLength(1);
    });

    it("renders interactive TurnQuestionCard from a pending question part and submits answers via the API", async () => {
      localStorage.removeItem("mono_mock_api");
      const calls: Array<{ url: string; body: unknown }> = [];
      vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
        calls.push({ url: String(input), body: JSON.parse(String(init?.body ?? "{}")) });
        return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { "content-type": "application/json" } });
      });
      try {
        await defaultApiClient.replyQuestion("q-1", ["PDF"]);
        await defaultApiClient.dismissQuestion("q-2");
        expect(calls).toEqual([
          { url: "/api/questions/q-1/reply", body: { answers: ["PDF"] } },
          { url: "/api/questions/q-2/dismiss", body: {} },
        ]);
      } finally {
        vi.unstubAllGlobals();
        localStorage.setItem("mono_mock_api", "1");
      }

      const replySpy = vi.spyOn(defaultApiClient, "replyQuestion").mockResolvedValue(undefined);
      const now = Date.now();
      useStore.setState({
        isStreaming: false,
        messages: [
          { id: "u1", role: "user", text: "Export report" },
          asstMsg("a1", [
            ev.speech("s0", "Before I continue, please choose an export format.", "opening"),
            ev.question({
              id: "q-export", header: "Format", question: "Which export format?",
              options: [{ label: "PDF", description: "Formatted document" }, { label: "CSV", description: "Raw spreadsheet" }], custom: true,
            }),
          ], {
            status: "requires_action",
            reason: "question",
            activity: { kind: "waiting", label_key: "activity.waiting_question", since_ms: now - 2200, last_event_ms: now - 2200 },
          }),
        ],
      });

      wrap(<Chat />);
      expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Waiting for your answer/i);
      const qCard = screen.getByTestId("turn-question-card");
      expect(qCard).toHaveTextContent("Which export format?");
      expect(qCard).toHaveTextContent("Formatted document");
      const submitBtn = within(qCard).getByRole("button", { name: /^Submit$/i });
      expect(submitBtn).toBeDisabled();

      fireEvent.click(within(qCard).getByRole("button", { name: /PDF/i }));
      expect(submitBtn).not.toBeDisabled();
      fireEvent.click(submitBtn);

      await waitFor(() => expect(replySpy).toHaveBeenCalledWith("q-export", ["PDF"]));
      // The answered state arrives as a part upsert on the turn stream.
      await act(async () => {
        useStore.setState({
          messages: [
            { id: "u1", role: "user", text: "Export report" },
            asstMsg("a1", [ev.question({ id: "q-export", header: "Format", question: "Which export format?", answers: ["PDF"] }, "answered")]),
          ],
        });
      });
      expect(await screen.findByText(/Answered: PDF/i)).toBeInTheDocument();
    });
  });

  describe("Appendix C #3: Inline error card diagnosability", () => {
    it("renders distinct managed friendly messages for provider_timeout, rate_limited, and model_not_found", () => {
      const cases: Array<{ code: string; rawError: string; expected: RegExp }> = [
        {
          code: "provider_timeout",
          rawError: "upstream idle read timeout",
          expected: /took too long to respond/i,
        },
        {
          code: "rate_limited",
          rawError: "429 too many requests",
          expected: /temporarily busy/i,
        },
        {
          code: "model_not_found",
          rawError: "model missing at upstream",
          expected: /currently unavailable/i,
        },
      ];

      for (const item of cases) {
        const { unmount } = renderManagedError({
          error: item.rawError,
          error_code: item.code,
          error_detail: "raw trace payload",
        }, "managed");

        const alert = screen.getByTestId("chat-inline-error");
        expect(alert).toHaveTextContent(item.expected);
        expect(within(alert).queryByText(/Technical details/i)).toBeNull();
        expect(within(alert).getByRole("button", { name: /Switch Model/i })).toBeInTheDocument();
        unmount();
      }
    });

    it("exposes technicalDetails (error_code, error_detail) in standalone local mode", () => {
      renderManagedError({
        error: "Upstream provider rejected request",
        error_code: "provider_timeout",
        error_upstream_status: 504,
        error_detail: "gateway_idle_504_detail",
      }, "local");

      const alert = screen.getByTestId("chat-inline-error");
      expect(alert).toHaveTextContent("Upstream provider rejected request");
      expect(within(alert).getByText("Technical details")).toBeInTheDocument();
      expect(within(alert).getByText(/code: provider_timeout/i)).toBeInTheDocument();
      expect(within(alert).getByText(/upstream_status: 504/i)).toBeInTheDocument();
      expect(within(alert).getByText(/gateway_idle_504_detail/i)).toBeInTheDocument();
    });

    it("renders chat-inline-error with Retry action and diagnosable budget/policy/provider reasons in managed mode (including auxiliary delivery notice)", () => {
      const { unmount } = renderManagedError({
        error: "The assistant withheld its reply.",
        error_code: "reply_withheld",
      }, "managed");

      const alert = screen.getByTestId("chat-inline-error");
      expect(alert).toHaveAttribute("data-notice-kind", "turn-error");
      expect(alert).toHaveTextContent(/withheld its reply/i);
      expect(alert).toHaveTextContent(/budget|policy|provider|gate/i);
      expect(within(alert).getByRole("button", { name: /Retry/i })).toBeInTheDocument();
      unmount();

      const budgetRender = renderManagedError({
        error: "context_door_blocked",
        error_code: "daily_token_budget_exhausted",
        error_detail: "daily_token_budget limit reached",
      }, "managed");
      expect(screen.getByTestId("chat-inline-error")).toHaveTextContent(/Daily token budget limit reached/i);
      budgetRender.unmount();

      const auxRender = renderManagedError({
        text: "Here is the partial summary we already generated.",
        error: "delivery_refused",
        error_code: "delivery_refused",
        error_detail: "cedar policy gate triggered",
      }, "managed");
      const auxAlert = screen.getByTestId("chat-inline-error");
      expect(auxAlert).toHaveAttribute("data-notice-kind", "auxiliary-warning");
      expect(auxAlert).toHaveTextContent("Delivery notice");
      expect(auxAlert).toHaveTextContent(/safety\/policy gate/i);
      auxRender.unmount();
    });
  });

  describe("Appendix C #4 & #5: Phantom attachment vs genuine workspace file cards", () => {
    it("renders inline-asset-card with Preview and Download buttons for a genuine workspace tool-created file", () => {
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "Render promo clip" },
          {
            id: "a1",
            role: "assistant",
            text: "Created the video deliverable.",
            pending: false,
            tool_calls: [
              {
                id: "tc-write-1",
                name: "workspace.write_binary",
                args: { path: "renders/promo.mp4" },
                result: { path: "renders/promo.mp4", mime: "video/mp4", size_bytes: 204800 },
                is_error: false,
              },
            ],
          },
        ],
      });

      wrap(<Chat />);

      const card = screen.getByTestId("inline-asset-card");
      expect(card).toHaveTextContent("promo.mp4");
      expect(within(card).getByRole("button", { name: /Preview: promo\.mp4/i })).toBeInTheDocument();
      expect(within(card).getByRole("button", { name: /Download: promo\.mp4/i })).toBeInTheDocument();
    });

    it("does not synthesize phantom Preview: out.mp4 card from assistant prose when no workspace tool created the file", () => {
      const prose = "The render did not finish, so `remotion-e2e/out.mp4` has not been created yet.";
      expect(extractReferencedWorkspaceAssets(prose, [])).toEqual([]);

      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "Render video" },
          {
            id: "a1",
            role: "assistant",
            text: prose,
            pending: false,
            tool_calls: [],
          },
        ],
      });

      wrap(<Chat />);

      expect(screen.queryByRole("button", { name: /Preview: out\.mp4/i })).toBeNull();
    });

    it("Appendix C #5: UniversalFilePreview shows explicit media error state with Retry and Download instead of buffering forever at 0:00", () => {
      const { container } = wrap(
        <UniversalFilePreview name="broken.mp4" mime="video/mp4" streamUrl="/api/workspace/file?path=broken.mp4" />,
      );
      const video = container.querySelector("video");
      expect(video).not.toBeNull();
      fireEvent.error(video!);

      const errBox = screen.getByTestId("universal-media-error");
      expect(errBox).toHaveTextContent(/Could not play this media file/i);
      expect(within(errBox).getByRole("button", { name: /Retry/i })).toBeInTheDocument();
      expect(within(errBox).getByRole("button", { name: /Download/i })).toBeInTheDocument();
    });
  });

  describe("Appendix C #6, #7, #8/#30, #10, #18, #31: Files, Artifacts, Standalone Preview, Layout, Install, Tab Isolation", () => {
    it("Appendix C #6: WorkspaceFilesPanel clears loading and shows Retry error state when workspaceListDir fails or times out", async () => {
      const listSpy = vi
        .spyOn(defaultApiClient, "workspaceListDir")
        .mockRejectedValueOnce(new Error("Gateway timeout"))
        .mockResolvedValueOnce({ path: "", entries: [{ name: "notes.txt", path: "notes.txt", kind: "file", size_bytes: 12 }] });

      wrap(<WorkspaceFilesPanel workspacePluginId="plugin-workspace" />);
      const errPanel = await screen.findByTestId("workspace-files-error");
      expect(errPanel).toHaveTextContent("Gateway timeout");

      fireEvent.click(within(errPanel).getByRole("button", { name: /Retry/i }));
      expect(await screen.findByText("notes.txt")).toBeInTheDocument();
      expect(listSpy).toHaveBeenCalledTimes(2);
    });

    it("Appendix C #7: renders newly created artifact in ArtifactSplitPane immediately via createArtifactFromCode and refreshes on tab switch", async () => {
      const listSpy = vi.spyOn(defaultApiClient, "listArtifactsState")
        .mockResolvedValueOnce({ artifacts: [], workspacePluginEnabled: true })
        .mockResolvedValueOnce({
          artifacts: [
            {
              id: "art-live-1",
              title: "Architecture Flow",
              kind: "mermaid",
              content: "flowchart TD\nA-->B",
              current_version: 1,
              pinned: false,
              origin: "auto",
            },
          ],
          workspacePluginEnabled: true,
        });
      const createSpy = vi.spyOn(defaultApiClient, "createArtifact").mockResolvedValue({
        id: "art-live-1",
        title: "Architecture Flow",
        kind: "mermaid",
        content: "flowchart TD\nA-->B",
        current_version: 1,
        pinned: false,
        origin: "auto",
      });
      vi.spyOn(defaultApiClient, "workspaceListDir").mockResolvedValue({ path: "", entries: [] });

      useStore.setState({
        artifactOpen: true,
        selectedArtifact: null,
        artifacts: [],
      });

      wrap(<ArtifactSplitPane />);
      expect(await screen.findByText(/Open any code block or document/i)).toBeInTheDocument();

      await act(async () => {
        await useStore.getState().createArtifactFromCode(
          "flowchart TD\nA-->B",
          "mermaid",
          "Architecture Flow",
          { open: false, origin: "auto" },
        );
      });

      expect(createSpy).toHaveBeenCalledTimes(1);
      expect(await screen.findByTestId("artifact-row-art-live-1")).toHaveTextContent("Architecture Flow");
      expect(screen.queryByText(/Open any code block or document/i)).toBeNull();

      // Switching Files -> Artifacts triggers a clean background sync
      fireEvent.click(screen.getByRole("tab", { name: /^Files$/i }));
      fireEvent.click(screen.getByRole("tab", { name: /^Artifacts$/i }));
      await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(2));
    });

    it("Appendix C #8 & #30: renders inline HTML/Mermaid preview and opens ephemeral split-pane preview even without workspace plugin", async () => {
      useStore.setState({
        plugins: [],
        contributions: null,
        workspaceArtifactsEnabled: false,
        artifactOpen: false,
        selectedArtifact: null,
        messages: [
          { id: "u1", role: "user", text: "Show calculator" },
          {
            id: "a1",
            role: "assistant",
            text: "```html\n<!doctype html><html><body><h1>Calc</h1></body></html>\n```",
            pending: false,
          },
        ],
      });

      wrap(
        <>
          <Chat />
          <ArtifactSplitPane />
        </>,
      );

      expect(screen.getByTestId("inline-html-iframe")).toBeInTheDocument();
      const openBtns = screen.getAllByRole("button", { name: /Open as artifact/i });
      expect(openBtns.length).toBeGreaterThan(0);

      fireEvent.click(openBtns[0]);
      expect(await screen.findByTestId("artifact-html-iframe")).toBeInTheDocument();
      expect(useStore.getState().selectedArtifact?.id).toMatch(/^ephemeral-/);
    });

    it("Appendix C #10: keeps minimum chat width and overlays ArtifactSplitPane below lg breakpoint", () => {
      useStore.setState({ artifactOpen: true, selectedArtifact: null });
      const { container } = wrap(
        <>
          <Chat />
          <ArtifactSplitPane />
        </>,
      );
      const main = container.querySelector("main");
      expect(main?.className).toContain("sm:min-w-[320px]");
      const pane = screen.getByRole("region", { name: /Workspace/i });
      expect(pane.className).toContain("lg:static");
      expect(pane.className).not.toContain("sm:static");
    });

    it("Appendix C #18: installPlugin retries with from_source: true when prebuilt release asset returns 404", async () => {
      localStorage.removeItem("mono_mock_api");
      const payloads: Array<Record<string, unknown>> = [];
      let callCount = 0;
      vi.stubGlobal("fetch", async (_input: RequestInfo | URL, init?: RequestInit) => {
        callCount += 1;
        payloads.push(JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>);
        if (callCount === 1) {
          return new Response(JSON.stringify({ message: "404 Not Found" }), {
            status: 404,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      });

      try {
        await defaultApiClient.installPlugin({ id: "mono-whatsapp", repo: "AMQStudio/mono-whatsapp" });
        expect(payloads).toEqual([
          { id: "mono-whatsapp", repo: "AMQStudio/mono-whatsapp" },
          { id: "mono-whatsapp", repo: "AMQStudio/mono-whatsapp", from_source: true },
        ]);
      } finally {
        vi.unstubAllGlobals();
        localStorage.setItem("mono_mock_api", "1");
      }
    });

    it("Appendix C #31: isolates active session selection per browser tab via sessionStorage rather than shared localStorage", async () => {
      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
      await useStore.getState().selectSession("web:old", "soul");

      expect(sessionStorage.getItem("mono_active_place")).toBe("web:old");
      expect(sessionStorage.getItem("mono_active_place:soul")).toBe("web:old");
      expect(localStorage.getItem("mono_active_place")).toBeNull();
      expect(localStorage.getItem("mono_active_soul_id")).toBeNull();

      useStore.getState().startDraftSession("soul");
      expect(sessionStorage.getItem("mono_active_draft:soul")).toBe("1");
      expect(sessionStorage.getItem("mono_active_place:soul")).toBeNull();
      expect(localStorage.getItem("mono_active_place")).toBeNull();
    });
  });

  describe("Appendix C #35-#41 & Appendix D #96-#100: Patched kit invariants", () => {
    it("ApprovalModeSelect renders role='menu' with 3 menuitemradio options each having label + non-empty description", async () => {
      wrap(<Chat />);
      fireEvent.click(screen.getByRole("button", { name: /Approval mode/i }));

      const menu = await screen.findByRole("menu", { name: /Approval mode/i });
      const items = within(menu).getAllByRole("menuitemradio");
      expect(items).toHaveLength(3);

      const expectedOptions = [
        { label: "Request", desc: "Asks before risky actions" },
        { label: "Auto", desc: "Safe actions run automatically" },
        { label: "YOLO", desc: "Runs immediately without asking" },
      ];
      items.forEach((item, idx) => {
        expect(item).toHaveTextContent(expectedOptions[idx].label);
        expect(item).toHaveTextContent(expectedOptions[idx].desc);
      });
    });

    it("EffortSelect renders role='menu' dynamically filtered by effortOptionsForModel with non-empty descriptions", async () => {
      expect(effortOptionsForModel({ supports_reasoning: false }, "medium")).toEqual([]);
      expect(
        effortOptionsForModel(
          { supports_reasoning: true, supported_efforts: ["low", "extra_high"] },
          "low",
        ),
      ).toEqual(["low", "xhigh"]);

      wrap(<Chat />);
      fireEvent.click(screen.getByRole("button", { name: /Thinking depth/i }));

      const menu = await screen.findByRole("menu", { name: /Thinking depth/i });
      const items = within(menu).getAllByRole("menuitemradio");
      expect(items).toHaveLength(3);

      const expectedEfforts = [
        { label: "Low", desc: "Quick, concise reasoning" },
        { label: "Medium", desc: "Balanced depth and speed" },
        { label: "High", desc: "Deep analysis for harder problems" },
      ];
      items.forEach((item, idx) => {
        expect(item).toHaveTextContent(expectedEfforts[idx].label);
        expect(item).toHaveTextContent(expectedEfforts[idx].desc);
      });
      expect(within(menu).queryByText(/Maximum reasoning budget/i)).toBeNull();
    });

    it("displaySessionTitle hides raw internal place IDs (web:soul, cli:terminal, tui:main) and preserves topic titles", () => {
      expect(displaySessionTitle({ place: "web:soul", title: "web:soul" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "cli:terminal", title: "cli:terminal" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "tui:main", title: "tui:main" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "web:123", title: "  " }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "web:123", title: "Quarterly launch plan" }, "New chat")).toBe(
        "Quarterly launch plan",
      );
    });

    it("sortSessionsRecentFirst places newest activity first across last_activity_ms and ISO timestamps", () => {
      const sorted = sortSessionsRecentFirst([
        { place: "web:oldest", last_activity_ms: 1000 },
        { place: "web:iso", updated_at: "2026-12-16T10:00:00Z" },
        { place: "web:newest", last_activity_ms: Date.parse("2026-12-16T12:00:00Z") },
      ]);

      expect(sorted.map((s) => s.place)).toEqual(["web:newest", "web:iso", "web:oldest"]);
    });

    it("formatBytes formats B, KiB, MiB, and large GB-scale values deterministically", () => {
      expect(formatBytes(-5)).toBe("0 B");
      expect(formatBytes(Number.NaN)).toBe("0 B");
      expect(formatBytes(0)).toBe("0 B");
      expect(formatBytes(512)).toBe("512 B");
      expect(formatBytes(1536)).toBe("1.5 KiB");
      expect(formatBytes(2 * 1024 * 1024)).toBe("2.0 MiB");
      expect(formatBytes(1024 * 1024 * 1024)).toBe("1024.0 MiB");
    });
  });

  describe("Wave 2 (Post-Hunter Critical Fixes & Owner UX Refinements)", () => {
    it("1. renders single bottom composer-approval-bar (and no top global-approval-banner) for active chat and resolves Approve/Deny", async () => {
      const resolveSpy = vi.spyOn(defaultApiClient, "resolveApproval").mockResolvedValue();
      useStore.setState({
        approvals: [
          {
            id: "ap-cur-1",
            soul_id: "soul",
            soul_name: "Mono",
            places: ["web:recent"],
            action: "system.schedule_manage",
            human_prompt: "Create reminder Evaluasi Mono?",
            status: "pending",
          },
        ],
      });

      wrap(<Chat />);
      expect(screen.queryByTestId("global-approval-banner")).toBeNull();
      const bar = await screen.findByTestId("composer-approval-bar");
      expect(bar).toHaveTextContent("Create reminder Evaluasi Mono?");

      fireEvent.click(within(bar).getByRole("button", { name: /Approve/i }));
      await waitFor(() => expect(resolveSpy).toHaveBeenCalledWith("ap-cur-1", "approved"));
    });

    it("2. renders solid bell for promise alerts, outline bell for scheduled chats, dot only for normal replies, and opens Schedules menu", async () => {
      vi.spyOn(defaultApiClient, "getPromises").mockResolvedValue([
        { id: "frag-1", text: "effect", status: "open" },
        { id: "frag-2", text: "response", status: "open" },
        { id: "pr-real", text: "Weekly summary", due_ms: 1797472800000, status: "open", place: "web:sched" },
      ]);
      vi.spyOn(defaultApiClient, "listJobs").mockResolvedValue([
        {
          id: "job-1",
          label: "Evaluasi Mono",
          prompt: "Ingatkan bahwa ada Evaluasi Mono.",
          place: "web:sched",
          soul_id: "soul",
          cron: "0 9 * * *",
          next_due_ms: 1797472800000,
          status: "active",
        },
      ]);

      useStore.setState({
        sessionsBySoul: {
          soul: [
            { place: "web:recent", soul_id: "soul", title: "Current", last_activity_ms: 5000 },
            { place: "web:sched", soul_id: "soul", title: "Scheduled chat", last_activity_ms: 4000, active_schedule_count: 1 },
            { place: "web:alert", soul_id: "soul", title: "Fired promise", last_activity_ms: 3000, has_promise_alert: true, active_schedule_count: 1 },
            { place: "web:normal", soul_id: "soul", title: "Normal unread", last_activity_ms: 2000, unread_count: 1 },
          ],
        },
        promiseAlertsByPlace: { "web:alert": true },
        unreadPlaces: { "web:normal": 1 },
        jobs: [
          {
            id: "job-1",
            label: "Evaluasi Mono",
            prompt: "Ingatkan bahwa ada Evaluasi Mono.",
            place: "web:sched",
            soul_id: "soul",
            cron: "0 9 * * *",
            next_due_ms: 1797472800000,
            status: "active",
          },
        ],
      });

      const { unmount } = wrap(<Sidebar />);
      expect(screen.getByTestId("session-schedule-bell-outline")).toBeInTheDocument();
      expect(screen.getByTestId("session-schedule-bell-solid")).toBeInTheDocument();
      expect(screen.getAllByTestId("session-unread-dot")).toHaveLength(1);

      fireEvent.click(screen.getByTestId("session-schedule-bell-outline"));
      const menu = await screen.findByTestId("session-schedules-menu");
      expect(menu).toHaveTextContent("Evaluasi Mono");
      expect(menu).toHaveTextContent("0 9 * * *");
      expect(menu).not.toHaveTextContent("1797472800000");
      unmount();

      // RuntimeHub Reminders tab filters out "effect"/"response" fragments and formats numeric epoch ms
      wrap(<RuntimeHub />);
      fireEvent.click(screen.getByRole("tab", { name: /Reminders & tasks/i }));
      const list = await screen.findByTestId("reminders-list");
      expect(list).toHaveTextContent("Evaluasi Mono");
      expect(list).toHaveTextContent("Weekly summary");
      expect(list).not.toHaveTextContent(/\beffect\b/i);
      expect(list).not.toHaveTextContent(/\bresponse\b/i);
      expect(list).not.toHaveTextContent("1797472800000");
    });

    it("3. deduplicates adjacent reasoning chunks and preserves the trace on Stop", async () => {
      let reasoning = "";
      for (const chunk of ["Need", "Need", " web", " web", " search"]) {
        reasoning = appendReasoningChunk(reasoning, chunk);
      }
      expect(reasoning).toBe("Need web search");

      // cancelStream preserves pending trace with Stopped exit_reason and clears isStreaming/pending
      vi.spyOn(defaultApiClient, "cancelChat").mockResolvedValue(undefined);
      useStore.setState({
        isStreaming: true,
        messages: [
          { id: "u1", role: "user", text: "Test stop" },
          { id: "a1", role: "assistant", text: "", reasoning: "Partial reasoning trace", pending: true },
        ],
      });
      await useStore.getState().cancelStream();
      expect(useStore.getState().isStreaming).toBe(false);
      const stoppedMsg = useStore.getState().messages[1];
      expect(stoppedMsg.pending).toBe(false);
      expect(stoppedMsg.exit_reason).toBe("stopped");
      expect(stoppedMsg.reasoning).toBe("Partial reasoning trace");
    });

    it("4. RuntimeHub Usage & cost binds Requests to calls (10) instead of budget.used tokens (72,445)", async () => {
      vi.spyOn(defaultApiClient, "getUsage").mockResolvedValue({
        calls: 10,
        total_tokens: 72445,
        total_cost_usd: 0.0091,
        budget: { used: 72445, limit: 1000000 },
        by_model: [{ model: "meta/muse-ember-1.1", tokens: 72445, cost_usd: 0.0091 }],
      });

      wrap(<RuntimeHub />);
      fireEvent.click(screen.getByRole("tab", { name: /Usage & cost/i }));
      const panel = await screen.findByTestId("usage-panel");
      const reqCard = within(panel).getByText("Requests").closest("div")!;
      const tokCard = within(panel).getByText("Total tokens").closest("div")!;
      expect(reqCard).toHaveTextContent("10");
      expect(reqCard).not.toHaveTextContent("72,445");
      expect(tokCard).toHaveTextContent("72,445");
    });

    it("5. loadSoulsAndSessions hydrates composerEffort from active soul effort (max) instead of staying medium", async () => {
      vi.spyOn(defaultApiClient, "listSouls").mockResolvedValue([
        { id: "soul", name: "Mono", instructions: "", is_default: true, model: "meta/muse-ember-1.1:free", effort: "max" },
      ]);
      vi.spyOn(defaultApiClient, "listSessions").mockResolvedValue([
        { place: "web:recent", soul_id: "soul", title: "Recent", last_activity_ms: 5000 },
      ]);
      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);

      useStore.setState({ composerEffort: "medium", composerEffortTouched: false });
      await useStore.getState().loadSoulsAndSessions();
      expect(useStore.getState().composerEffort).toBe("max");
    });

    it("6. Appendix C #8: renders inline HTML preview and Open in Artifacts button when workspace.write creates cube.html without fenced code block", async () => {
      const htmlCode = "<!doctype html><html><body><canvas id='cube'></canvas></body></html>";
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "Create 3D cube" },
          {
            id: "a1",
            role: "assistant",
            text: "Created cube.html in workspace.",
            pending: false,
            tool_calls: [
              {
                id: "tc-cube",
                name: "workspace.write",
                args: { path: "cube.html", content: htmlCode },
                result: { path: "cube.html", mime: "text/html", size_bytes: htmlCode.length },
                is_error: false,
              },
            ],
          },
        ],
      });

      wrap(<Chat />);
      expect(screen.getByTestId("inline-html-iframe")).toBeInTheDocument();
      expect(screen.getByTestId("inline-artifact-preview-btn")).toBeInTheDocument();
    });
  });

  describe("Wave 2 #40 & #41: Attachment tiles, Share modal, and clean icon feedback toolbar", () => {
    it("renders composer pending attachments as crisp square tiles for images and files with remove/retry controls", () => {
      const imgFile = new File(["img"], "preview.png", { type: "image/png" });
      const pdfFile = new File(["%PDF"], "spec.pdf", { type: "application/pdf" });
      useStore.setState({
        pendingAttachments: [
          { file: imgFile, handle: "att:web:img1", uploading: false, previewUrl: "blob:preview-1" },
          { file: pdfFile, uploading: false, error: "Upload failed" },
        ],
      });

      wrap(<Chat />);
      const container = screen.getByTestId("pending-attachments");
      const tiles = within(container).getAllByTestId("pending-attachment-tile");
      expect(tiles).toHaveLength(2);
      expect(tiles[0].className).toContain("w-24");
      expect(tiles[0].className).toContain("h-24");
      expect(within(tiles[0]).getByRole("img", { name: "preview.png" })).toHaveAttribute("src", "blob:preview-1");
      expect(within(tiles[0]).getByRole("button", { name: "Remove attachment: preview.png" })).toBeInTheDocument();

      expect(tiles[1]).toHaveTextContent("spec.pdf");
      expect(within(tiles[1]).getByRole("button", { name: /Retry/i })).toBeInTheDocument();
      expect(within(tiles[1]).getByRole("button", { name: "Remove attachment: spec.pdf" })).toBeInTheDocument();
    });

    it("renders sent user attachments as square image thumbnails and horizontal file cards with human-readable type subtitles", () => {
      useStore.setState({
        messages: [
          {
            id: "u1",
            role: "user",
            text: "Check these attachments",
            attachments: [
              { handle: "att:web:photo", filename: "shot.png", mime_type: "image/png", size_bytes: 1200, kind: "image" },
              { handle: "att:web:doc", filename: "architecture.pdf", mime_type: "application/pdf", size_bytes: 4096, kind: "file" },
              { handle: "att:web:code", filename: "main.tsx", mime_type: "text/plain", size_bytes: 512, kind: "file" },
            ],
          },
          { id: "a1", role: "assistant", text: "Reviewed both files.", pending: false },
        ],
      });

      wrap(<Chat />);
      const img = screen.getByTestId("user-attachment-image");
      expect(img.className).toContain("size-24");

      const files = screen.getAllByTestId("user-attachment-file");
      expect(files).toHaveLength(2);
      expect(files[0]).toHaveTextContent("architecture.pdf");
      expect(files[0]).toHaveTextContent("PDF");
      expect(files[1]).toHaveTextContent("main.tsx");
      expect(files[1]).toHaveTextContent("Code");
    });

    it("hides Share controls in standalone mode and renders SaaS Share Modal with scope toggle, Copy link, and social buttons when onShare is provided", async () => {
      const writeText = vi.fn().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
      const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
      const onShare = vi.fn().mockImplementation(async (req: { scope: string }) => ({
        url: `https://app.mono.test/s/${req.scope}-123`,
      }));

      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "Hello Mono" },
          { id: "a1", role: "assistant", text: "Hi there!", pending: false },
        ],
      });

      const standalone = wrap(<Chat />);
      expect(within(screen.getByTestId("user-message-actions")).queryByRole("button", { name: /share/i })).toBeNull();
      expect(screen.queryByTestId("message-share-btn")).toBeNull();
      standalone.unmount();

      wrap(<Chat onShare={onShare} />);
      expect(within(screen.getByTestId("user-message-actions")).getByTestId("user-share-btn")).toBeInTheDocument();

      const shareBtn = screen.getByTestId("message-share-btn");
      fireEvent.click(shareBtn);

      const modal = await screen.findByTestId("share-chat-modal");
      expect(within(modal).getByTestId("share-privacy-caption")).toHaveTextContent(
        "Share a public link to this message — Anyone with this link can access it",
      );

      fireEvent.click(within(modal).getByRole("button", { name: /Copy link/i }));
      await waitFor(() => expect(onShare).toHaveBeenCalledWith(expect.objectContaining({ scope: "message" })));
      await waitFor(() => expect(writeText).toHaveBeenCalledWith("https://app.mono.test/s/message-123"));

      fireEvent.click(within(modal).getByRole("button", { name: /Entire conversation/i }));
      expect(within(modal).getByTestId("share-privacy-caption")).toHaveTextContent(
        "Share a public link to this conversation — Anyone with this link can access messages up to this point. Memory sources won't be shared with viewers.",
      );

      fireEvent.click(within(modal).getByRole("button", { name: /Share on WhatsApp/i }));
      await waitFor(() => expect(onShare).toHaveBeenCalledWith(expect.objectContaining({ scope: "conversation" })));
      await waitFor(() =>
        expect(openSpy).toHaveBeenCalledWith(
          expect.stringContaining("https://wa.me/?text="),
          "_blank",
          "noopener,noreferrer",
        ),
      );

      fireEvent.click(within(modal).getByRole("button", { name: /Share on Facebook/i }));
      await waitFor(() =>
        expect(openSpy).toHaveBeenCalledWith(
          expect.stringContaining("https://www.facebook.com/sharer/sharer.php?u="),
          "_blank",
          "noopener,noreferrer",
        ),
      );

      fireEvent.click(within(modal).getByRole("button", { name: /Share on Telegram/i }));
      await waitFor(() =>
        expect(openSpy).toHaveBeenCalledWith(
          expect.stringContaining("https://t.me/share/url?url="),
          "_blank",
          "noopener,noreferrer",
        ),
      );
    });

    it("renders icon-only Helpful / Not helpful buttons on assistant message toolbar without noisy A/B text", () => {
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "Summarize" },
          { id: "a1", role: "assistant", text: "Done.", pending: false },
        ],
      });

      wrap(<Chat />);
      const up = screen.getByTestId("feedback-a");
      const down = screen.getByTestId("feedback-b");
      expect(up).toHaveAttribute("aria-label", "Helpful");
      expect(down).toHaveAttribute("aria-label", "Not helpful");
      expect(up.textContent?.trim()).toBe("");
      expect(down.textContent?.trim()).toBe("");
    });
  });

  describe("Tahap 2 #43 & #44: Full-page Settings, Plugins|Skills directory, Space filters, Chat|Work, Pinned chats, Starter prompts, and Touch attach", () => {
    it("renders Full-Page Categorized Settings overlay with Back to app, grouped nav rail, and hides Providers/Runtime in managed mode", () => {
      useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "appearance", deploymentMode: "managed" });
      wrap(<ScopedSettings deploymentMode="managed" />);

      const page = screen.getByTestId("fullpage-settings");
      expect(page.className).toContain("fixed inset-0");
      expect(within(page).getByRole("tab", { name: /^Appearance$/i })).toBeInTheDocument();
      expect(within(page).getByRole("tab", { name: /^Connectors$/i })).toBeInTheDocument();
      expect(within(page).queryByRole("tab", { name: /AI Providers/i })).toBeNull();
      expect(within(page).queryByRole("tab", { name: /System & Status/i })).toBeNull();

      fireEvent.click(within(page).getByRole("button", { name: /Back to app/i }));
      expect(useStore.getState().settingsOpen).toBe(false);
    });

    it("renders Full-Page Plugins | Skills directory with search, tabs, Add dropdown, and 2-column grid actions", async () => {
      const testPlugins = [
        {
          id: "plugin-workspace",
          name: "Workspace",
          status: "running" as const,
          enabled: true,
          capabilities: ["file_management", "artifact_preview"],
        },
      ];
      vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue(testPlugins);
      const installSpy = vi.spyOn(defaultApiClient, "installPlugin").mockResolvedValue(undefined);
      useStore.setState({
        pluginsDirectoryOpen: true,
        plugins: testPlugins,
        marketplace: [
          { id: "mono-telegram", name: "Telegram", description: "Telegram chat channel", repo: "AMQStudio/mono-telegram", installed: false },
        ],
      });

      wrap(<PluginsDirectoryPage />);
      const dir = screen.getByTestId("plugins-directory-page");
      expect(within(dir).getByTestId("directory-card-plugin-workspace")).toBeInTheDocument();
      expect(within(dir).getByTestId("directory-card-mono-telegram")).toBeInTheDocument();

      fireEvent.click(within(dir).getByRole("button", { name: /Install Telegram/i }));
      await waitFor(() => expect(installSpy).toHaveBeenCalledWith(expect.objectContaining({ id: "mono-telegram" })));

      fireEvent.click(within(dir).getByRole("tab", { name: /^Skills$/i }));
      expect(within(dir).getByTestId("skill-card-plugin-workspace:file_management")).toBeInTheDocument();

      fireEvent.click(within(dir).getByRole("tab", { name: /^Plugins$/i }));
      fireEvent.click(within(dir).getByTestId("plugins-add-menu-btn"));
      expect(within(dir).getByTestId("plugins-add-menu")).toBeInTheDocument();

      fireEvent.click(within(dir).getByRole("button", { name: /Back to app/i }));
      expect(useStore.getState().pluginsDirectoryOpen).toBe(false);
    });

    it("ArtifactSplitPane supports Space type filters, Grid/List view toggle, and mobile touch Attach to prompt button", async () => {
      vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({
        artifacts: [
          { id: "art-doc", title: "Notes.md", kind: "markdown", content: "# Doc", current_version: 1, pinned: false, origin: "manual" },
          { id: "art-html", title: "Cube.html", kind: "html", content: "<html></html>", current_version: 1, pinned: false, origin: "auto" },
        ],
        workspacePluginEnabled: true,
      });
      useStore.setState({
        artifactOpen: true,
        selectedArtifact: null,
        pendingArtifactRefs: [],
        artifacts: [
          { id: "art-doc", title: "Notes.md", kind: "markdown", content: "# Doc", current_version: 1, pinned: false, origin: "manual" },
          { id: "art-html", title: "Cube.html", kind: "html", content: "<html></html>", current_version: 1, pinned: false, origin: "auto" },
        ],
      });

      wrap(<ArtifactSplitPane />);
      const pane = await screen.findByTestId("workspace-artifacts-pane");
      expect(within(pane).getByTestId("artifact-row-art-doc")).toBeInTheDocument();
      expect(within(pane).getByTestId("artifact-row-art-html")).toBeInTheDocument();

      // Type filter pill
      fireEvent.click(within(pane).getByRole("button", { name: /^Docs$/i }));
      expect(within(pane).getByTestId("artifact-row-art-doc")).toBeInTheDocument();
      expect(within(pane).queryByTestId("artifact-row-art-html")).toBeNull();

      // Back to All & toggle Grid view
      fireEvent.click(within(pane).getByRole("button", { name: /^All$/i }));
      const viewToggle = within(pane).getByTestId("space-view-toggle");
      fireEvent.click(viewToggle);
      expect(within(pane).getAllByTestId("artifact-collection")[0].className).toContain("grid-cols-1");

      // Mobile touch alternative to drag-and-drop
      fireEvent.click(within(pane).getByRole("button", { name: /Attach to prompt: Notes\.md/i }));
      expect(useStore.getState().pendingArtifactRefs).toEqual([{ id: "art-doc", title: "Notes.md", kind: "markdown" }]);
    });

    it("ChatCanvas hides redundant Chat | Work switcher, keeps panel picker, and starter prompts fill composer draft without auto-sending", async () => {
      const sendSpy = vi.fn().mockResolvedValue(undefined);
      useStore.setState({
        messages: [],
        artifactOpen: false,
        sendMessage: sendSpy,
      });

      wrap(<Chat />);
      expect(screen.queryByTestId("mode-switcher")).toBeNull();
      expect(screen.getByTestId("panel-picker-button")).toBeInTheDocument();

      const starters = screen.getByTestId("empty-starter-prompts");
      const buttons = within(starters).getAllByRole("button");
      expect(buttons).toHaveLength(4);
      expect(buttons[0]).toHaveTextContent(/Create an interactive architecture diagram/i);
      expect(buttons[1]).toHaveTextContent(/Remind me every weekday at 9am/i);

      fireEvent.click(buttons[0]);
      const composer = screen.getByRole("textbox") as HTMLTextAreaElement;
      await waitFor(() => expect(composer.value).toBe("Create an interactive architecture diagram in Workspace"));
      expect(sendSpy).not.toHaveBeenCalled();
    });

    it("Sidebar sorts each bot's sessions by priority (promise alert -> schedule -> pinned -> recent), clears fired alert on open, and persists pins", async () => {
      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listArtifacts").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listJobs").mockResolvedValue([]);
      useStore.setState({
        pinnedPlaces: {},
        souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
        sessionsBySoul: {
          soul: [
            { place: "web:soul-normal", soul_id: "soul", title: "Normal Recent", last_activity_ms: 5000 },
            { place: "web:soul-pin", soul_id: "soul", title: "Pinned Plan", last_activity_ms: 1000 },
            { place: "web:soul-sched", soul_id: "soul", title: "Scheduled Sync", last_activity_ms: 2000, active_schedule_count: 1 },
            { place: "web:soul-alert", soul_id: "soul", title: "Fired Alert", last_activity_ms: 500, has_promise_alert: true },
          ],
        },
        promiseAlertsByPlace: { "web:soul-alert": true },
        activeSoulId: "soul",
        activePlace: "web:soul-normal",
      });

      wrap(<Sidebar />);
      fireEvent.click(screen.getByRole("button", { name: "More actions: Pinned Plan" }));
      fireEvent.click(await screen.findByRole("menuitem", { name: "Pin chat: Pinned Plan" }));

      expect(JSON.parse(localStorage.getItem("mono_pinned_places") || "{}")).toEqual({
        soul: ["web:soul-pin"],
      });
      const pinRow = await screen.findByTestId("session-row-web:soul-pin");
      expect(within(pinRow).getByTestId("session-pin-badge")).toBeInTheDocument();

      const rows = Array.from(document.querySelectorAll<HTMLElement>("[data-testid^='session-row-']"));
      expect(rows.map((r) => r.getAttribute("data-testid"))).toEqual([
        "session-row-web:soul-alert",
        "session-row-web:soul-sched",
        "session-row-web:soul-pin",
        "session-row-web:soul-normal",
      ]);

      // Opening fired-alert chat clears its has_promise_alert state
      fireEvent.click(within(rows[0]).getByText("Fired Alert"));
      await waitFor(() => {
        const updated = (useStore.getState().sessionsBySoul.soul ?? []).find((s) => s.place === "web:soul-alert");
        expect(updated?.has_promise_alert).toBe(false);
      });
      expect(within(rows[0]).queryByTestId("session-schedule-bell-solid")).toBeNull();

      // Unpin persists clean localStorage
      fireEvent.click(screen.getByRole("button", { name: "More actions: Pinned Plan" }));
      fireEvent.click(await screen.findByRole("menuitem", { name: "Unpin chat: Pinned Plan" }));
      expect(within(screen.getByTestId("session-row-web:soul-pin")).queryByTestId("session-pin-badge")).toBeNull();
    });
  });

  describe("Wave 3A #56: Turn closure on awaiting_approval, chat.send_media inline/artifact, and BUG-01..BUG-17", () => {
    it("keeps the stream open at requires_action(approval); approval resumes the same stream with no second request", async () => {
      let release: () => void = () => undefined;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      const streamChat = vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
        yield* frames("turn-appr", [
          ev.status("running"),
          ev.speech("s1", "Please approve running the report script.", "opening"),
          ev.tool("t1", "workspace.run", "awaiting_approval"),
          ev.approval("t1", "pending"),
          ev.status("requires_action", "approval"),
        ]);
        await gate;
        yield* frames("turn-appr", [
          ev.approval("t1", "approved"),
          ev.status("running"),
          ev.tool("t1", "workspace.run", "completed"),
          ev.speech("s2", "Script finished cleanly."),
          ev.status("completed"),
        ], 6);
      });
      vi.spyOn(defaultApiClient, "listApprovals").mockResolvedValue([
        { id: "t1", soul_id: "soul", places: ["web:soul"], action: "workspace.run", human_prompt: "Run report script?", status: "pending" },
      ]);
      vi.spyOn(defaultApiClient, "resolveApproval").mockResolvedValue({ turn_id: "turn-appr", place: "web:soul" });
      const getActive = vi.spyOn(defaultApiClient, "getActiveTurns").mockResolvedValue([]);
      const streamTurn = vi.spyOn(defaultApiClient, "streamTurn");

      useStore.setState({ messages: [], activePlace: "web:soul", activeSoulId: "soul" });
      const send = useStore.getState().sendMessage("Run report");
      await waitFor(() => expect(useStore.getState().messages.at(-1)?.status).toBe("requires_action"));
      const awaitingMsg = useStore.getState().messages.at(-1);
      expect(awaitingMsg?.pending).toBe(false);
      expect(awaitingMsg?.exit_reason).toBe("awaiting_approval");
      expect(useStore.getState().isStreaming).toBe(false);

      await act(async () => {
        await useStore.getState().resolveApproval("t1", "approved");
      });
      release();
      await send;
      expect(useStore.getState().messages.at(-1)?.text).toContain("Script finished cleanly.");
      expect(streamChat).toHaveBeenCalledTimes(1);
      expect(streamTurn).not.toHaveBeenCalled();
      expect(getActive).not.toHaveBeenCalled();
    });

    it("renders chat.send_media audio/video/inline-HTML (sandboxed without allow-same-origin) and caps active inline HTML iframes to 4", () => {
      const htmlWidgets = [1, 2, 3, 4, 5].map((n) => ({
        id: `m-${n}`,
        role: "assistant" as const,
        text: `Widget ${n}`,
        pending: false,
        media: [
          {
            id: `html-${n}`,
            kind: "interactive_html" as const,
            title: `Widget ${n}`,
            filename: `widget-${n}.html`,
            content: `<!doctype html><html><body><div>W${n}</div></body></html>`,
            presentation: "inline" as const,
          },
        ],
      }));
      useStore.setState({
        messages: [
          ...htmlWidgets,
          {
            id: "m-av",
            role: "assistant",
            text: "Media ready.",
            pending: false,
            media: [
              {
                id: "aud-1",
                kind: "audio",
                filename: "voice.mp3",
                mime_type: "audio/mpeg",
                handle: "att:web:aud1",
                presentation: "inline",
              },
              {
                id: "vid-1",
                kind: "video",
                filename: "clip.mp4",
                mime_type: "video/mp4",
                handle: "att:web:vid1",
                presentation: "inline",
              },
              {
                id: "doc-1",
                kind: "document",
                filename: "report.pdf",
                mime_type: "application/pdf",
                path: "reports/report.pdf",
                presentation: "artifact",
              },
            ],
          },
        ],
      });

      const { container } = wrap(<Chat />);
      const activeIframes = container.querySelectorAll('iframe[data-testid="inline-html-iframe"]');
      expect(activeIframes).toHaveLength(4);
      activeIframes.forEach((f) => {
        expect(f.getAttribute("sandbox")).toBe("allow-scripts");
        expect(f.getAttribute("sandbox")).not.toContain("allow-same-origin");
      });

      const placeholder = screen.getByTestId("inline-html-deferred-placeholder");
      expect(placeholder).toBeInTheDocument();
      fireEvent.click(within(placeholder).getByRole("button", { name: /Click to activate preview/i }));
      expect(container.querySelectorAll('iframe[data-testid="inline-html-iframe"]')).toHaveLength(5);

      expect(container.querySelector("audio")).toHaveAttribute("controls");
      expect(container.querySelector("video")).toHaveAttribute("controls");
      expect(screen.getByTestId("media-artifact-card")).toHaveTextContent("report.pdf");
    });

    it("a delivered media tool refreshes the workspace without auto-opening a preview; historical reload never opens one", async () => {
      vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
        yield* completedTurn("turn-media", [
          ev.tool("m1", "chat.send_media", "completed"),
          ev.media(1, [{ kind: "document", filename: "deck.pptx", path: "out/deck.pptx", presentation: "artifact" }]),
        ]);
      });
      useStore.setState({ messages: [], activePlace: "web:soul", activeSoulId: "soul", previewWorkspaceFile: null, artifactOpen: false });
      const before = useStore.getState().workspaceMutationSeq;
      await useStore.getState().sendMessage("Build deck");
      expect(useStore.getState().workspaceMutationSeq).toBeGreaterThan(before);
      expect(useStore.getState().messages.at(-1)?.media?.[0]?.filename).toBe("deck.pptx");
      expect(useStore.getState().previewWorkspaceFile).toBeNull();

      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValueOnce([
        { id: "hist-1", role: "assistant", text: "Old deck", media: [{ kind: "document", filename: "old.pptx", path: "out/old.pptx", presentation: "artifact" }] },
      ]);
      useStore.setState({ previewWorkspaceFile: null, artifactOpen: false, activePlace: "web:other" });
      await useStore.getState().selectSession("web:hist", "soul");
      expect(useStore.getState().previewWorkspaceFile).toBeNull();
    });

    it("BUG-01: preserves full effort ladder (off..max) and hydrates composerEffort='max' from config without being blocked by auto-clamp", async () => {
      vi.spyOn(defaultApiClient, "listSouls").mockResolvedValue([
        { id: "soul", name: "Mono", instructions: "", is_default: true },
      ]);
      vi.spyOn(defaultApiClient, "listSessions").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "getConfig").mockResolvedValue({
        model: { model: "openai/o3", reasoning_effort: "max" },
      });
      useStore.setState({
        composerEffort: "medium",
        composerEffortTouched: false,
        providers: [
          {
            id: "openai",
            name: "OpenAI",
            configured: true,
            enabled: true,
            current: true,
            current_model: "openai/o3",
            models: [
              {
                id: "openai/o3",
                name: "o3",
                supports_reasoning: true,
                supported_efforts: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
              },
            ],
          },
        ],
      });

      await useStore.getState().loadSoulsAndSessions();
      await waitFor(() => expect(useStore.getState().composerEffort).toBe("max"));

      wrap(<Chat />);
      fireEvent.click(screen.getByRole("button", { name: /Thinking depth/i }));
      const menu = await screen.findByRole("menu", { name: /Thinking depth/i });
      expect(within(menu).getAllByRole("menuitemradio")).toHaveLength(7);
      expect(within(menu).getByRole("menuitemradio", { name: /^Max/i })).toHaveAttribute("aria-checked", "true");
    });

    it("BUG-04: surfaces visible error toast when plugin enable/install fails with 500", async () => {
      vi.spyOn(defaultApiClient, "pluginAction").mockRejectedValueOnce(new Error("Plugin error (500)"));
      useStore.setState({
        deploymentMode: "managed",
        toasts: [],
        plugins: [{ id: "plugin-web", name: "Web Search", status: "stopped", enabled: false }],
      });

      wrap(<Chat />);
      fireEvent.click(screen.getByRole("button", { name: /^Add$/i }));
      const pop = await screen.findByTestId("composer-plus-menu");
      fireEvent.click(within(pop).getByRole("menuitemcheckbox", { name: /Web Search/i }));
      await waitFor(() => expect(useStore.getState().toasts.some((x) => x.kind === "err" && x.text.includes("500"))).toBe(true));
    });

    it("BUG-05: inline chat rename is strictly ID-scoped per (soulId, place) and never edits sibling New chat rows", async () => {
      const renameSpy = vi.spyOn(defaultApiClient, "renameSession").mockResolvedValue(undefined);
      useStore.setState({
        souls: [
          { id: "s1", name: "Bot One", instructions: "", is_default: true },
          { id: "s2", name: "Bot Two", instructions: "", is_default: false },
        ],
        sessionsBySoul: {
          s1: [{ place: "web:shared", soul_id: "s1", title: "New chat", last_activity_ms: 2000 }],
          s2: [{ place: "web:shared", soul_id: "s2", title: "New chat", last_activity_ms: 1000 }],
        },
        activeSoulId: "s1",
        activePlace: "web:shared",
      });

      wrap(<Sidebar />);
      const actionButtons = screen.getAllByRole("button", { name: "More actions: Untitled" });
      expect(actionButtons).toHaveLength(2);
      fireEvent.click(actionButtons[0]);
      fireEvent.click(await screen.findByRole("menuitem", { name: "Rename chat: Untitled" }));

      const renameInputs = screen.getAllByLabelText("Rename chat");
      expect(renameInputs).toHaveLength(1);
      fireEvent.change(renameInputs[0], { target: { value: "Bot One Topic" } });
      fireEvent.submit(renameInputs[0].closest("form") as HTMLFormElement);

      await waitFor(() => expect(renameSpy).toHaveBeenCalledWith("web:shared", "Bot One Topic", "s1"));
      expect(useStore.getState().sessionsBySoul.s1[0].title).toBe("Bot One Topic");
      expect(useStore.getState().sessionsBySoul.s2[0].title).toBe("New chat");
    });

    it("BUG-06 & BUG-07: live SSE updates sidebar promise bell and refreshes new bots without reload", async () => {
      let emitGlobal: ((ev: Record<string, unknown>) => void) | null = null;
      vi.spyOn(defaultApiClient, "subscribeEvents").mockImplementation((cb) => {
        emitGlobal = cb as (ev: Record<string, unknown>) => void;
        return () => undefined;
      });
      const soulsSpy = vi
        .spyOn(defaultApiClient, "listSouls")
        .mockResolvedValueOnce([{ id: "soul", name: "Mono", instructions: "", is_default: true }])
        .mockResolvedValueOnce([
          { id: "soul", name: "Mono", instructions: "", is_default: true },
          { id: "riset", name: "RisetBot", instructions: "", is_default: false },
        ]);
      vi.spyOn(defaultApiClient, "listSessions").mockResolvedValue([
        { place: "web:soul-1", soul_id: "soul", title: "Morning Briefing", last_activity_ms: 1000 },
      ]);
      vi.spyOn(defaultApiClient, "getAuthState").mockResolvedValue({ registered: true, authenticated: true });
      vi.spyOn(defaultApiClient, "getStatus").mockResolvedValue({
        version: "0.1",
        gateway_online: true,
        needs_setup: false,
        csrf_token: "",
        default_soul_id: "soul",
        pending_approvals: 0,
      });

      await useStore.getState().init();
      wrap(<Sidebar />);

      expect(screen.queryByTestId("session-schedule-bell-solid")).toBeNull();
      act(() => {
        emitGlobal?.({ type: "promise_alert", place: "web:soul-1" });
      });
      expect(await screen.findByTestId("session-schedule-bell-solid")).toBeInTheDocument();

      act(() => {
        emitGlobal?.({ type: "soul_created", soul_id: "riset" });
      });
      expect(await screen.findByText("RisetBot")).toBeInTheDocument();
      expect(soulsSpy).toHaveBeenCalledTimes(2);
    });

    it("BUG-09: sent attachment card renders original filename and encoded /api/attachments URL", () => {
      useStore.setState({
        messages: [
          {
            id: "u1",
            role: "user",
            text: "Read this",
            attachments: [
              { handle: "att:per_owner:xyz", filename: "catatan.txt", mime_type: "text/plain", size_bytes: 120, kind: "file" },
            ],
          },
        ],
      });

      wrap(<Chat />);
      const fileCard = screen.getByTestId("user-attachment-file");
      expect(fileCard).toHaveTextContent("catatan.txt");
      expect(fileCard).not.toHaveTextContent("att:per_owner:xyz");
      expect(fileCard).toHaveAttribute("href", "/api/attachments/att%3Aper_owner%3Axyz");
    });

    it("BUG-10: evaluates basic Excel formulas (SUM, AVERAGE, COUNT, MIN, MAX, arithmetic) when cached value is blank", () => {
      const rows = [
        ["Item", "Price"],
        ["A", "10"],
        ["B", "20"],
        ["C", "30"],
      ];
      const getCell = (r: number, c: number) => rows[r]?.[c] ?? "";
      expect(evaluateFormulaExpression("=SUM(B2:B4)", getCell)).toBe(60);
      expect(evaluateFormulaExpression("=AVERAGE(B2:B4)", getCell)).toBe(20);
      expect(evaluateFormulaExpression("=COUNT(B2:B4)", getCell)).toBe(3);
      expect(evaluateFormulaExpression("=MIN(B2:B4)", getCell)).toBe(10);
      expect(evaluateFormulaExpression("=MAX(B2:B4)", getCell)).toBe(30);
      expect(evaluateFormulaExpression("=B2*2 + B3", getCell)).toBe(40);
    });

    it("BUG-11: auto-refreshes WorkspaceFilesPanel when workspaceMutationSeq increments", async () => {
      const listSpy = vi
        .spyOn(defaultApiClient, "workspaceListDir")
        .mockResolvedValueOnce({ path: "", entries: [] })
        .mockResolvedValueOnce({ path: "", entries: [{ name: "out.mp3", path: "out.mp3", kind: "file", size_bytes: 512 }] });

      useStore.setState({ workspaceMutationSeq: 0 });
      wrap(<WorkspaceFilesPanel workspacePluginId="plugin-workspace" />);
      await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(1));

      act(() => {
        useStore.setState((s) => ({ workspaceMutationSeq: s.workspaceMutationSeq + 1 }));
      });
      expect(await screen.findByText("out.mp3")).toBeInTheDocument();
      expect(listSpy).toHaveBeenCalledTimes(2);
    });

    it("BUG-17 & Retry: + New chat stays lazy draft until first send, and Retry on error preserves attachments", async () => {
      const createSpy = vi.spyOn(defaultApiClient, "createSession").mockResolvedValue({
        place: "web:soul-new",
        soul_id: "soul",
        title: "New chat",
      });
      const streamSpy = vi
        .spyOn(defaultApiClient, "streamChat")
        .mockImplementationOnce(async function* () {
          yield* completedTurn("turn-fail", [ev.notice("Upstream error")], "failed", { code: "provider_timeout", message: "Upstream error" });
        })
        .mockImplementationOnce(async function* () {
          yield* completedTurn("turn-ok", [ev.speech("s", "Recovered answer")]);
        });

      wrap(<Sidebar />);
      fireEvent.click(screen.getByRole("button", { name: /^New chat with this assistant/i }));
      expect(createSpy).not.toHaveBeenCalled();

      useStore.setState({
        pendingAttachments: [
          {
            file: new File(["x"], "brief.txt", { type: "text/plain" }),
            handle: "att:web:brief",
            attachment: { handle: "att:web:brief", filename: "brief.txt", mime_type: "text/plain", size_bytes: 1, kind: "file" },
          },
        ],
      });
      await useStore.getState().sendMessage("Analyze brief");
      expect(createSpy).toHaveBeenCalledTimes(1);

      wrap(<Chat />);
      const alert = await screen.findByTestId("chat-inline-error");
      fireEvent.click(within(alert).getByRole("button", { name: /^Retry$/i }));
      await waitFor(() => expect(streamSpy).toHaveBeenCalledTimes(2));
      expect(streamSpy.mock.calls[1][1].attachments).toEqual(["att:web:brief"]);
    });
  });

  describe("Wave 3B #64: Unified Skills UI, Fork/Share, Saved/Auto Artifacts + BUG-12, Resizable Panel, Notifications & Polish", () => {
    it("renders Custom SKILL.md CRUD + On/Off toggle and Learned SkillBook Promote to SKILL.md in Skills tab", async () => {
      const listSkillsSpy = vi.spyOn(defaultApiClient, "listSkills").mockResolvedValue({
        custom_skills: [
          {
            slug: "weekly-digest",
            name: "Weekly Digest",
            description: "Summarize key weekly metrics",
            tags: ["report"],
            content: "# Weekly Digest\n- Step 1",
            enabled: true,
            source: "custom",
          },
        ],
        plugin_skills: [
          {
            slug: "docx",
            name: "docx",
            description: "Build Word documents cleanly",
            tags: ["office"],
            content: "# DOCX Skill\nUse pandoc or python-docx.",
            enabled: true,
            source: "plugin",
            plugin_id: "mono-workspace",
          },
        ],
        learned_skills: [
          {
            id: "learned-fix-csv",
            title: "Normalize CSV headers",
            summary: "Trim whitespace before parsing columns",
            source: "learned",
            lifecycle: "Active",
            success_count: 4,
            success_rate: 0.9,
          },
        ],
      });
      const createSkillSpy = vi.spyOn(defaultApiClient, "createSkill").mockResolvedValue({
        slug: "code-audit",
        name: "Code Audit",
        description: "Check modularity",
        tags: ["qa"],
        content: "# Code Audit",
        enabled: true,
      });
      const updateSkillSpy = vi.spyOn(defaultApiClient, "updateSkill").mockResolvedValue({
        slug: "weekly-digest",
        name: "Weekly Digest",
        description: "Summarize key weekly metrics",
        tags: ["report"],
        content: "# Weekly Digest\n- Step 1",
        enabled: false,
      });
      const deleteSkillSpy = vi.spyOn(defaultApiClient, "deleteSkill").mockResolvedValue(undefined);
      const promoteSpy = vi.spyOn(defaultApiClient, "promoteLearnedSkill").mockResolvedValue({
        slug: "normalize-csv-headers",
        name: "Normalize CSV headers",
        description: "Trim whitespace before parsing columns",
        tags: [],
        content: "# Normalize CSV headers",
        enabled: true,
      });

      useStore.setState({
        pluginsDirectoryOpen: true,
        plugins: [
          {
            id: "plugin-workspace",
            name: "Workspace",
            status: "running",
            enabled: true,
            capabilities: ["file_management"],
          },
        ],
      });

      wrap(<PluginsDirectoryPage />);
      const dir = screen.getByTestId("plugins-directory-page");
      fireEvent.click(within(dir).getByRole("tab", { name: /^Skills$/i }));

      await waitFor(() => expect(listSkillsSpy).toHaveBeenCalled());
      const customCard = await screen.findByTestId("custom-skill-weekly-digest");
      expect(customCard).toBeInTheDocument();
      const learnedCard = screen.getByTestId("learned-skill-learned-fix-csv");
      expect(learnedCard).toBeInTheDocument();
      expect(within(learnedCard).getByText("Active")).toBeInTheDocument();

      // Verify Bundled / Plugin Skills source: plugin_id badge, View SKILL.md, toggle, and Duplicate & customize
      const pluginCard = await screen.findByTestId("plugin-skill-docx");
      expect(within(pluginCard).getByTestId("plugin-skill-badge")).toHaveTextContent("mono-workspace");
      fireEvent.click(within(pluginCard).getByRole("button", { name: /View SKILL\.md: docx/i }));
      const viewModal = await screen.findByTestId("skill-view-modal");
      expect(viewModal).toHaveTextContent(/Use pandoc or python-docx/i);
      fireEvent.click(within(viewModal).getByRole("button", { name: /Duplicate & customize/i }));
      expect(screen.getByTestId("skill-editor-modal")).toBeInTheDocument();
      expect((within(screen.getByTestId("skill-editor-modal")).getByLabelText(/Skill name/i) as HTMLInputElement).value).toBe("docx (Custom)");
      fireEvent.click(within(screen.getByTestId("skill-editor-modal")).getByRole("button", { name: /^Cancel$/i }));
      fireEvent.click(within(pluginCard).getByRole("switch", { name: "docx" }));
      await waitFor(() => expect(updateSkillSpy).toHaveBeenCalledWith("docx", { enabled: false }));

      // Toggle On/Off switch on Custom SKILL.md
      fireEvent.click(within(customCard).getByRole("switch", { name: "Weekly Digest" }));
      await waitFor(() => expect(updateSkillSpy).toHaveBeenCalledWith("weekly-digest", { enabled: false }));

      // Create new SKILL.md via modal
      fireEvent.click(screen.getByTestId("new-skill-btn"));
      const modal = screen.getByTestId("skill-editor-modal");
      fireEvent.change(within(modal).getByLabelText(/Skill name/i), { target: { value: "Code Audit" } });
      fireEvent.change(within(modal).getByLabelText(/Description/i), { target: { value: "Check modularity" } });
      fireEvent.change(within(modal).getByLabelText(/Tags/i), { target: { value: "qa" } });
      fireEvent.change(within(modal).getByLabelText(/SOP \/ Instructions/i), { target: { value: "# Code Audit" } });
      fireEvent.click(within(modal).getByRole("button", { name: /^Save$/i }));
      await waitFor(() =>
        expect(createSkillSpy).toHaveBeenCalledWith(
          expect.objectContaining({ name: "Code Audit", description: "Check modularity", tags: ["qa"] }),
        ),
      );

      // Promote Learned Skill to SKILL.md
      fireEvent.click(within(learnedCard).getByRole("button", { name: /Promote to SKILL\.md/i }));
      await waitFor(() => expect(promoteSpy).toHaveBeenCalledWith("learned-fix-csv"));
      expect(await screen.findByTestId("custom-skill-normalize-csv-headers")).toBeInTheDocument();

      // Delete custom skill
      fireEvent.click(within(customCard).getByRole("button", { name: "Remove: Weekly Digest" }));
      await waitFor(() => expect(deleteSkillSpy).toHaveBeenCalledWith("weekly-digest"));
    });

    it("supports Fork chat & SaaS-gated Share chat in Sidebar, and Share/Fork actions on user & assistant messages with <640px overflow", async () => {
      const forkSpy = vi.spyOn(defaultApiClient, "forkSession").mockResolvedValue({
        place: "web:soul-fork-1",
        soul_id: "soul",
        title: "Main Plan (Fork)",
        last_activity_ms: 9999,
      });
      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listArtifacts").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listJobs").mockResolvedValue([]);
      const shareHandler = vi.fn().mockResolvedValue({ url: "https://mono.example/s/1" });

      useStore.setState({
        souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
        sessionsBySoul: {
          soul: [{ place: "web:soul-1", soul_id: "soul", title: "Main Plan", last_activity_ms: 2000 }],
        },
        activeSoulId: "soul",
        activePlace: "web:soul-1",
        messages: [
          { id: "m-u1", role: "user", text: "Draft launch checklist", created_at: "2026-01-01T00:00:00Z" },
          { id: "m-a1", role: "assistant", text: "Here is the checklist.", created_at: "2026-01-01T00:00:05Z" },
        ],
      });

      // Sidebar without canShare hides Share chat, shows Fork chat
      const firstSidebar = wrap(<Sidebar />);
      fireEvent.click(screen.getByRole("button", { name: "More actions: Main Plan" }));
      expect(screen.queryByRole("menuitem", { name: /Share chat/i })).toBeNull();
      fireEvent.click(screen.getByRole("menuitem", { name: "Fork chat: Main Plan" }));
      await waitFor(() => expect(forkSpy).toHaveBeenCalledWith("web:soul-1", { soul_id: "soul" }));
      firstSidebar.unmount();

      // Sidebar with canShare shows Share chat and sets shareTarget
      const secondSidebar = wrap(<Sidebar canShare />);
      fireEvent.click(screen.getByRole("button", { name: "More actions: Main Plan" }));
      fireEvent.click(await screen.findByRole("menuitem", { name: /share chat: Main Plan/i }));
      expect(useStore.getState().shareTarget).toEqual({ place: "web:soul-1" });
      useStore.setState({
        shareTarget: null,
        activePlace: "web:soul-1",
        messages: [
          { id: "m-u1", role: "user", text: "Draft launch checklist", created_at: "2026-01-01T00:00:00Z" },
          { id: "m-a1", role: "assistant", text: "Here is the checklist.", created_at: "2026-01-01T00:00:05Z" },
        ],
      });
      secondSidebar.unmount();

      // Desktop chat: user & assistant toolbars have inline Share + Fork
      const desktopChat = wrap(<Chat onShare={shareHandler} />);
      fireEvent.click(screen.getByTestId("user-share-btn"));
      expect(useStore.getState().shareTarget).toEqual({ messageId: "m-u1" });
      useStore.setState({ shareTarget: null });
      fireEvent.click(screen.getByTestId("message-fork-btn"));
      await waitFor(() =>
        expect(forkSpy).toHaveBeenCalledWith("web:soul-1", { up_to_message_id: "m-a1", soul_id: "soul" }),
      );
      act(() => {
        useStore.setState({
          activePlace: "web:soul-1",
          messages: [
            { id: "m-u1", role: "user", text: "Draft launch checklist", created_at: "2026-01-01T00:00:00Z" },
            { id: "m-a1", role: "assistant", text: "Here is the checklist.", created_at: "2026-01-01T00:00:05Z" },
          ],
        });
      });
      fireEvent.click(await screen.findByTestId("user-fork-btn"));
      await waitFor(() =>
        expect(forkSpy).toHaveBeenCalledWith("web:soul-1", { up_to_message_id: "m-u1", soul_id: "soul" }),
      );
      act(() => {
        useStore.setState({
          activePlace: "web:soul-1",
          messages: [
            { id: "m-u1", role: "user", text: "Draft launch checklist", created_at: "2026-01-01T00:00:00Z" },
            { id: "m-a1", role: "assistant", text: "Here is the checklist.", created_at: "2026-01-01T00:00:05Z" },
          ],
        });
      });
      desktopChat.unmount();

      // Mobile < 640px: secondary actions collapse into overflow menus
      const origMatchMedia = window.matchMedia;
      window.matchMedia = vi.fn().mockImplementation((q: string) => ({
        matches: q === "(max-width: 639px)",
        media: q,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }));
      try {
        wrap(<Chat onShare={shareHandler} />);
        expect(screen.queryByTestId("user-fork-btn")).toBeNull();
        expect(screen.queryByTestId("message-fork-btn")).toBeNull();
        fireEvent.click(screen.getByTestId("user-toolbar-overflow"));
        expect(screen.getByTestId("user-toolbar-overflow-menu")).toBeInTheDocument();
        expect(screen.getByTestId("user-fork-btn")).toBeInTheDocument();
        fireEvent.click(screen.getByTestId("message-toolbar-overflow"));
        expect(screen.getByTestId("message-toolbar-overflow-menu")).toBeInTheDocument();
        expect(screen.getByTestId("message-fork-btn")).toBeInTheDocument();
      } finally {
        window.matchMedia = origMatchMedia;
      }
    });

    it("splits Artifacts into Saved (top) & Auto (below), supports Save promotion + in-place Edit, and fixes BUG-12 Workspace Save to Artifacts", async () => {
      const savedArtifact = {
        id: "art-saved",
        title: "Spec.md",
        kind: "markdown" as const,
        content: "# Spec",
        current_version: 1,
        pinned: false,
        origin: "saved" as const,
      };
      const autoArtifact = {
        id: "art-auto",
        title: "Scratch.html",
        kind: "html" as const,
        content: "<div>auto</div>",
        current_version: 1,
        pinned: false,
        origin: "auto" as const,
      };
      const patchArtifactSpy = vi.spyOn(defaultApiClient, "patchArtifact").mockImplementation(async (id, patch) => ({
        id,
        title: "Scratch.html",
        kind: "html",
        content: "<div>auto</div>",
        current_version: 1,
        pinned: Boolean(patch.pinned),
        origin: patch.origin ?? "saved",
      }));
      const updateArtifactSpy = vi.spyOn(defaultApiClient, "updateArtifact").mockImplementation(async (id, patch) => ({
        id,
        title: patch.title ?? (id === "art-auto" ? "Scratch.html" : "Spec.md"),
        kind: id === "art-auto" ? "html" : "markdown",
        content: patch.content ?? "# Updated Spec",
        current_version: 2,
        pinned: true,
        origin: patch.origin ?? "saved",
      }));
      const createArtifactSpy = vi.spyOn(defaultApiClient, "createArtifact").mockResolvedValue({
        id: "art-ws-saved",
        title: "report.md",
        kind: "markdown",
        content: "# Saved report",
        current_version: 1,
        pinned: true,
        origin: "saved",
      });
      vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({
        artifacts: [autoArtifact, savedArtifact],
        workspacePluginEnabled: true,
      });

      useStore.setState({
        artifactOpen: true,
        selectedArtifact: null,
        artifacts: [autoArtifact, savedArtifact],
      });

      const paneMount = wrap(<ArtifactSplitPane />);
      const savedSection = await screen.findByTestId("artifacts-section-saved");
      const autoSection = await screen.findByTestId("artifacts-section-auto");
      expect(savedSection.compareDocumentPosition(autoSection) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(within(savedSection).getByTestId("artifact-row-art-saved")).toBeInTheDocument();
      const autoRow = within(autoSection).getByTestId("artifact-row-art-auto");
      expect(autoRow).toBeInTheDocument();

      // 1-click Save moves Auto artifact into Saved
      fireEvent.click(within(autoRow).getByTestId("artifact-save-btn"));
      await waitFor(() => expect(patchArtifactSpy).toHaveBeenCalledWith("art-auto", { origin: "saved" }));

      // Open Spec.md and Edit content in place without duplicating
      fireEvent.click(within(savedSection).getByText("Spec.md"));
      fireEvent.click(await screen.findByTestId("artifact-edit-btn"));
      const editor = screen.getByTestId("artifact-inline-editor");
      fireEvent.change(within(editor).getByRole("textbox", { name: /Edit content/i }), { target: { value: "# Updated Spec" } });
      fireEvent.click(within(editor).getByRole("button", { name: /^Save$/i }));
      await waitFor(() => expect(updateArtifactSpy).toHaveBeenCalledWith("art-saved", { content: "# Updated Spec", origin: "saved" }));
      expect(useStore.getState().artifacts).toHaveLength(2);
      paneMount.unmount();

      // BUG-12: WorkspaceFilesPanel Save to Artifacts + mobile attach button in header
      vi.spyOn(defaultApiClient, "workspaceListDir").mockResolvedValue({
        path: "",
        entries: [{ name: "report.md", path: "report.md", kind: "file", size_bytes: 12 }],
      });
      vi.spyOn(defaultApiClient, "workspaceReadBinary").mockResolvedValue({
        path: "report.md",
        mime: "text/markdown",
        content_base64: btoa("# Saved report"),
        size_bytes: 12,
      });

      wrap(<WorkspaceFilesPanel workspacePluginId="plugin-workspace" />);
      fireEvent.click(await screen.findByText("report.md"));
      const attachBtn = await screen.findByTestId("artifact-attach-to-chat");
      expect(attachBtn).toBeInTheDocument();
      fireEvent.click(screen.getByTestId("workspace-save-artifact-btn"));
      await waitFor(() =>
        expect(createArtifactSpy).toHaveBeenCalledWith(
          expect.objectContaining({ title: "report.md", kind: "markdown", origin: "saved" }),
        ),
      );
    });

    it("supports resizable right panel divider with keyboard/double-click, localStorage persistence, and iframe pointer-events shield", () => {
      Object.defineProperty(window, "innerWidth", { value: 1440, writable: true, configurable: true });
      useStore.setState({
        artifactOpen: true,
        selectedArtifact: {
          id: "art-html",
          title: "Demo.html",
          kind: "html",
          content: "<p>Hi</p>",
          current_version: 1,
          origin: "saved",
        },
        artifacts: [
          { id: "art-html", title: "Demo.html", kind: "html", content: "<p>Hi</p>", current_version: 1, origin: "saved" },
        ],
      });

      wrap(<ArtifactSplitPane />);
      const paneSection = screen.getByRole("region", { name: /^Workspace$/i });
      const sep = screen.getByTestId("artifact-panel-resizer");
      expect(sep).toHaveAttribute("role", "separator");

      const initialWidth = parseInt(paneSection.style.width, 10);
      fireEvent.keyDown(sep, { key: "ArrowLeft" });
      const widened = parseInt(paneSection.style.width, 10);
      expect(widened).toBeGreaterThan(initialWidth);
      expect(Number(localStorage.getItem("mono_right_panel_width"))).toBe(widened);

      // Pointer drag enables pointer-events-none shield on preview container
      fireEvent.pointerDown(sep, { clientX: 800, pointerId: 1 });
      expect(screen.getByTestId("artifact-preview-container").className).toContain("pointer-events-none");
      fireEvent.pointerUp(sep, { clientX: 800, pointerId: 1 });

      // Double-click resets width
      fireEvent.doubleClick(sep);
      expect(parseInt(paneSection.style.width, 10)).not.toBe(widened);
    });

    function setupBootstrapEventHarness(
      sessions: Array<{ place: string; soul_id: string; title: string; manual_title?: boolean; last_activity_ms: number }>,
    ) {
      let emitGlobalEvent: ((ev: { type: string; [k: string]: unknown }) => void) | null = null;
      vi.spyOn(defaultApiClient, "getAuthState").mockResolvedValue({ registered: true, authenticated: true });
      vi.spyOn(defaultApiClient, "getStatus").mockResolvedValue({ ok: true, needs_setup: false } as never);
      vi.spyOn(defaultApiClient, "listSouls").mockResolvedValue([{ id: "soul", name: "Mono", instructions: "", is_default: true }]);
      vi.spyOn(defaultApiClient, "listSessions").mockResolvedValue(sessions);
      vi.spyOn(defaultApiClient, "listApprovals").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listDelegations").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listJobs").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listProviders").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "getModelPreferences").mockResolvedValue({} as never);
      vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({ artifacts: [], workspacePluginEnabled: false });
      vi.spyOn(defaultApiClient, "listPluginContributions").mockResolvedValue({
        sidebar_views: [],
        right_panels: [],
        status_bar: [],
        settings_sections: [],
        commands: [],
      });
      vi.spyOn(defaultApiClient, "getActiveTurns").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "listArtifacts").mockResolvedValue([]);
      vi.spyOn(defaultApiClient, "subscribeEvents").mockImplementation((cb) => {
        emitGlobalEvent = cb;
        return () => undefined;
      });
      return () => emitGlobalEvent;
    }

    it("triggers deduplicated native Browser Notifications on promise/hidden SSE events, and renders subtle opt-in toggles", async () => {
      const notifInstances: Array<{ title: string; body?: string; onclick: null | (() => void); close: ReturnType<typeof vi.fn> }> = [];
      class MockNotification {
        static permission: NotificationPermission = "granted";
        static requestPermission = vi.fn().mockResolvedValue("granted" as NotificationPermission);
        title: string;
        body?: string;
        onclick: null | (() => void) = null;
        close = vi.fn();
        constructor(title: string, opts?: NotificationOptions) {
          this.title = title;
          this.body = opts?.body;
          notifInstances.push(this);
        }
      }
      const origNotification = window.Notification;
      const origHidden = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
      const focusSpy = vi.spyOn(window, "focus").mockImplementation(() => undefined);
      Object.defineProperty(window, "Notification", { value: MockNotification, writable: true, configurable: true });
      Object.defineProperty(document, "hidden", { value: true, configurable: true });

      const getEmitter = setupBootstrapEventHarness([
        { place: "web:soul-1", soul_id: "soul", title: "Current", last_activity_ms: 2000 },
        { place: "web:soul-2", soul_id: "soul", title: "Morning Briefing", last_activity_ms: 1000 },
      ]);

      try {
        useStore.getState().setNotificationsEnabled(true);
        useStore.setState({ activePlace: "web:soul-1", activeSoulId: "soul" });
        await useStore.getState().init();
        const emit = getEmitter();
        expect(emit).not.toBeNull();

        act(() => {
          emit?.({
            type: "promise_fired",
            place: "web:soul-2",
            text: "Review PRs",
            updated_at_ms: 1700000001000,
          });
          // Duplicate event with same (place, updated_at_ms) is deduplicated
          emit?.({
            type: "promise_fired",
            place: "web:soul-2",
            text: "Review PRs",
            updated_at_ms: 1700000001000,
          });
        });

        expect(notifInstances).toHaveLength(1);
        expect(notifInstances[0].body).toBe("Review PRs");

        notifInstances[0].onclick?.();
        expect(focusSpy).toHaveBeenCalled();
        expect(useStore.getState().activePlace).toBe("web:soul-2");

        // SchedulesMenu shows Enable desktop alerts when permission is default & enabled is false
        MockNotification.permission = "default";
        useStore.getState().setNotificationsEnabled(false);
        const schedMount = wrap(<SchedulesButton place="web:soul-2" soulId="soul" scheduleCount={1} />);
        fireEvent.click(screen.getByTestId("session-schedules-trigger"));
        fireEvent.click(await screen.findByTestId("schedules-enable-notifications"));
        await waitFor(() => expect(MockNotification.requestPermission).toHaveBeenCalled());
        schedMount.unmount();

        // ScopedSettings Appearance tab exposes settings-notifications-toggle
        useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "appearance" });
        wrap(<ScopedSettings deploymentMode="local" />);
        expect(screen.getByTestId("settings-notifications-toggle")).toBeInTheDocument();
      } finally {
        focusSpy.mockRestore();
        if (origNotification) {
          Object.defineProperty(window, "Notification", { value: origNotification, writable: true, configurable: true });
        }
        if (origHidden) {
          Object.defineProperty(document, "hidden", origHidden);
        }
      }
    });

    it("renders high-contrast session-unread-dot and preserves manual_title when live session_title SSE arrives", async () => {
      const getEmitter = setupBootstrapEventHarness([
        { place: "web:soul-unread", soul_id: "soul", title: "Background Reply", last_activity_ms: 2000 },
        { place: "web:soul-manual", soul_id: "soul", title: "Custom Title", manual_title: true, last_activity_ms: 3000 },
        { place: "web:soul-auto", soul_id: "soul", title: "New chat", manual_title: false, last_activity_ms: 1000 },
      ]);

      await useStore.getState().init();
      const emit = getEmitter();
      useStore.setState({
        unreadPlaces: { "web:soul-unread": 1 },
        activeSoulId: "soul",
        activePlace: "web:soul-manual",
      });

      wrap(<Sidebar />);
      const unreadRow = screen.getByTestId("session-row-web:soul-unread");
      const dot = within(unreadRow).getByTestId("session-unread-dot");
      expect(dot.className).toContain("bg-terra");

      act(() => {
        emit?.({ type: "session_title", place: "web:soul-manual", title: "LLM Override" });
        emit?.({ type: "session_title", place: "web:soul-auto", title: "Q3 Budget Summary" });
      });
      expect(screen.getByText("Custom Title")).toBeInTheDocument();
      expect(screen.queryByText("LLM Override")).toBeNull();
      expect(screen.getByText("Q3 Budget Summary")).toBeInTheDocument();
    });
  });
});
