import { fireEvent, render, screen, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat, extractReferencedWorkspaceAssets, friendlyUsageWindowMessage } from "./ChatCanvas";
import { defaultApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import { DICTS } from "../i18n";
import { extractUsageResetLabel, isArtifactPresentation, isKnownEffort, mediaPreviewPath, normalizeMediaPresentation } from "../lib/utils";
import { selectIsPlaceStreaming, useStore } from "../store";
import { completedTurn, ev, frames, streamOf } from "../test-utils/turnFrames";
import { setMonoApiClient, type MonoApiClient } from "./client";
import type { AttachmentInfo, TurnEnvelope, UiMessage } from "../api/types";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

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
  streamImpl = () => eventsOf(completedTurn("turn-ok", [ev.speech("s", "ok")]));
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

  it("deduplicates media parts per path in the derived message", async () => {
    streamImpl = () => eventsOf(completedTurn("turn-media", [
      ev.media(0, [{ kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }]),
      ev.media(1, [{ id: "other-id", kind: "document", path: "docs-audit3/anggaran.xlsx", filename: "anggaran.xlsx", presentation: "artifact" }]),
      ev.speech("s", "Sent."),
    ]));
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

  it("store surfaces the friendly usage message (with reset) from a 429 failed turn", async () => {
    streamImpl = () => eventsOf(completedTurn("turn-429", [], "failed", {
      code: "usage_window_exceeded", message: "HTTP 429 usage_window_exceeded", upstream_status: 429, detail: "reset retry_after 1800",
    }));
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

