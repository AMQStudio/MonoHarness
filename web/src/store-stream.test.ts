import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { lateAnswerLast, pendingHere, useStore } from "./store";
import { setMonoApiClient, type MonoApiClient } from "./kit/client";
import type { AttachmentInfo, TurnEnvelope, UiMessage } from "./api/types";
import { mockApi } from "./test-utils/mockApi";
import { completedTurn, ev, frames, replyStream, streamOf } from "./test-utils/turnFrames";

type StreamEvent = TurnEnvelope;

const info: AttachmentInfo = {
  handle: "att:web:abc123",
  filename: "a.pdf",
  mime_type: "application/pdf",
  size_bytes: 3,
  kind: "file",
};

let uploadImpl: (file: File) => Promise<AttachmentInfo>;
let streamImpl: (place: string, body: unknown, signal: AbortSignal) => AsyncGenerator<StreamEvent>;
let streamTurnCalls: { turnId: string; after?: number }[] = [];
let streamCalls: string[][] = [];
let streamTurnImpl: (turnId: string, after?: number) => AsyncGenerator<StreamEvent> = () => eventsOf([]);

function installFakeClient() {
  const fake = {
    uploadAttachment: (file: File) => uploadImpl(file),
    listMessages: async () => ({ messages: [] }),
    streamTurn: (turnId: string, _signal?: AbortSignal, after?: number) => {
      streamTurnCalls.push({ turnId, after });
      return streamTurnImpl(turnId, after);
    },
    streamChat: (place: string, body: unknown, signal: AbortSignal) => {
      const handles =
        body && typeof body === "object" && "attachments" in body && Array.isArray(body.attachments)
          ? body.attachments.filter((v): v is string => typeof v === "string")
          : [];
      streamCalls.push(handles);
      return streamImpl(place, body, signal);
    },
  };
  // Test double for the injected client boundary; only the two methods the
  // store calls in these tests are provided.
  setMonoApiClient(fake as unknown as MonoApiClient);
}

const eventsOf = streamOf;

beforeEach(() => {
  streamCalls = [];
  streamTurnCalls = [];
  streamTurnImpl = () => eventsOf([]);
  uploadImpl = async () => info;
  streamImpl = () => replyStream("ok");
  installFakeClient();
  useStore.setState({
    activeSoulId: null,
    activePlace: "web:test-place",
    messagesByPlace: {},
    messages: [],
    pendingAttachments: [],
    isStreaming: false,
    toasts: [],
  });
});

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("upload-on-add attachments", () => {
  it("uploads immediately, blocks send while uploading, then sends with handle", async () => {
    let resolveUpload: (v: AttachmentInfo) => void = () => undefined;
    uploadImpl = () => new Promise<AttachmentInfo>((resolve) => { resolveUpload = resolve; });
    installFakeClient();

    useStore.getState().addPendingFiles([new File(["x"], "a.pdf", { type: "application/pdf" })]);
    let pending = useStore.getState().pendingAttachments;
    expect(pending).toHaveLength(1);
    expect(pending[0].uploading).toBe(true);
    expect(pending[0].handle).toBeUndefined();

    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(0);

    resolveUpload(info);
    await vi.waitFor(() => {
      pending = useStore.getState().pendingAttachments;
      expect(pending[0]?.handle).toBe(info.handle);
      expect(pending[0]?.uploading).toBe(false);
    });

    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(1);
    expect(streamCalls[0]).toEqual([info.handle]);
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("ok");
  });

  it("failed upload marks the chip error and blocks send", async () => {
    uploadImpl = async () => { throw new Error("boom"); };
    installFakeClient();
    useStore.getState().addPendingFiles([new File(["x"], "a.pdf", { type: "application/pdf" })]);
    await vi.waitFor(() => {
      const pending = useStore.getState().pendingAttachments;
      expect(pending[0]?.uploading).toBe(false);
      expect(pending[0]?.error).toBeTruthy();
    });
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(0);
    expect(useStore.getState().pendingAttachments).toHaveLength(1);
  });
});

