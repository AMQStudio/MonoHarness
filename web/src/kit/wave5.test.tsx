import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { Chat, extractReferencedWorkspaceAssets, friendlyUsageWindowMessage } from "./ChatCanvas";
import { defaultApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import { Sidebar } from "./MultiBotSidebar";
import { LiveTurnActivity, ThinkingTimeline, buildTimelineSteps, isQuestionSettledStuck } from "./ThinkingTimeline";
import { DICTS } from "../i18n";
import { extractUsageResetLabel, isArtifactPresentation, isKnownEffort, mediaPreviewPath, normalizeMediaPresentation } from "../lib/utils";
import { mergeToolCallsChronological, selectIsPlaceStreaming, useStore } from "../store";
import { setMonoApiClient, type MonoApiClient } from "./client";
import type { AttachmentInfo, UiMessage } from "../api/types";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

type AnyEvent = Record<string, unknown> & { type: string };

let streamImpl: (place: string, body: unknown, signal: AbortSignal) => AsyncGenerator<AnyEvent>;
let listSoulsImpl: () => Promise<unknown[]>;

async function* eventsOf(list: AnyEvent[]): AsyncGenerator<AnyEvent> {
  for (const ev of list) yield ev;
}

const baseAttachment: AttachmentInfo = {
  handle: "att:web:abc",
  filename: "a.pdf",
  mime_type: "application/pdf",
  size_bytes: 3,
  kind: "file",
};

function installFakeClient(extra: Record<string, unknown> = {}) {
  const fake = {
    streamChat: (place: string, body: unknown, signal: AbortSignal) => streamImpl(place, body, signal),
    uploadAttachment: async () => baseAttachment,
    listSouls: () => listSoulsImpl(),
    listSessions: async () => [],
    listMessages: async () => [],
    getConfig: async () => ({}),
    createArtifact: async (body: { title: string; kind: string; content: string; origin?: string }) => ({
      id: "art-fake-1",
      title: body.title,
      kind: body.kind,
      content: body.content,
      current_version: 1,
      origin: body.origin ?? "manual",
    }),
    ...extra,
  };
  setMonoApiClient(fake as unknown as MonoApiClient);
}

function resetStoreForRender(messages: UiMessage[]) {
  useStore.setState({
    souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true, timezone: "Asia/Jakarta", effort: "max" }],
    sessionsBySoul: { soul: [{ place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 }] },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages,
    providers: [{
      id: "openrouter",
      name: "OpenRouter",
      configured: true,
      enabled: true,
      current: true,
      current_model: "meta/muse-ember-1.1:free",
      models: [{ id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1", supports_reasoning: true, supported_efforts: ["low", "medium", "high"] }],
    }],
    modelPreferences: {},
    plugins: [{ id: "workspace", name: "Workspace", status: "running", enabled: true }],
    workspaceArtifactsEnabled: true,
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
    previewWorkspaceFile: null,
    pendingAttachments: [],
    pendingArtifactRefs: [],
    streamingByPlace: {},
    isStreaming: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    composerEffortTouched: false,
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
    approvals: [],
    toasts: [],
  });
}

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  streamImpl = () => eventsOf([{ type: "delta", text: "ok" }, { type: "done" }]);
  listSoulsImpl = async () => [{ id: "soul", name: "Mono", instructions: "", is_default: true }];
  useStore.setState({
    activePlace: "web:recent",
    activeSoulId: "soul",
    messages: [],
    pendingAttachments: [],
    pendingArtifactRefs: [],
    isStreaming: false,
    streamingByPlace: {},
    artifacts: [],
    previewWorkspaceFile: null,
    artifactOpen: false,
    composerEffort: "medium",
    composerEffortTouched: false,
    resolvedLocale: "en",
    localeSetting: "en",
    toasts: [],
  });
});

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("Wave 5 #7: per-session concurrent streaming", () => {
  it("selectIsPlaceStreaming honours the per-place map over legacy isStreaming", () => {
    expect(selectIsPlaceStreaming({ streamingByPlace: { "web:a": true }, isStreaming: true, activePlace: "web:b" }, "web:a")).toBe(true);
    expect(selectIsPlaceStreaming({ streamingByPlace: { "web:a": true }, isStreaming: true, activePlace: "web:b" }, "web:b")).toBe(false);
    expect(selectIsPlaceStreaming({ streamingByPlace: {}, isStreaming: true, activePlace: "web:b" }, "web:b")).toBe(true);
    expect(selectIsPlaceStreaming({ streamingByPlace: {}, isStreaming: false, activePlace: "web:b" }, "web:b")).toBe(false);
  });

  it("Chat B Send stays usable while Chat A streams, and only B's flag clears", async () => {
    let releaseA: () => void = () => undefined;
    const gateA = new Promise<void>((resolve) => { releaseA = resolve; });
    streamImpl = (place) => {
      if (place === "web:soul:a") {
        return (async function* () {
          yield { type: "delta", text: "A working" };
          await gateA;
          yield { type: "delta", text: " A done" };
          yield { type: "done" };
        })();
      }
      return eventsOf([{ type: "delta", text: "B reply" }, { type: "done" }]);
    };
    installFakeClient();
    useStore.setState({ activePlace: "web:soul:a", messages: [] });

    const pendingA = useStore.getState().sendMessage("hello A");
    await vi.waitFor(() => expect(useStore.getState().streamingByPlace["web:soul:a"]).toBe(true));

    // Same place is blocked; the other place is not.
    await useStore.getState().sendMessage("blocked duplicate");
    expect(useStore.getState().messages.filter((m) => m.role === "user")).toHaveLength(1);

    useStore.setState({ activePlace: "web:soul:b", messages: [], isStreaming: false });
    await useStore.getState().sendMessage("hello B");
    expect(useStore.getState().streamingByPlace["web:soul:a"]).toBe(true);
    expect(useStore.getState().streamingByPlace["web:soul:b"]).toBeUndefined();
    expect(useStore.getState().messages.find((m) => m.role === "assistant")?.text).toBe("B reply");

    releaseA();
    await pendingA;
    expect(useStore.getState().streamingByPlace).toEqual({});
    expect(useStore.getState().isStreaming).toBe(false);
  });

  it("preserves hydrated Max effort on new chats (draft + model clamp)", () => {
    expect(isKnownEffort("max")).toBe(true);
    useStore.setState({
      souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true, effort: "max" }],
      composerEffort: "medium",
      composerEffortTouched: false,
    });
    useStore.getState().startDraftSession("soul");
    expect(useStore.getState().composerEffort).toBe("max");
    expect(useStore.getState().activePlace).toBeNull();
  });
});

