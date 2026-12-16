import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "./store";
import { setMonoApiClient, type MonoApiClient } from "./kit/client";
import type { AttachmentInfo } from "./api/types";

type StreamEvent =
  | { type: "delta"; text: string }
  | { type: "reasoning"; text: string }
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
    activePlace: "web:test-place",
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
