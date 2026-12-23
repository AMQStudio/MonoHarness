import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AuthGate } from "./AuthGate";
import { Chat } from "./ChatCanvas";
import { Dialog } from "./ui/dialog";
import { AssistantForm } from "./AssistantForm";
import { Sidebar } from "./Sidebar";
import { PluginIcon, humanizePluginName } from "./PluginIcon";
import { PluginWebviewHost } from "./PluginWebviewHost";
import { ProviderLogo, formatModelName, formatProviderName } from "./ProviderBrand";
import { QuickSearch } from "./QuickSearch";
import { displaySessionTitle } from "../lib/utils";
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
    plugins: [
      { id: "plugin-workspace", name: "Workspace", status: "running", enabled: true },
    ],
    contributions: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    settingsOpen: false,
    quickSearchOpen: false,
    assistantForm: null,
    resolvedLocale: "en",
    localeSetting: "auto",
  });
  document.documentElement.classList.remove("dark");
});

describe("AuthGate register → login flow", () => {
  it("first visit: creates the owner account (password >= 8), then lands authenticated", async () => {
    localStorage.setItem("mono_mock_auth", JSON.stringify({ registered: false, authenticated: false }));
    useStore.setState({ auth: { registered: false, authenticated: false } });
    const onAuthenticated = vi.fn();
    renderWithStore(<AuthGate onAuthenticated={onAuthenticated} />);
    expect(screen.getByTestId("auth-gate")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /Create owner account/i })).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("auth-username"), { target: { value: "muqsith" } });
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "short" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    expect(await screen.findByRole("alert")).toHaveTextContent(/at least 8/i);
    // A message above the button would push it away from the pointer.
    expect(screen.getByTestId("auth-submit").compareDocumentPosition(screen.getByRole("alert"))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "correct horse battery" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    await waitFor(() => expect(onAuthenticated).toHaveBeenCalled());
    expect(useStore.getState().auth?.registered).toBe(true);
    expect(useStore.getState().auth?.authenticated).toBe(true);
    expect(useStore.getState().auth?.username).toBe("muqsith");
  });

  it("returning visit: rejects a wrong password, then signs in", async () => {
    localStorage.setItem("mono_mock_auth", JSON.stringify({ registered: true, username: "owner", password: "password123", authenticated: false }));
    useStore.setState({ auth: { registered: true, authenticated: false, username: "owner" } });
    renderWithStore(<AuthGate />);
    expect(screen.getByRole("heading", { name: /^Sign in$/i })).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("auth-username"), { target: { value: "owner" } });
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "wrong-password" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    expect(await screen.findByRole("alert")).toHaveTextContent(/Invalid/i);
    fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "password123" } });
    fireEvent.click(screen.getByTestId("auth-submit"));
    await waitFor(() => expect(useStore.getState().auth?.authenticated).toBe(true));
  });

  it("maps server error codes to distinct localized messages (en + id)", async () => {
    const prevRegister = useStore.getState().register;
    const prevLogin = useStore.getState().login;
    const prevLocale = useStore.getState().resolvedLocale;
    try {
      useStore.setState({
        auth: { registered: false, authenticated: false },
        resolvedLocale: "en",
        register: async () => {
          useStore.setState({ authError: "boot_link_required" });
          return false;
        },
      });
      renderWithStore(<AuthGate />);
      fireEvent.change(screen.getByTestId("auth-username"), { target: { value: "owner" } });
      fireEvent.change(screen.getByTestId("auth-password"), { target: { value: "password123" } });
      fireEvent.click(screen.getByTestId("auth-submit"));
      const enAlert = await screen.findByRole("alert");
      expect(enAlert).toHaveTextContent(/link printed in the terminal/i);
      expect(enAlert).not.toHaveTextContent(/Invalid username or password/i);

      useStore.setState({
        resolvedLocale: "id",
        auth: { registered: true, authenticated: false },
        login: async () => {
          useStore.setState({ authError: "rate_limited" });
          return false;
        },
      });
      await waitFor(() => expect(screen.getByRole("heading", { name: /^Masuk$/i })).toBeInTheDocument());
      fireEvent.click(screen.getByTestId("auth-submit"));
      expect(await screen.findByRole("alert")).toHaveTextContent(/Terlalu banyak percobaan/i);
    } finally {
      useStore.setState({ register: prevRegister, login: prevLogin, resolvedLocale: prevLocale, authError: null });
    }
  });
});

