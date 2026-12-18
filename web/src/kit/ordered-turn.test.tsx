import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { defaultApiClient, setMonoApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import { applyEnvelope, committedTurnText, emptyView, isTurnWaiting } from "../lib/turnParts";
import { displaySessionTitle } from "../lib/utils";
import { useStore } from "../store";
import type { UiMessage } from "../api/types";
import { asstMsg, ev, frames } from "../test-utils/turnFrames";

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
    const view = frames("tt", [
      ev.status("running"),
      ev.speech("act-1", "Saya buat dulu.", "opening"),
      ev.tool("act-2", "workspace.run", "running"),
      ev.tool("act-2", "workspace.run", "completed", { result: { exit_code: 0 } }),
      ev.speech("act-3", "Selesai."),
    ]).reduce(applyEnvelope, emptyView());
    expect(view.parts.map((p) => p.id)).toEqual(["speech:act-1", "tool:act-2", "speech:act-3"]);
    expect(view.parts[1]).toMatchObject({ seq: 3, state: "completed" });
    expect(committedTurnText(view.parts)).toBe("Saya buat dulu.\n\nSelesai.");
    expect(isTurnWaiting("waiting_background")).toBe(true);
    expect(isTurnWaiting("waiting_model")).toBe(false);
  });
});

describe("ordered assistant turn rendering", () => {
  it("renders speech, expandable tool, task, job, artifact and approval parts in one message with one toolbar", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat laporan" },
      asstMsg("a1", [
        ev.reasoning(1, "Plan the report.", 4000),
        ev.speech("act-1", "Saya buat dulu.", "opening"),
        ev.tool("act-2", "workspace.run", "completed", { args: { command: "echo hi" }, result: { exit_code: 0, stdout: "hi" } }),
        ev.tasks([{ id: "step-1", title: "Tulis laporan", status: "completed" }, { id: "step-2", title: "Verifikasi file", status: "completed" }], false),
        ev.job("bg-1", "exited", { command: "sleep 15", exit_code: 0, output_preview: "done" }),
        ev.artifact("art-1", "Laporan"),
        ev.approval("act-2", "approved"),
        ev.media(1, [{ kind: "document", filename: "laporan.docx", path: "laporan.docx", mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document" }]),
        ev.speech("act-3", "Selesai."),
      ]),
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
    // Every part node carries its stable identity for the live==reload replay assertion.
    const ids = [...container.querySelectorAll("[data-part-id]")].map((n) => n.getAttribute("data-part-id"));
    expect(ids).toEqual(expect.arrayContaining(["speech:act-1", "tool:act-2", "tasks", "job:bg-1", "approval:act-2", "speech:act-3", "artifact:art-1", "media:1"]));
    // Delivery cards retain their position relative to speech.
    const finalSpeech = container.querySelector('[data-speech-role="final"]') as HTMLElement;
    const artifactCard = screen.getByTestId("linked-artifact-card");
    const mediaList = screen.getByTestId("assistant-media-list");
    expect(mediaList.compareDocumentPosition(finalSpeech) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(artifactCard.compareDocumentPosition(mediaList) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // Completed Thought disclosure has no green success check icon; its duration is the model time.
    const block = screen.getByTestId("reasoning-block");
    expect(block).toHaveTextContent(/Thought for 4s/i);
    expect(block.querySelector(".text-ok")).toBeNull();
    // Tool row is expandable and shows sanitized input/output.
    fireEvent.click(within(screen.getByTestId("turn-tool-activity")).getByText(/workspace\.run/i));
    expect(screen.getByTestId("turn-tool-activity")).toHaveTextContent("echo hi");
  });

  it("shows active ordered status without toolbar while running and hides it on completion", async () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "stream" },
      asstMsg("a1", [ev.speech("act-1", "Saya buat dulu.", "opening")], {
        status: "running",
        activity: { kind: "tool", label_key: "activity.tool", tool_name: "web.search", since_ms: Date.now(), last_event_ms: Date.now() },
        extra: { started_at: new Date().toISOString() },
      }),
    ]);
    wrap(<Chat />);
    expect(screen.getByTestId("ordered-turn-status")).toBeInTheDocument();
    expect(screen.queryByTestId("message-toolbar")).toBeNull();
    await act(async () => {
      useStore.setState({
        messages: [
          { id: "u1", role: "user", text: "stream" },
          asstMsg("a1", [ev.speech("act-1", "Saya buat dulu.", "opening"), ev.speech("act-3", "Selesai.")], { extra: { duration_ms: 2000 } }),
        ],
      });
    });
    expect(screen.queryByTestId("ordered-turn-status")).toBeNull();
    expect(screen.getAllByTestId("message-toolbar")).toHaveLength(1);
  });

  it("resolveApproval never opens a second stream while this tab's stream is open, and re-attaches by cursor otherwise", async () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat janji" },
      asstMsg("a1", [ev.speech("act-1", "Saya perlu izin."), ev.approval("act-9", "pending")], { turnId: "turn-3", status: "requires_action", reason: "approval" }),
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
    const active = vi.spyOn(defaultApiClient, "getActiveTurns").mockResolvedValue([
      { turn_id: "turn-3", soul_id: "soul", place: "web:recent", started_at_ms: 1, status: "running" },
    ]);
    const streamTurn = vi.spyOn(defaultApiClient, "streamTurn").mockImplementation(async function* () {
      yield* frames("turn-3", [ev.approval("act-9", "approved"), ev.speech("act-4", "Dibuat."), ev.status("completed")], 4);
    });
    await act(async () => {
      await useStore.getState().resolveApproval("act-9", "approved");
    });
    await vi.waitFor(() => expect(streamTurn).toHaveBeenCalledTimes(1));
    expect(active).toHaveBeenCalled();
    const msg = useStore.getState().messages.find((m) => m.id === "a1");
    expect(msg?.status).toBe("completed");
    const approval = msg?.parts?.find((p) => p.kind === "approval");
    expect(approval && approval.kind === "approval" ? approval.decision : undefined).toBe("approved");
  });
});

