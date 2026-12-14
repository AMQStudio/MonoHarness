import { fireEvent, render, screen, waitFor } from "@testing-library/react";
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
    expect(await screen.findByText("Mono")).toBeInTheDocument();
    expect(await screen.findByText("Sushi")).toBeInTheDocument();
    expect(await screen.findByText("Welcome")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /New chat with this bot: Sushi/i })).toBeInTheDocument();
  });

  it("never shows a delete button for the default soul Mono", async () => {
    renderApp();
    await screen.findByText("Sushi");
    expect(screen.queryByRole("button", { name: /Delete bot: Mono/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Delete bot: Sushi/i })).toBeInTheDocument();
  });

  it("expands/collapses only the clicked soul, never the other one", async () => {
    renderApp();
    await screen.findByText("Welcome");
    expect(screen.getByText("Dinner ideas")).toBeInTheDocument();
    // Collapse Mono via its own chevron: only Mono's sessions hide.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Mono/ }));
    await waitFor(() => {
      expect(screen.queryByText("Welcome")).not.toBeInTheDocument();
    });
    expect(screen.getByText("Dinner ideas")).toBeInTheDocument();
    // Collapse Sushi: only Sushi's sessions hide, Mono stays collapsed.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Sushi/ }));
    await waitFor(
      () => {
        expect(screen.queryByText("Dinner ideas")).not.toBeInTheDocument();
      },
      { timeout: 4000 },
    );
    // Re-expand Mono: only Mono returns.
    fireEvent.click(screen.getByRole("button", { name: /Toggle sessions: Mono/ }));
    expect(await screen.findByText("Welcome")).toBeInTheDocument();
    expect(screen.queryByText("Dinner ideas")).not.toBeInTheDocument();
  });
});

describe("i18n EN/ID", () => {
  it("defaults to English and toggles to Indonesian", async () => {
    renderApp();
    expect(await screen.findByPlaceholderText("Message Mono…")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Language: EN/i }));
    expect(await screen.findByPlaceholderText("Kirim pesan ke Mono…")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Bahasa: ID/i })).toBeInTheDocument();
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
  it("opens Global vs per-soul scope with all 7 tabs and an animated indicator", async () => {
    renderApp();
    await screen.findByText("Sushi");
    fireEvent.click(screen.getByRole("button", { name: /^Settings$/i }));
    expect(await screen.findByRole("tab", { name: /Appearance & Locale/i })).toBeInTheDocument();
    for (const label of ["Soul & Brain", "Model & Fallback", "Valve & Governance", "RBAC", "Providers", "Plugins & Marketplace"]) {
      expect(screen.getByRole("tab", { name: new RegExp(label, "i") })).toBeInTheDocument();
    }
    expect(screen.getByRole("tab", { name: /^Global$/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /Soul & Brain/i }));
    expect(await screen.findByLabelText(/Display name/i)).toBeInTheDocument();
  });
});

describe("chat streaming + attachments", () => {
  it("streams a reply with collapsible thinking and tool receipt", async () => {
    renderApp();
    await screen.findByText("Welcome");
    fireEvent.click(screen.getByRole("button", { name: /New chat with this bot: Mono/i }));
    fireEvent.click(await screen.findByText("Run a tool and show the receipt"));
    expect(await screen.findByText(/You said: Run a tool/i, undefined, { timeout: 5000 })).toBeInTheDocument();
    const thinking = screen.getByTestId("reasoning-block");
    expect(thinking).toBeInTheDocument();
    fireEvent.click(thinking.querySelector("button") as HTMLElement);
    expect(await screen.findByText(/Thinking through the request/i)).toBeVisible();
  }, 15000);

  it("adds a pending attachment chip from the file input", async () => {
    const { container } = renderApp();
    await screen.findByText("Welcome");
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
  it("shows the 3-step flow with provider catalog and write-only key field", async () => {
    render(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <SetupWizard />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("setup-wizard")).toBeInTheDocument();
    expect(screen.getByText(/Language & theme/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Continue/i }));
    expect(await screen.findByLabelText(/Select provider/i)).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByRole("option", { name: "OpenRouter" })).toBeInTheDocument();
    });
    const key = screen.getByPlaceholderText("sk-…");
    expect(key).toHaveAttribute("type", "password");
  });
});
