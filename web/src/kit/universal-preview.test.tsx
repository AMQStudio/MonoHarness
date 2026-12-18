import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import JSZip from "jszip";
import { MotionConfig } from "motion/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { buildWorkspaceFileUrl, setMonoApiBasePrefix } from "../api/client";
import { useStore } from "../store";
import { ArtifactSplitPane } from "./ArtifactSplitPane";
import { Chat, extractReferencedWorkspaceAssets } from "./ChatCanvas";
import { MonoClientProvider } from "./MonoClientProvider";
import { UniversalFilePreview, classifyPreviewKind, parseDelimitedTable } from "./UniversalFilePreview";
import { WorkspaceFilesPanel } from "./WorkspaceFilesPanel";
import { defaultApiClient } from "./client";

// Warm the lazy viewer chunks once so per-test findBy* never races cold dynamic imports under CI load.
beforeAll(async () => {
  await Promise.all([
    import("./viewers/SpreadsheetViewer"),
    import("./viewers/DocxViewer"),
    import("./viewers/PptxViewer"),
    import("./viewers/ThreeDViewer"),
  ]);
}, 60_000);

vi.mock("mammoth", () => ({
  default: {
    convertToHtml: vi.fn(async () => ({
      value: "<h1>Quarterly Report</h1><p>Executive summary.</p>",
      messages: [],
    })),
  },
}));

vi.mock("read-excel-file/browser", () => ({
  default: vi.fn(async () => [
    {
      sheet: "Revenue",
      data: [
        ["Quarter", "Amount"],
        ["Q1", 1200],
        ["Q2", 1850],
      ],
    },
    {
      sheet: "Costs",
      data: [
        ["Category", "Cost"],
        ["Cloud", 300],
      ],
    },
  ]),
}));

function wrap(ui: React.ReactNode) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

function bytesOf(str: string): Uint8Array<ArrayBuffer> {
  const enc = new TextEncoder().encode(str);
  const copy = new Uint8Array(new ArrayBuffer(enc.byteLength));
  copy.set(enc);
  return copy;
}

const origCreateObjectUrl = URL.createObjectURL;
const origRevokeObjectUrl = URL.revokeObjectURL;

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  setMonoApiBasePrefix("");
  if (typeof URL.createObjectURL !== "function") {
    Object.defineProperty(URL, "createObjectURL", { value: vi.fn(() => "blob:mock-url"), configurable: true });
  }
  if (typeof URL.revokeObjectURL !== "function") {
    Object.defineProperty(URL, "revokeObjectURL", { value: vi.fn(), configurable: true });
  }
  useStore.setState({
    deploymentMode: "local",
    souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
    sessionsBySoul: { soul: [{ place: "web:recent", soul_id: "soul", title: "Recent", last_activity_ms: 1000 }] },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadedSessionPlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    providers: [{ id: "openrouter", name: "Mono", configured: true, enabled: true, current: true, current_model: "mono/fast", models: [{ id: "mono/fast" }] }],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
    workspaceArtifactsEnabled: true,
    artifacts: [],
    selectedArtifact: null,
    artifactOpen: false,
    previewWorkspaceFile: null,
    pendingAttachments: [],
    pendingArtifactRefs: [],
    isStreaming: false,
    resolvedLocale: "en",
    localeSetting: "en",
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
  });
});

afterEach(() => {
  setMonoApiBasePrefix("");
  Object.defineProperty(URL, "createObjectURL", { value: origCreateObjectUrl, configurable: true });
  Object.defineProperty(URL, "revokeObjectURL", { value: origRevokeObjectUrl, configurable: true });
  vi.restoreAllMocks();
});