describe("Wave 5 #21/#15/#8: interleaved steps, preserved tool_calls, one bubble", () => {
  it("mergeToolCallsChronological updates in place and appends new calls in order", () => {
    const merged = mergeToolCallsChronological(
      [{ id: "tc-1", name: "workspace.read", args: { path: "a.txt" } }],
      [{ id: "tc-1", name: "workspace.read", result: "done" }, { id: "tc-2", name: "chat.send_media" }],
    );
    expect(merged.map((t) => t.id)).toEqual(["tc-1", "tc-2"]);
    expect(merged[0].result).toBe("done");
  });

  it("streams Thought→tools→Thought→tools as steps[] with full chronological tool_calls", async () => {
    streamImpl = () => eventsOf([
      { type: "reasoning", text: "First thought about the file." },
      { type: "tool_call", tool_call: { id: "tc-1", name: "workspace.read", args: { path: "notes.txt" } } },
      { type: "tool_result", tool_call: { id: "tc-1", name: "workspace.read", result: { path: "notes.txt", content: "hi" }, status: "ok" } },
      { type: "reasoning", text: "Second thought after reading." },
      { type: "tool_call", tool_call: { id: "tc-2", name: "chat.send_media", args: { path: "notes.txt" } } },
      { type: "tool_result", tool_call: { id: "tc-2", name: "chat.send_media", result: { attachments: [{ kind: "document", path: "notes.txt", filename: "notes.txt" }] }, status: "ok" } },
      { type: "delta", text: "Done — see the file." },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [] });
    await useStore.getState().sendMessage("read then send");

    const assistants = useStore.getState().messages.filter((m) => m.role === "assistant");
    expect(assistants).toHaveLength(1);
    const msg = assistants[0];
    expect(msg.tool_calls?.map((t) => t.id)).toEqual(["tc-1", "tc-2"]);
    expect(msg.steps).toHaveLength(2);
    expect(msg.steps?.[0].reasoning).toContain("First thought");
    expect(msg.steps?.[0].tool_calls?.map((t) => t.id)).toEqual(["tc-1"]);
    expect(msg.steps?.[1].reasoning).toContain("Second thought");
    expect(msg.steps?.[1].tool_calls?.map((t) => t.id)).toEqual(["tc-2"]);
    expect(msg.media).toHaveLength(1);
    expect(msg.phase).toBeUndefined();
  });

  it("buildTimelineSteps renders stored steps interleaved, not one reasoning blob", () => {
    const steps = buildTimelineSteps({
      id: "a1", role: "assistant", text: "Done",
      reasoning: "First thought Second thought",
      steps: [
        { id: "step-1", reasoning: "First thought", tool_calls: [{ id: "tc-1", name: "workspace.read" }] },
        { id: "step-2", reasoning: "Second thought", tool_calls: [{ id: "tc-2", name: "chat.send_media" }] },
      ],
    });
    expect(steps).toHaveLength(2);
    expect(steps[0].tool_calls?.[0].id).toBe("tc-1");
    expect(steps[1].tool_calls?.[0].id).toBe("tc-2");
  });

  it("keeps every tool row across collapse → expand of the trace", async () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running={false}
        message={{
          id: "a-steps", role: "assistant", text: "Done", duration_ms: 7000,
          steps: [
            { id: "step-1", reasoning: "First thought", tool_calls: [{ id: "tc-1", name: "workspace.read", result: "one" }] },
            { id: "step-2", reasoning: "Second thought", tool_calls: [{ id: "tc-2", name: "workspace.run", result: "two" }] },
          ],
        }}
      />,
    );
    const block = screen.getByTestId("reasoning-block");
    const toggle = within(block).getByRole("button", { name: /Thought for 7s/i });
    fireEvent.click(toggle);
    expect(await screen.findAllByTestId("turn-step")).toHaveLength(2);
    expect(screen.getAllByTestId("tool-call-row")).toHaveLength(2);
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await waitFor(() => expect(screen.queryAllByTestId("tool-call-row")).toHaveLength(0));
    fireEvent.click(toggle);
    expect(screen.getAllByTestId("tool-call-row")).toHaveLength(2);
  });
});

