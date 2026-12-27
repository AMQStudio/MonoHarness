import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { InlineDiagram, buildSandboxedHtmlDoc } from "./InlineDiagram";
import { Sidebar } from "./Sidebar";
import { api } from "../api/client";
import { useStore } from "../store";
import { chat, renderWithStore, phoneMatchMedia } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    deploymentMode: "local",
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false },
    ],
    conversations: [chat({ kind: "other", place: "web:old", title: "Old thread", last_message: { text: "", from: "soul", timestamp_ms: 1000 } }), chat({ kind: "other", place: "web:recent", title: "Recent thread", last_message: { text: "", from: "soul", timestamp_ms: 5000 } })],
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    loadedSessionPlace: "web:recent",
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Existing message" }],
    processingPlaces: {},
    unreadPlaces: {},
    promiseAlertsByPlace: {},
    models: [
      { alias: "mono-fast", display_name: "Mono Fast", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: true },
    ],
    plugins: [
      { id: "plugin-workspace", name: "Workspace", status: "running", enabled: true, version: "0.1.0" },
      { id: "plugin-whatsapp", name: "WhatsApp", status: "stopped", enabled: false, version: "0.2.0" },
    ],
    marketplace: [
      { id: "plugin-web-search", name: "Web Search", description: "Search the web", repo: "AMQStudio/mono-web-search", installed: false },
    ],
    pendingAttachments: [],
    isStreaming: false,
    sidebarCollapsed: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    error: null,
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Wave 1 UX & Consumer Mode polish", () => {
  it("Item #1: selectSession on already-active chat avoids clearing messages or calling listMessages, while clearing unread/promise alerts", async () => {
    const spy = mockApi({ listMessages: { messages: [] } }).listMessages;
    useStore.setState({
      unreadPlaces: { "web:recent": 2 },
      promiseAlertsByPlace: { "web:recent": true },
    });

    await useStore.getState().selectSession("web:recent");

    expect(spy).not.toHaveBeenCalled();
    expect(useStore.getState().messages).toHaveLength(1);
    expect(useStore.getState().messages[0]?.text).toBe("Existing message");
    expect(useStore.getState().unreadPlaces["web:recent"]).toBeUndefined();
    expect(useStore.getState().promiseAlertsByPlace["web:recent"]).toBeUndefined();

    // Switching to another session still loads messages
    await useStore.getState().selectSession("web:old");
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith("web:old");
  });

  it("on phones the chat list is the home screen; opening a chat covers it and marks it inert, and going back returns focus", async () => {
    const originalMatchMedia = window.matchMedia;
    window.matchMedia = phoneMatchMedia;
    try {
      useStore.setState({ sidebarCollapsed: true, activePlace: null });
      renderWithStore(<><Sidebar /><Chat /></>);
      const list = screen.getByTestId("sidebar");
      expect(list).toBeInTheDocument();
      expect(list).not.toHaveAttribute("inert");
      expect(screen.queryByRole("main")).not.toBeInTheDocument();

      const rowBtn = screen.getAllByTestId(/^session-row-/)[0].querySelector("button") as HTMLElement;
      rowBtn.focus();
      fireEvent.click(rowBtn);
      await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());
      expect(list).toHaveAttribute("inert");

      const back = screen.getByRole("button", { name: /Show chat list/i });
      fireEvent.click(back);
      await waitFor(() => expect(screen.queryByRole("main")).not.toBeInTheDocument());
      expect(list).not.toHaveAttribute("inert");
      await waitFor(() => expect(rowBtn).toHaveFocus());
    } finally {
      window.matchMedia = originalMatchMedia;
    }
  });

  it("Item #5: compact inline HTML preview overrides 100vh inflation, starts at 240/160, and caps height at 560px with S2819 checks", () => {
    const doc = buildSandboxedHtmlDoc(
      "<!doctype html><html><head><style>body{min-height:100vh;}</style></head><body><div>Calc</div></body></html>",
      "f1",
      false,
      true,
    );
    expect(doc).toContain("html,body{height:auto!important;min-height:0!important;}");
    expect(doc).toContain("getBoundingClientRect");

    renderWithStore(<InlineDiagram kind="html" code="<div>Hi</div>" />);
    const frame = screen.getByTestId("inline-html-iframe") as HTMLIFrameElement;
    expect(frame.style.height).toBe("240px");
    expect(frame.style.minHeight).toBe("160px");

    const srcDoc = frame.getAttribute("srcdoc") ?? "";
    const idMatch = srcDoc.match(/var id = "([^"]+)"/);
    const frameId = idMatch?.[1] ?? "";
    expect(frameId).not.toBe("");

    // Wrong origin is ignored (S2819)
    const wrongOrigin = new MessageEvent("message", {
      data: { type: "mono:diagram_height", id: frameId, height: 400 },
      origin: "https://evil.example",
    });
    Object.defineProperty(wrongOrigin, "source", { value: frame.contentWindow });
    act(() => { window.dispatchEvent(wrongOrigin); });
    expect(frame.style.height).toBe("240px");

    act(() => { window.dispatchEvent(new MessageEvent("message", {
      origin: "null", source: window, data: { type: "mono:diagram_height", id: frameId, height: 350 },
    })); });
    expect(frame.style.height).toBe("240px");
    expect(srcDoc.indexOf("Content-Security-Policy")).toBeLessThan(srcDoc.indexOf("<div>Hi"));
    expect(srcDoc).not.toContain("unsafe-eval");
    // Valid source & origin caps at 560px
    const tallEvent = new MessageEvent("message", {
      data: { type: "mono:diagram_height", id: frameId, height: 950 },
      origin: "null",
    });
    Object.defineProperty(tallEvent, "source", { value: frame.contentWindow });
    act(() => { window.dispatchEvent(tallEvent); });
    expect(frame.style.height).toBe("560px");
  });

  it("Item #11: ChatCanvas in managed mode renders friendly error card with Switch Model and Connectors in the + menu", async () => {
    const actionSpy = mockApi({ pluginAction: undefined }).pluginAction;
    vi.spyOn(api, "listPlugins").mockImplementation(async () => useStore.getState().plugins);
    useStore.setState({
      deploymentMode: "managed",
      messages: [
        { id: "u1", role: "user", text: "Hi" },
        {
          id: "a1",
          role: "assistant",
          text: "",
          error: "The configured model was not found at the provider. Pick another model in Settings → AI Providers.",
          error_code: "model_not_found",
          error_upstream_status: 404,
          error_detail: "{\"error\":{\"message\":\"raw upstream stack\"}}",
        },
      ],
    });
    renderWithStore(<Chat />);

    const alert = await screen.findByTestId("turn-failure");
    expect(alert).toHaveTextContent(/This model is not available/);
    expect(alert).not.toHaveTextContent(/Show details/i);
    expect(alert).not.toHaveTextContent(/raw upstream stack/i);
    expect(within(alert).queryByRole("button", { name: /Open AI Providers/i })).not.toBeInTheDocument();
    expect(within(alert).getByRole("button", { name: "Try again" })).toBeInTheDocument();

    fireEvent.click(within(alert).getByRole("button", { name: "Change model" }));
    expect(await screen.findByTestId("profile-model")).toBeInTheDocument();

    // Connectors live in the composer + menu (U11).
    fireEvent.click(screen.getByRole("button", { name: /^Add$/i }));
    const connMenu = await screen.findByTestId("composer-plus-menu");
    expect(within(connMenu).getByText("Workspace")).toBeInTheDocument();
    expect(within(connMenu).getByText("WhatsApp")).toBeInTheDocument();
    fireEvent.click(within(connMenu).getByRole("menuitemcheckbox", { name: "WhatsApp" }));
    await waitFor(() => expect(actionSpy).toHaveBeenCalledWith("plugin-whatsapp", "enable", useStore.getState().activeSoulId ?? undefined));
  });


  it("ChatCanvas strips raw [attachment:...] markers from user bubbles, renders images, opens a lightbox, and falls back to a file pill on error", async () => {
    useStore.setState({
      messages: [
        { id: "u-img", role: "user", text: "Look at this [attachment:att:web:abc123] please" },
        { id: "u-only", role: "user", text: "[attachment:att:per_owner:doc9]" },
      ],
    });
    const chatRender = renderWithStore(<Chat />);
    expect(screen.queryByText(/\[attachment:/)).not.toBeInTheDocument();
    expect(screen.getByText(/Look at this/)).toBeInTheDocument();
    const imgs = await screen.findAllByTestId("user-attachment-image");
    expect(imgs).toHaveLength(2);
    expect(imgs[0].getAttribute("src")).toBe("/api/attachments/att%3Aweb%3Aabc123");

    fireEvent.click(imgs[0]);
    const lightbox = await screen.findByTestId("attachment-lightbox");
    expect(within(lightbox).getByRole("link", { name: /Download/i })).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("attachment-lightbox")).not.toBeInTheDocument());

    fireEvent.error(imgs[1]);
    const pill = await screen.findByTestId("user-attachment-file");
    expect(pill).toHaveTextContent("att:per_owner:doc9");
    chatRender.unmount();
  });

  it("ChatCanvas user message action bar: copy message, no duplicate share in standalone, and inline edit re-sends with attachments", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const sendSpy = vi.fn().mockResolvedValue(undefined);
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Describe [attachment:att:web:img1]" },
        { id: "a1", role: "assistant", text: "A red square." },
      ],
      sendMessage: sendSpy,
      isStreaming: false,
      toasts: [],
    });
    const chatRender = renderWithStore(<Chat />);

    fireEvent.click(within(screen.getAllByTestId("message-toolbar")[0]).getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Describe"));

    const userActions = screen.getAllByTestId("message-toolbar")[0];
    expect(within(userActions).queryByRole("button", { name: /share/i })).toBeNull();
    expect(screen.queryByTestId("message-share-btn")).toBeNull();

    fireEvent.click(within(userActions).getByRole("button", { name: "More actions" }));
    expect(await screen.findByRole("menuitem", { name: "Start a new chat from here" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: /share/i })).toBeNull();
    fireEvent.click(within(userActions).getByRole("button", { name: "More actions", hidden: true }));

    fireEvent.click(screen.getByRole("button", { name: /Edit message/i }));
    const box = await screen.findByTestId("user-edit-box");
    const textarea = within(box).getByRole("textbox") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Describe");
    expect(screen.getAllByTestId("user-attachment-image")).toHaveLength(1);
    fireEvent.click(within(box).getByRole("button", { name: /^Cancel$/i }));
    expect(screen.queryByTestId("user-edit-box")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Edit message/i }));
    const words = within(await screen.findByTestId("user-edit-box")).getByRole<HTMLTextAreaElement>("textbox");
    expect(words.selectionStart).toBe("Describe".length);
    fireEvent.change(words, { target: { value: "Describe it in detail" } });
    fireEvent.keyDown(words, { key: "Enter", shiftKey: true });
    expect(sendSpy).not.toHaveBeenCalled();
    fireEvent.keyDown(words, { key: "Enter" });
    await waitFor(() => expect(sendSpy).toHaveBeenCalledTimes(1));
    expect(sendSpy.mock.calls[0][0]).toBe("Describe it in detail");
    expect(sendSpy.mock.calls[0][1].attachments.map((a: { handle: string }) => a.handle)).toEqual(["att:web:img1"]);
    chatRender.unmount();
  });
});
