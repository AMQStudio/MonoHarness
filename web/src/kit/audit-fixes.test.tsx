import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, normArtifact, normProvider, parseEnvelope } from "../api/client";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { Chat } from "./ChatCanvas";
import { Modal } from "./Modal";
import { MonoClientProvider } from "./MonoClientProvider";
import { QuickSearch } from "./QuickSearch";
import { ScopedSettings } from "./ScopedSettings";
import { defaultApiClient } from "./client";
import { useStore } from "../store";

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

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
    settingsScope: "global",
    settingsTab: "appearance",
    settingsQuery: "",
    quickSearchOpen: false,
    drawer: null,
    resolvedLocale: "en",
    localeSetting: "auto",
    composerModel: "",
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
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

describe("artifact normalization (audit #5)", () => {
  it("synthesizes version numbers and current_version from server payloads", () => {
    const a = normArtifact({
      id: "art-9",
      title: "Page",
      mime_type: "text/html",
      content: "<p>v2</p>",
      versions: [
        { content: "<p>v1</p>", created_at_ms: 1000 },
        { content: "<p>v2</p>", created_at_ms: 2000 },
      ],
    });
    expect(a.current_version).toBe(2);
    expect(a.kind).toBe("html");
    expect(a.versions?.map((v) => v.version)).toEqual([1, 2]);
    expect(a.versions?.[1]?.content).toBe("<p>v2</p>");
  });

  it("Revise switches selection to the returned v2 and renders it immediately", async () => {
    const spy = vi.spyOn(defaultApiClient, "addArtifactVersion").mockResolvedValue({
      id: "art-1",
      title: "Notes",
      kind: "markdown",
      content: "# Revised",
      current_version: 2,
      versions: [
        { version: 1, content: "# Original" },
        { version: 2, content: "# Revised" },
      ],
    });
    try {
      useStore.setState({
        selectedArtifact: { id: "art-1", title: "Notes", kind: "markdown", content: "# Original", current_version: 1, versions: [{ version: 1, content: "# Original" }] },
        artifacts: [],
        artifactOpen: true,
      });
      wrap(<ArtifactSplitPane />);
      expect(await screen.findByText(/Original/)).toBeInTheDocument();
      fireEvent.change(screen.getByLabelText(/Revise/i), { target: { value: "Make it revised" } });
      fireEvent.click(screen.getByRole("button", { name: /^Revise$/i }));
      await waitFor(() => expect(useStore.getState().selectedArtifact?.current_version).toBe(2));
      expect(await screen.findByText(/Revised/)).toBeInTheDocument();
      expect(screen.getByLabelText(/Version/i)).toHaveValue("2");
    } finally {
      spy.mockRestore();
    }
  });
});

describe("structured SSE errors (audit #4)", () => {
  it("keeps code, upstream_status and detail on the terminal status envelope and rejects non-v2 frames", () => {
    const error = { code: "upstream_502", message: "Upstream failed", upstream_status: 502, detail: "bad gateway from provider" };
    const env = { v: 2, turn_id: "t", seq: 3, ts: 1, ev: { type: "turn.status", status: "failed", error } };
    expect(parseEnvelope(env)).toEqual(env);
    expect(parseEnvelope({ type: "error", message: "legacy" })).toBeNull();
  });

  it("renders a Technical details disclosure in the inline error card", async () => {
    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Hello" },
        { id: "a1", role: "assistant", text: "", error: "Request failed", error_code: "upstream_429", error_upstream_status: 429, error_detail: "rate limited: retry after 30s" },
      ],
    });
    wrap(<Chat />);
    const alert = await screen.findByTestId("chat-inline-error");
    expect(alert).toHaveTextContent(/Request failed/i);
    expect(within(alert).getByText(/Technical details/i)).toBeInTheDocument();
    expect(alert.textContent).toContain("upstream_429");
    expect(alert.textContent).toContain("rate limited: retry after 30s");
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
    wrap(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: /^Add$/i }));
    expect(await screen.findByTestId("composer-plus-menu")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^Model:/i }));
    await waitFor(() => expect(screen.queryByTestId("composer-plus-menu")).not.toBeInTheDocument());
    expect(await screen.findByRole("listbox", { name: /^Model$/i })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("listbox", { name: /^Model$/i })).not.toBeInTheDocument());
  });

  it("shows the exact plugin status in @ mentions", async () => {
    useStore.setState({
      plugins: [{ id: "plugin-whatsapp", name: "WhatsApp", status: "stopped", enabled: true }],
    });
    wrap(<Chat />);
    const input = await screen.findByPlaceholderText(/Message Mono/i) as HTMLTextAreaElement;
    input.focus();
    fireEvent.change(input, { target: { value: "Ask @", selectionStart: 5 } });
    const menu = await screen.findByTestId("composer-mention-popover");
    expect(menu).toHaveTextContent(/WhatsApp/i);
    expect(within(menu).getByText(/Stopped/i)).toBeInTheDocument();
  });
});