describe("Wave 5.1: plain expanded Thought — step labels, scrolling trace, no cards", () => {
  it("each tool call is a plain one-line step label (no accordion/details/payload dump)", async () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running={false}
        message={{
          id: "a-tools", role: "assistant", text: "Done", duration_ms: 4000,
          reasoning: "Looked things up.",
          tool_calls: [{ id: "tc-1", name: "workspace.run", args: { command: "ls" }, result: { stdout: "file.txt" } }],
        }}
      />,
    );
    const block = screen.getByTestId("reasoning-block");
    expect(block.className).toContain("mb-1");
    fireEvent.click(within(block).getByRole("button", { name: /Thought for 4s/i }));
    const trace = await screen.findByTestId("thought-trace");
    expect(trace.className).toContain("space-y-1");
    expect(trace.className).toContain("max-h-80");
    expect(trace.className).toContain("overflow-y-auto");
    expect(trace.className).not.toContain("border");
    const row = screen.getByTestId("tool-call-row");
    expect(row.tagName).toBe("P");
    expect(row).toHaveTextContent(/› workspace\.run/);
    expect(trace.querySelector("details")).toBeNull();
    expect(row).not.toHaveTextContent(/file\.txt/);
  });
});

describe("Wave 5 #6/#25b: stuck-reasoning escape + approval/retry badges", () => {
  it("isQuestionSettledStuck detects answered-question reasoning loops only", () => {
    expect(isQuestionSettledStuck({
      id: "a1", role: "assistant", text: "Answer ready", phase: "reasoning",
      questions: [{ id: "q1", header: "H", question: "Q", options: [], answered: true }],
    })).toBe(true);
    expect(isQuestionSettledStuck({
      id: "a1", role: "assistant", text: "Answer ready", phase: "reasoning",
      questions: [{ id: "q1", header: "H", question: "Q", options: [] }],
    })).toBe(false);
  });

  it("a settled question escapes the Reasoning… pill even while pending lingers", () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running
        message={{
          id: "a-stuck", role: "assistant", text: "Terima kasih — Operasional dipilih.", pending: true,
          phase: "reasoning", started_at: new Date(Date.now() - 38000).toISOString(), duration_ms: 38000,
          questions: [{ id: "q1", header: "Fokus", question: "Pilih fokus", options: [{ label: "Operasional" }], answered: true, answers: ["Operasional"] }],
        }}
      />,
    );
    expect(screen.queryByText(/Reasoning…/i)).toBeNull();
    expect(screen.getByTestId("reasoning-block")).toHaveTextContent(/Thought for 38s/i);
  });

  it("question_answered clears phase in the store stream", async () => {
    streamImpl = () => eventsOf([
      { type: "reasoning", text: "Thinking about the question." },
      { type: "delta", text: "Quick check first." },
      { type: "question_asked", question: { id: "q1", header: "Fokus", question: "Pilih fokus", options: [{ label: "Operasional" }] } },
      { type: "question_answered", question_id: "q1", answers: ["Operasional"] },
      { type: "delta", text: "Thanks — continuing." },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [] });
    await useStore.getState().sendMessage("ask me");
    const msg = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(msg?.phase).toBeUndefined();
    expect(msg?.questions?.[0].answered).toBe(true);
  });

  it("resolved approval badge reads Approved (never stale Awaiting), retry renders once and clears", async () => {
    resetStoreForRender([]);
    const { rerender } = wrap(
      <ThinkingTimeline
        running={false}
        message={{ id: "a-appr", role: "assistant", text: "Proceeding.", duration_ms: 5000, exit_reason: "awaiting_approval", approval_state: "approved" }}
      />,
    );
    fireEvent.click(within(screen.getByTestId("reasoning-block")).getByRole("button"));
    expect(screen.getByTestId("turn-exit-badge")).toHaveTextContent("Approved");
    expect(screen.getByTestId("turn-exit-badge")).not.toHaveTextContent("Awaiting");

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <ThinkingTimeline
            running={false}
            message={{ id: "a-appr2", role: "assistant", text: "Proceeding.", duration_ms: 5000, exit_reason: "awaiting_approval" }}
          />
        </MonoClientProvider>
      </MotionConfig>,
    );
    fireEvent.click(within(screen.getByTestId("reasoning-block")).getByRole("button"));
    expect(screen.getByTestId("turn-exit-badge")).toHaveTextContent("Awaiting approval");
  });

  it("retry badge is cleared once the turn finishes", () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running={false}
        message={{ id: "a-retry", role: "assistant", text: "Recovered.", pending: false, phase: "retry", phase_attempt: 2, duration_ms: 4000 }}
      />,
    );
    expect(screen.queryByText(/Retrying \(#2\)/)).toBeNull();
  });
});

