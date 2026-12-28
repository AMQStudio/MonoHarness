import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { mockMessages } from "../api/mock";
import { DICTS, resolveLocaleSetting, setBrand } from "../i18n";
import { bucketForHour } from "../lib/greetings";
import { useStore } from "../store";
import { MonoApp } from "./MonoApp";

function renderApp() {
  return render(
    <>
      <MonoApp />
    </>,
  );
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [],
    conversations: [],
    activeSoulId: null,
    activePlace: null,
    messages: [],
    approvals: [],
    providers: [],
    plugins: [],
    marketplace: [],
    settingsOpen: false,
    quickSearchOpen: false,
    pendingAttachments: [],
    isStreaming: false,
    needsSetup: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    connectModelOpen: false,
    contributions: null,
    panel: null,
    pluginPreview: null,
    assistantForm: null,
    waitingPlaces: {},
    status: null,
    localeSetting: "auto",
    resolvedLocale: "en",
    theme: "system",
  });
  document.documentElement.classList.remove("dark");
});

describe("several assistants", () => {
  it("lists every assistant as a contact and opens the main one", async () => {
    renderApp();
    const contacts = within(await screen.findByTestId("chats-contact"));
    expect(contacts.getAllByTestId(/^session-row-/).map((x) => within(x).getByRole("button").getAttribute("aria-current"))).toEqual(["true", null]);
    fireEvent.click(contacts.getByRole("button", { name: /Sushi/ }));
    expect(await screen.findByRole("heading", { level: 1, name: "Sushi" })).toBeInTheDocument();
    expect(await screen.findByPlaceholderText("Message Sushi…")).toBeInTheDocument();
    expect(new URLSearchParams(window.location.search).get("place")).toBe("web:sushi");
  });


  it("offers to delete an assistant, asks first, and never offers it for the main one", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Weekend at home");
    act(() => useStore.getState().setAssistantForm("soul"));
    const main = await screen.findByRole("dialog", { name: "Edit assistant" });
    expect(within(main).queryByRole("button", { name: "Delete assistant" })).not.toBeInTheDocument();
    act(() => useStore.getState().setAssistantForm("sushi"));
    fireEvent.click(await screen.findByRole("button", { name: "Delete assistant" }));
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Delete assistant" }));
    await waitFor(() => expect(useStore.getState().souls.map((x) => x.id)).not.toContain("sushi"));
    await waitFor(() => expect(screen.queryByTestId("session-row-web:sushi")).not.toBeInTheDocument());
  });
});