describe("a file waits in the chat it was added in", () => {
  it("does not go with a message to another chat", async () => {
    useStore.getState().addPendingFiles([new File(["x"], "a.pdf", { type: "application/pdf" })]);
    await vi.waitFor(() => expect(useStore.getState().pendingAttachments[0]?.handle).toBe(info.handle));
    useStore.setState({ activePlace: "web:other", messages: [] });
    expect(pendingHere(useStore.getState())).toEqual([]);
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toEqual([[]]);

    useStore.setState({ activePlace: "web:test-place", messages: [] });
    await useStore.getState().sendMessage("here it is");
    expect(streamCalls[1]).toEqual([info.handle]);
    expect(useStore.getState().pendingAttachments).toEqual([]);
  });
});

describe("older messages", () => {
  const page = (from: number, count: number): UiMessage[] => Array.from({ length: count }, (_, i) => ({ id: `m${from + i}`, role: "user", text: "x" }));

  it("are there once when two pages overlap", async () => {
    mockApi({ listMessages: { messages: page(0, 11), older: undefined } });
    setMonoApiClient(null);
    useStore.setState({ messages: page(10, 5), messagesByPlace: { "web:test-place": page(10, 5) }, olderByPlace: { "web:test-place": "c1" } });
    await useStore.getState().loadOlder("web:test-place");
    expect(useStore.getState().messages.map((m) => m.id)).toEqual(page(0, 15).map((m) => m.id));
  });
});

describe("token pacer", () => {
  it("coalesces bursty deltas into few patches with full text preserved", async () => {
    const chunks = Array.from({ length: 20 }, (_, i) => String.fromCharCode(97 + i));
    streamImpl = () => eventsOf(frames("turn-pace", [
      ev.status("running"),
      ...chunks.map((c) => ev.delta(c)),
      ev.speech("a1", chunks.join("")),
      ev.status("completed"),
    ]));
    installFakeClient();

    let patches = 0;
    let lastText = "";
    const unsub = useStore.subscribe((s) => {
      const m = s.messages.find((x) => x.role === "assistant");
      const text = `${m?.text ?? ""}${m?.preview_text ?? ""}`;
      if (text !== lastText) {
        patches += 1;
        lastText = text;
      }
    });
    await useStore.getState().sendMessage("hello");
    unsub();

    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe(chunks.join(""));
    expect(assistant?.preview_text).toBeUndefined();
    expect(patches).toBeLessThan(20);
    expect(patches).toBeGreaterThanOrEqual(1);
  });

  it("a final upsert is authoritative over the streamed draft (no duplication)", async () => {
    streamImpl = () => eventsOf(frames("turn-auth", [
      ev.status("running"),
      ev.delta("Hello wor"),
      ev.delta("ld, draft"),
      ev.speech("a1", "Hello world, final"),
      ev.status("completed"),
    ]));
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("Hello world, final");
    expect(assistant?.parts?.map((p) => p.id)).toEqual(["speech:a1"]);
  });
});

describe("transient 401 retry", () => {
  it("retries once after a content-free 401 and succeeds", async () => {
    let calls = 0;
    const bodies: unknown[] = [];
    streamImpl = (_place, body) => {
      calls += 1;
      bodies.push(body);
      return calls === 1
        ? eventsOf(completedTurn("turn-401", [ev.notice("HTTP 401 unauthorized", "upstream_error")], "failed", { code: "upstream_error", message: "HTTP 401 unauthorized", upstream_status: 401 }))
        : replyStream("recovered");
    };
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(2);
    // The history keeps the message once: the retry stands in for the failed turn.
    expect(bodies[1]).toMatchObject({ text: "hello", replaces_turn: "turn-401" });
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("recovered");
    expect(assistant?.error).toBeUndefined();
  }, 15000);

  it("never retries delivery_refused or after content arrived", async () => {
    streamImpl = () => eventsOf(completedTurn("turn-dr", [], "failed", { code: "delivery_refused", message: "HTTP 401 delivery_refused", upstream_status: 401 }));
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(1);

    streamCalls = [];
    streamImpl = () => eventsOf(completedTurn("turn-partial", [ev.speech("a1", "partial")], "failed", { code: "upstream_error", message: "HTTP 401 unauthorized", upstream_status: 401 }));
    installFakeClient();
    useStore.setState({ messages: [], isStreaming: false });
    await useStore.getState().sendMessage("hello again");
    expect(streamCalls).toHaveLength(1);
  }, 15000);
});