describe("settings search (audit #11)", () => {
  it("clears settingsQuery when Settings closes", () => {
    useStore.setState({ settingsQuery: "quiet", settingsOpen: true });
    useStore.getState().setSettings(false);
    expect(useStore.getState().settingsQuery).toBe("");
  });

  it("shows cross-tab matches with a tab badge and jumps to that tab", async () => {
    useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "appearance", settingsQuery: "tokens" });
    wrap(<ScopedSettings />);
    const results = await screen.findByTestId("settings-search-results");
    expect(within(results).getByText(/Max output tokens/i)).toBeInTheDocument();
    expect(within(results).getAllByText(/AI Model/i).length).toBeGreaterThan(0);
    fireEvent.click(within(results).getByText(/Max output tokens/i).closest("button") as HTMLElement);
    await waitFor(() => expect(useStore.getState().settingsTab).toBe("model"));
  });
});

describe("modal focus (audit #9)", () => {
  it("moves focus into the dialog and restores it on close", async () => {
    function Harness() {
      const [open, setOpen] = useState(false);
      return (
        <div>
          <button type="button" onClick={() => setOpen(true)}>Launch dialog</button>
          <Modal open={open} onClose={() => setOpen(false)} title="Focusable">
            <p>Dialog body</p>
            <button type="button" onClick={() => setOpen(false)}>Done</button>
          </Modal>
        </div>
      );
    }
    wrap(<Harness />);
    const launch = screen.getByRole("button", { name: /Launch dialog/i });
    launch.focus();
    fireEvent.click(launch);
    const dialog = await screen.findByRole("dialog", { name: /Focusable/i });
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    fireEvent.click(screen.getByRole("button", { name: /^Done$/i }));
    await waitFor(() => expect(document.activeElement).toBe(launch));
  });
});

describe("plugins tab (audit #15)", () => {
  it("disables Restart for stopped plugins and pairs inline inside the card", async () => {
    const pluginList = [
      { id: "plugin-whatsapp", name: "WhatsApp", status: "stopped" as const, enabled: true, needs: ["pairing"], needs_pairing: true },
    ];
    const spy = vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue(pluginList);
    try {
      useStore.setState({ plugins: pluginList, settingsOpen: true, settingsScope: "global", settingsTab: "plugins" });
      wrap(<ScopedSettings />);
      const nameEl = await screen.findByText("WhatsApp");
      expect(screen.getByRole("button", { name: /^Restart$/i })).toBeDisabled();
      // Generic pairing gate: shown because the plugin declares a pairing
      // need, with a product-neutral label (no hardcoded brand).
      fireEvent.click(screen.getByRole("button", { name: /Pair plugin/i }));
      const card = nameEl.closest("div[class*=\"rounded-xl\"]") as HTMLElement;
      expect(card).not.toBeNull();
      expect(within(card).getByText(/Plugin is stopped/i)).toBeInTheDocument();
      expect(within(card).getByRole("button", { name: /Start & Pair/i })).toBeInTheDocument();
    } finally {
      spy.mockRestore();
    }
  });

  it("marks installed catalog entries as Installed instead of an Install button", async () => {
    const pluginsSpy = vi.spyOn(defaultApiClient, "listPlugins").mockResolvedValue([]);
    const marketSpy = vi.spyOn(defaultApiClient, "listMarketplace").mockResolvedValue([
      { id: "mono-telegram", name: "Telegram", description: "Telegram bridge", repo: "AMQStudio/mono-telegram", installed: true },
    ]);
    try {
      useStore.setState({ plugins: [], marketplace: [], settingsOpen: true, settingsScope: "global", settingsTab: "plugins" });
      wrap(<ScopedSettings />);
      expect(await screen.findByText("Telegram")).toBeInTheDocument();
      expect(screen.getByText(/^Installed$/i)).toBeInTheDocument();
      const catalogCard = screen.getByText("Telegram").closest("div[class*=\"rounded-xl\"]") as HTMLElement;
      expect(within(catalogCard).queryByRole("button", { name: /^Install$/i })).not.toBeInTheDocument();
    } finally {
      pluginsSpy.mockRestore();
      marketSpy.mockRestore();
    }
  });
});

describe("command palette (audit #12)", () => {
  it("hides settings schema rows until a query is typed", async () => {
    useStore.setState({ quickSearchOpen: true, settingsQuery: "" });
    wrap(<QuickSearch />);
    const input = await screen.findByPlaceholderText(/Search chats, settings/i);
    expect(screen.queryByText(/Max output tokens/i)).not.toBeInTheDocument();
    fireEvent.change(input, { target: { value: "tokens" } });
    expect(await screen.findByText(/Max output tokens/i)).toBeInTheDocument();
  });
});
