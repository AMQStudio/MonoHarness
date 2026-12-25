import { fireEvent, screen, within } from "@testing-library/react";
import JSZip from "jszip";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { setMonoApiBasePrefix } from "../api/client";
import { useStore } from "../store";
import { MonoClientProvider } from "./MonoClientProvider";
import { UniversalFilePreview, classifyPreviewKind, parseDelimitedTable } from "./UniversalFilePreview";
import { chat, renderWithStore } from "../test-utils/render";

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
    conversations: [chat({ kind: "other", place: "web:recent", title: "Recent", last_message: { text: "", from: "soul", timestamp_ms: 1000 } })],
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadedSessionPlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages: [{ id: "m1", role: "user", text: "Hi" }],
    models: [{ alias: "mono-fast", display_name: "Mono Fast", floating: false, retired: false, current: true }],
    plugins: [{ id: "plugin-workspace", name: "Workspace", status: "running", enabled: true }],
    pendingAttachments: [],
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
    expect(classifyPreviewKind("photo.png", "text/html; charset=utf-8")).toBe("html");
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

  it("renders video, audio, image (with zoom), SVG, PDF, HTML, Mermaid, CSV (with filter), JSON, code, and binary fallback", () => {
    const createSpy = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:preview-1");
    const revokeSpy = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);

    const { rerender, unmount } = renderWithStore(<UniversalFilePreview name="promo.mp4" mime="video/mp4" streamUrl="/api/workspace/file?path=promo.mp4" />);
    expect(screen.getByTestId("universal-video-preview").querySelector("video")?.getAttribute("src")).toBe(
      "/api/workspace/file?path=promo.mp4",
    );

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="song.mp3" mime="audio/mpeg" sizeBytes={2048} bytes={bytesOf("mp3")} />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-audio-preview").querySelector("audio")?.getAttribute("src")).toBe("blob:preview-1");

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="chart.png" mime="image/png" bytes={bytesOf("png")} />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-image-preview").querySelector("img")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(screen.getByText("125%")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="icon.svg" mime="image/svg+xml" textContent="<svg><circle r='5'/></svg>" />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-svg-iframe")).toHaveAttribute("sandbox", "allow-scripts");

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="doc.pdf" mime="application/pdf" bytes={bytesOf("%PDF")} />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-pdf-preview").querySelector("iframe")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="app.html" mime="text/html" textContent="<h1>Hello</h1>" />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-html-iframe")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="flow.mmd" textContent="graph TD; A-->B;" />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-mermaid-preview")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="rows.csv" mime="text/csv" textContent={"Name,City\nAlice,Jakarta\nBob,Tokyo"} />
        </MonoClientProvider>
      </>,
    );
    const csvTable = screen.getByTestId("universal-csv-table");
    expect(within(csvTable).getByText("Alice")).toBeInTheDocument();
    fireEvent.change(within(csvTable).getByLabelText("Filter rows"), { target: { value: "Tokyo" } });
    expect(within(csvTable).queryByText("Alice")).not.toBeInTheDocument();
    expect(within(csvTable).getByText("Bob")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="data.json" mime="application/json" textContent='{"ok":true}' />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-json-preview")).toHaveTextContent('"ok": true');

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="main.py" textContent="print('hi')" />
        </MonoClientProvider>
      </>,
    );
    expect(screen.getByTestId("universal-code-view")).toHaveTextContent("print('hi')");

    const downloadSpy = vi.fn();
    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="bundle.zip" mime="application/zip" sizeBytes={4096} bytes={bytesOf("PK")} onDownload={downloadSpy} />
        </MonoClientProvider>
      </>,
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
    const { rerender } = renderWithStore(<UniversalFilePreview name="sheet.xlsx" bytes={bytesOf("xlsx-mock")} />);
    const sheetViewer = await screen.findByTestId("spreadsheet-viewer");
    expect(within(sheetViewer).getByText("Q1")).toBeInTheDocument();
    fireEvent.click(within(sheetViewer).getByRole("tab", { name: "Costs" }));
    expect(within(sheetViewer).getByText("Cloud")).toBeInTheDocument();

    rerender(
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="report.docx" bytes={bytesOf("docx-mock")} />
        </MonoClientProvider>
      </>,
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
      <>
        <MonoClientProvider>
          <UniversalFilePreview name="deck.pptx" bytes={pptxBytes} />
        </MonoClientProvider>
      </>,
    );
    const pptxViewer = await screen.findByTestId("pptx-viewer");
    expect(within(pptxViewer).getByText("Intro Slide")).toBeInTheDocument();
    expect(within(pptxViewer).getByTestId("pptx-slide-counter")).toHaveTextContent("Slide 1 / 2");
    fireEvent.click(within(pptxViewer).getByRole("button", { name: "Next slide" }));
    expect(within(pptxViewer).getByText("Roadmap")).toBeInTheDocument();

    for (const modelName of ["cube.obj", "part.stl", "scene.glb"]) {
      rerender(
        <>
          <MonoClientProvider>
            <UniversalFilePreview name={modelName} bytes={bytesOf("v 0 0 0")} />
          </MonoClientProvider>
        </>,
      );
      expect(await screen.findByTestId("three-d-fallback")).toHaveTextContent(modelName);
    }
  });


  it("shows a file without a known type as what it reads like", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("# Dinner for six\n\n- rice")));
    const { rerender } = renderWithStore(<MonoClientProvider><UniversalFilePreview name="attachment" streamUrl="/api/attachments/a" /></MonoClientProvider>);
    expect(await screen.findByRole("heading", { name: "Dinner for six" })).toBeInTheDocument();
    rerender(<MonoClientProvider><UniversalFilePreview name="attachment" bytes={new Uint8Array([0x89, 0xff, 0, 1])} /></MonoClientProvider>);
    expect(await screen.findByTestId("universal-binary-fallback")).toBeInTheDocument();
  });
});