describe("cross-session isolation", () => {
  it("keeps Session B messages & steps 100% clean while Session A streams in background", async () => {
    let pushA: ((e: StreamEvent) => void) | null = null;
    let finishA: (() => void) | null = null;
    const listMessagesMap: Record<string, UiMessage[]> = {
      "web:soul:a": [],
      "web:soul:b": [{ id: "b-prev", role: "user", text: "Hello B" }],
    };
    const fake = {
      listMessages: async (place: string) => ({ messages: [...(listMessagesMap[place] ?? [])] }),
      listQuestions: async () => [],
      streamChat: (_place: string) => ({
        async *[Symbol.asyncIterator]() {
          const queue: StreamEvent[] = [];
          let notify: (() => void) | null = null;
          let closed = false;
          pushA = (e) => {
            queue.push(e);
            notify?.();
            notify = null;
          };
          finishA = () => {
            closed = true;
            notify?.();
            notify = null;
          };
          while (!closed || queue.length > 0) {
            if (queue.length > 0) {
              yield queue.shift()!;
              continue;
            }
            await new Promise<void>((resolve) => {
              notify = resolve;
            });
          }
        },
      }),
    };
    setMonoApiClient(fake as unknown as MonoApiClient);
    useStore.setState({
      activeSoulId: "soul",
      activePlace: "web:soul:a",
      messagesByPlace: { "web:soul:a": [], "web:soul:b": [...listMessagesMap["web:soul:b"]] },
      messages: [],
      streamingByPlace: {},
      isStreaming: false,
    });

    const sendPromise = useStore.getState().sendMessage("Write a long story");
    await vi.waitFor(() => {
      expect(pushA).not.toBeNull();
    });

    await useStore.getState().selectSession("web:soul:b");
    expect(useStore.getState().activePlace).toBe("web:soul:b");
    expect(useStore.getState().isStreaming).toBe(false);

    for (const f of completedTurn("turn-a", [
      ev.reasoning(1, "Plotting Session A chapters."),
      ev.tool("tc-vision", "workspace.read_binary", "completed", { result: "ok" }),
      ev.speech("a1", "Once upon a time in Session A..."),
    ])) pushA!(f);
    finishA!();
    await sendPromise;

    const stateB = useStore.getState();
    expect(stateB.activePlace).toBe("web:soul:b");
    expect(stateB.messages).toHaveLength(1);
    expect(stateB.messages[0].text).toBe("Hello B");
    expect(JSON.stringify(stateB.messages)).not.toContain("Session A");
    expect(JSON.stringify(stateB.messages)).not.toContain("read_binary");

    const msgsA = stateB.messagesByPlace["web:soul:a"] ?? [];
    const asstA = msgsA.find((m) => m.role === "assistant");
    expect(asstA?.text).toContain("Once upon a time in Session A...");
    expect(asstA?.parts?.find((p) => p.kind === "tool")).toMatchObject({ name: "workspace.read_binary" });
    expect(asstA?.parts?.flatMap((p) => (p.kind === "reasoning" ? [p.text] : [])).join("\n\n")).toContain("Plotting Session A chapters.");
  });

  it("retry keeps committed speech and shows the retry part; the draft is not duplicated", async () => {
    streamImpl = () => eventsOf(frames("turn-retry", [
      ev.status("running"),
      ev.speech("a1", "Baik, sebentar ya.", "opening"),
      ev.delta("Mulai lagi"),
      ev.retry(1),
      ev.retry(1, "resumed"),
      ev.speech("a2", "Ini hasil akhirnya."),
      ev.status("completed"),
    ]));
    installFakeClient();
    await useStore.getState().sendMessage("Simpan.");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("Baik, sebentar ya.\n\nIni hasil akhirnya.");
    expect(assistant?.parts?.find((p) => p.kind === "retry")).toMatchObject({ state: "resumed" });
    expect(assistant?.preview_text).toBeUndefined();
  });
});