describe("ordered thought reasoning, sanitized tool cards and error mapping", () => {
  it("shows real reasoning in the collapsed Thought and no duplicate tool list", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "riset" },
      asstMsg("a1", [
        ev.reasoning(1, "I should check the source first. Then summarize it.", 3000),
        ev.tool("act-1", "workspace.run", "completed", {
          args: { command: "curl http://127.0.0.1:4319/api/relay/chat/completions" },
          result: { exit_code: 0, stdout: "xmlns http://schemas.openxmlformats.org/spreadsheetml/2006/main" },
        }),
        ev.speech("act-2", "Selesai."),
      ]),
    ]);
    wrap(<Chat />);
    const block = screen.getByTestId("turn-tool-group");
    expect(block).not.toHaveAttribute("open");
    expect(block.querySelector("summary")).toHaveTextContent("Worked for 3s");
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
      asstMsg("a1", [ev.speech("act-1", "File sudah dibuat.")], {
        turnId: "turn-e1", status: "failed",
        extra: { error: "The connection to the AI provider was interrupted. Retry to continue.", error_code: "provider_connection_failed" },
      }),
    ]);
    const { unmount } = wrap(<Chat />);
    expect(screen.getByTestId("chat-inline-error")).toHaveTextContent("Provider error — progress saved");
    expect(screen.getByTestId("chat-inline-error")).not.toHaveTextContent("Delivery notice");
    unmount();

    resetStoreForRender([
      { id: "u2", role: "user", text: "kirim file" },
      asstMsg("a2", [ev.speech("act-2", "File sudah dibuat.")], {
        turnId: "turn-e2", status: "failed",
        extra: { error: "Delivery refused.", error_code: "delivery_refused" },
      }),
    ]);
    wrap(<Chat />);
    expect(screen.getByTestId("chat-inline-error")).toHaveTextContent("Delivery notice");
  });
});

