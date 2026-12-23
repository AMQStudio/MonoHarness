import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, normProvider, parseEnvelope } from "../api/client";
import { Chat } from "./ChatCanvas";
import { Dialog } from "./ui/dialog";
import { downloadPluginBlob } from "./PluginWebviewHost";
import { QuickSearch } from "./QuickSearch";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { renderWithStore } from "../test-utils/render";

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [
      { id: "soul", name: "Mono", instructions: "", is_default: true },
      { id: "sushi", name: "Sushi", instructions: "", is_default: false },
    ],
    sessionsBySoul: { soul: [{ place: "cli:terminal", soul_id: "soul", title: "Welcome" }] },
    activeSoulId: "soul",
    activePlace: "cli:terminal",
    messages: [],
    providers: [],
    plugins: [],
    marketplace: [],
    contributions: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    settingsOpen: false,
    quickSearchOpen: false,
    resolvedLocale: "en",
    localeSetting: "auto",
    composerModel: "",
  });
  document.documentElement.classList.remove("dark");
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("registry provider normalization", () => {
  it("maps GET /api/providers rows to key state, never key material", () => {
    const p = normProvider({ id: "openrouter", label: "openrouter", dialect: "openai", keyless: false, key_set: true, key_source: "env", logged_in: true, current: true });
    expect(p).toEqual({ id: "openrouter", name: "openrouter", dialect: "openai", keyless: false, configured: true, key_source: "env", current: true });
  });

  it("treats a missing key as not configured", () => {
    expect(normProvider({ id: "deepseek", key_set: false, keyless: false }).configured).toBe(false);
    expect(normProvider({ id: "ollama", keyless: true, key_set: false }).keyless).toBe(true);
  });
});

describe("structured SSE errors (audit #4)", () => {
  it("keeps code, upstream_status and detail on the terminal status envelope and rejects non-v2 frames", () => {
    const error = { code: "upstream_502", message: "Upstream failed", upstream_status: 502, detail: "bad gateway from provider" };
    const env = { v: 2, turn_id: "t", seq: 3, ts: 1, ev: { type: "turn.status", status: "failed", error } };
    expect(parseEnvelope(env)).toEqual(env);
    expect(parseEnvelope({ type: "error", message: "legacy" })).toBeNull();
  });

  it("downloads plugin blobs from the host origin with an encoded handle", () => {
    const clicked: string[] = [];
    const spy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      clicked.push(`${this.getAttribute("href")}|${this.download}`);
    });
    downloadPluginBlob("demo", "ws/owner/a b.txt", "a b.txt");
    spy.mockRestore();
    expect(clicked).toEqual(["/api/plugins/demo/blob/ws%2Fowner%2Fa%20b.txt|a b.txt"]);
  });

  it("keeps plugin message parts from the live stream", () => {
    const part = { id: "p1", seq: 4, kind: "plugin_part", part_type: "plugin:demo/card", plugin_id: "demo", part_kind: "card", data: { title: "Report" } };
    const env = { v: 2, turn_id: "t", seq: 4, ts: 1, ev: { type: "part.upsert", part } };
    expect(parseEnvelope(env)).toEqual(env);
  });

});

describe("model aliases (GET /api/models)", () => {
  it("reads alias rows and never asks for provider model lists", async () => {
    localStorage.removeItem("mono_mock_api");
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return { ok: true, status: 200, json: async () => ({ models: [{ alias: "fast-1", display_name: "Fast 1", efforts: ["low"], supports_reasoning: true, floating: false, retired: false, current: true }] }) } as Response;
    });
    try {
      const models = await api.listModels();
      expect(models).toEqual([{ alias: "fast-1", display_name: "Fast 1", efforts: ["low"], supports_reasoning: true, floating: false, retired: false, retired_message: undefined, current: true }]);
      expect(urls).toHaveLength(1);
      expect(urls[0]).toContain("/api/models");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("composer popovers and mentions (audit #6, #8)", () => {
  it("keeps Add and Model popovers mutually exclusive and closes on Escape", async () => {
    useStore.setState({
      models: [{ alias: "gpt-4o-2024", display_name: "GPT-4o", floating: false, retired: false, current: true }],
    });
    renderWithStore(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: /^Add$/i }));
    expect(await screen.findByTestId("composer-plus-menu")).toBeInTheDocument();
    // A press outside closes the open menu, the click that follows opens the next one.
    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(screen.queryByTestId("composer-plus-menu")).not.toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: /^Model:/i }));
    expect(await screen.findByTestId("model-popover")).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("model-popover")).not.toBeInTheDocument());
  });

  it("says in @ mentions which plugin needs attention", async () => {
    useStore.setState({
      plugins: [{ id: "plugin-whatsapp", name: "WhatsApp", status: "error", enabled: true }],
    });
    renderWithStore(<Chat />);
    const input = await screen.findByPlaceholderText(/Message Mono/i) as HTMLTextAreaElement;
    input.focus();
    fireEvent.change(input, { target: { value: "Ask @", selectionStart: 5 } });
    const menu = await screen.findByTestId("composer-mention-popover");
    expect(menu).toHaveTextContent(/WhatsApp/i);
    expect(within(menu).getByText(DICTS.en.needsAttention)).toBeInTheDocument();
  });
});


describe("modal focus (audit #9)", () => {
  it("moves focus into the dialog and restores it on close", async () => {
    function Harness() {
      const [open, setOpen] = useState(false);
      return (
        <div>
          <button type="button" onClick={() => setOpen(true)}>Launch dialog</button>
          <Dialog open={open} onClose={() => setOpen(false)} title="Focusable">
            <p>Dialog body</p>
            <button type="button" onClick={() => setOpen(false)}>Done</button>
          </Dialog>
        </div>
      );
    }
    renderWithStore(<Harness />);
    const launch = screen.getByRole("button", { name: /Launch dialog/i });
    launch.focus();
    fireEvent.click(launch);
    const dialog = await screen.findByRole("dialog", { name: /Focusable/i });
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    fireEvent.click(screen.getByRole("button", { name: /^Done$/i }));
    await waitFor(() => expect(document.activeElement).toBe(launch));
  });
});


describe("command palette (audit #12)", () => {
  it("hides settings schema rows until a query is typed", async () => {
    useStore.setState({ quickSearchOpen: true });
    renderWithStore(<QuickSearch />);
    const input = await screen.findByPlaceholderText(/Search chats, settings/i);
    expect(screen.queryByText(/Max output tokens/i)).not.toBeInTheDocument();
    fireEvent.change(input, { target: { value: "tokens" } });
    expect(await screen.findByText(/Max output tokens/i)).toBeInTheDocument();
  });
});
