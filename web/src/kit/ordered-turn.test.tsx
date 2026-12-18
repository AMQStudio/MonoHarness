import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { defaultApiClient, setMonoApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import { committedTurnText, isTurnWaiting, upsertTurnPart } from "../lib/turnParts";
import { displaySessionTitle } from "../lib/utils";
import { useStore } from "../store";
import type { TurnPart, UiMessage } from "../api/types";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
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
});

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("turnParts helpers", () => {
  it("upserts by id without moving position and joins committed speech", () => {
    const parts: TurnPart[] = [
      { id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Saya buat dulu." },
      { id: "tool:act-2", seq: 1, kind: "tool", tool_call: { id: "act-2", name: "workspace.run", status: "running" } },
    ];
    const updated = upsertTurnPart(parts, {
      id: "tool:act-2",
      seq: 9,
      kind: "tool",
      tool_call: { id: "act-2", name: "workspace.run", status: "done", result: { exit_code: 0 } },
    });
    expect(updated.map((p) => p.id)).toEqual(["speech:act-1", "tool:act-2"]);
    expect(updated[1].seq).toBe(1);
    expect(updated[1].kind === "tool" && updated[1].tool_call.status).toBe("done");
    const appended = upsertTurnPart(updated, {
      id: "speech:act-3",
      seq: 2,
      kind: "speech",
      role: "final",
      text: "Selesai.",
    });
    expect(committedTurnText(appended)).toBe("Saya buat dulu.\n\nSelesai.");
    expect(isTurnWaiting("waiting_background")).toBe(true);
    expect(isTurnWaiting("waiting_model")).toBe(false);
  });
});

describe("ordered assistant turn rendering", () => {
  it("renders speech, expandable tool, task, job, artifact and approval parts in one message with one toolbar", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat laporan" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-1",
        text: "Saya buat dulu.\n\nSelesai.",
        duration_ms: 4000,
        parts: [
          { id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Saya buat dulu." },
          {
            id: "tool:act-2",
            seq: 1,
            kind: "tool",
            tool_call: {
              id: "act-2",
              name: "workspace.run",
              status: "done",
              args: { command: "echo hi" },
              result: { exit_code: 0, stdout: "hi" },
            },
          },
          {
            id: "tasks",
            seq: 2,
            kind: "tasks",
            tasks: [
              { id: "step-1", title: "Tulis laporan", status: "completed" },
              { id: "step-2", title: "Verifikasi file", status: "in_progress" },
            ],
          },
          {
            id: "job:bg-1",
            seq: 3,
            kind: "job",
            job: { id: "bg-1", status: "exited", command: "sleep 15", exit_code: 0, output_preview: "done" },
          },
          {
            id: "artifact:art-1",
            seq: 4,
            kind: "artifact",
            artifact: { id: "art-1", title: "Laporan", kind: "document" },
          },
          { id: "approval:act-2", seq: 5, kind: "approval", action_id: "act-2", status: "approved" },
          {
            id: "media:1",
            seq: 6,
            kind: "media",
            items: [{ kind: "document", filename: "laporan.docx", path: "laporan.docx", mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document" }],
          },
          { id: "speech:act-3", seq: 7, kind: "speech", role: "final", text: "Selesai." },
        ],
      },
    ]);
    const { container } = wrap(<Chat />);
    expect(screen.getByTestId("ordered-turn-parts")).toBeInTheDocument();
    expect(container.querySelectorAll('[data-speech-role="opening"]')).toHaveLength(1);
    expect(container.querySelectorAll('[data-speech-role="final"]')).toHaveLength(1);
    expect(screen.getByTestId("turn-tool-activity")).toBeInTheDocument();
    expect(screen.getByTestId("turn-task-list")).toHaveTextContent("Tulis laporan");
    expect(screen.getByTestId("background-job-card")).toHaveTextContent("sleep 15");
    expect(screen.getByTestId("linked-artifact-card")).toHaveTextContent("Laporan");
    expect(screen.getByTestId("turn-exit-badge")).toHaveTextContent(/Approved/i);
    expect(screen.getAllByTestId("message-toolbar")).toHaveLength(1);
    // Delivery cards (artifact + send_media) render at the bottom, after the final speech.
    const finalSpeech = container.querySelector('[data-speech-role="final"]') as HTMLElement;
    const artifactCard = screen.getByTestId("linked-artifact-card");
    const mediaList = screen.getByTestId("assistant-media-list");
    expect(finalSpeech.compareDocumentPosition(artifactCard) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(artifactCard.compareDocumentPosition(mediaList) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // Completed Thought disclosure has no green success check icon.
    const block = screen.getByTestId("reasoning-block");
    expect(block).toHaveTextContent(/Thought for 4s/i);
    expect(block.querySelector(".text-ok")).toBeNull();
    // Tool row is expandable and shows sanitized input/output.
    fireEvent.click(within(screen.getByTestId("turn-tool-activity")).getByText(/workspace\.run/i));
    expect(screen.getByTestId("turn-tool-activity")).toHaveTextContent("echo hi");
  });

  it("shows active ordered status without toolbar while pending and hides it on completion", async () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "stream" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-2",
        text: "Saya buat dulu.",
        pending: true,
        phase: "tool_call",
        started_at: new Date().toISOString(),
        parts: [{ id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Saya buat dulu." }],
      },
    ]);
    wrap(<Chat />);
    expect(screen.getByTestId("ordered-turn-status")).toBeInTheDocument();
    expect(screen.queryByTestId("message-toolbar")).toBeNull();
    await act(async () => {
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "stream" },
          {
            id: "a1",
            role: "assistant",
            turn_id: "turn-2",
            text: "Saya buat dulu.\n\nSelesai.",
            pending: false,
            duration_ms: 2000,
            parts: [
              { id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Saya buat dulu." },
              { id: "speech:act-3", seq: 1, kind: "speech", role: "final", text: "Selesai." },
            ],
          },
        ],
      });
    });
    expect(screen.queryByTestId("ordered-turn-status")).toBeNull();
    expect(screen.getAllByTestId("message-toolbar")).toHaveLength(1);
  });

  it("resolveApproval updates the approval part in place", async () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat janji" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-3",
        text: "Saya perlu izin.",
        pending: true,
        phase: "approval_wait",
        parts: [
          { id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Saya perlu izin." },
          { id: "approval:act-9", seq: 1, kind: "approval", action_id: "act-9", status: "pending" },
        ],
      },
    ]);
    useStore.setState({
      approvals: [{
        id: "act-9",
        capability_id: "system.schedule_manage",
        places: ["web:recent"],
        status: "pending",
        human_prompt: "Boleh saya buat janji?",
        created_at_ms: Date.now(),
      } as never],
    });
    vi.spyOn(defaultApiClient, "resolveApproval").mockResolvedValue({ turn_id: "turn-3", place: "web:recent" });
    vi.spyOn(defaultApiClient, "getActiveTurns").mockResolvedValue([]);
    await act(async () => {
      await useStore.getState().resolveApproval("act-9", "approved");
    });
    const msg = useStore.getState().messages.find((m) => m.id === "a1");
    const approval = msg?.parts?.find((p) => p.kind === "approval");
    expect(approval && approval.kind === "approval" ? approval.status : undefined).toBe("approved");
  });
});