describe("round 2 UI fixes", () => {
  it("dedupes a linked artifact card when chat.send_media delivers the same title", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "simpan esai" },
      asstMsg("a1", [
        ev.speech("act-1", "Selesai."),
        ev.artifact("essay", "Pendidikan di Indonesia"),
        ev.media(1, [{ kind: "document", path: "esai.md", filename: "esai.md", mime_type: "text/markdown", title: "Pendidikan di Indonesia", presentation: "artifact" }]),
      ]),
    ]);
    wrap(<Chat />);
    expect(screen.queryByTestId("linked-artifact-card")).toBeNull();
    expect(screen.getByTestId("assistant-media-list")).toBeInTheDocument();
  });

  it("groups consecutive tool rows into one collapsible group", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "riset" },
      asstMsg("a1", [
        ev.tool("act-1", "web.search", "completed", { args: { query: "berita" } }),
        ev.tool("act-2", "workspace.run", "completed", { args: { command: "echo hi" } }),
        ev.tool("act-3", "artifact.read", "error", { is_error: true }),
        ev.speech("act-4", "Selesai."),
      ]),
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    expect(group).toHaveTextContent(/Worked for/i);
    expect(group).toHaveTextContent("· 3");
    expect(group).toHaveTextContent("2 ✓ · 1 ✕");
    expect(within(group).getAllByTestId("turn-tool-activity")).toHaveLength(3);
  });

  it("renders skill.read input and flattened skill content in the expanded card", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "buat halaman" },
      asstMsg("a1", [
        ev.tool("act-1", "skill.read", "completed", {
          label_i18n: { en: "Reading skill", id: "Membaca skill" },
          completed_label_i18n: { en: "Read skill", id: "Membaca skill" },
          args: { slug: "frontend-interactive" },
          result: { slug: "frontend-interactive", name: "Interactive Frontend & Web Apps", content: "# Interactive Frontend & Web Apps" },
        }),
        ev.speech("act-2", "Selesai."),
      ]),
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
  const tools = (states: ("completed" | "error")[]) => states.map((state, n) => ev.tool(`t${n}`, "web.search", state, state === "error" ? { is_error: true } : {}));

  it("T33 shows count plus per-state breakdown, never the total as failed", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      asstMsg("a1", tools(["completed", "completed", "completed", "completed", "completed", "error"])),
    ]);
    wrap(<Chat />);
    const group = screen.getByTestId("turn-tool-group");
    expect(group).toHaveTextContent("· 6");
    expect(group).toHaveTextContent("5 ✓ · 1 ✕");
    expect(group).not.toHaveTextContent("6 ✕");
  });

  it("7.1 keeps progress speech between separate collapsed tool segments", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      asstMsg("a1", [
        ev.speech("s0", "A", "opening"),
        ev.tool("t1", "web.search", "completed"),
        ev.speech("s1", "B", "progress"),
        ev.tool("t3", "web.search", "completed"),
        ev.tool("t4", "web.search", "completed"),
      ]),
    ]);
    wrap(<Chat />);
    const groups = screen.getAllByTestId("turn-tool-group");
    expect(groups.map((g) => within(g).getAllByTestId("turn-tool-activity").length)).toEqual([1, 2]);
    expect(groups.every((g) => !g.hasAttribute("open"))).toBe(true);
    expect(groups[1].querySelector("summary")).toHaveTextContent(/· 2 ✓$/);
    expect(groups[1].querySelector("summary")).not.toHaveTextContent("· 2 · 2");
    const speech = screen.getByText("B");
    expect(groups[0].compareDocumentPosition(speech) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(groups[1].compareDocumentPosition(speech) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy();
  });

  it("T34 keeps a Waiting indicator with elapsed time while parked on a background job", () => {
    const now = Date.now();
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      asstMsg("a1", [ev.speech("s0", "A", "opening"), ev.job("j1", "running", { command: "sleep 99" })], {
        status: "requires_action",
        reason: "background_job",
        activity: { kind: "waiting", label_key: "activity.waiting_background", since_ms: now - 72_000, last_event_ms: now - 72_000 },
        extra: { started_at: new Date(now - 200_000).toISOString() },
      }),
    ]);
    wrap(<Chat />);
    const status = screen.getByTestId("ordered-turn-status");
    expect(status).toHaveTextContent("Waiting");
    expect(screen.getByTestId("waiting-elapsed")).toHaveTextContent(/1m 1[0-9]s/);
  });

  it("T30 two consecutive question parts render with answered state", () => {
    resetStoreForRender([
      { id: "u1", role: "user", text: "x" },
      asstMsg("a1", [
        ev.speech("s0", "A", "opening"),
        ev.question({ id: "ix-1", header: "", question: "Format apa?", answers: ["ringkasan"] }, "answered"),
        ev.question({ id: "ix-2", header: "", question: "Isi catatan rapat" }),
      ], { status: "requires_action", reason: "question" }),
    ]);
    wrap(<Chat />);
    const cards = screen.getAllByTestId("turn-question-card");
    expect(cards).toHaveLength(2);
    expect(cards[0]).toHaveTextContent("ringkasan");
    expect(cards[1]).toHaveTextContent("Isi catatan rapat");
  });
});

