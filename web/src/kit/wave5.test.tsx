import { screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { extractUsageResetLabel, isArtifactPresentation, mediaPreviewPath, normalizeMediaPresentation } from "../lib/utils";
import { selectIsPlaceStreaming, useStore } from "../store";
import { completedTurn, ev, frames, streamOf } from "../test-utils/turnFrames";
import { setMonoApiClient, type MonoApiClient } from "./client";
import type { AttachmentInfo, TurnEnvelope, UiMessage } from "../api/types";
import { renderWithStore, chatStoreState } from "../test-utils/render";

type AnyEvent = TurnEnvelope;

let streamImpl: (place: string, body: unknown, signal: AbortSignal) => AsyncGenerator<AnyEvent>;
let listSoulsImpl: () => Promise<unknown[]>;

const eventsOf = streamOf;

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
    listMessages: async () => ({ messages: [] }),
    getConfig: async () => ({}),
    ...extra,
  };
  setMonoApiClient(fake as unknown as MonoApiClient);
}

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  streamImpl = () => eventsOf(completedTurn("turn-ok", [ev.speech("s", "ok")]));
  listSoulsImpl = async () => [{ id: "soul", name: "Mono", instructions: "", is_default: true }];
  useStore.setState({
    activePlace: "web:recent",
    activeSoulId: "soul",
    messages: [],
    pendingAttachments: [],
    isStreaming: false,
    streamingByPlace: {},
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
          yield* frames("turn-a", [ev.status("running"), ev.delta("A working")]);
          await gateA;
          yield* frames("turn-a", [ev.speech("a1", "A working A done"), ev.status("completed")], 2);
        })();
      }
      return eventsOf(completedTurn("turn-b", [ev.speech("b1", "B reply")]));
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
});

describe("Wave 5 #18/#12/N4: one file card, immediate + full-path Preview", () => {
  const xlsxMessage: UiMessage = {
    id: "m-av", role: "assistant", text: "Media ready.", pending: false,
    media: [
      { id: "m1", kind: "document", filename: "anggaran.xlsx", path: "docs-audit3/anggaran.xlsx", presentation: "artifact" },
      { id: "m2", kind: "document", filename: "anggaran.xlsx", path: "docs-audit3/anggaran.xlsx", presentation: "artifact" },
    ],
  };

  it("normalizes and detects media presentation values", () => {
    expect(normalizeMediaPresentation("artifact")).toBe("artifact");
    expect(normalizeMediaPresentation("other")).toBeUndefined();
    expect(isArtifactPresentation({ presentation: "artifact" })).toBe(true);
    expect(isArtifactPresentation({ presentation: "inline" })).toBe(false);
  });

  it("renders exactly one artifact card and mediaPreviewPath keeps the full path", async () => {
    useStore.setState(chatStoreState([{ id: "u1", role: "user", text: "Buatkan anggaran" }, xlsxMessage]));
    renderWithStore(<Chat />);
    const cards = await screen.findAllByTestId("media-artifact-card");
    expect(cards).toHaveLength(1);
    expect(screen.queryAllByTestId("inline-asset-card")).toHaveLength(0);
    expect(mediaPreviewPath({ path: "anggaran.xlsx", filename: "docs-audit3/anggaran.xlsx" })).toBe("docs-audit3/anggaran.xlsx");
  });

  it("deduplicates media parts per path in the derived message", async () => {
    streamImpl = () => eventsOf(completedTurn("turn-media", [
      ev.media(0, [{ kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }]),
      ev.media(1, [{ id: "other-id", kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }]),
      ev.speech("s", "Sent."),
    ]));
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [] });
    await useStore.getState().sendMessage("send it");
    const msg = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(msg?.media).toHaveLength(1);
  });
});

