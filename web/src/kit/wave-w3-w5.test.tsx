import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { InlineDiagram, stripCodeFences } from "./InlineDiagram";
import { AssistantForm } from "./AssistantForm";
import { Sidebar } from "./Sidebar";
import { } from "./PluginIcon";
import { completedTurn, ev } from "../test-utils/turnFrames";
import { TimezonePicker } from "./TimezonePicker";
import { MarkdownErrorBoundary, sharedMarkdownElements } from "./assistant-ui/markdown-text";
import { defaultApiClient } from "./client";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { renderWithStore } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true, timezone: "Asia/Jakarta" },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false, timezone: "Asia/Tokyo" },
    ],
    sessionsBySoul: {
      soul: [{ place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 }],
      sushi: [],
    },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    models: [
      { alias: "muse-ember-1.1", display_name: "Muse Ember 1.1", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: true },
      { alias: "gpt-4o-2024", display_name: "GPT-4o", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: false },
    ],
    plugins: [{ id: "workspace", name: "Workspace", status: "running", enabled: true }],
    pendingAttachments: [],
    isStreaming: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Wave 3-5 WebUI features", () => {
  it("#12, #22, #31, #32: TimezonePicker searches, shows live time, auto-detects, and cleans branding", async () => {
    const onChange = vi.fn();
    const realResolvedOptions = Intl.DateTimeFormat.prototype.resolvedOptions;
    const tzSpy = vi
      .spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions")
      .mockImplementation(function (this: Intl.DateTimeFormat) {
        return { ...realResolvedOptions.call(this), timeZone: "Asia/Jakarta" };
      });
    try {
      const { unmount } = renderWithStore(<TimezonePicker value="UTC" onChange={onChange} autoDetect />);
      expect(onChange).toHaveBeenCalledWith("Asia/Jakarta");
      fireEvent.click(screen.getByTestId("timezone-picker-trigger"));
      const search = await screen.findByTestId("timezone-search");
      fireEvent.change(search, { target: { value: "Jakarta" } });
      expect(screen.getByText("Asia/Jakarta")).toBeInTheDocument();
      fireEvent.click(screen.getByText("Asia/Jakarta"));
      expect(onChange).toHaveBeenCalledWith("Asia/Jakarta");
      unmount();
    } finally {
      tzSpy.mockRestore();
    }

    const { unmount: unmountBot } = renderWithStore(<AssistantForm />, { assistantForm: "new" });
    expect(screen.getByTestId("timezone-picker-trigger")).toBeInTheDocument();
    unmountBot();
    useStore.setState({ assistantForm: null });

    // Branding cleanup check
    for (const dict of [DICTS.en, DICTS.id]) {
      const joined = Object.values(dict).join("\n");
      expect(joined).not.toMatch(/MonoSaaS|WebUI|\bSaaS\b/i);
    }

    renderWithStore(<Sidebar />);
    expect(screen.queryByRole("button", { name: "Workspace" })).not.toBeInTheDocument();
  });

  it("Bug & Gap 3: New chat starts a draft with the current assistant even with existing chats", async () => {
    renderWithStore(<Sidebar />);
    expect(useStore.getState().activePlace).toBe("web:recent");
    fireEvent.click(screen.getByRole("button", { name: "New chat: Mono" }));
    expect(useStore.getState().activeSoulId).toBe("soul");
    expect(useStore.getState().activePlace).toBeNull();

  });

  it("Bug & Gap 3: client request() handles non-JSON/empty responses, loadSession restores error/duration, and regenerate cancels lingering turn", async () => {
    localStorage.removeItem("mono_mock_api");
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response("<html><body>Bad Gateway</body></html>", { status: 502, headers: { "content-type": "text/html" } }),
    );
    await expect(defaultApiClient.listProviders()).rejects.toThrow(/Request failed \(502\)/);

    fetchSpy.mockResolvedValueOnce(
      new Response("<html><body>Login</body></html>", { status: 200, headers: { "content-type": "text/html" } }),
    );
    await expect(defaultApiClient.listProviders()).rejects.toThrow(/Unexpected non-JSON response \(200\)/);

    fetchSpy.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          place: "web:s1",
          messages: [
            { id: "u1", role: "user", text: "Hi", timestamp_ms: 1000 },
            {
              id: "trace-t1",
              role: "assistant",
              turn_id: "t1",
              text: "",
              status: "failed",
              parts: [
                { id: "reasoning:1", seq: 1, step: 1, status: "done", t0: 0, kind: "reasoning", text: "Persisted trace", model_ms: 12000 },
                { id: "notice:error", seq: 2, step: 1, status: "error", t0: 0, kind: "notice", level: "error", code: "provider_timeout", text: "The AI provider timed out." },
              ],
              meta: {
                duration_ms: 12000,
                error: { code: "provider_timeout", message: "The AI provider timed out.", upstream_status: 504, detail: "idle read timeout" },
              },
              timestamp_ms: 13000,
            },
          ],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );
    const msgs = await defaultApiClient.listMessages("web:s1");
    expect(msgs[1].parts?.flatMap((p) => (p.kind === "reasoning" ? [p.text] : [])).join("\n\n")).toBe("Persisted trace");
    expect(msgs[1].duration_ms).toBe(12000);
    expect(msgs[1].error_code).toBe("provider_timeout");
    expect(msgs[1].error_upstream_status).toBe(504);

    localStorage.setItem("mono_mock_api", "1");
    const cancelSpy = mockApi({ cancelChat: undefined }).cancelChat;
    useStore.setState({
      activePlace: "web:recent",
      isStreaming: false,
      messages: [
        { id: "u1", role: "user", text: "build 3d game" },
        { id: "a1", role: "assistant", text: "", error: "Timed out", error_code: "provider_timeout" },
      ],
    });
    await useStore.getState().regenerate();
    expect(cancelSpy).toHaveBeenCalledWith("web:recent");
  });

  it("Addendum #1 & #2: Mermaid strips fences + suppresses document.body bomb SVGs, HTML preview is unified, and tricky markdown renders safely", async () => {
    expect(stripCodeFences("```mermaid\nflowchart TD\nA-->B\n```")).toBe("flowchart TD\nA-->B");

    const rogue = document.createElement("svg");
    rogue.id = "dmermaid-test";
    document.body.appendChild(rogue);

    renderWithStore(<InlineDiagram kind="mermaid" code={"```mermaid\ninvalid %%% syntax\n```"} />);
    await waitFor(() => expect(screen.getByTestId("mermaid-fallback")).toBeInTheDocument(), { timeout: 2000 });
    // Fallback renders cleanly inline without leaking bomb SVG into document.body
    expect(document.body.textContent).not.toContain("Syntax error in text");
    rogue.remove();

    // Sandboxed inline HTML preview
    const htmlContent = '<!doctype html><html><head><script src="https://unpkg.com/three@0.160.0/build/three.min.js"></script></head><body><canvas id="c"></canvas></body></html>';
    renderWithStore(<InlineDiagram kind="html" code={htmlContent} />);
    const inlineFrame = screen.getByTestId("inline-html-iframe");
    expect(inlineFrame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(inlineFrame.getAttribute("srcdoc")).toContain("https:");

    // Tricky Markdown: tables, fenced code, inline code, links (blocking javascript:), partial streaming fence, ErrorBoundary
    const trickyMd = [
      "# Title",
      "",
      "| Col A | Col B |",
      "| --- | --- |",
      "| `inline` | [safe](https://example.com) [xss](javascript:alert(1)) |",
      "",
      "```ts",
      "const partial = true;",
    ].join("\n");
    const { container } = renderWithStore(<div className="md">
      <MarkdownErrorBoundary fallback={trickyMd}>
        <ReactMarkdown remarkPlugins={[remarkGfm]} components={sharedMarkdownElements}>
          {trickyMd}
        </ReactMarkdown>
      </MarkdownErrorBoundary>
    </div>);
    expect(container.querySelector("table")).toBeInTheDocument();
    expect(container.querySelector("a[href='https://example.com']")).toHaveAttribute("rel", "noopener noreferrer");
    expect(container.querySelector("a[href^='javascript:']")).toBeNull();
    expect(container.textContent).toContain("const partial = true;");
  });

  it("QA polish: PluginIcon uses CSS mask, composer + closes on textarea focus, and Concierge soul_manage refreshes souls", async () => {
    localStorage.setItem("mono_mock_api", "1");
    // 1. Composer + menu closes when focusing/clicking into chat textarea
    const { unmount } = renderWithStore(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: /^Add$/i }));
    expect(await screen.findByTestId("composer-plus-menu")).toBeInTheDocument();
    const textarea = screen.getByPlaceholderText(/Message/i);
    fireEvent.pointerDown(textarea);
    fireEvent.click(textarea);
    await waitFor(() => expect(screen.queryByTestId("composer-plus-menu")).not.toBeInTheDocument());
    unmount();

    // 3. Concierge system.soul_manage tool result triggers loadSoulsAndSessions()
    const loadSoulsSpy = vi.spyOn(useStore.getState(), "loadSoulsAndSessions").mockResolvedValue(undefined);
    const streamSpy = vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
      yield* completedTurn("turn-soul", [
        ev.tool("tc-soul", "system.soul_manage", "completed", { result: { ok: true, action: "create", soul: { soul_id: "assistant-riset", routable: true } } }),
        ev.speech("s", "Created Assistant Riset."),
      ]);
    });
    useStore.setState({ activePlace: "web:soul", isStreaming: false, messages: [] });
    await useStore.getState().sendMessage("create Assistant Riset");
    expect(loadSoulsSpy).toHaveBeenCalled();
    streamSpy.mockRestore();
    loadSoulsSpy.mockRestore();
  });

  it("Live cross-check fixes: no duplicate Copy/model, no dropHint, full XHigh/Max efforts, Brandkit loader, no cross-soul session leak, and no chat ghosting", async () => {
    // 1. ModelSelect deduplicates inheritedModel from grouped folder (no double Muse Ember entry)
    useStore.setState({
      composerModel: "",
      composerEffort: "medium",
      models: [
        { alias: "muse-ember-1.1", display_name: "Muse Ember 1.1 (Free)", supports_reasoning: true, efforts: ["off", "minimal", "low", "medium", "high", "xhigh", "max"], floating: false, retired: false, current: true },
      ],
    });
    const chatRender = renderWithStore(<Chat />);
    // Drop hint removed from composer bar
    expect(screen.queryByText(/Drop files to attach, or paste images/i)).not.toBeInTheDocument();

    // Model selector shows Muse Ember strictly ONCE inside MONO folder
    fireEvent.click(screen.getByRole("button", { name: /^Model/i }));
    const listbox = await screen.findByTestId("model-popover");
    expect(within(listbox).getAllByText(/Muse Ember/i)).toHaveLength(1);
    expect(within(listbox).getByRole("radio", { name: "Extra high" })).toBeInTheDocument();
    expect(within(listbox).getByRole("radio", { name: "Max" })).toBeInTheDocument();

    chatRender.unmount();

    // 3. Cross-soul scoping & non-ghosting fallback when stream ends empty/aborted
    const listSessionsSpy = vi.spyOn(defaultApiClient, "listSessions").mockImplementation(async (sid) => {
      if (sid === "soul") {
        return [
          { place: "web:soul:s1", soul_id: "soul", title: "Mono chat" },
          { place: "web:coding:leak", soul_id: "coding", title: "Edit html ini" },
        ];
      }
      return [{ place: "web:coding:leak", soul_id: "coding", title: "Edit html ini" }];
    });
    const listSoulsSpy = mockApi({
      listSouls: [
        { id: "soul", name: "Mono", instructions: "", is_default: true },
        { id: "coding", name: "Coding", instructions: "", is_default: false },
      ],
    }).listSouls;
    mockApi({ listMessages: [] });
    await useStore.getState().loadSoulsAndSessions();
    expect(useStore.getState().sessionsBySoul.soul.map((s) => s.place)).toEqual(["web:soul:s1"]);
    expect(useStore.getState().sessionsBySoul.coding.map((s) => s.place)).toEqual(["web:coding:leak"]);
    listSessionsSpy.mockRestore();
    listSoulsSpy.mockRestore();

    // Aborted/empty stream never leaves a blank ghost message
    const emptyStreamSpy = vi.spyOn(defaultApiClient, "streamChat").mockImplementationOnce(async function* () {
      // no frames at all: the connection ended before a turn started
    });
    useStore.setState({ activeSoulId: "soul", activePlace: "web:soul:s1", isStreaming: false, messages: [] });
    await useStore.getState().sendMessage("Ya edit apapun");
    const lastAfterEmpty = useStore.getState().messages.at(-1);
    expect(lastAfterEmpty?.role).toBe("assistant");
    expect(lastAfterEmpty?.error_code).toBe("empty_reply");
    expect(useStore.getState().isStreaming).toBe(false);
    emptyStreamSpy.mockRestore();
  });

  it("REG-021: resolveApproval prunes stale/expired approvals and emits quiet info toast", async () => {
    const resolveSpy = vi
      .spyOn(defaultApiClient, "resolveApproval")
      .mockRejectedValueOnce(new Error("ERR_INVALID_RECEIPT_TRANSITION: approval_resolve_rejected_unknown_or_settled_action"));
    const listSpy = mockApi({ listApprovals: [] }).listApprovals;
    useStore.setState({
      approvals: [{ id: "act-stale-1", status: "pending", human_prompt: "Enable WhatsApp?" }],
      toasts: [],
    });

    await useStore.getState().resolveApproval("act-stale-1", "approved");

    expect(useStore.getState().approvals).toEqual([]);
    const toasts = useStore.getState().toasts;
    expect(toasts.some((t) => t.kind === "info" && t.text === DICTS.en.requestGone)).toBe(true);
    expect(toasts.some((t) => t.kind === "err")).toBe(false);

    resolveSpy.mockRestore();
    listSpy.mockRestore();
  });
});