describe("Wave 5 #18/#12/N4: one file card, immediate + full-path Preview", () => {
  const xlsxMessage: UiMessage = {
    id: "m-av", role: "assistant", text: "Media ready.", pending: false,
    media: [
      { id: "m1", kind: "document", filename: "anggaran.xlsx", path: "docs-audit3/anggaran.xlsx", presentation: "artifact" },
      { id: "m2", kind: "document", filename: "anggaran.xlsx", path: "docs-audit3/anggaran.xlsx", presentation: "artifact" },
    ],
    tool_calls: [
      { id: "tc-w", name: "workspace.write_binary", args: { path: "docs-audit3/anggaran.xlsx" }, result: { path: "docs-audit3/anggaran.xlsx", mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", size_bytes: 4907 } },
      { id: "tc-s", name: "chat.send_media", result: { path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx" } },
    ],
  };

  it("extractReferencedWorkspaceAssets excludes chat.send_media and msg.media files", () => {
    expect(extractReferencedWorkspaceAssets("", xlsxMessage.tool_calls, [], xlsxMessage.media)).toEqual([]);
    expect(extractReferencedWorkspaceAssets("", [{ id: "t", name: "chat.send_media", result: { path: "docs-audit3/anggaran.xlsx" } }])).toEqual([]);
    expect(normalizeMediaPresentation("artifact")).toBe("artifact");
    expect(normalizeMediaPresentation("other")).toBeUndefined();
    expect(isArtifactPresentation({ presentation: "artifact" })).toBe(true);
    expect(isArtifactPresentation({ presentation: "inline" })).toBe(false);
  });

  it("renders exactly one artifact card and Preview keeps the full path", async () => {
    resetStoreForRender([{ id: "u1", role: "user", text: "Buatkan anggaran" }, xlsxMessage]);
    wrap(<Chat />);
    const cards = await screen.findAllByTestId("media-artifact-card");
    expect(cards).toHaveLength(1);
    expect(screen.queryAllByTestId("inline-asset-card")).toHaveLength(0);
    expect(mediaPreviewPath({ path: "anggaran.xlsx", filename: "docs-audit3/anggaran.xlsx" })).toBe("docs-audit3/anggaran.xlsx");
    fireEvent.click(within(cards[0]).getByRole("button", { name: /Preview/i }));
    expect(useStore.getState().previewWorkspaceFile?.path).toBe("docs-audit3/anggaran.xlsx");
  });

  it("deduplicates live media events per path in the store", async () => {
    streamImpl = () => eventsOf([
      { type: "media", items: [{ kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }] },
      { type: "media", items: [{ id: "other-id", kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }] },
      { type: "delta", text: "Sent." },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [], workspaceArtifactsEnabled: true });
    await useStore.getState().sendMessage("send it");
    const msg = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(msg?.media).toHaveLength(1);
  });
});

describe("Wave 5 N8: usage-window friendly error", () => {
  it("extracts a reset label from ISO timestamps and retry_after durations", () => {
    expect(extractUsageResetLabel("usage_window_exceeded reset_at 2026-12-18T05:00:00Z")).toMatch(/\d{1,2}:\d{2}/);
    expect(extractUsageResetLabel("retry_after 1800")).toBe("in 30m");
    expect(extractUsageResetLabel("nope")).toBeNull();
  });

  it("friendlyUsageWindowMessage wins over generic busy text on HTTP 429", () => {
    const friendly = friendlyUsageWindowMessage(
      { id: "a1", role: "assistant", text: "", error: "Requests are temporarily busy. Please try again in a moment or switch models.", error_code: "usage_window_exceeded", error_upstream_status: 429, error_detail: "reset retry_after 1800" },
      DICTS.en,
    );
    expect(friendly).toContain("Usage limit reached");
    expect(friendly).toContain("in 30m");
    expect(friendly).not.toContain("temporarily busy");
  });

  it("store surfaces the friendly usage message (with reset) from a 429 error event", async () => {
    streamImpl = () => eventsOf([
      { type: "error", message: "HTTP 429 usage_window_exceeded", code: "usage_window_exceeded", upstream_status: 429, detail: "reset retry_after 1800" },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [] });
    await useStore.getState().sendMessage("hi");
    const msg = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(msg?.error).toContain("Usage limit reached");
    expect(msg?.error).toContain("in 30m");
    expect(msg?.error).not.toContain("temporarily busy");
    expect(msg?.error_code).toBe("usage_window_exceeded");
  });
});

describe("Wave 5.1: no progress/task cards; loop status line; total-turn timer; static icons", () => {
  const cardTestIds = [
    "live-progress-card", "live-progress-list", "live-progress-item", "live-progress-elapsed",
    "background-job-card", "turn-task-list", "live-turn-active-task",
  ] as const;

  it("(a) running Thought renders no card testids, keeps ContinuumLoader + shimmer", () => {
    resetStoreForRender([]);
    const started = new Date(Date.now() - 18000).toISOString();
    wrap(
      <ThinkingTimeline
        running
        message={{
          id: "a1", role: "assistant", text: "", pending: true, started_at: started,
          tasks: [{ id: "t1", title: "Fetch rates", status: "in_progress" }],
          tool_calls: [{ id: "tc1", name: "workspace.run", result: "ok" }],
          bg_tasks: [{ id: "bg-1", command: "remotion render", status: "running" }],
        }}
      />,
    );
    for (const testId of cardTestIds) {
      expect(screen.queryByTestId(testId)).toBeNull();
    }
    expect(screen.queryByTestId("live-bg-bg-1")).toBeNull();
    expect(screen.getByTestId("continuum-loader")).toBeInTheDocument();
    const pill = screen.getByTestId("thinking-pill-text");
    expect(pill).toHaveTextContent(/Thinking · 18s/);
    expect(pill.querySelector(".mono-thinking-shimmer")).toBeTruthy();
  });

  it("(b) expanded Thought is plain chronological reasoning + › step labels in a scrolling trace", async () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running={false}
        message={{
          id: "a-plain", role: "assistant", text: "Done", duration_ms: 9000,
          steps: [
            { id: "step-1", reasoning: "First thought paragraph.", tool_calls: [{ id: "tc-1", name: "workspace.read", result: "hi", completed_label_i18n: { en: "Checked the file" } }] },
            { id: "step-2", reasoning: "Second thought paragraph.", tool_calls: [{ id: "tc-2", name: "workspace.run", activity_label_i18n: { en: "Running the command" } }] },
          ],
        }}
      />,
    );
    fireEvent.click(within(screen.getByTestId("reasoning-block")).getByRole("button", { name: /Thought for 9s/i }));
    const trace = await screen.findByTestId("thought-trace");
    expect(trace.className).toContain("max-h-80");
    expect(trace.className).toContain("overflow-y-auto");
    expect(trace.className).not.toContain("border");
    expect(trace.querySelector("details")).toBeNull();
    expect(screen.getByText(/First thought paragraph\./)).toBeInTheDocument();
    expect(screen.getByText(/› Checked the file/)).toBeInTheDocument();
    expect(screen.getByText(/Second thought paragraph\./)).toBeInTheDocument();
    expect(screen.getByText(/› Running the command/)).toBeInTheDocument();
    const text = trace.textContent ?? "";
    expect(text.indexOf("First thought")).toBeLessThan(text.indexOf("› Checked the file"));
    expect(text.indexOf("› Checked the file")).toBeLessThan(text.indexOf("Second thought"));
    for (const testId of cardTestIds) {
      expect(screen.queryByTestId(testId)).toBeNull();
    }
  });

  it("(c) header elapsed is the total turn: finished_at - started_at when duration_ms is absent", () => {
    resetStoreForRender([]);
    wrap(
      <ThinkingTimeline
        running={false}
        message={{
          id: "a-total", role: "assistant", text: "Done", pending: false,
          started_at: "2026-12-17T10:00:00.000Z",
          finished_at: "2026-12-17T10:00:12.000Z",
          reasoning: "Worked for the whole turn.",
        }}
      />,
    );
    expect(screen.getByTestId("reasoning-block")).toHaveTextContent(/Thought for 12s/);
    expect(screen.queryByText(/Thought for \d+s/)?.textContent).toBe("Thought for 12s");
  });

  function renderStreamingChat() {
    const started = new Date(Date.now() - 5200).toISOString();
    resetStoreForRender([
      { id: "u1", role: "user", text: "Check USD to IDR rate" },
      {
        id: "a1", role: "assistant", text: "Baik, saya cek dulu.", pending: true,
        phase: "tool_call", phase_tool: "web.search", started_at: started,
        tool_calls: [{ id: "tc-web", name: "web.search", args: { query: "USD IDR" } }],
        bg_tasks: [{ id: "bg-1", command: "fetch-rates", status: "running" }],
      },
    ]);
    useStore.setState({
      isStreaming: true,
      plugins: [{
        id: "mono-web-search", name: "Web Search", status: "running", enabled: true,
        capabilities: ["web.search"],
        capability_meta: { "web.search": { activity_label_i18n: { en: "Searching the web" }, completed_label_i18n: { en: "Searched the web" } } },
      }],
    });
    return wrap(<Chat />);
  }

  it("loop status line sits under the opening text while pending, then disappears on Thought for <total>s", async () => {
    renderStreamingChat();
    const preamble = screen.getByText("Baik, saya cek dulu.");
    const liveBar = screen.getByTestId("live-turn-activity");
    expect(preamble.compareDocumentPosition(liveBar) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(liveBar).toHaveTextContent(/›\s*Searching the web/);
    expect(liveBar).toHaveTextContent(/·\s*5s/);
    expect(liveBar).toHaveTextContent(/bg: fetch-rates/);
    expect(liveBar.textContent).not.toContain("web.search");
    expect(liveBar.querySelector(".animate-pulse")).toBeNull();
    expect(liveBar.className).not.toContain("border");
    for (const testId of cardTestIds) {
      expect(screen.queryByTestId(testId)).toBeNull();
    }
    expect(screen.getByTestId("thinking-pill-text")).toHaveTextContent(/Thinking · 5s/);

    await act(async () => {
      useStore.setState({
        isStreaming: false,
        messages: [
          { id: "u1", role: "user", text: "Check USD to IDR rate" },
          {
            id: "a1", role: "assistant", text: "Baik, saya cek dulu.\n\nKurs saat ini Rp 16.000/USD.",
            pending: false, duration_ms: 6000,
            tool_calls: [{ id: "tc-web", name: "web.search", args: { query: "USD IDR" }, result: "16000" }],
          },
        ],
      });
    });
    expect(screen.queryByTestId("live-turn-activity")).toBeNull();
    expect(screen.getByTestId("reasoning-block")).toHaveTextContent(/Thought for 6s/);
  });

  it("(d) decorative streaming indicators carry no animate-pulse (skeletons only)", () => {
    const { container } = renderStreamingChat();
    const main = screen.getByRole("main");
    const headerBar = main.firstElementChild;
    expect(headerBar?.querySelector(".animate-pulse")).toBeNull();
    const brandImg = headerBar?.querySelector('img[src*="mono-symbol"]');
    expect(brandImg).not.toBeNull();
    expect(brandImg?.className).not.toContain("animate-pulse");
    const thinkingTexts = screen.getAllByText(/Thinking · \d+s/);
    expect(thinkingTexts.length).toBeGreaterThanOrEqual(1);
    for (const el of thinkingTexts) {
      expect(el.className).not.toContain("animate-pulse");
      expect(el.querySelector(".animate-pulse")).toBeNull();
    }
    const pulses = [...container.querySelectorAll(".animate-pulse")];
    for (const el of pulses) {
      expect(el.closest('[data-slot="skeleton"]') ?? el.closest('[data-testid="chat-loading-skeleton"]')).not.toBeNull();
    }
  });

  it("LiveTurnActivity itself is a plain icon-free line (no loader/icon/card inside)", () => {
    resetStoreForRender([]);
    wrap(
      <LiveTurnActivity
        message={{
          id: "a1", role: "assistant", text: "Opening.", pending: true,
          phase: "reasoning", started_at: new Date(Date.now() - 3000).toISOString(),
        }}
      />,
    );
    const bar = screen.getByTestId("live-turn-activity");
    expect(bar).toHaveTextContent(/›\s*Reasoning…/);
    expect(bar).toHaveTextContent(/·\s*3s/);
    expect(bar.querySelector("svg")).toBeNull();
    expect(bar.className).not.toContain("border");
    expect(bar.className).not.toContain("bg-");
  });

  it("soul_created during a chat stream refreshes souls/sessions without reload (#3)", async () => {
    let soulsCalls = 0;
    listSoulsImpl = async () => {
      soulsCalls += 1;
      return [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "risetbot", name: "RisetBot", instructions: "", is_default: false }];
    };
    streamImpl = () => eventsOf([
      { type: "soul_created", soul_id: "risetbot" },
      { type: "delta", text: "RisetBot is ready." },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [], souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }] });
    await useStore.getState().sendMessage("create RisetBot");
    await vi.waitFor(() => expect(useStore.getState().souls.some((s) => s.id === "risetbot")).toBe(true));
    expect(soulsCalls).toBeGreaterThanOrEqual(1);
  });
});