describe("ordered thought reasoning, sanitized tool cards and error mapping", () => {
  it("shows real reasoning in the collapsed Thought and no duplicate tool list", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "riset" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-r1",
        text: "Selesai.",
        duration_ms: 3000,
        reasoning: "I should check the source first. Then summarize it.",
        parts: [
          {
            id: "tool:act-1",
            seq: 0,
            kind: "tool",
            tool_call: {
              id: "act-1",
              name: "workspace.run",
              status: "done",
              args: { command: "curl http://127.0.0.1:4319/api/relay/chat/completions" },
              result: { exit_code: 0, stdout: "xmlns http://schemas.openxmlformats.org/spreadsheetml/2006/main" },
            },
          },
          { id: "speech:act-2", seq: 1, kind: "speech", role: "final", text: "Selesai." },
        ],
      },
    ]);
    wrap(<Chat />);
    const block = screen.getByTestId("reasoning-block");
    expect(within(block).getByTestId("thought-reasoning")).toHaveTextContent(
      "I should check the source first. Then summarize it.",
    );
    // The Thought disclosure must not duplicate the chronological tool list.
    expect(block.querySelectorAll("ul li")).toHaveLength(0);
    // Tool card formats output human-readably and redacts internal URLs/namespaces.
    const tool = screen.getByTestId("turn-tool-activity");
    expect(tool).toHaveTextContent("Command");
    expect(tool).toHaveTextContent("Exit code");
    expect(tool).not.toHaveTextContent("127.0.0.1");
    expect(tool).not.toHaveTextContent("schemas.openxmlformats.org");
    expect(tool).toHaveTextContent("[internal service]");
    expect(tool).toHaveTextContent("[xml namespace]");
  });

  it("maps invalid_model_output/empty_reply/connection errors accurately", async () => {
    const { friendlyManagedError } = await import("./ChatCanvas");
    const { DICTS } = await import("../i18n");
    const t = DICTS.en;
    const invalid = friendlyManagedError(
      { id: "m1", role: "assistant", text: "", error: "The AI provider returned an unreadable response.", error_code: "invalid_model_output" },
      t,
    );
    expect(invalid).not.toBe(t.managedModelUnavailable);
    expect(invalid).toContain("unreadable response");
    const empty = friendlyManagedError(
      { id: "m2", role: "assistant", text: "", error: "The assistant did not produce a reply.", error_code: "empty_reply" },
      t,
    );
    expect(empty).not.toBe(t.managedModelUnavailable);
    const conn = friendlyManagedError(
      { id: "m3", role: "assistant", text: "", error: "", error_code: "provider_connection_failed" },
      t,
    );
    expect(conn).toBe(t.managedConnectionInterrupted);
    const missing = friendlyManagedError(
      { id: "m4", role: "assistant", text: "", error: "The configured model was not found at the provider.", error_code: "model_not_found" },
      t,
    );
    expect(missing).toBe(t.managedModelUnavailable);
  });
});