describe("Wave 5 N8: usage-window friendly error", () => {
  it("extracts a reset label from ISO timestamps and retry_after durations", () => {
    expect(extractUsageResetLabel("usage_window_exceeded reset_at 2026-12-18T05:00:00Z")).toMatch(/\d{1,2}:\d{2}/);
    expect(extractUsageResetLabel("retry_after 1800")).toMatch(/\d{1,2}:\d{2}/);
    expect(extractUsageResetLabel("nope")).toBeNull();
  });

  it("a failed turn keeps the code and detail its card explains", async () => {
    streamImpl = () => eventsOf(completedTurn("turn-429", [], "failed", {
      code: "usage_window_exceeded", message: "HTTP 429 usage_window_exceeded", upstream_status: 429, detail: "reset retry_after 1800",
    }));
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [] });
    await useStore.getState().sendMessage("hi");
    const msg = useStore.getState().messages.find((m) => m.role === "assistant");
    expect(msg?.error_detail).toBe("reset retry_after 1800");
    expect(msg?.error_code).toBe("usage_window_exceeded");
  });

  it("budget exhaustion card shows reset time and raises daily_token_budget in place", async () => {
    const patchConfig = vi.fn(async () => undefined);
    const getUsage = vi.fn(async () => ({ budget: { used: 70_000, limit: 70_000 } }));
    streamImpl = () => eventsOf(completedTurn("turn-retry", [ev.speech("s", "Back online.")]));
    installFakeClient({ getUsage, patchConfig });
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "hi" },
      {
        id: "a1", role: "assistant", text: "", pending: false,
        error_code: "daily_token_budget_exhausted",
        error: "Daily token limit reached",
        error_detail: "daily_token_budget_exhausted reset_at 2026-12-29T00:00:00Z",
      },
    ]));
    renderWithStore(<Chat />);
    expect(await screen.findByText(/Raise limit/i)).toBeTruthy();
    expect(screen.getByText(/\d{1,2}:\d{2}/)).toBeTruthy();
    screen.getByRole("button", { name: /Raise limit/i }).click();
    await vi.waitFor(() => expect(patchConfig).toHaveBeenCalledWith({ model: { daily_token_budget: 170_000 } }));
  });
});

describe("Wave 5.1: no progress/task cards; loop status line; total-turn timer; static icons", () => {


  it("a soul_manage tool finishing during a chat stream refreshes souls/sessions without reload (#3)", async () => {
    let soulsCalls = 0;
    listSoulsImpl = async () => {
      soulsCalls += 1;
      return [{ id: "soul", name: "Mono", instructions: "", is_default: true }, { id: "risetbot", name: "RisetBot", instructions: "", is_default: false }];
    };
    streamImpl = () => eventsOf(completedTurn("turn-soul", [
      ev.tool("t1", "system.soul_manage", "completed"),
      ev.speech("s", "RisetBot is ready."),
    ]));
    installFakeClient();
    useStore.setState({ activePlace: "web:soul", messages: [], souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }] });
    await useStore.getState().sendMessage("create RisetBot");
    await vi.waitFor(() => expect(useStore.getState().souls.some((s) => s.id === "risetbot")).toBe(true));
    expect(soulsCalls).toBeGreaterThanOrEqual(1);
  });
});

describe("Wave 5 clarification: INLINE stays out of Auto, ARTIFACT enters Auto", () => {
  it("inline HTML/mermaid blocks render in chat", async () => {
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "show a cube" },
      {
        id: "a-inline", role: "assistant", text: "```html\n<!doctype html><html><body><h1>Cube</h1></body></html>\n```", pending: false,
        media: [{ id: "m1", kind: "interactive_html", presentation: "inline", content: "<!doctype html><html><body><p>sim</p></body></html>" }],
      },
    ]));
    renderWithStore(<Chat />);
    expect(await screen.findAllByTestId("inline-html-iframe")).toHaveLength(2);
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
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "show table and formula" },
      { id: "a1", role: "assistant", text: md, pending: false, duration_ms: 1000 },
    ]));
    const { container } = renderWithStore(<Chat />);
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(screen.getByText("Stimulus")).toBeInTheDocument();
    expect(screen.getByText("Response")).toBeInTheDocument();
    // Both the inline and block formulas must render as KaTeX (not literal $…$).
    expect(container.querySelectorAll(".katex").length).toBeGreaterThanOrEqual(2);
    expect(container.textContent).not.toContain("$P(x_t");
  });
});