describe("T30 store question sync", () => {
  it("replyQuestion re-attaches the same turn by cursor only when no stream is open; the part flips via the stream", async () => {
    resetStoreForRender([
      asstMsg("a1", [ev.question({ id: "ix-1", header: "", question: "Format?" })], { status: "requires_action", reason: "question" }),
    ]);
    const { api } = await import("../api/client");
    vi.spyOn(api, "replyQuestion").mockResolvedValue({ turn_id: "tt", place: "web:recent" });
    vi.spyOn(api, "getActiveTurns").mockResolvedValue([{ turn_id: "tt", soul_id: "soul", place: "web:recent", started_at_ms: 1, status: "running" }]);
    const streamTurn = vi.spyOn(api, "streamTurn").mockImplementation(async function* () {
      yield* frames("tt", [ev.question({ id: "ix-1", header: "", question: "Format?", answers: ["ringkasan"] }, "answered"), ev.status("running"), ev.speech("s", "ok"), ev.status("completed")], 4);
    });
    await useStore.getState().replyQuestion("a1", "ix-1", ["ringkasan"]);
    await vi.waitFor(() => expect(streamTurn).toHaveBeenCalledTimes(1));
    const part = useStore.getState().messages[0].parts?.find((p) => p.kind === "question");
    await vi.waitFor(() => expect(useStore.getState().messages[0].status).toBe("completed"));
    expect(part?.kind).toBe("question");
    const settled = useStore.getState().messages[0].parts?.find((p) => p.kind === "question");
    expect(settled?.kind === "question" && settled.state).toBe("answered");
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
      asstMsg("a1", [ev.tasks(tasks)], { status: "running" }),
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
      asstMsg("a1", [ev.tasks(tasks)], { status: "failed", extra: { error: "Provider failed" } }),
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
      asstMsg("a1", [
        ev.tool("ix", "system.interaction_request", "completed", { result: "asked" }),
        ev.question({ id: "ix" }, "answered"),
        ev.tool("a", "workspace.list_dir", "completed"),
        ev.tool("b", "workspace.run", "error", { is_error: true, args: { command: "ls" } }),
      ]),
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
      asstMsg("a1", [ev.tool("s", "skill.read", "completed", { result: long })]),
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
      asstMsg("a1", [ev.speech("1", "Answer")], { status: "failed", extra: { sources: ["github.com"], error: "Provider failed" } }),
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