describe("error notice wording after partial delivery", () => {
  it("uses Provider error — progress saved for connection failures and Delivery notice only for delivery errors", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat gambar" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-e1",
        text: "File sudah dibuat.",
        error: "The connection to the AI provider was interrupted. Retry to continue.",
        error_code: "provider_connection_failed",
        parts: [{ id: "speech:act-1", seq: 0, kind: "speech", role: "final", text: "File sudah dibuat." }],
      },
    ]);
    const { unmount } = wrap(<Chat />);
    expect(screen.getByTestId("chat-inline-error")).toHaveTextContent("Provider error — progress saved");
    expect(screen.getByTestId("chat-inline-error")).not.toHaveTextContent("Delivery notice");
    unmount();

    resetStoreForRender([
      { id: "u2", role: "user", text: "kirim file" },
      {
        id: "a2",
        role: "assistant",
        turn_id: "turn-e2",
        text: "File sudah dibuat.",
        error: "Delivery refused.",
        error_code: "delivery_refused",
        parts: [{ id: "speech:act-2", seq: 0, kind: "speech", role: "final", text: "File sudah dibuat." }],
      },
    ]);
    wrap(<Chat />);
    expect(screen.getByTestId("chat-inline-error")).toHaveTextContent("Delivery notice");
  });
});