describe("portal Modal + EditBot avatar", () => {
  it("renders the dialog outside any <aside> (portal to body)", async () => {
    render(
      <>
        <aside data-testid="sidebar-shell">
          <Dialog open title="Settings" onClose={() => undefined}>Body</Dialog>
        </aside>
      </>,
    );
    const dialog = await screen.findByRole("dialog", { name: /Settings/i });
    expect(dialog.closest("aside")).toBeNull();
    expect(document.body.contains(dialog)).toBe(true);
  });

  it("assistant form: photo upload shows Remove photo and the new avatar preview", async () => {
    const { container } = renderWithStore(<aside><AssistantForm /></aside>, {
      souls: [{ id: "sushi", name: "Sushi", instructions: "food", is_default: false }],
      assistantForm: "sushi",
    });
    const dialog = await screen.findByRole("dialog", { name: /Edit assistant/i });
    expect(dialog.closest("aside")).toBeNull();
    const input = container.querySelector<HTMLInputElement>('[data-testid="bot-avatar-input"]')
      ?? document.querySelector<HTMLInputElement>('[data-testid="bot-avatar-input"]');
    expect(input).not.toBeNull();
    const file = new File(["fake-png-bytes"], "avatar.png", { type: "image/png" });
    fireEvent.change(input as HTMLInputElement, { target: { files: [file] } });
    expect(await screen.findByRole("button", { name: /Remove photo/i })).toBeInTheDocument();
  });
});

describe("settings parity pieces", () => {
  it("displaySessionTitle hides raw internal place IDs like web:soul and cli:terminal", () => {
    expect(displaySessionTitle({ place: "web:soul", title: "web:soul" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "cli:terminal", title: "cli:terminal" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "tui:main", title: "tui:main" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "web:soul", title: "" }, "New chat")).toBe("New chat");
    expect(displaySessionTitle({ place: "web:soul", title: "Project planning" }, "New chat")).toBe("Project planning");
  });

  it("ProviderBrand formats provider and model names cleanly and uses official provider SVGs", () => {
    expect(formatProviderName("openai")).toBe("OpenAI");
    expect(formatProviderName("xai")).toBe("xAI");
    expect(formatProviderName("huggingface")).toBe("Hugging Face");
    expect(formatProviderName("nvidia")).toBe("NVIDIA NIM");
    expect(formatProviderName("deepseek")).toBe("DeepSeek");
    expect(formatModelName("openai/gpt-4o")).toBe("GPT-4o");

    const { container } = renderWithStore(<div>
      <ProviderLogo id="openai" />
      <ProviderLogo id="gemini" />
      <ProviderLogo id="bedrock" />
      <ProviderLogo id="my-custom-provider" name="Custom AI" />
    </div>);
    const imgs = Array.from(container.querySelectorAll("img"));
    expect(imgs.map((el) => el.getAttribute("src"))).toEqual([
      "/providers/openai.svg",
      "/providers/gemini.svg",
      "/providers/bedrock.svg",
    ]);
    expect(imgs[0]?.className).toContain("dark:invert");
    expect(imgs[1]?.className).not.toContain("dark:invert");
    expect(imgs[2]?.className).not.toContain("dark:invert");
    expect(container.textContent).toContain("C");
  });

  it("a chat row opens one menu by its button and by right-click; Escape returns focus", async () => {
    renderWithStore(<Sidebar />);
    const more = await screen.findByRole("button", { name: "More actions: Welcome" });
    fireEvent.contextMenu(screen.getByText("Welcome"));
    const menu = await screen.findByRole("menu", { name: "More actions: Welcome" });
    expect(menu.closest("aside")).toBeNull();
    expect(screen.getAllByRole("menuitem").map((x) => x.textContent)).toEqual(["Pin chat", "Rename chat", "Fork chat", "Delete chat"]);
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(document.activeElement).toHaveAttribute("role", "menuitem");
    fireEvent.keyDown(menu, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    expect(more).toHaveFocus();
  });

});

describe("PluginWebviewHost", () => {
  it("sandboxed iframe + mono:invoke bridge replies mono:invoke_result", async () => {
    renderWithStore(<PluginWebviewHost
      embedded
      contribution={{ id: "ws-explorer", plugin_id: "plugin-workspace", title: "Workspace Explorer", entry: "explorer.html" }}
    />);
    const frame = await screen.findByTestId("plugin-webview-frame");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("src")).toBe("/api/plugins/plugin-workspace/ui/explorer.html");

    const win = (frame as HTMLIFrameElement).contentWindow;
    expect(win).not.toBeNull();
    const postSpy = vi.spyOn(win as Window, "postMessage");
    const wrongOrigin = new MessageEvent("message", {
      data: { type: "mono:invoke", reqId: "wrong", capability: "workspace.search", payload: { q: "notes" } },
      origin: "https://evil.example",
    });
    Object.defineProperty(wrongOrigin, "source", { value: win });
    act(() => { window.dispatchEvent(wrongOrigin); });
    const ev = new MessageEvent("message", {
      data: { type: "mono:invoke", reqId: "r1", capability: "workspace.search", payload: { q: "notes" } },
      origin: "null",
    });
    Object.defineProperty(ev, "source", { value: win });
    act(() => { window.dispatchEvent(ev); });
    await waitFor(() => {
      const calls = postSpy.mock.calls.filter((c) => JSON.stringify(c[0]).includes("mono:invoke_result"));
      expect(calls).toHaveLength(1);
      const payload: unknown = calls[0]?.[0];
      expect(payload).toMatchObject({ type: "mono:invoke_result", reqId: "r1", ok: true });
      expect(calls[0]?.[1]).toBe("*");
    });
  });
});

