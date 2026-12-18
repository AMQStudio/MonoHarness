import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { beforeEach, describe, expect, it } from "vitest";
import App from "./App";
import { ArtifactSplitPane, MonoClientProvider, SetupWizard } from "./kit";
import { resolveLocaleSetting } from "./i18n";
import { bucketForHour } from "./lib/greetings";
import { useStore } from "./store";

function renderApp() {
  return render(
    <MotionConfig reducedMotion="user">
      <App />
    </MotionConfig>,
  );
}

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    souls: [],
    sessionsBySoul: {},
    activeSoulId: null,
    activePlace: null,
    messages: [],
    approvals: [],
    providers: [],
    plugins: [],
    marketplace: [],
    selectedArtifact: null,
    artifactOpen: false,
    settingsOpen: false,
    drawer: null,
    quickSearchOpen: false,
    pendingAttachments: [],
    isStreaming: false,
    needsSetup: null,
    auth: { registered: true, authenticated: true, username: "owner" },
    setupWizardOpen: false,
    contributions: null,
    activePluginPanel: null,
    settingsQuery: "",
    status: null,
    localeSetting: "auto",
    resolvedLocale: "en",
    theme: "system",
  });
  document.documentElement.classList.remove("dark");
});

describe("multi-bot sidebar", () => {
  it("lists Mono and other souls at the same level with sessions underneath", async () => {
    renderApp();
    expect((await screen.findAllByText("Mono")).length).toBeGreaterThan(0);
    expect(await screen.findByText("Sushi")).toBeInTheDocument();
    expect((await screen.findAllByText("Welcome")).length).toBeGreaterThan(0);
    fireEvent.click(screen.getByRole("button", { name: /More actions: Sushi/i }));
    expect(screen.getByRole("menuitem", { name: /New chat with this assistant: Sushi/i })).toBeInTheDocument();
  });

  it("never shows a delete button for the default soul Mono", async () => {
    renderApp();
    await screen.findByText("Sushi");
    fireEvent.click(screen.getByRole("button", { name: /More actions: Mono/i }));
    expect(screen.queryByRole("menuitem", { name: /Delete assistant: Mono/i })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /More actions: Sushi/i }));
    expect(screen.getByRole("menuitem", { name: /Delete assistant: Sushi/i })).toBeInTheDocument();
  });

  it("expands/collapses only the clicked soul, never the other one", async () => {
    renderApp();
    const sidebar = await screen.findByTestId("sidebar");
    const inSidebar = within(sidebar);
    await inSidebar.findByText("Welcome");
    expect(inSidebar.getByText("Dinner ideas")).toBeInTheDocument();
    // Collapse Mono via its own chevron: only Mono's sessions hide.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Mono/ }));
    await waitFor(() => {
      expect(inSidebar.queryByText("Welcome")).not.toBeInTheDocument();
    });
    expect(inSidebar.getByText("Dinner ideas")).toBeInTheDocument();
    // Collapse Sushi: only Sushi's sessions hide, Mono stays collapsed.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Sushi/ }));
    await waitFor(
      () => {
        expect(inSidebar.queryByText("Dinner ideas")).not.toBeInTheDocument();
      },
      { timeout: 4000 },
    );
    // Re-expand Mono: only Mono returns.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Mono/ }));
    expect(await inSidebar.findByText("Welcome")).toBeInTheDocument();
    expect(inSidebar.queryByText("Dinner ideas")).not.toBeInTheDocument();
  });
});

describe("i18n EN/ID", () => {
  it("defaults to English and toggles to Indonesian", async () => {
    renderApp();
    expect(await screen.findByPlaceholderText("Message Mono…")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Owner profile/i }));
    fireEvent.click(screen.getByRole("radio", { name: /^ID$/i }));
    expect(await screen.findByPlaceholderText("Kirim pesan ke Mono…")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /^ID$/i })).toHaveAttribute("aria-checked", "true");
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

describe("scoped settings", () => {
  it("opens exact TUI scope tabs: All assistants has System & Status, per-bot has Assistant & Memory / Safety & Permissions / Access Control", async () => {
    renderApp();
    await screen.findByText("Sushi");
    fireEvent.click(screen.getByRole("button", { name: /Owner profile/i }));
    fireEvent.click(screen.getByRole("menuitem", { name: /^Settings$/i }));
    expect(await screen.findByRole("tab", { name: /^Appearance$/i })).toBeInTheDocument();
    for (const label of ["AI Model", "AI Providers", "Plugins", "System & Status"]) {
      expect(screen.getByRole("tab", { name: new RegExp(`^${label}$`, "i") })).toBeInTheDocument();
    }
    expect(screen.queryByRole("tab", { name: /Assistant & Memory/i })).not.toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^All assistants$/i })).toBeInTheDocument();
    // Lightbulb explainer opens the tab.
    expect(screen.getByTestId("lightbulb-guide")).toBeInTheDocument();
    // Per-bot scope swaps the tab set (TUI parity).
    fireEvent.click(screen.getByRole("tab", { name: /^Mono$/i }));
    for (const label of ["Assistant & Memory", "Safety & Permissions", "Access Control"]) {
      expect(screen.getByRole("tab", { name: new RegExp(label, "i") })).toBeInTheDocument();
    }
    expect(screen.queryByRole("tab", { name: /^System & Status$/i })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /Assistant & Memory/i }));
    expect(await screen.findByLabelText(/Display name/i)).toBeInTheDocument();
  });
});