describe("round 2 UI fixes", () => {
  it("dedupes a linked artifact card when chat.send_media delivers the same title", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "simpan esai" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-t20",
        text: "Selesai.",
        duration_ms: 1000,
        parts: [
          { id: "speech:act-1", seq: 0, kind: "speech", role: "final", text: "Selesai." },
          {
            id: "artifact:essay",
            seq: 1,
            kind: "artifact",
            artifact: { id: "essay", title: "Pendidikan di Indonesia", kind: "document" },
          },
          {
            id: "media:1",
            seq: 2,
            kind: "media",
            items: [{
              kind: "document",
              path: "esai.md",
              filename: "esai.md",
              mime_type: "text/markdown",
              title: "Pendidikan di Indonesia",
              presentation: "artifact",
            }],
          },
        ],
      },
    ]);
    wrap(<Chat />);
    expect(screen.queryByTestId("linked-artifact-card")).toBeNull();
    expect(screen.getByTestId("assistant-media-list")).toBeInTheDocument();
  });

  it("groups consecutive tool rows into one collapsible group", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "riset" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-t21",
        text: "Selesai.",
        duration_ms: 1000,
        parts: [
          {
            id: "tool:act-1",
            seq: 0,
            kind: "tool",
            tool_call: { id: "act-1", name: "web.search", status: "done", args: { query: "berita" } },
          },
          {
            id: "tool:act-2",
            seq: 1,
            kind: "tool",
            tool_call: { id: "act-2", name: "workspace.run", status: "done", args: { command: "echo hi" } },
          },
          {
            id: "tool:act-3",
            seq: 2,
            kind: "tool",
            tool_call: { id: "act-3", name: "artifact.read", status: "failed", is_error: true },
          },
          { id: "speech:act-4", seq: 3, kind: "speech", role: "final", text: "Selesai." },
        ],
      },
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    expect(group).toHaveTextContent(/Tool activity/i);
    expect(group).toHaveTextContent("3");
    expect(group).toHaveTextContent(/Failed/i);
    expect(within(group).getAllByTestId("turn-tool-activity")).toHaveLength(3);
  });

  it("renders skill.read input and flattened skill content in the expanded card", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat halaman" },
      {
        id: "a1",
        role: "assistant",
        turn_id: "turn-t22",
        text: "Selesai.",
        duration_ms: 1000,
        parts: [
          {
            id: "tool:act-1",
            seq: 0,
            kind: "tool",
            tool_call: {
              id: "act-1",
              name: "skill.read",
              status: "done",
              activity_label_i18n: { en: "Reading skill", id: "Membaca skill" },
              completed_label_i18n: { en: "Read skill", id: "Membaca skill" },
              args: { slug: "frontend-interactive" },
              result: {
                slug: "frontend-interactive",
                name: "Interactive Frontend & Web Apps",
                content: "# Interactive Frontend & Web Apps",
              },
            },
          },
          { id: "speech:act-2", seq: 1, kind: "speech", role: "final", text: "Selesai." },
        ],
      },
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    const tool = within(group).getByTestId("turn-tool-activity");
    expect(tool).toHaveTextContent("Read skill");
    fireEvent.click(within(tool).getByText(/Read skill/i));
    expect(tool).toHaveTextContent("frontend-interactive");
    expect(tool).toHaveTextContent("Interactive Frontend & Web Apps");
  });
});

