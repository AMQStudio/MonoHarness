import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toChatEvent } from "./api/client";
import { dedupePreambleParagraphs, useStore } from "./store";
import { setMonoApiClient, type MonoApiClient } from "./kit/client";
import type { AttachmentInfo, UiMessage } from "./api/types";

type StreamEvent =
  | { type: "delta"; text: string }
  | { type: "reasoning"; text: string }
  | { type: "phase"; phase: string; attempt?: number; tool_name?: string; detail?: string }
  | { type: "tool_call"; tool_call: { id: string; name: string; status?: string; result?: unknown } }
  | { type: "turn_exit"; exit_reason: string }
  | { type: "error"; message: string; code?: string; upstream_status?: number }
  | { type: "done" };

const info: AttachmentInfo = {
  handle: "att:web:abc123",
  filename: "a.pdf",
  mime_type: "application/pdf",
  size_bytes: 3,
  kind: "file",
};

let uploadImpl: (file: File) => Promise<AttachmentInfo>;
let streamImpl: (place: string, body: unknown, signal: AbortSignal) => AsyncGenerator<StreamEvent>;
let streamCalls: string[][] = [];

function installFakeClient() {
  const fake = {
    uploadAttachment: (file: File) => uploadImpl(file),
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

async function* eventsOf(list: StreamEvent[]): AsyncGenerator<StreamEvent> {
  for (const ev of list) yield ev;
}

beforeEach(() => {
  streamCalls = [];
  uploadImpl = async () => info;
  streamImpl = () => eventsOf([{ type: "delta", text: "ok" }, { type: "done" }]);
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

describe("token pacer", () => {
  it("coalesces bursty deltas into few patches with full text preserved", async () => {
    const chunks = Array.from({ length: 20 }, (_, i) => String.fromCharCode(97 + i));
    streamImpl = () => eventsOf([
      ...chunks.map((c): StreamEvent => ({ type: "delta", text: c })),
      { type: "done" },
    ]);
    installFakeClient();

    let patches = 0;
    let lastText = "";
    const unsub = useStore.subscribe((s) => {
      const text = s.messages.find((m) => m.role === "assistant")?.text ?? "";
      if (text !== lastText) {
        patches += 1;
        lastText = text;
      }
    });
    await useStore.getState().sendMessage("hello");
    unsub();

    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe(chunks.join(""));
    expect(patches).toBeLessThan(20);
    expect(patches).toBeGreaterThanOrEqual(1);
  });

  it("joins reasoning chunks with sentence boundary spacing while preserving versions and URLs", async () => {
    streamImpl = () => eventsOf([
      { type: "reasoning", text: "Check v1." },
      { type: "reasoning", text: "0 in app." },
      { type: "reasoning", text: "tsx." },
      { type: "reasoning", text: "Next visit https://docs." },
      { type: "reasoning", text: "amqs.net." },
      { type: "reasoning", text: "Then reply." },
      { type: "delta", text: "Ready." },
      { type: "done" },
    ]);
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.reasoning).toBe(
      "Check v1.0 in app.tsx. Next visit https://docs.amqs.net. Then reply.",
    );
  });
});

describe("transient 401 retry", () => {
  it("retries once after a content-free 401 and succeeds", async () => {
    let calls = 0;
    streamImpl = () => {
      calls += 1;
      return calls === 1
        ? eventsOf([
            { type: "error", message: "HTTP 401 unauthorized", upstream_status: 401 },
            { type: "done" },
          ])
        : eventsOf([{ type: "delta", text: "recovered" }, { type: "done" }]);
    };
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(2);
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("recovered");
    expect(assistant?.error).toBeUndefined();
  }, 15000);

  it("never retries delivery_refused or after content arrived", async () => {
    streamImpl = () => eventsOf([
      { type: "error", message: "HTTP 401 delivery_refused", code: "delivery_refused" },
      { type: "done" },
    ]);
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    expect(streamCalls).toHaveLength(1);

    streamCalls = [];
    streamImpl = () => eventsOf([
      { type: "delta", text: "partial" },
      { type: "error", message: "HTTP 401 unauthorized", upstream_status: 401 },
      { type: "done" },
    ]);
    installFakeClient();
    useStore.setState({ messages: [], isStreaming: false });
    await useStore.getState().sendMessage("hello again");
    expect(streamCalls).toHaveLength(1);
  }, 15000);
});

describe("cross-session isolation & preamble deduplication", () => {
  it("keeps Session B messages & steps 100% clean while Session A streams in background", async () => {
    let pushA: ((ev: StreamEvent) => void) | null = null;
    let finishA: (() => void) | null = null;
    const listMessagesMap: Record<string, UiMessage[]> = {
      "web:soul:a": [],
      "web:soul:b": [{ id: "b-prev", role: "user", text: "Hello B" }],
    };
    const fake = {
      listMessages: async (place: string) => [...(listMessagesMap[place] ?? [])],
      listQuestions: async () => [],
      streamChat: (_place: string) => ({
        async *[Symbol.asyncIterator]() {
          const queue: StreamEvent[] = [];
          let notify: (() => void) | null = null;
          let closed = false;
          pushA = (ev) => {
            queue.push(ev);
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

    // Switch to Session B while Session A is streaming
    await useStore.getState().selectSession("web:soul:b", "soul");
    expect(useStore.getState().activePlace).toBe("web:soul:b");
    expect(useStore.getState().isStreaming).toBe(false);

    // Push SSE chunks, reasoning, and tool steps for Session A
    pushA!({ type: "reasoning", text: "Plotting Session A chapters." });
    pushA!({ type: "tool_call", tool_call: { id: "tc-vision", name: "workspace.read_binary", status: "done", result: "ok" } });
    pushA!({ type: "delta", text: "Once upon a time in Session A..." });
    pushA!({ type: "done" });
    finishA!();
    await sendPromise;

    // Session B's view and messages must remain 100% isolated from Session A
    const stateB = useStore.getState();
    expect(stateB.activePlace).toBe("web:soul:b");
    expect(stateB.messages).toHaveLength(1);
    expect(stateB.messages[0].text).toBe("Hello B");
    expect(JSON.stringify(stateB.messages)).not.toContain("Session A");
    expect(JSON.stringify(stateB.messages)).not.toContain("read_binary");

    // Session A's messagesByPlace received the full stream & tool step
    const msgsA = stateB.messagesByPlace["web:soul:a"] ?? [];
    const asstA = msgsA.find((m) => m.role === "assistant");
    expect(asstA?.text).toContain("Once upon a time in Session A...");
    expect(asstA?.tool_calls?.[0]?.name).toBe("workspace.read_binary");
    expect(asstA?.reasoning).toContain("Plotting Session A chapters.");
  });

  it("resets draft preamble on retry phase and dedupes near-identical stacked preambles", async () => {
    streamImpl = () =>
      eventsOf([
        { type: "delta", text: "Baik, sebentar ya, sedang kubuatkan." },
        { type: "phase", phase: "retry", attempt: 2 },
        { type: "delta", text: "Baik, sebentar ya, sedang kubuatkan." },
        { type: "delta", text: "\n\nIni hasil akhirnya." },
        { type: "done" },
      ]);
    installFakeClient();
    await useStore.getState().sendMessage("Simpan.");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.text).toBe("Baik, sebentar ya, sedang kubuatkan.\n\nIni hasil akhirnya.");

    const deduped = dedupePreambleParagraphs(
      [
        "Baik, kusimpan esai itu sebagai artifact sekarang.",
        "Baik, saya simpan esai itu sebagai artifact sekarang.",
        "Baik, sedang kusimpan esai itu sebagai artifact sekarang.",
        "Artifact disimpan: esai.md",
      ].join("\n\n"),
    );
    expect(deduped).toBe(
      "Baik, kusimpan esai itu sebagai artifact sekarang.\n\nArtifact disimpan: esai.md",
    );
  });

  it("reveals large delta bursts progressively before turn completion and normalizes text_delta", async () => {
    expect(toChatEvent({ type: "text_delta", delta: { text: "hello" } })).toEqual({ type: "delta", text: "hello" });
    const longBurst =
      "Streaming words flow smoothly frame by frame across the chat bubble without waiting for completion or popping all at once.";
    let finishStream: () => void = () => undefined;
    streamImpl = async function* () {
      yield { type: "delta", text: longBurst };
      await new Promise<void>((resolve) => {
        finishStream = resolve;
      });
      yield { type: "done" };
    };
    installFakeClient();
    const seenLengths: number[] = [];
    const unsub = useStore.subscribe((s) => {
      const len = s.messages.find((m) => m.role === "assistant")?.text.length ?? 0;
      if (len > 0 && seenLengths.at(-1) !== len) seenLengths.push(len);
    });
    const sendP = useStore.getState().sendMessage("stream smoothly");
    await vi.waitFor(() => {
      expect(seenLengths.length).toBeGreaterThanOrEqual(2);
    });
    expect(seenLengths[0]).toBeLessThan(longBurst.length);
    await vi.waitFor(() => {
      expect(seenLengths.at(-1)).toBe(longBurst.length);
    });
    finishStream();
    await sendP;
    unsub();
    expect(useStore.getState().messages.find((m) => m.role === "assistant")?.text).toBe(longBurst);
  });

  it("restores attempt-1 draft when continuation retry falls back without replacement delta", async () => {
    streamImpl = () =>
      eventsOf([
        { type: "delta", text: "Ack [SLOW_STREAM]: steady stream finished cleanly." },
        { type: "phase", phase: "retry", attempt: 2, detail: "continuing turn: tool work pending" },
        { type: "phase", phase: "retry", attempt: 3, detail: "continuing turn: tool work pending" },
        { type: "turn_exit", exit_reason: "stop" },
        { type: "done" },
      ]);
    installFakeClient();
    await useStore.getState().sendMessage("verify fallback");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.error).toBeUndefined();
    expect(assistant?.text).toBe("Ack [SLOW_STREAM]: steady stream finished cleanly.");
  });
});

describe("parked turn exit and ordered reasoning", () => {
  it("closes a parked approval turn without reconnect and merges ordered reasoning", async () => {
    const events = [
      { type: "turn_started", turn_id: "turn-park-1" },
      {
        type: "turn_part",
        turn_id: "turn-park-1",
        part: { id: "speech:act-1", seq: 0, kind: "speech", role: "opening", text: "Siap, saya mulai." },
      },
      { type: "reasoning", text: "Step one." },
      { type: "reasoning", text: " Step two." },
      { type: "turn_exit", exit_reason: "awaiting_approval" },
    ] as unknown as StreamEvent[];
    streamImpl = () => eventsOf(events);
    installFakeClient();
    await useStore.getState().sendMessage("hello");
    const assistant = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(assistant?.pending).toBe(false);
    expect(assistant?.phase).toBe("approval_wait");
    expect(assistant?.exit_reason).toBe("awaiting_approval");
    expect(assistant?.reasoning).toContain("Step one.");
    expect(assistant?.reasoning).toContain("Step two.");
    expect(useStore.getState().streamingByPlace["web:test-place"]).toBeUndefined();
    expect(streamCalls).toHaveLength(1);
  });
});
