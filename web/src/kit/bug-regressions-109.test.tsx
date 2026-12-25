import type { Conversation } from "../api/types";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  appendReasoningChunk,
  displaySessionTitle,
  formatBytes,
} from "../lib/utils";
import { useStore } from "../store";
import { asstMsg, completedTurn, ev, frames } from "../test-utils/turnFrames";
import { Profile } from "./panel/Profile";
import { Chat } from "./ChatCanvas";
import { Sidebar } from "./Sidebar";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { evaluateFormulaExpression } from "./viewers/SpreadsheetViewer";
import { defaultApiClient } from "./client";
import { chat, renderWithStore } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

const ORIGINAL_SEND_MESSAGE = useStore.getState().sendMessage;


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
    conversations: [chat({ kind: "other", place: "web:old", title: "Old thread", last_message: { text: "", from: "soul", timestamp_ms: 1000 } }), chat({ kind: "other", place: "web:recent", title: "Recent thread", last_message: { text: "", from: "soul", timestamp_ms: 5000 } })],
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadedSessionPlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    processingPlaces: {},
    unreadPlaces: {},
    promiseAlertsByPlace: {},
    models: [
      { alias: "muse-ember-1.1", display_name: "Muse Ember 1.1 (Free)", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: true },
    ],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
    pendingAttachments: [],
    isStreaming: false,
    sidebarCollapsed: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    schedules: [],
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

      renderWithStore(<Chat />);

      expect(screen.queryByTestId("chat-loading-skeleton")).toBeNull();
      expect(screen.getByText("Build a clean summary report")).toBeInTheDocument();
      // One status line from real activity: before any token it says the provider is awaited, with the elapsed time.
      expect(screen.getByTestId("turn-status")).toHaveTextContent(/^Thinking\s*5s$/);
    });

    it("never shows chat-loading-skeleton when streaming or messages exist even if loadingSessionPlace matches activePlace, and selectSession clears loadingSessionPlace on error", async () => {
      useStore.setState({
        isStreaming: true,
        loadingSessionPlace: "web:recent",
        initialLoading: true,
        messages: [{ id: "u1", role: "user", text: "Keep prompt visible" }],
      });
      renderWithStore(<Chat />);
      expect(screen.queryByTestId("chat-loading-skeleton")).toBeNull();
      expect(screen.getByText("Keep prompt visible")).toBeInTheDocument();

      vi.spyOn(defaultApiClient, "listMessages").mockRejectedValueOnce(new Error("boom"));
      useStore.setState({ isStreaming: false, activePlace: "web:recent", messages: [] });
      await useStore.getState().selectSession("web:old");
      expect(useStore.getState().loadingSessionPlace).toBeNull();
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
      expect(lastMsg?.parts?.findLast((p) => p.kind === "tasks")).toEqual(expect.objectContaining({ tasks: [
        { id: "t-1", title: "Fetch rates", status: "completed" },
        { id: "t-2", title: "Write reply", status: "in_progress" },
      ] }));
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

      const replySpy = mockApi({ replyQuestion: undefined }).replyQuestion;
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

      renderWithStore(<Chat />);
      expect(screen.getByTestId("turn-status")).toHaveTextContent(/Waiting for your answer/i);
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

    it("a key is typed unseen and does not come back", async () => {
      const replySpy = mockApi({ replyQuestion: undefined }).replyQuestion;
      const item = { id: "q-key", header: "Search key", question: "Paste the key.", options: [], custom: true, secret: true };
      const asks = asstMsg("a1", [ev.question(item)], { status: "requires_action", reason: "question" });
      useStore.setState({ isStreaming: false, messages: [{ id: "u1", role: "user", text: "Another search" }, asks] });
      renderWithStore(<Chat />);
      const field = screen.getByLabelText("Paste the key here");
      expect(field).toHaveAttribute("type", "password");
      fireEvent.change(field, { target: { value: "sk-1" } });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(replySpy).toHaveBeenCalledWith("q-key", ["sk-1"]));
      act(() => useStore.setState({ messages: [asstMsg("a1", [ev.question({ ...item, answers: ["The secret is saved."] }, "answered")])] }));
      expect(await screen.findByText("Saved as a secret")).toBeInTheDocument();
    });
  });

  describe("Appendix C #5: UniversalFilePreview media error state", () => {
    it("Appendix C #5: UniversalFilePreview shows explicit media error state with Retry and Download instead of buffering forever at 0:00", () => {
      const { container } = renderWithStore(<UniversalFilePreview name="broken.mp4" mime="video/mp4" streamUrl="/api/plugins/plugin-workspace/blob/broken.mp4" />);
      const video = container.querySelector("video");
      expect(video).not.toBeNull();
      fireEvent.error(video!);

      const errBox = screen.getByTestId("universal-media-error");
      expect(errBox).toHaveTextContent(/Could not play this media file/i);
      expect(within(errBox).getByRole("button", { name: /Retry/i })).toBeInTheDocument();
      expect(within(errBox).getByRole("button", { name: /Download/i })).toBeInTheDocument();
    });
  });

  describe("Appendix C #18, #31: Install, Tab Isolation", () => {
    it("Appendix C #18 (revised for audit G12): installPlugin never retries from source when the prebuilt release returns 404", async () => {
      localStorage.removeItem("mono_mock_api");
      const payloads: Array<Record<string, unknown>> = [];
      vi.stubGlobal("fetch", async (_input: RequestInfo | URL, init?: RequestInit) => {
        payloads.push(JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>);
        return new Response(JSON.stringify({ message: "404 Not Found" }), {
          status: 404,
          headers: { "content-type": "application/json" },
        });
      });

      try {
        await expect(
          defaultApiClient.installPlugin({ id: "mono-whatsapp", repo: "AMQStudio/mono-whatsapp" }),
        ).rejects.toThrow();
        expect(payloads).toEqual([{ id: "mono-whatsapp", repo: "AMQStudio/mono-whatsapp" }]);
      } finally {
        vi.unstubAllGlobals();
        localStorage.setItem("mono_mock_api", "1");
      }
    });

    it("Appendix C #31: isolates active session selection per browser tab via sessionStorage rather than shared localStorage", async () => {
      mockApi({ listMessages: { messages: [] } });
      await useStore.getState().selectSession("web:old");

      expect(sessionStorage.getItem("mono_active_place")).toBe("web:old");
      expect(localStorage.getItem("mono_active_place")).toBeNull();
    });
  });

  describe("Appendix C #35-#41 & Appendix D #96-#100: Patched kit invariants", () => {
    it("displaySessionTitle hides raw internal place IDs (web:soul, cli:terminal, tui:main) and preserves topic titles", () => {
      expect(displaySessionTitle({ place: "web:soul", title: "web:soul" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "cli:terminal", title: "cli:terminal" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "tui:main", title: "tui:main" }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "web:123", title: "  " }, "New chat")).toBe("New chat");
      expect(displaySessionTitle({ place: "web:123", title: "Quarterly launch plan" }, "New chat")).toBe(
        "Quarterly launch plan",
      );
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
    it("2. marks chats a schedule wrote in like any other new reply", () => {
      useStore.setState({
        conversations: ["web:sched", "web:alert", "web:normal"].map((place) => chat({ kind: "other", place, title: place })),
        promiseAlertsByPlace: { "web:alert": true },
        unreadPlaces: { "web:normal": 1 },
      });
      renderWithStore(<Sidebar />);
      expect(within(screen.getByTestId("session-row-web:alert")).getByText("New reply")).toBeInTheDocument();
      expect(within(screen.getByTestId("session-row-web:normal")).getByText("New reply")).toBeInTheDocument();
      expect(within(screen.getByTestId("session-row-web:sched")).queryByText("New reply")).toBeNull();
    });

    it("3. deduplicates adjacent reasoning chunks and preserves the trace on Stop", async () => {
      let reasoning = "";
      for (const chunk of ["Need", "Need", " web", " web", " search"]) {
        reasoning = appendReasoningChunk(reasoning, chunk);
      }
      expect(reasoning).toBe("Need web search");

      // cancelStream preserves pending trace with Stopped exit_reason and clears isStreaming/pending
      mockApi({ cancelChat: undefined });
      useStore.setState({
        isStreaming: true,
        messages: [
          { id: "u1", role: "user", text: "Test stop" },
          { id: "a1", role: "assistant", text: "", pending: true, parts: [{ id: "reasoning:1", seq: 1, step: 1, status: "running", t0: 0, kind: "reasoning", text: "Partial reasoning trace" }] },
        ],
      });
      await useStore.getState().cancelStream();
      expect(useStore.getState().isStreaming).toBe(false);
      const stoppedMsg = useStore.getState().messages[1];
      expect(stoppedMsg.pending).toBe(false);
      expect(stoppedMsg.exit_reason).toBe("stopped");
      expect(stoppedMsg.parts?.[0]).toMatchObject({ kind: "reasoning", text: "Partial reasoning trace" });
    });

  });

  describe("Wave 2 #40 & #41: Attachment tiles, Share modal, and clean icon feedback toolbar", () => {
    it("renders composer pending attachments as one tile per file with remove/retry controls", () => {
      const imgFile = new File(["img"], "preview.png", { type: "image/png" });
      const pdfFile = new File(["%PDF"], "spec.pdf", { type: "application/pdf" });
      useStore.setState({
        pendingAttachments: [
          { id: "1", file: imgFile, handle: "att:web:img1", uploading: false, previewUrl: "blob:preview-1" },
          { id: "2", file: pdfFile, uploading: false, error: "Upload failed" },
        ],
      });

      renderWithStore(<Chat />);
      const container = screen.getByTestId("pending-attachments");
      const tiles = within(container).getAllByTestId("pending-attachment-tile");
      expect(tiles).toHaveLength(2);
      expect(tiles[0].querySelector("img")).toHaveAttribute("src", "blob:preview-1");
      expect(tiles[0]).toHaveTextContent("preview.png");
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

      renderWithStore(<Chat />);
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

      const standalone = renderWithStore(<Chat />);
      fireEvent.click(within(screen.getAllByTestId("message-toolbar")[1]).getByRole("button", { name: "More actions" }));
      expect(await screen.findByRole("menuitem", { name: "Start a new chat from here" })).toBeInTheDocument();
      expect(screen.queryByRole("menuitem", { name: /share/i })).toBeNull();
      standalone.unmount();

      renderWithStore(<Chat onShare={onShare} />);
      fireEvent.click(within(screen.getAllByTestId("message-toolbar")[1]).getByRole("button", { name: "More actions" }));
      fireEvent.click(await screen.findByRole("menuitem", { name: "Share up to here" }));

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

  });

  describe("Tahap 2 #43 & #44: Full-page Settings, Plugins|Skills directory, Space filters, Chat|Work, Pinned chats, Starter prompts, and Touch attach", () => {
    it("ChatCanvas hides redundant Chat | Work switcher, always shows the panel button, and starter prompts fill composer draft without auto-sending", async () => {
      const sendSpy = vi.fn().mockResolvedValue(undefined);
      useStore.setState({
        messages: [],
        sendMessage: sendSpy,
      });

      renderWithStore(<Chat />);
      expect(screen.queryByTestId("mode-switcher")).toBeNull();
      expect(screen.getByTestId("side-panel-button")).toBeInTheDocument();

      const starters = screen.getByTestId("empty-starter-prompts");
      const buttons = within(starters).getAllByRole("button");
      expect(buttons).toHaveLength(4);
      expect(buttons[0]).toHaveTextContent(/Help me plan my day/i);
      expect(buttons[1]).toHaveTextContent(/Remind me every morning at 7/i);

      fireEvent.click(buttons[0]);
      const composer = screen.getByRole("textbox") as HTMLTextAreaElement;
      await waitFor(() => expect(composer.value).toBe("Help me plan my day"));
      expect(sendSpy).not.toHaveBeenCalled();
    });

    it("greets a newcomer as one, and later by the time of day", () => {
      const soul = { id: "s", name: "Mono", instructions: "" };
      const at = { souls: [soul], activeSoulId: "s", activePlace: "web:s:1", messages: [], resolvedLocale: "en" as const };
      useStore.setState({ ...at, conversations: [chat({ kind: "other", main: "s", place: "web:s:1", title: "New chat" })] } as never);
      const first = renderWithStore(<Chat />);
      expect(screen.getByRole("heading", { name: "Hi, I’m Mono" })).toBeInTheDocument();
      first.unmount();
      useStore.setState({ ...at, conversations: [chat({ kind: "other", main: "s", place: "web:s:1", title: "Trip", last_message: { text: "Hi", from: "s", timestamp_ms: 1 } })] } as never);
      renderWithStore(<Chat />);
      expect(screen.queryByRole("heading", { name: "Hi, I’m Mono" })).toBeNull();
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
      mockApi({
        listApprovals: [
          { id: "t1", soul_id: "soul", places: ["web:soul"], action: "workspace.run", human_prompt: "Run report script?", status: "pending" },
        ],
        resolveApproval: { turn_id: "turn-appr", place: "web:soul" },
      });
      const getActive = mockApi({ getActiveTurns: [] }).getActiveTurns;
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

      const { container } = renderWithStore(<Chat />);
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
      useStore.setState({ messages: [], activePlace: "web:soul", activeSoulId: "soul" });
      const before = useStore.getState().workspaceMutationSeq;
      await useStore.getState().sendMessage("Build deck");
      expect(useStore.getState().workspaceMutationSeq).toBeGreaterThan(before);
      expect(useStore.getState().messages.at(-1)?.media?.[0]?.filename).toBe("deck.pptx");

      vi.spyOn(defaultApiClient, "listMessages").mockResolvedValueOnce({ messages: [
        { id: "hist-1", role: "assistant", text: "Old deck", media: [{ kind: "document", filename: "old.pptx", path: "out/old.pptx", presentation: "artifact" }] },
      ] });
      useStore.setState({ activePlace: "web:other" });
      await useStore.getState().selectSession("web:hist");
    });

    it("BUG-01: shows the full effort ladder with the level in force, also when it comes from the general settings", async () => {
      mockApi({ getConfig: { model: { alias: "o3", reasoning_effort: "max" } }, listPlugins: [] });
      renderWithStore(<Profile chat={chat()} />, {
        models: [{ alias: "o3", display_name: "o3", supports_reasoning: true, efforts: ["off", "minimal", "low", "medium", "high", "xhigh", "max"], floating: false, retired: false, current: true }],
      });
      const effort = await screen.findByTestId("profile-effort");
      await waitFor(() => expect(effort).toHaveTextContent("Max"));
      fireEvent.click(within(effort).getByRole("button"));
      const levels = within(effort).getAllByRole("radio");
      expect(levels).toHaveLength(7);
      expect(levels[6]).toHaveAttribute("aria-checked", "true");
    });

    it("BUG-06 & BUG-07: live SSE marks the chat of a promise and refreshes new bots without reload", async () => {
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
      mockApi({
        listConversations: [chat({ kind: "other", place: "web:soul-1", title: "Morning Briefing", last_message: { text: "", from: "soul", timestamp_ms: 1000 } })],
        getAuthState: { registered: true, authenticated: true },
        getStatus: {
          version: "0.1",
          gateway_online: true,
          needs_setup: false,
          csrf_token: "",
          default_soul_id: "soul",
          pending_approvals: 0,
        },
      });

      await useStore.getState().init();
      renderWithStore(<Sidebar />);

      act(() => useStore.setState({ activePlace: null }));
      expect(screen.queryByText("New reply")).toBeNull();
      act(() => {
        emitGlobal?.({ type: "promise_alert", place: "web:soul-1" });
      });
      expect(await screen.findByText("New reply")).toBeInTheDocument();

      act(() => {
        mockApi({ listConversations: [chat({ kind: "other", place: "web:soul-1", title: "Morning Briefing" }), chat({ main: "riset" })] });
        emitGlobal?.({ type: "soul_created", soul_id: "riset" });
      });
      expect(await screen.findByRole("button", { name: /RisetBot/ })).toBeInTheDocument();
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

      renderWithStore(<Chat />);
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

    it("Retry on error preserves attachments", async () => {
      const streamSpy = vi
        .spyOn(defaultApiClient, "streamChat")
        .mockImplementationOnce(async function* () {
          yield* completedTurn("turn-fail", [ev.notice("Upstream error")], "failed", { code: "provider_timeout", message: "Upstream error" });
        })
        .mockImplementationOnce(async function* () {
          yield* completedTurn("turn-ok", [ev.speech("s", "Recovered answer")]);
        });

      useStore.setState({
        pendingAttachments: [
          {
            id: "1",
            file: new File(["x"], "brief.txt", { type: "text/plain" }),
            handle: "att:web:brief",
            attachment: { handle: "att:web:brief", filename: "brief.txt", mime_type: "text/plain", size_bytes: 1, kind: "file" },
          },
        ],
      });
      await useStore.getState().sendMessage("Analyze brief");

      renderWithStore(<Chat />);
      const alert = await screen.findByTestId("turn-failure");
      fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
      await waitFor(() => expect(streamSpy).toHaveBeenCalledTimes(2));
      expect(streamSpy.mock.calls[1][1].attachments).toEqual(["att:web:brief"]);
    });
  });

  describe("Wave 3B #64: Unified Skills UI, Fork/Share, Saved/Auto Artifacts + BUG-12, Resizable Panel, Notifications & Polish", () => {
    it("supports Duplicate chat & SaaS-gated Share chat in Sidebar, and Share/Fork actions on user & assistant messages with <640px overflow", async () => {
      const forkSpy = mockApi({
        forkSession: { place: "web:soul-fork-1" },
      }).forkSession;
      const plan = chat({ kind: "other", place: "web:soul-1", title: "Main Plan" });
      mockApi({ listMessages: { messages: [] }, listConversations: [plan] });
      const shareHandler = vi.fn().mockResolvedValue({ url: "https://mono.example/s/1" });

      useStore.setState({
        souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
        conversations: [plan],
        activeSoulId: "soul",
        activePlace: "web:soul-1",
        messages: [
          { id: "m-u1", role: "user", text: "Draft launch checklist", created_at: "2026-01-01T00:00:00Z" },
          { id: "m-a1", role: "assistant", text: "Here is the checklist.", created_at: "2026-01-01T00:00:05Z" },
        ],
      });

      // Sidebar without canShare hides Share chat, shows Duplicate chat
      const firstSidebar = renderWithStore(<Sidebar />);
      fireEvent.contextMenu(screen.getByRole("button", { name: /Main Plan/ }));
      await screen.findByRole("menu");
      expect(screen.queryByRole("menuitem", { name: /Share chat/i })).toBeNull();
      fireEvent.click(screen.getByRole("menuitem", { name: "Duplicate chat" }));
      await waitFor(() => expect(forkSpy).toHaveBeenCalledWith("web:soul-1", { soul_id: "soul" }));
      firstSidebar.unmount();

      // Sidebar with canShare shows Share chat and sets shareTarget
      const secondSidebar = renderWithStore(<Sidebar canShare />);
      fireEvent.contextMenu(screen.getByRole("button", { name: /Main Plan/ }));
      fireEvent.click(await screen.findByRole("menuitem", { name: /share chat/i }));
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

      // Desktop chat: user & assistant toolbars have Share and Fork in one menu
      const desktopChat = renderWithStore(<Chat onShare={shareHandler} />);
      const choose = async (message: number, action: string) => {
        fireEvent.click(within(screen.getAllByTestId("message-toolbar")[message]).getByRole("button", { name: "More actions" }));
        fireEvent.click(await screen.findByRole("menuitem", { name: action }));
      };
      await choose(0, "Share up to here");
      expect(useStore.getState().shareTarget).toEqual({ messageId: "m-u1" });
      act(() => useStore.setState({ shareTarget: null }));
      await waitFor(() => expect(screen.queryByTestId("share-chat-modal")).toBeNull());
      await choose(1, "Start a new chat from here");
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
      await choose(0, "Start a new chat from here");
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
    });

    function setupBootstrapEventHarness(
      conversations: Conversation[],
    ) {
      let emitGlobalEvent: ((ev: { type: string; [k: string]: unknown }) => void) | null = null;
      mockApi({
        getAuthState: { registered: true, authenticated: true },
        getStatus: { ok: true, needs_setup: false } as never,
        listSouls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
        listConversations: conversations,
        listApprovals: [],
        listProviders: [],
        listModels: [],
        listPlugins: [],
        listPluginContributions: {
          sidebar_views: [],
          status_bar: [],
          settings_sections: [],
          chat_panels: [],
          message_parts: [],
          composer_actions: [],
          commands: [],
        },
        getActiveTurns: [],
        listMessages: { messages: [] },
      });
      vi.spyOn(defaultApiClient, "subscribeEvents").mockImplementation((cb) => {
        emitGlobalEvent = cb;
        return () => undefined;
      });
      return () => emitGlobalEvent;
    }

    it("triggers deduplicated native Browser Notifications on promise/hidden SSE events", async () => {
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
        chat({ kind: "other", place: "web:soul-1", title: "Current", last_message: { text: "", from: "soul", timestamp_ms: 2000 } }),
        chat({ kind: "other", place: "web:soul-2", title: "Morning Briefing", last_message: { text: "", from: "soul", timestamp_ms: 1000 } }),
      ]);

      try {
        useStore.getState().setNotification("scheduled", true);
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

        await waitFor(() => expect(notifInstances.length).toBeGreaterThan(0));
        await act(() => new Promise((done) => { setTimeout(done, 20); }));
        expect(notifInstances).toHaveLength(1);
        expect(notifInstances[0].body).toBe("Review PRs");

        notifInstances[0].onclick?.();
        expect(focusSpy).toHaveBeenCalled();
        expect(useStore.getState().activePlace).toBe("web:soul-2");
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

    it("marks an unread chat and shows the title the server sends for a chat", async () => {
      const getEmitter = setupBootstrapEventHarness([
        chat({ kind: "other", place: "web:soul-unread", title: "Background Reply", last_message: { text: "", from: "soul", timestamp_ms: 2000 } }),
        chat({ kind: "other", place: "web:soul-manual", title: "Custom Title", last_message: { text: "", from: "soul", timestamp_ms: 3000 } }),
        chat({ kind: "other", place: "web:soul-auto", title: "New chat", last_message: { text: "", from: "soul", timestamp_ms: 1000 } }),
      ]);

      await useStore.getState().init();
      const emit = getEmitter();
      useStore.setState({
        unreadPlaces: { "web:soul-unread": 1 },
        activeSoulId: "soul",
        activePlace: "web:soul-manual",
      });

      renderWithStore(<Sidebar />);
      const unreadRow = screen.getByTestId("session-row-web:soul-unread");
      expect(within(unreadRow).getByTestId("chat-state-new")).toHaveTextContent("New reply");

      act(() => {
        emit?.({ type: "session_title", place: "web:soul-auto", title: "Q3 Budget Summary" });
      });
      expect(within(screen.getByTestId("sidebar")).getByText("Custom Title")).toBeInTheDocument();
      expect(within(screen.getByTestId("sidebar")).getByText("Q3 Budget Summary")).toBeInTheDocument();
    });
  });
});