describe("Wave 5 clarification: INLINE stays out of Auto, ARTIFACT enters Auto", () => {
  it("inline HTML/mermaid blocks render in chat but never auto-create artifacts", async () => {
    const createSpy = vi.spyOn(defaultApiClient, "createArtifact");
    resetStoreForRender([
      { id: "u1", role: "user", text: "show a cube" },
      {
        id: "a-inline", role: "assistant", text: "```html\n<!doctype html><html><body><h1>Cube</h1></body></html>\n```", pending: false,
        media: [{ id: "m1", kind: "interactive_html", presentation: "inline", content: "<!doctype html><html><body><p>sim</p></body></html>" }],
      },
    ]);
    wrap(<Chat />);
    expect(await screen.findAllByTestId("inline-html-iframe")).toHaveLength(2);
    expect(createSpy).not.toHaveBeenCalled();
    expect(useStore.getState().artifacts).toEqual([]);
  });

  it("artifact-delivered content becomes an origin:auto record in the Auto section", async () => {
    streamImpl = () => eventsOf([
      { type: "media", items: [{ kind: "interactive_html", content: "<!doctype html><html><body>page</body></html>", presentation: "artifact", filename: "page.html" }] },
      { type: "delta", text: "Page ready." },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [], artifacts: [], workspaceArtifactsEnabled: true });
    await useStore.getState().sendMessage("build page");
    const created = useStore.getState().artifacts;
    expect(created).toHaveLength(1);
    expect(created[0].origin).toBe("auto");

    // The Auto section of the pane is exactly the origin:auto partition.
    vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({ artifacts: created, workspacePluginEnabled: true });
    vi.spyOn(defaultApiClient, "workspaceListDir").mockResolvedValue({ path: "", entries: [] });
    useStore.setState({ artifactOpen: true, selectedArtifact: null, artifacts: created });
    wrap(<ArtifactSplitPane />);
    const autoSection = await screen.findByTestId("artifacts-section-auto");
    expect(autoSection).toHaveTextContent(created[0].title);
    expect(screen.queryByTestId("artifacts-section-saved")).toBeNull();
  });
});