describe("Ctrl+K palette", () => {
  it("fuzzy-searches settings rows and opens the key under Advanced", async () => {
    useStore.setState({ quickSearchOpen: true });
    renderWithStore(<QuickSearch />);
    const input = await screen.findByPlaceholderText(/Search chats, settings/i);
    fireEvent.change(input, { target: { value: "quiet" } });
    const row = await screen.findByText("valve.quiet_hours");
    fireEvent.click(row.closest("button") as HTMLElement);
    await waitFor(() => {
      const s = useStore.getState();
      expect(s.settingsOpen).toBe(true);
      expect(s.settingsSection).toBe("advanced");
      expect(s.settingsItem).toBe("valve.quiet_hours");
    });
  });
});

describe("PluginIcon and humanization", () => {
  it("humanizes kebab-case ids and falls back gracefully on image error", () => {
    expect(humanizePluginName("home-guard-prototype")).toBe("Home Guard Prototype");
    expect(humanizePluginName("Alpha Sensor Pro")).toBe("Alpha Sensor Pro");

    render(
      <PluginIcon
        id="alpha-sensor"
        displayName="Alpha Sensor Pro"
        iconUrl="/api/plugins/alpha-sensor/icon"
        size={20}
      />,
    );
    const img = screen.getByTestId("plugin-icon-img");
    expect(img.getAttribute("src")).toBe("/api/plugins/alpha-sensor/icon");
    fireEvent.error(img);
    expect(screen.getByTestId("plugin-icon-fallback")).toHaveTextContent("A");
  });

});

describe("waiting status, per-bot new chat, inherited model", () => {
  it("New chat starts with the listed assistant; the header lets the person choose another one", async () => {
    renderWithStore(<><Sidebar /><Chat /></>);
    fireEvent.click(within(screen.getByTestId("sidebar")).getByRole("button", { name: "New chat: Mono" }));
    fireEvent.click(screen.getByRole("button", { name: "Assistant for this chat: Mono" }));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "Sushi" }));
    expect(useStore.getState()).toMatchObject({ activeSoulId: "sushi", activePlace: null });
  });

  it("the search shortcut is plain text beside its action", () => {
    renderWithStore(<Sidebar />);
    const search = screen.getByRole("button", { name: "Search" });
    expect(search).toHaveTextContent(/Ctrl\+K/);
    fireEvent.mouseEnter(search);
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("loadModels does not auto-pick a composer model override", async () => {
    useStore.setState({ composerModel: "" });
    await useStore.getState().loadModels();
    expect(useStore.getState().composerModel).toBe("");
    expect(useStore.getState().models.find((m) => m.current)?.alias).toBe("muse-ember-1.1");
  });

});