describe("wave 7 live fixes", () => {
  const tool = (n: number, status: string, extra: object = {}): TurnPart => ({
    id: `tool:t${n}`, seq: n, kind: "tool", tool_call: { id: `t${n}`, name: "web.search", status, ...extra },
  });

  it("T33 shows count plus per-status breakdown", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "", duration_ms: 1, parts: [
        tool(0, "done"), tool(1, "done"), tool(2, "done"), tool(3, "done"), tool(4, "done"), tool(5, "failed", { is_error: true }),
      ] },
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    expect(group).toHaveTextContent("· 6");
    expect(group).toHaveTextContent("5 Completed, 1 Failed");
  });

  it("T21 merges non-adjacent tool parts into one group at the first tool position", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "A\n\nB", duration_ms: 1, parts: [
        { id: "s0", seq: 0, kind: "speech", role: "opening", text: "A" },
        tool(1, "done"),
        { id: "s1", seq: 2, kind: "speech", role: "progress", text: "B" },
        tool(3, "done"), tool(4, "done"),
      ] },
    ]);
    wrap(<Chat />);
    expect(screen.getAllByTestId("turn-tool-group")).toHaveLength(1);
    expect(within(screen.getByTestId("turn-tool-group")).getAllByTestId("turn-tool-activity")).toHaveLength(3);
  });

  it("T34 keeps a Waiting indicator with elapsed time while parked on a background job", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "A", pending: false, phase: "waiting_background",
        started_at: new Date(Date.now() - 200_000).toISOString(),
        waiting_since: new Date(Date.now() - 72_000).toISOString(),
        parts: [
          { id: "s0", seq: 0, kind: "speech", role: "opening", text: "A" },
          { id: "sum", seq: 1, kind: "summary", text: "did things" },
        ] },
    ]);
    wrap(<Chat />);
    const status = screen.getByTestId("ordered-turn-status");
    expect(status).toHaveTextContent("Waiting");
    expect(screen.getByTestId("waiting-elapsed")).toHaveTextContent(/1m 1[0-9]s/);
  });

  it("T30 two consecutive question parts render with answered state", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "A", pending: true, phase: "waiting_for_question", parts: [
        { id: "s0", seq: 0, kind: "speech", role: "opening", text: "A" },
        { id: "question:ix-1", seq: 1, kind: "question", question: { id: "ix-1", header: "", options: [], question: "Format apa?", answered: true, answers: ["ringkasan"] } },
        { id: "question:ix-2", seq: 2, kind: "question", question: { id: "ix-2", header: "", options: [], question: "Isi catatan rapat" } },
      ] },
    ]);
    wrap(<Chat />);
    const cards = screen.getAllByTestId("turn-question-card");
    expect(cards).toHaveLength(2);
    expect(cards[0]).toHaveTextContent("ringkasan");
    expect(cards[1]).toHaveTextContent("Isi catatan rapat");
  });
});

describe("T30 store question sync", () => {
  it("replyQuestion marks the ordered question part answered live", async () => {
    const q = { id: "ix-1", header: "", options: [], question: "Format?" };
    resetStoreForRender([
      { id: "a1", role: "assistant", turn_id: "tt", text: "", pending: false, phase: "waiting_for_question",
        parts: [{ id: "question:ix-1", seq: 0, kind: "question", question: q }], questions: [q] },
    ]);
    const { api } = await import("../api/client");
    vi.spyOn(api, "replyQuestion").mockResolvedValue(undefined);
    await useStore.getState().replyQuestion("a1", "ix-1", ["ringkasan"]);
    const part = useStore.getState().messages[0].parts?.[0];
    expect(part?.kind === "question" && part.question.answered).toBe(true);
    expect(useStore.getState().messages[0].phase).toBe("waiting_model");
  });
});