describe("Wave 5.1 markdown renderer: GFM tables and math render in chat", () => {
  // Production path: ChatCanvas renders assistant text via MarkdownText
  // (assistant-ui/markdown-text.tsx) with remarkGfm + remarkMath and
  // rehypeKatex, so $...$ / $$...$$ render as KaTeX (Wave 5.1 acceptance:
  // table + formula in one bubble).
  it("through Chat: GFM table renders; inline and block math render as .katex", () => {
    const md = [
      "| Stimulus | Response |",
      "| --- | --- |",
      "| 1 | 2 |",
      "",
      "Inline formula: $P(x_t \\mid x_1,\\ldots,x_{t-1})$",
      "",
      "$$\\sum_{i=1}^{n} i$$",
    ].join("\n");
    resetStoreForRender([
      { id: "u1", role: "user", text: "show table and formula" },
      { id: "a1", role: "assistant", text: md, pending: false, duration_ms: 1000 },
    ]);
    const { container } = wrap(<Chat />);
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(screen.getByText("Stimulus")).toBeInTheDocument();
    expect(screen.getByText("Response")).toBeInTheDocument();
    // Both the inline and block formulas must render as KaTeX (not literal $…$).
    expect(container.querySelectorAll(".katex").length).toBeGreaterThanOrEqual(2);
    expect(container.textContent).not.toContain("$P(x_t");
  });
});