describe("i18n EN/ID", () => {
  it("defaults to English and toggles to Indonesian", async () => {
    renderApp();
    expect(await screen.findByPlaceholderText("Message Mono…")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.change(await screen.findByRole("combobox", { name: "Language" }), { target: { value: "id" } });
    expect(await screen.findByPlaceholderText("Tulis ke Mono…")).toBeInTheDocument();
  });

  it("resolves auto locale from the browser language, defaulting to English", () => {
    expect(resolveLocaleSetting("auto", "id-ID")).toBe("id");
    expect(resolveLocaleSetting("auto", "de-DE")).toBe("en");
    expect(resolveLocaleSetting("en", "id-ID")).toBe("en");
  });

  it("buckets greeting hours like the TUI (04-10 pagi, 11-14 siang, 15-18 sore)", () => {
    expect(bucketForHour(4)).toBe("pagi");
    expect(bucketForHour(11)).toBe("siang");
    expect(bucketForHour(15)).toBe("sore");
    expect(bucketForHour(23)).toBe("malam");
  });
});

describe("settings", () => {
  it("opens over the chat, lets the person log out, and goes back", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Weekend at home");
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("heading", { level: 1, name: "General" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Log out" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByTestId("settings-page")).not.toBeInTheDocument();
  });
});

describe("chat streaming + attachments", () => {
  it("streams a reply with collapsible thinking and tool receipt", async () => {
    mockMessages["web:soul"].length = 0;
    renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Weekend at home");
    fireEvent.click(await screen.findByText("Help me plan my day"));
    const input = screen.getByRole("textbox");
    expect((input as HTMLTextAreaElement).value).toBe("Help me plan my day");
    fireEvent.click(screen.getByRole("button", { name: /Send message/i }));
    expect(await screen.findByText(/You said: Help me plan my day/i, undefined, { timeout: 5000 })).toBeInTheDocument();
    const thinking = await screen.findByTestId("turn-steps", undefined, { timeout: 5000 });
    expect(thinking).toBeInTheDocument();
    fireEvent.click(thinking.querySelector("summary") as HTMLElement);
    expect(await screen.findByText(/Thinking through the request/i)).toBeInTheDocument();
  }, 15000);

  it("adds a pending attachment chip from the file input", async () => {
    const { container } = renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Weekend at home");
    const input = container.querySelector<HTMLInputElement>('input[type="file"]');
    expect(input).not.toBeNull();
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    fireEvent.change(input as HTMLInputElement, { target: { files: [file] } });
    expect(await screen.findByText("notes.txt")).toBeInTheDocument();
  });
});

describe("setup without a model", () => {
  it("opens on the connect screen; skipping leads to a chat that offers to connect", async () => {
    localStorage.setItem("mono_mock_needs_setup", "1");
    renderApp();
    expect(await screen.findByTestId("connect-model")).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Skip for now" }));
    const card = await screen.findByTestId("connect-card");
    expect(screen.getByRole("button", { name: "Send message" })).toBeDisabled();
    fireEvent.click(within(card).getByRole("button", { name: "Connect" }));
    const dialog = await screen.findByRole("dialog", { name: "Connect a model" });
    fireEvent.click(await within(dialog).findByRole("button", { name: "OpenAI" }));
    fireEvent.change(within(dialog).getByLabelText("OpenAI key"), { target: { value: "sk-1" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.queryByTestId("connect-card")).not.toBeInTheDocument());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("side panel", () => {
  const openChat = async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Weekend at home");
    await screen.findByTestId("side-panel-button");
  };

  it("opens on the tasks; a plugin's panel is a tab, the address names it and Back closes it", async () => {
    await openChat();
    expect(screen.getAllByTestId("side-panel-button")).toHaveLength(1);
    expect(screen.queryByTestId("board-toggle-button")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("side-panel-button"));
    const panel = await screen.findByTestId("side-panel");
    expect(await within(panel).findByText("Compare three suppliers")).toBeInTheDocument();
    expect(within(panel).getAllByRole("tab").map((x) => x.textContent)).toEqual(["Tasks", "Board", "Files", "Workspace Preview", "Profile"]);
    fireEvent.click(within(panel).getByRole("tab", { name: "Workspace Preview" }));
    expect(within(panel).getByRole("tab", { name: "Workspace Preview" })).toHaveAttribute("aria-selected", "true");
    expect(new URLSearchParams(window.location.search).get("panel")).toBe("plugin-workspace:ws-preview");
    act(() => window.history.back());
    await waitFor(() => expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument());
    expect(window.location.search).not.toContain("panel");
  });

  it("shows a file from a plugin as a tab, closes on Escape, and drops the file with the chat", async () => {
    await openChat();
    act(() => useStore.getState().setPluginPreview({ name: "notes.txt", mime: "text/plain", text: "hello" }));
    const panel = await screen.findByTestId("side-panel");
    expect(within(panel).getByRole("tab", { name: "notes.txt" })).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(panel, { key: "Escape" });
    expect(screen.queryByTestId("side-panel")).not.toBeInTheDocument();
    await waitFor(() => expect(window.location.search).not.toContain("panel"));
    act(() => useStore.getState().setPluginPreview({ name: "notes.txt", mime: "text/plain", text: "hello" }));
    await act(() => useStore.getState().selectSession("web:sushi"));
    expect(useStore.getState()).toMatchObject({ pluginPreview: null, panel: null });
  });

  it("a link to a chat, a settings section and a panel opens all three", async () => {
    window.history.replaceState(null, "", "/?keep=1&panel=plugin-workspace:ws-explorer");
    await openChat();
    expect(await screen.findByRole("tab", { name: "Workspace Explorer" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("app-shell")).not.toHaveAttribute("inert");
    act(() => useStore.getState().setSettings(true, "models"));
    expect(screen.getByTestId("app-shell")).toHaveAttribute("inert");
    const params = new URLSearchParams(window.location.search);
    expect(Object.fromEntries(params)).toMatchObject({ keep: "1", settings: "models", panel: "plugin-workspace:ws-explorer" });
    expect(params.get("place")).toBe(useStore.getState().activePlace);
  });

  it("the Scheduled page stays open when the page is loaded again", async () => {
    window.history.replaceState(null, "", "/?page=scheduled");
    render(<MonoApp />);
    await screen.findByTestId("scheduled-page");
    await waitFor(() => expect(useStore.getState()).toMatchObject({ initialLoading: false, loadingSessionPlace: null }));
    await waitFor(() => expect(useStore.getState().activePlace).not.toBeNull());
    expect(screen.getByTestId("scheduled-page")).toBeInTheDocument();
  });

  it("a panel of a plugin that is gone closes itself", async () => {
    window.history.replaceState(null, "", "/?panel=gone:view");
    await openChat();
    await waitFor(() => expect(useStore.getState().panel).toBeNull());
  });
});

describe("lost connection", () => {
  it("says so above the composer and nothing when all is well", async () => {
    renderApp();
    await within(await screen.findByTestId("sidebar")).findByText("Weekend at home");
    expect(screen.queryByTestId("connection-lost")).not.toBeInTheDocument();
    act(() => useStore.setState({ connectionLost: true }));
    expect(screen.getByTestId("connection-lost")).toHaveTextContent("Connection lost");
  });
});

describe("the name of the product", () => {
  it("is MonoHarness on one's own computer and Mono where it is hosted", () => {
    expect(DICTS.en.connectCardBody).toBe("MonoHarness needs one before it can answer.");
    setBrand("mono");
    expect(DICTS.id.connectCardBody).toMatch(/^Mono /);
    setBrand("harness");
  });
});