describe("single open stream per turn (HITL does not close the stream)", () => {
  it("a parked approval keeps the stream open, resumes on the same stream, and never opens a second one", async () => {
    let release: (() => void) | null = null;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    streamImpl = async function* () {
      yield* frames("turn-park-1", [
        ev.status("running"),
        ev.speech("a1", "Siap, saya mulai.", "opening"),
        ev.reasoning(1, "Step one. Step two."),
        ev.tool("t1", "system.schedule_manage", "awaiting_approval"),
        ev.approval("t1", "pending"),
        ev.status("requires_action", "approval"),
      ]);
      await gate;
      yield* frames("turn-park-1", [
        ev.approval("t1", "approved"),
        ev.status("running"),
        ev.tool("t1", "system.schedule_manage", "completed"),
        ev.speech("a2", "Selesai."),
        ev.status("completed"),
      ], 7);
    };
    installFakeClient();
    const send = useStore.getState().sendMessage("hello");
    await vi.waitFor(() => {
      const a = useStore.getState().messages.find((m) => m.role === "assistant");
      expect(a?.status).toBe("requires_action");
    });
    const parked = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(parked?.phase).toBe("approval_wait");
    expect(parked?.pending).toBe(false);
    expect(parked?.parts?.flatMap((p) => (p.kind === "reasoning" ? [p.text] : [])).join("\n\n")).toContain("Step one.");
    expect(useStore.getState().streamingByPlace["web:test-place"]).toBeUndefined();
    release!();
    await send;
    const done = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(done?.status).toBe("completed");
    expect(done?.text).toBe("Siap, saya mulai.\n\nSelesai.");
    expect(streamCalls).toHaveLength(1);
    expect(streamTurnCalls).toHaveLength(0);
  });

  it("resumes a dropped stream with the last durable seq as the cursor", async () => {
    streamImpl = () => eventsOf(frames("turn-drop", [
      ev.status("running"),
      ev.speech("a1", "First part.", "opening"),
      ev.delta("never seen"),
    ]));
    streamTurnImpl = () => eventsOf(frames("turn-drop", [ev.speech("a2", "Second part."), ev.status("completed")], 3));
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    await vi.waitFor(() => expect(streamTurnCalls).toHaveLength(1), { timeout: 4000 });
    expect(streamTurnCalls[0]).toEqual({ turnId: "turn-drop", after: 2 });
    await vi.waitFor(() => {
      expect(useStore.getState().messages.find((m) => m.role === "assistant")?.status).toBe("completed");
    }, { timeout: 4000 });
    expect(useStore.getState().messages.find((m) => m.role === "assistant")?.text).toBe("First part.\n\nSecond part.");
  }, 15000);

  it("a resync frame replaces the whole message view without losing parts", async () => {
    streamImpl = () => eventsOf([
      ...frames("turn-resync", [ev.status("running"), ev.speech("a1", "Old.")]),
      {
        v: 2, turn_id: "turn-resync", seq: 9, ts: 0,
        ev: {
          type: "resync", status: "running",
          parts: [
            { id: "speech:a1", seq: 2, step: 1, status: "done", t0: 0, kind: "speech", role: "final", text: "Old." },
            { id: "tool:t9", seq: 3, step: 1, status: "done", t0: 0, kind: "tool", call_id: "t9", name: "a.b", state: "completed" },
          ],
        },
      } as StreamEvent,
      ...frames("turn-resync", [ev.speech("a3", "New."), ev.status("completed")], 10),
    ]);
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.parts?.map((p) => p.id)).toEqual(["speech:a1", "tool:t9", "speech:a3"]);
  });
});

describe("a channel message whose addressee is still being found out", () => {
  it("keeps the message under the server's id, shows its preview in the list, no answer yet and no error", async () => {
    streamImpl = () => eventsOf([{ v: 2, turn_id: "", seq: 0, ts: 1, ev: { type: "route_pending", place: "web:test-place", message_id: "41" } } as unknown as StreamEvent]);
    installFakeClient();
    const prevConversations = useStore.getState().conversations;
    useStore.setState({
      conversations: [{ place: "web:test-place", kind: "channel", title: "Panitia", members: ["soul", "bot-2"], main: "soul", last_message: null, unread_count: 0, active_schedule_count: 0, running: [] }],
    });
    try {
      await useStore.getState().sendMessage("Who can check the price?");
      const state = useStore.getState();
      expect(state.messages).toMatchObject([{ id: "41", role: "user", text: "Who can check the price?", route: null }]);
      expect(state.conversations[0]?.last_message).toMatchObject({ from: "person", text: "Who can check the price?" });
      expect(state.isStreaming).toBe(false);
      expect(state.toasts).toEqual([]);
    } finally {
      useStore.setState({ conversations: prevConversations });
    }
  });
});