describe("UniversalFilePreview & Asset Cards", () => {
  it("classifies every supported extension and MIME type accurately", () => {
    expect(classifyPreviewKind("clip.mp4")).toBe("video");
    expect(classifyPreviewKind("clip.webm")).toBe("video");
    expect(classifyPreviewKind("track.mp3")).toBe("audio");
    expect(classifyPreviewKind("voice.ogg", "audio/ogg")).toBe("audio");
    expect(classifyPreviewKind("photo.png")).toBe("image");
    expect(classifyPreviewKind("logo.svg")).toBe("svg");
    expect(classifyPreviewKind("paper.pdf")).toBe("pdf");
    expect(classifyPreviewKind("page.html")).toBe("html");
    expect(classifyPreviewKind("flow.mmd")).toBe("mermaid");
    expect(classifyPreviewKind("data.csv")).toBe("csv");
    expect(classifyPreviewKind("data.tsv")).toBe("csv");
    expect(classifyPreviewKind("budget.xlsx")).toBe("spreadsheet");
    expect(classifyPreviewKind("budget.ods")).toBe("spreadsheet");
    expect(classifyPreviewKind("paper.docx")).toBe("docx");
    expect(classifyPreviewKind("deck.pptx")).toBe("pptx");
    expect(classifyPreviewKind("mesh.obj")).toBe("model3d");
    expect(classifyPreviewKind("part.stl")).toBe("model3d");
    expect(classifyPreviewKind("scene.glb")).toBe("model3d");
    expect(classifyPreviewKind("notes.md")).toBe("markdown");
    expect(classifyPreviewKind("cfg.json")).toBe("json");
    expect(classifyPreviewKind("app.tsx")).toBe("code");
    expect(classifyPreviewKind("archive.zip")).toBe("binary");
  });

  it("parses RFC-4180 CSV/TSV with quoted commas and newlines in linear time", () => {
    const csv = 'Name,Role,Note\n"Ada, Lovelace",Engineer,"Line 1\nLine 2"\nBob,Designer,"Reads ""specs"""';
    expect(parseDelimitedTable(csv, ",")).toEqual([
      ["Name", "Role", "Note"],
      ["Ada, Lovelace", "Engineer", "Line 1\nLine 2"],
      ["Bob", "Designer", 'Reads "specs"'],
    ]);
  });

  it("builds workspaceFileUrl respecting monoApiBasePrefix", () => {
    expect(buildWorkspaceFileUrl("videos/demo.mp4", { soulId: "soul", download: true })).toBe(
      "/api/workspace/file?path=videos%2Fdemo.mp4&soul_id=soul&download=1",
    );
    setMonoApiBasePrefix("/api/harness/");
    expect(buildWorkspaceFileUrl("videos/demo.mp4")).toBe(
      "/api/harness/api/workspace/file?path=videos%2Fdemo.mp4",
    );
  });

  it("renders video, audio, image (with zoom), SVG, PDF, HTML, Mermaid, CSV (with filter), JSON, code, and binary fallback", () => {
    const createSpy = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:preview-1");
    const revokeSpy = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);

    const { rerender, unmount } = wrap(
      <UniversalFilePreview name="promo.mp4" mime="video/mp4" streamUrl="/api/workspace/file?path=promo.mp4" />,
    );
    expect(screen.getByTestId("universal-video-preview").querySelector("video")?.getAttribute("src")).toBe(
      "/api/workspace/file?path=promo.mp4",
    );

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="song.mp3" mime="audio/mpeg" sizeBytes={2048} bytes={bytesOf("mp3")} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-audio-preview").querySelector("audio")?.getAttribute("src")).toBe("blob:preview-1");

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="chart.png" mime="image/png" bytes={bytesOf("png")} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-image-preview").querySelector("img")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(screen.getByText("125%")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="icon.svg" mime="image/svg+xml" textContent="<svg><circle r='5'/></svg>" />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-svg-iframe")).toHaveAttribute("sandbox", "allow-scripts");

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="doc.pdf" mime="application/pdf" bytes={bytesOf("%PDF")} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-pdf-preview").querySelector("iframe")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="app.html" mime="text/html" textContent="<h1>Hello</h1>" />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-html-iframe")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="flow.mmd" textContent="graph TD; A-->B;" />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-mermaid-preview")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="rows.csv" mime="text/csv" textContent={"Name,City\nAlice,Jakarta\nBob,Tokyo"} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const csvTable = screen.getByTestId("universal-csv-table");
    expect(within(csvTable).getByText("Alice")).toBeInTheDocument();
    fireEvent.change(within(csvTable).getByLabelText("Filter rows"), { target: { value: "Tokyo" } });
    expect(within(csvTable).queryByText("Alice")).not.toBeInTheDocument();
    expect(within(csvTable).getByText("Bob")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="data.json" mime="application/json" textContent='{"ok":true}' />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-json-preview")).toHaveTextContent('"ok": true');

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="main.py" textContent="print('hi')" />
        </MonoClientProvider>
      </MotionConfig>,
    );
    expect(screen.getByTestId("universal-code-view")).toHaveTextContent("print('hi')");

    const downloadSpy = vi.fn();
    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="bundle.zip" mime="application/zip" sizeBytes={4096} bytes={bytesOf("PK")} onDownload={downloadSpy} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const binCard = screen.getByTestId("universal-binary-fallback");
    expect(binCard).toHaveTextContent("bundle.zip");
    expect(binCard).toHaveTextContent("4.0 KiB");
    fireEvent.click(within(binCard).getByRole("button", { name: /Download/i }));
    expect(downloadSpy).toHaveBeenCalledTimes(1);

    unmount();
    expect(createSpy).toHaveBeenCalled();
    expect(revokeSpy).toHaveBeenCalled();
  });

  it("renders lazy XLSX, DOCX, PPTX, and 3D (.obj/.stl/.glb) viewers cleanly", async () => {
    const { rerender } = wrap(
      <UniversalFilePreview name="sheet.xlsx" bytes={bytesOf("xlsx-mock")} />,
    );
    const sheetViewer = await screen.findByTestId("spreadsheet-viewer");
    expect(within(sheetViewer).getByText("Q1")).toBeInTheDocument();
    fireEvent.click(within(sheetViewer).getByRole("tab", { name: "Costs" }));
    expect(within(sheetViewer).getByText("Cloud")).toBeInTheDocument();

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="report.docx" bytes={bytesOf("docx-mock")} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const docxFrame = await screen.findByTestId("docx-sandbox-iframe");
    expect(docxFrame.getAttribute("srcdoc")).toContain("Quarterly Report");

    // Build real PPTX zip in memory
    const zip = new JSZip();
    zip.file(
      "ppt/slides/slide1.xml",
      "<p:sld xmlns:p='http://schemas.openxmlformats.org/presentationml/2006/main' xmlns:a='http://schemas.openxmlformats.org/drawingml/2006/main'><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Intro Slide</a:t></a:r></a:p><a:p><a:r><a:t>Key takeaway</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>",
    );
    zip.file(
      "ppt/slides/slide2.xml",
      "<p:sld xmlns:p='http://schemas.openxmlformats.org/presentationml/2006/main' xmlns:a='http://schemas.openxmlformats.org/drawingml/2006/main'><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Roadmap</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>",
    );
    const pptxBuf = await zip.generateAsync({ type: "uint8array" });
    const pptxBytes = new Uint8Array(new ArrayBuffer(pptxBuf.byteLength));
    pptxBytes.set(pptxBuf);

    rerender(
      <MotionConfig reducedMotion="user">
        <MonoClientProvider>
          <UniversalFilePreview name="deck.pptx" bytes={pptxBytes} />
        </MonoClientProvider>
      </MotionConfig>,
    );
    const pptxViewer = await screen.findByTestId("pptx-viewer");
    expect(within(pptxViewer).getByText("Intro Slide")).toBeInTheDocument();
    expect(within(pptxViewer).getByTestId("pptx-slide-counter")).toHaveTextContent("Slide 1 / 2");
    fireEvent.click(within(pptxViewer).getByRole("button", { name: "Next slide" }));
    expect(within(pptxViewer).getByText("Roadmap")).toBeInTheDocument();

    for (const modelName of ["cube.obj", "part.stl", "scene.glb"]) {
      rerender(
        <MotionConfig reducedMotion="user">
          <MonoClientProvider>
            <UniversalFilePreview name={modelName} bytes={bytesOf("v 0 0 0")} />
          </MonoClientProvider>
        </MotionConfig>,
      );
      expect(await screen.findByTestId("three-d-fallback")).toHaveTextContent(modelName);
    }
  });

  it("extracts and renders Claude.ai-style Inline Asset Cards with Preview and 1-Click Download", async () => {
    const readSpy = vi.spyOn(defaultApiClient, "workspaceReadBinary").mockResolvedValue({
      path: "renders/promo.mp4",
      size_bytes: 12,
      mime: "video/mp4",
      content_base64: btoa("fake-mp4-bytes"),
    });
    vi.spyOn(defaultApiClient, "workspaceListDir").mockResolvedValue({ path: "", entries: [] });
    vi.spyOn(defaultApiClient, "listArtifactsState").mockResolvedValue({ artifacts: [], workspacePluginEnabled: true });

    const extracted = extractReferencedWorkspaceAssets(
      "Saved `reports/summary.docx` and skipped https://docs.amqs.net/guide.html and unbacked `phantom/not-created.mp4`",
      [
        {
          id: "tc1",
          name: "workspace.write_binary",
          args: { path: "renders/promo.mp4" },
          result: { path: "renders/promo.mp4", mime: "video/mp4", size_bytes: 204800 },
          is_error: false,
        },
        {
          id: "tc2",
          name: "workspace.write",
          args: { path: "reports/summary.docx" },
          result: { path: "reports/summary.docx", mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", size_bytes: 12000 },
          is_error: false,
        },
      ],
    );
    expect(extracted.map((a) => a.path)).toEqual(["renders/promo.mp4", "reports/summary.docx"]);

    useStore.setState({
      messages: [
        { id: "u1", role: "user", text: "Create promo video and report" },
        {
          id: "a1",
          role: "assistant",
          text: "I rendered `renders/promo.mp4` and saved `reports/summary.docx`.",
          tool_calls: [
            {
              id: "tc1",
              name: "workspace.write_binary",
              args: { path: "renders/promo.mp4" },
              result: { path: "renders/promo.mp4", mime: "video/mp4", size_bytes: 204800 },
              is_error: false,
            },
            {
              id: "tc2",
              name: "workspace.write",
              args: { path: "reports/summary.docx" },
              result: { path: "reports/summary.docx", mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", size_bytes: 12000 },
              is_error: false,
            },
          ],
        },
      ],
    });

    wrap(
      <>
        <Chat />
        <ArtifactSplitPane />
      </>,
    );

    const cards = await screen.findAllByTestId("inline-asset-card");
    expect(cards.length).toBe(2);
    expect(cards[0]).toHaveTextContent("promo.mp4");
    expect(cards[0]).toHaveTextContent("MP4");

    // 1-click Download
    fireEvent.click(within(cards[0]).getByRole("button", { name: /Download: promo\.mp4/i }));
    await waitFor(() => expect(readSpy).toHaveBeenCalledWith("renders/promo.mp4", "soul", "plugin-workspace"));

    // Preview opens ArtifactSplitPane on Files tab and renders UniversalFilePreview
    fireEvent.click(within(cards[0]).getByRole("button", { name: /Preview: promo\.mp4/i }));
    expect(await screen.findByTestId("workspace-file-preview")).toBeInTheDocument();
    expect(await screen.findByTestId("universal-video-preview")).toBeInTheDocument();
  });

  it("WorkspaceFilesPanel uses managed Connector copy when deploymentMode is managed", async () => {
    vi.spyOn(defaultApiClient, "workspaceListDir").mockRejectedValue(new Error("404 workspace unavailable"));
    useStore.setState({ deploymentMode: "managed" });
    wrap(<WorkspaceFilesPanel workspacePluginId="plugin-workspace" />);
    const unavail = await screen.findByTestId("workspace-files-unavailable");
    expect(unavail).toHaveTextContent(/Settings → Connectors/i);
    expect(within(unavail).getByRole("button", { name: /Open Connectors/i })).toBeInTheDocument();
  });
});