describe("Wave 5.2: Thought expand body & Mono brand lockup", () => {
  it("expanding completed Thought for Ns renders persisted reasoning and tool steps (never empty)", async () => {
    resetStoreForRender([]);
    const { rerender } = wrap(
      <ThinkingTimeline
        running={false}
        message={{
          id: "a-thought-36",
          role: "assistant",
          text: "Final answer.",
          reasoning: "Analyzed the prompt and checked constraints.",
          exit_reason: "stop",
          duration_ms: 36000,
        }}
      />,
    );
    const toggle = within(screen.getByTestId("reasoning-block")).getByRole("button", { name: /Thought for 36s/i });
    fireEvent.click(toggle);
    const trace = await screen.findByTestId("thought-trace");
    expect(trace).toHaveTextContent("Analyzed the prompt and checked constraints.");

    // Completed turn with tool steps only (empty reasoning from provider) still renders tool steps
    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <ThinkingTimeline
            running={false}
            message={{
              id: "a-tools-only",
              role: "assistant",
              text: "Done.",
              exit_reason: "stop",
              duration_ms: 12000,
              tool_calls: [{ id: "tc-w", name: "workspace.write", status: "done", result: { ok: true } }],
            }}
          />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const toggle2 = within(screen.getByTestId("reasoning-block")).getByRole("button", { name: /Thought for 12s/i });
    fireEvent.click(toggle2);
    const trace2 = await screen.findByTestId("thought-trace");
    expect(trace2).toHaveTextContent(/workspace\.write · done/);

    // Completed turn with exit_reason="stop" and zero reasoning/tools still keeps chevron expandable with clean fallback summary
    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <ThinkingTimeline
            running={false}
            message={{
              id: "a-no-trace",
              role: "assistant",
              text: "Plain reply.",
              exit_reason: "stop",
              duration_ms: 5000,
            }}
          />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const toggle3 = within(screen.getByTestId("reasoning-block")).getByRole("button", { name: /Thought for 5s/i });
    fireEvent.click(toggle3);
    const trace3 = await screen.findByTestId("thought-trace");
    expect(trace3).toHaveTextContent("Internal reasoning completed.");
  });

  it("Sidebar renders Mono lockup when brandVariant='mono' and Harness lockup by default", () => {
    resetStoreForRender([]);
    const { container, rerender } = wrap(<Sidebar brandVariant="mono" />);
    const monoImgs = Array.from(container.querySelectorAll("img")).map((img) => img.getAttribute("src") ?? "");
    expect(monoImgs.some((s) => s.includes("mono-lockup-gradient-on-"))).toBe(true);
    expect(monoImgs.some((s) => s.includes("harness-lockup"))).toBe(false);

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <Sidebar />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const harnessImgs = Array.from(container.querySelectorAll("img")).map((img) => img.getAttribute("src") ?? "");
    expect(harnessImgs.some((s) => s.includes("harness-lockup-gradient-on-"))).toBe(true);
  });

  it("renders streaming caret while assistant turn is pending and removes it cleanly on completion", async () => {
    resetStoreForRender([
      { id: "u-stream", role: "user", text: "Stream check" },
      { id: "a-stream", role: "assistant", text: "Streaming live response", pending: true, started_at: new Date().toISOString() },
    ]);
    useStore.setState({ isStreaming: true });
    const { container } = wrap(<Chat />);
    const caret = screen.getByTestId("streaming-caret");
    expect(caret).toBeInTheDocument();
    expect(caret).toHaveClass("mono-streaming-caret");
    expect(caret).not.toHaveClass("sr-only");
    const mdRunning = container.querySelector('.aui-md[data-status="running"]');
    expect(mdRunning).not.toBeNull();

    await act(async () => {
      useStore.setState({
        isStreaming: false,
        messages: [
          { id: "u-stream", role: "user", text: "Stream check" },
          { id: "a-stream", role: "assistant", text: "Streaming live response complete.", pending: false, duration_ms: 1000 },
        ],
      });
    });
    expect(screen.queryByTestId("streaming-caret")).toBeNull();
    expect(container.querySelector('.aui-md[data-status="running"]')).toBeNull();
    expect(container.querySelector('.aui-md[data-status="complete"]')).not.toBeNull();
  });
});