describe("a message that changes while an answer is written", () => {
  it("is read again once the answer is done", async () => {
    let tell: (ev: Record<string, unknown>) => void = () => undefined;
    let finish: () => void = () => undefined;
    const gate = new Promise<void>((done) => { finish = done; });
    const [running, said, done] = completedTurn("t1", [ev.speech("s", "Here is the card.")]);
    streamImpl = async function* () { yield running; yield said; await gate; yield done; };
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const listMessages = vi.fn(async () => ({ messages: [{ id: "m", role: "assistant", soul_id: "soul", text: "with the card" }] as UiMessage[] }));
    Object.assign(getMonoApiClient(), { listMessages, getActiveTurns: async () => [], subscribeEvents: (cb: typeof tell) => { tell = cb; return () => undefined; } });
    await useStore.getState().init().catch(() => undefined);
    useStore.setState({ activePlace: "web:test-place" });
    listMessages.mockClear();
    const sent = useStore.getState().sendMessage("Delete Koki");
    await vi.waitFor(() => expect(useStore.getState().messages.at(-1)?.text).toContain("Here is"));
    tell({ type: "message_changed", place: "web:test-place", message_id: "prop-1" });
    expect(listMessages).not.toHaveBeenCalled();
    finish();
    await sent;
    await vi.waitFor(() => expect(useStore.getState().messages.map((m) => m.text)).toEqual(["with the card"]));
  });

  it("applies a resolved channel route immediately even while an answer is streaming", async () => {
    let tell: (ev: Record<string, unknown>) => void = () => undefined;
    let finish: () => void = () => undefined;
    const gate = new Promise<void>((done) => { finish = done; });
    const [running, said, done] = completedTurn("t-route", [ev.speech("s", "On it.")]);
    streamImpl = async function* () { yield running; yield said; await gate; yield done; };
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const listMessages = vi.fn(async () => ({ messages: useStore.getState().messages }));
    Object.assign(getMonoApiClient(), { listMessages, getActiveTurns: async () => [], subscribeEvents: (cb: typeof tell) => { tell = cb; return () => undefined; } });
    await useStore.getState().init().catch(() => undefined);
    useStore.setState({
      activePlace: "web:test-place",
      messages: [{ id: "41", role: "user", text: "Fail main", route: null }],
    });
    const sent = useStore.getState().sendMessage("Follow up");
    try {
      await vi.waitFor(() => expect(useStore.getState().isStreaming).toBe(true));
      tell({
        type: "message_changed",
        place: "web:test-place",
        message_id: 41,
        route: { to: ["soul"], in_turn: false, sure: true, why: "director" },
      });
      expect(useStore.getState().messages.find((m) => m.id === "41")?.route).toEqual({
        to: ["soul"], in_turn: false, sure: true, why: "director",
      });
    } finally {
      finish();
      await sent;
    }
  });

  it("sends a follow-up in a channel instead of dropping it when one turn finishes while another is still streaming", async () => {
    streamImpl = () => eventsOf([{ v: 2, turn_id: "", seq: 0, ts: 1, ev: { type: "route_pending", place: "web:test-place", message_id: "99" } } as unknown as StreamEvent]);
    installFakeClient();
    const prevConversations = useStore.getState().conversations;
    useStore.setState({
      activePlace: "web:test-place",
      streamingByPlace: { "web:test-place": true },
      isStreaming: true,
      conversations: [{ place: "web:test-place", kind: "channel", title: "Panitia", members: ["soul", "nara"], main: "soul", last_message: null, unread_count: 0, active_schedule_count: 0, running: [] }],
    });
    try {
      await useStore.getState().submit("Follow up while Nara still runs");
      expect(useStore.getState().messages.at(-1)).toMatchObject({ id: "99", role: "user", text: "Follow up while Nara still runs", route: null });
    } finally {
      useStore.setState({ conversations: prevConversations, streamingByPlace: {}, isStreaming: false });
    }
  });
});

describe("an app that goes away while a message is sent", () => {
  it.each([
    ["shows what is on record there once it is back", true],
    ["keeps the message that never arrived", false],
  ])("%s", async (_, arrived) => {
    let connection: (lost: boolean) => void = () => undefined;
    // eslint-disable-next-line require-yield
    streamImpl = async function* () { throw new TypeError("network error"); };
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const messages = (arrived ? [{ id: "1", role: "user", text: "Keep it" }, { id: "2", role: "assistant", soul_id: "soul", text: "Kept." }] : []) as UiMessage[];
    const subscribeEvents = (_cb: unknown, lost: typeof connection) => { connection = lost; return () => undefined; };
    Object.assign(getMonoApiClient(), { listMessages: async () => ({ messages }), getActiveTurns: async () => [], subscribeEvents });
    await useStore.getState().init().catch(() => undefined);
    useStore.setState({ activePlace: "web:test-place", messages: [{ id: "0", role: "assistant", text: "Hello." } as UiMessage] });
    connection(false);
    await useStore.getState().sendMessage("Keep it");
    expect(useStore.getState().messages.at(-1)?.error_code).toBe("app_unreachable");
    connection(false);
    const shown = () => useStore.getState().messages.map((m) => m.error_code ?? m.text);
    await vi.waitFor(() => expect(shown()).toEqual(arrived ? ["Keep it", "Kept."] : ["Keep it", "app_unreachable"]));
  });
});