describe("UI pass 1 (uiux-audit U4/U5/U8-U10/U15, pinned tasks)", () => {
  const tasks = [
    { id: "t1", title: "Read the SOP", status: "completed" },
    { id: "t2", title: "Render the video", status: "in_progress" },
    { id: "t3", title: "Send to chat", status: "pending" },
  ];

  it("pins the active turn's task list above the composer and collapses it to one line", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "go" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "", pending: true, parts: [
        { id: "tasks", seq: 0, kind: "tasks", tasks },
      ] },
    ]);
    wrap(<Chat />);
    expect(screen.queryByTestId("turn-task-list")).not.toBeInTheDocument();
    const pinned = screen.getByTestId("pinned-task-list");
    expect(within(screen.getByTestId("chat-composer-dropzone")).getByTestId("pinned-task-list")).toBe(pinned);
    const toggle = within(pinned).getByRole("button", { name: /Task progress/ });
    expect(toggle).toHaveTextContent("1/3 tasks");
    expect(within(pinned).getByText("Send to chat")).toBeInTheDocument();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(within(pinned).queryByRole("list")).not.toBeInTheDocument();
    // Collapsed line names the current task.
    expect(pinned).toHaveTextContent("Render the video");
  });

  it("keeps the task list in history after the turn and marks unfinished tasks Stopped on failure (U4)", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "go" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "", exit_reason: "error", error: "Provider failed", parts: [
        { id: "tasks", seq: 0, kind: "tasks", tasks },
      ] },
    ]);
    wrap(<Chat />);
    expect(screen.queryByTestId("pinned-task-list")).not.toBeInTheDocument();
    const card = screen.getByTestId("turn-task-list");
    expect(card).not.toHaveTextContent(/In progress|Pending/);
    expect(within(card).getAllByText("Stopped")).toHaveLength(2);
  });

  it("hides the Ask tool row, shows status icons instead of Completed text and expands only rows with details (U5/U8/U9)", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "go" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "", exit_reason: "stop", parts: [
        { id: "tool:ix", seq: 0, kind: "tool", tool_call: { id: "ix", name: "system.interaction_request", status: "done", result: "asked" } },
        { id: "tool:a", seq: 1, kind: "tool", tool_call: { id: "a", name: "workspace.list_dir", status: "done" } },
        { id: "tool:b", seq: 2, kind: "tool", tool_call: { id: "b", name: "workspace.run", is_error: true, args: { command: "ls" } } },
      ] },
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    const rows = within(group).getAllByTestId("turn-tool-activity");
    expect(rows.map((r) => r.getAttribute("data-tool-id"))).toEqual(["a", "b"]);
    expect(rows[0].tagName).toBe("DIV");
    expect(within(rows[0]).getByText("Completed")).toHaveClass("sr-only");
    expect(rows[1].tagName).toBe("DETAILS");
    expect(within(rows[1]).getByText("Failed")).not.toHaveClass("sr-only");
  });

  it("clamps long tool output to a few lines with Show more (U10)", () => {
    const long = Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\n");
    resetStoreForRender([
      { id: "u1", role: "user", text: "go" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "", exit_reason: "stop", parts: [
        { id: "tool:s", seq: 0, kind: "tool", tool_call: { id: "s", name: "skill.read", status: "done", result: long } },
      ] },
    ]);
    wrap(<Chat />);
    const row = screen.getByTestId("turn-tool-activity");
    const pre = row.querySelector("pre");
    expect(pre).toHaveClass("line-clamp-6");
    fireEvent.click(within(row).getByRole("button", { name: "Show more" }));
    expect(pre).not.toHaveClass("line-clamp-6");
    expect(within(row).getByRole("button", { name: "Show less" })).toHaveAttribute("aria-expanded", "true");
  });

  it("groups source chips with the answer, before the error card (U15)", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "go" },
      { id: "a1", role: "assistant", turn_id: "tt", text: "Answer", sources: ["github.com"], exit_reason: "error", error: "Provider failed",
        parts: [{ id: "speech:1", seq: 0, kind: "speech", role: "final", text: "Answer" }] },
    ]);
    wrap(<Chat />);
    const pills = screen.getByTestId("source-pills");
    const error = screen.getByTestId("chat-inline-error");
    expect(pills.compareDocumentPosition(error) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(error).toHaveTextContent("Provider error — progress saved");
  });
});

describe("UI pass 1 chrome (U13/U14)", () => {
  it("treats server placeholder titles as Untitled", () => {
    expect(displaySessionTitle({ place: "web:1", title: "New chat" }, "Untitled")).toBe("Untitled");
    expect(displaySessionTitle({ place: "web:1", title: "Chat baru" }, "Untitled")).toBe("Untitled");
    expect(displaySessionTitle({ place: "web:1", title: "Rapat" }, "Untitled")).toBe("Rapat");
  });

  it("shows service status in the chat header only when degraded", () => {
    resetStoreForRender([]);
    const { unmount } = wrap(<Chat />);
    expect(screen.queryByText("Service online")).not.toBeInTheDocument();
    unmount();
    resetStoreForRender([]);
    useStore.setState((s) => ({ status: s.status ? { ...s.status, gateway_online: false } : s.status }));
    wrap(<Chat />);
    expect(screen.getAllByText("Service offline").length).toBeGreaterThan(0);
  });
});