describe("chat streaming + attachments", () => {
  it("streams a reply with collapsible thinking and tool receipt", async () => {
    renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Welcome");
    fireEvent.click(screen.getByRole("button", { name: /More actions: Mono/i }));
    fireEvent.click(screen.getByRole("menuitem", { name: /New chat with this assistant: Mono/i }));
    fireEvent.click(await screen.findByText("Create an interactive architecture diagram in Workspace"));
    const input = screen.getByRole("textbox");
    expect((input as HTMLTextAreaElement).value).toBe("Create an interactive architecture diagram in Workspace");
    fireEvent.click(screen.getByRole("button", { name: /Send message/i }));
    expect(await screen.findByText(/You said: Create an interactive architecture diagram/i, undefined, { timeout: 5000 })).toBeInTheDocument();
    const thinking = await screen.findByTestId("reasoning-block", undefined, { timeout: 5000 });
    expect(thinking).toBeInTheDocument();
    fireEvent.click(thinking.querySelector("summary") as HTMLElement);
    expect(await screen.findByText(/Thinking through the request/i)).toBeInTheDocument();
  }, 15000);

  it("adds a pending attachment chip from the file input", async () => {
    const { container } = renderApp();
    await within(screen.getByTestId("sidebar")).findByText("Welcome");
    const input = container.querySelector<HTMLInputElement>('input[type="file"]');
    expect(input).not.toBeNull();
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    fireEvent.change(input as HTMLInputElement, { target: { files: [file] } });
    expect(await screen.findByText("notes.txt")).toBeInTheDocument();
  });
});

describe("artifact sandbox", () => {
  it("renders HTML in a sandboxed iframe with opaque origin protections", async () => {
    useStore.setState({
      selectedArtifact: {
        id: "art-test",
        title: "Demo",
        kind: "html",
        content: "<!doctype html><html><body><h1>Hi</h1></body></html>",
        current_version: 2,
        versions: [
          { version: 1, content: "<p>v1</p>" },
          { version: 2, content: "<!doctype html><html><body><h1>Hi</h1></body></html>" },
        ],
      },
      artifactOpen: true,
    });
    const { container } = render(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <ArtifactSplitPane />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const iframe = await waitFor(() => container.querySelector("iframe"));
    expect(iframe).not.toBeNull();
    expect(iframe?.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe?.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(iframe?.getAttribute("srcdoc")).toContain("<h1>Hi</h1>");
    // Version switcher + Preview/Code toggle present.
    expect(screen.getByLabelText(/Version/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /^Code$/i }));
    expect(await screen.findByText(/<!doctype html>/i)).toBeInTheDocument();
  });
});

describe("setup wizard", () => {
  it("shows the animated tour, then prefs, then provider catalog and write-only key field", async () => {
    render(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <SetupWizard />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("setup-wizard")).toBeInTheDocument();
    expect(screen.getByText(/Memory that stays with you/i)).toBeInTheDocument();
    expect(screen.getByText(/Language & theme/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    const providerBtn = await screen.findByRole("button", { name: /Choose AI provider/i });
    expect(providerBtn).toBeInTheDocument();
    fireEvent.click(providerBtn);
    await waitFor(() => {
      expect(screen.getByRole("option", { name: /OpenRouter/i })).toBeInTheDocument();
    });
    const key = screen.getByPlaceholderText("sk-…");
    expect(key).toHaveAttribute("type", "password");
  });
});

describe("approvals drawer", () => {
  it("renders the agent's natural human_prompt and soul_name as the headline, keeping H_act in technical details", async () => {
    renderApp();
    fireEvent.click(await screen.findByRole("button", { name: /Approvals/i }));
    const dialog = await screen.findByRole("dialog", { name: /Approvals/i });
    const prompt = "May I write the project summary to notes.md?";
    const headline = await within(dialog).findByText(prompt);
    expect(within(dialog).getByText("Mono")).toBeInTheDocument();
    expect(within(dialog).getByText("R2")).toBeInTheDocument();
    expect(headline.closest("details")).toBeNull();
    expect(within(dialog).getByText("Technical details")).toBeInTheDocument();
    const details = dialog.querySelector("details");
    expect(details).not.toBeNull();
    expect(details?.hasAttribute("open")).toBe(false);
    expect(details?.textContent).toContain("H_act:workspace.write:notes.md");
    expect(details?.textContent).toContain("workspace.write");
    expect(details?.textContent).toContain("notes.md");
    expect(within(dialog).getByRole("button", { name: /^Approve$/ })).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: /^Deny$/ })).toBeInTheDocument();
  });

  it("falls back to a natural permission question when a legacy approval has no human_prompt", async () => {
    renderApp();
    fireEvent.click(await screen.findByRole("button", { name: /Approvals/i }));
    const dialog = await screen.findByRole("dialog", { name: /Approvals/i });
    await within(dialog).findByText("May I write the project summary to notes.md?");
    act(() => {
      useStore.setState({
        approvals: [
          {
            id: "ap-legacy",
            soul_id: "soul",
            soul_name: "Mono",
            action: "workspace.write",
            risk_tier: "R2",
            h_act: "H_act:workspace.write:notes.md",
            status: "pending",
            created_at: "2026-12-14T09:00:00Z",
          },
        ],
      });
    });
    expect(await within(dialog).findByText("May Mono run workspace.write?")).toBeInTheDocument();
  });
});