describe("an answer that ends while the page loads", () => {
  it("is shown, though it ended after the chat was read and before the page heard anything", async () => {
    let connection: (lost: boolean) => void = () => undefined;
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const said = { id: "1", role: "user", text: "Wait for it", turn_id: "t1" } as UiMessage;
    const half = { id: "2", role: "assistant", text: "", turn_id: "t1", pending: true } as UiMessage;
    const listMessages = vi.fn(async () => ({ messages: [said, { ...half, text: "There.", pending: false }] }));
    const ended = { turn_id: "t1", soul_id: "soul", place: "web:test-place", started_at_ms: 1, status: "completed" };
    Object.assign(getMonoApiClient(), { listMessages, getActiveTurns: async () => [ended], subscribeEvents: (_cb: unknown, lost: typeof connection) => { connection = lost; return () => undefined; } });
    await useStore.getState().init().catch(() => undefined);
    useStore.setState({ activePlace: "web:test-place", messages: [said, half], messagesByPlace: {} });
    listMessages.mockClear();
    connection(false);
    await vi.waitFor(() => expect(useStore.getState().messages.at(-1)).toMatchObject({ text: "There.", pending: false }));
    expect(listMessages).toHaveBeenCalledTimes(1);
  });
});

describe("a page that is loaded while an answer is written", () => {
  it("shows the answer from its first word", async () => {
    // The history holds the finished parts; the server sends the unfinished one from the start only.
    const running = { turn_id: "t-load", soul_id: "soul", place: "web:test-place", started_at_ms: 1, status: "running" };
    const note = { id: "speech:a1", seq: 2, step: 1, status: "done", t0: 0, kind: "speech", role: "opening", text: "I will look." };
    const stored = { id: "e2", role: "assistant", text: note.text, turn_id: "t-load", pending: true, status: "running", parts: [note] } as unknown as UiMessage;
    streamTurnImpl = (_, after) => eventsOf(frames("t-load", [
      ...(after ? [] : [ev.status("running"), ev.speech("a1", note.text, "opening"), ev.delta("Once upon")]),
      ev.delta(" a time"),
    ]));
    let connection: (lost: boolean) => void = () => undefined;
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    Object.assign(getMonoApiClient(), { listMessages: async () => ({ messages: [stored] }), getActiveTurns: async () => [], subscribeEvents: (_cb: unknown, lost: typeof connection) => { connection = lost; return () => undefined; } });
    await useStore.getState().init().catch(() => undefined);
    Object.assign(getMonoApiClient(), { getActiveTurns: async () => [running] });
    useStore.setState({ activePlace: "web:test-place", messages: [stored], messagesByPlace: {} });
    connection(false);
    await vi.waitFor(() => expect(useStore.getState().messages.at(-1)?.preview_text).toContain("a time"));
    expect(useStore.getState().messages).toMatchObject([{ text: "I will look.", preview_text: "Once upon a time" }]);
  });
});

describe("history that arrives while an answer is written", () => {
  it("keeps the person's message beside the answer of the same turn", async () => {
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const place = "web:test-place";
    const said = { id: "m1", role: "user", text: "Write a page", turn_id: "t1" } as UiMessage;
    const stored = { id: "e2", role: "assistant", text: "old copy", turn_id: "t1", pending: true } as UiMessage;
    const live = { id: "turn-t1", role: "assistant", text: "live", turn_id: "t1", pending: true } as UiMessage;
    Object.assign(getMonoApiClient(), { listMessages: async () => ({ messages: [said, stored] }), getActiveTurns: async () => [], markSeen: async () => undefined });
    useStore.setState({ activePlace: null, messages: [], messagesByPlace: { [place]: [live] }, streamingByPlace: { [place]: true } });
    await useStore.getState().selectSession(place);
    expect(useStore.getState().messages.map((m) => m.text)).toEqual(["Write a page", "live"]);
    useStore.setState({ streamingByPlace: {}, messages: [], messagesByPlace: {} });
  });
});

describe("the working mark of a chat", () => {
  it("stays through news and goes when the turn ends", async () => {
    let tell: (ev: Record<string, unknown>) => void = () => undefined;
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    Object.assign(getMonoApiClient(), { listMessages: async () => ({ messages: [] }), getActiveTurns: async () => [], subscribeEvents: (cb: typeof tell) => { tell = cb; return () => undefined; } });
    await useStore.getState().init().catch(() => undefined);
    useStore.setState({ activePlace: "web:other", processingPlaces: {}, unreadPlaces: {} });
    const place = "web:elsewhere";
    const now = () => [Boolean(useStore.getState().processingPlaces[place]), useStore.getState().unreadPlaces[place] ?? 0];
    tell({ type: "turn.started", place });
    tell({ type: "reply", place, text: "I read the file first." });
    expect(now()).toEqual([true, 1]);
    tell({ type: "reply", place, text: "Done." });
    tell({ type: "turn.completed", place, ok: true });
    expect(now()).toEqual([false, 2]);
    tell({ type: "turn.completed", place, ok: false });
    expect(now()).toEqual([false, 3]);
  });
});

describe("an answer that comes late", () => {
  const say = (id: string, role: "user" | "assistant", more: Partial<UiMessage> = {}): UiMessage => ({ id, role, text: id, ...more });
  const isAnswer = (m: UiMessage) => m.id === "a1";
  const order = (messages: UiMessage[]) => lateAnswerLast(messages, isAnswer).map((m) => m.id);

  it("goes last and quotes its question when something else was written since", () => {
    const messages = [say("q1", "user"), say("a1", "assistant"), say("q2", "user"), say("a2", "assistant")];
    expect(order(messages)).toEqual(["q1", "q2", "a2", "a1"]);
    expect(lateAnswerLast(messages, isAnswer).at(-1)?.reply_to).toEqual({ id: "q1", from: "person", text: "q1" });
  });

  it("stays above an answer that has said nothing yet", () => {
    expect(order([say("q1", "user"), say("a1", "assistant"), say("q2", "user"), say("a2", "assistant", { text: "" })])).toEqual(["q1", "q2", "a1", "a2"]);
  });

  it("stays when nothing was written since, or only a message that joins it", () => {
    const messages = [say("q1", "user"), say("a1", "assistant"), say("q2", "user", { joining: true })];
    expect(lateAnswerLast(messages, isAnswer)).toBe(messages);
  });

  it("older messages come in front, and the last page read again keeps them", async () => {
    installFakeClient();
    const { getMonoApiClient } = await import("./kit/client");
    const said = (id: string) => ({ id, role: "user", text: `m${id}` }) as UiMessage;
    const pages: Record<string, { messages: UiMessage[]; older?: string }> = {
      last: { messages: [said("5"), said("6")], older: "p2" },
      p2: { messages: [said("3"), said("4")], older: "p1" },
      p1: { messages: [said("1"), said("2")] },
    };
    const listMessages = vi.fn(async (_place: string, before?: string) => pages[before ?? "last"]);
    Object.assign(getMonoApiClient(), { listMessages, getActiveTurns: async () => [], markSeen: async () => undefined });
    useStore.setState({ activePlace: null, messages: [], messagesByPlace: {}, olderByPlace: {}, streamingByPlace: {}, isStreaming: false });
    const ids = () => useStore.getState().messages.map((m) => m.id).join("");
    await useStore.getState().selectSession("web:soul");
    expect(ids()).toBe("56");
    // Asked twice at once, a page comes once.
    await Promise.all([useStore.getState().loadOlder("web:soul"), useStore.getState().loadOlder("web:soul")]);
    expect(ids()).toBe("3456");
    pages.last = { messages: [said("5"), said("6"), said("7")], older: "p2" };
    useStore.setState({ activePlace: "web:other" });
    await useStore.getState().selectSession("web:soul");
    expect(ids()).toBe("34567");
    expect(await useStore.getState().loadOlder("web:soul")).toBe(true);
    expect(ids()).toBe("1234567");
    expect(await useStore.getState().loadOlder("web:soul")).toBe(false);
  });
});
