import JSZip from "jszip";
import { expect, test, type Page } from "@playwright/test";
import { openChat, type Tape } from "./harness";
import { openSidePanel, previewSurface, switchSidePanel } from "./page";

const PLACE = "web:soul:panels";
const PLUGIN_ID = "demo-ext";

function minimalPdf(): Buffer {
  const body = "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Count 1/Kids[3 0 R]>>endobj\n3 0 obj<</Type/Page/MediaBox[0 0 200 100]/Parent 2 0 R>>endobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \ntrailer<</Size 4/Root 1 0 R>>\nstartxref\n190\n%%EOF\n";
  return Buffer.from(body, "utf8");
}

async function minimalDocx(text: string): Promise<Buffer> {
  const zip = new JSZip();
  zip.file("[Content_Types].xml", '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>');
  zip.file("_rels/.rels", '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>');
  zip.file("word/document.xml", `<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>${text}</w:t></w:r></w:p></w:body></w:document>`);
  return zip.generateAsync({ type: "nodebuffer" });
}

async function minimalXlsx(cellA1: string, cellB1: string): Promise<Buffer> {
  const zip = new JSZip();
  zip.file("[Content_Types].xml", '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>');
  zip.file("_rels/.rels", '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>');
  zip.file("xl/workbook.xml", '<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>');
  zip.file("xl/_rels/workbook.xml.rels", '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>');
  zip.file("xl/worksheets/sheet1.xml", `<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>${cellA1}</t></is></c><c r="B1" t="inlineStr"><is><t>${cellB1}</t></is></c></row></sheetData></worksheet>`);
  return zip.generateAsync({ type: "nodebuffer" });
}

async function minimalPptx(slideText: string): Promise<Buffer> {
  const zip = new JSZip();
  zip.file("[Content_Types].xml", '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/></Types>');
  zip.file("_rels/.rels", '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>');
  zip.file("ppt/presentation.xml", '<?xml version="1.0" encoding="UTF-8"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>');
  zip.file("ppt/_rels/presentation.xml.rels", '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/></Relationships>');
  zip.file("ppt/slides/slide1.xml", `<?xml version="1.0" encoding="UTF-8"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>${slideText}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>`);
  return zip.generateAsync({ type: "nodebuffer" });
}

const MINIMAL_OBJ = [
  "v 0 0 0",
  "v 1 0 0",
  "v 0 1 0",
  "f 1 2 3",
].join("\n");

function baseTape(): Tape {
  return {
    version: 2,
    name: "panels",
    soul: { id: "soul", name: "Mono" },
    place: PLACE,
    title: "Panels Check",
    turnId: "t-pn-1",
    startedAtMs: Date.now() - 2000,
    userText: "Open file",
    messagesBefore: [{ id: "m-1", role: "assistant", text: "Ready.", status: "completed", timestamp_ms: Date.now() - 1000 }],
    segments: [],
    messagesAfter: [],
  };
}

/** Serves a synthetic plugin (`demo-ext`) contributing Artifacts, Files, and a custom panel. */
async function installPluginPanels(page: Page) {
  const docx = await minimalDocx("Quarterly Report Heading");
  const xlsx = await minimalXlsx("Product", "Revenue99");
  const pptx = await minimalPptx("Deck Title Slide");
  const pdf = minimalPdf();

  const panelHtml = `<!doctype html><html><body>
    <h2>Demo Extension Panel</h2>
    <button id="open-pdf">PDF</button>
    <button id="open-docx">Word</button>
    <button id="open-xlsx">Excel</button>
    <button id="open-pptx">PowerPoint</button>
    <button id="open-csv">CSV</button>
    <button id="open-obj">3D</button>
    <script>
      function prev(name, mime, handle, text) {
        parent.postMessage({ type: "mono:preview", preview: { name, mime, handle, text } }, "*");
      }
      document.getElementById("open-pdf").onclick = () => prev("sample.pdf", "application/pdf", "b-pdf");
      document.getElementById("open-docx").onclick = () => prev("report.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "b-docx");
      document.getElementById("open-xlsx").onclick = () => prev("sheet.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "b-xlsx");
      document.getElementById("open-pptx").onclick = () => prev("deck.pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation", "b-pptx");
      document.getElementById("open-csv").onclick = () => prev("data.csv", "text/csv", undefined, "City,Score\\nJakarta,42\\nBandung,88");
      document.getElementById("open-obj").onclick = () => prev("tri.obj", "model/obj", "b-obj");
    </script>
  </body></html>`;

  const panelItems = [
    { id: "artifacts", title: "Artifacts", entry: "panel.html" },
    { id: "files", title: "Files", entry: "files.html" },
  ];
  // Redesign reads `chat_panels`; pre-redesign reads `right_panels`.
  const contributions = {
    contributions: [
      {
        plugin_id: PLUGIN_ID,
        plugin_name: "Demo Ext",
        chat_panels: panelItems,
        right_panels: panelItems,
        sidebar_views: [
          { id: "custom-view", title: "Demo Board", entry: "board.html" },
        ],
        composer_actions: [],
        status_bar: [],
        commands: [],
        message_parts: [],
      },
    ],
  };

  await page.route("**/api/plugins/contributions*", (r) => r.fulfill({ status: 200, json: contributions }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/ui/panel.html`, (r) => r.fulfill({ status: 200, contentType: "text/html", body: panelHtml }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/ui/files.html`, (r) => r.fulfill({ status: 200, contentType: "text/html", body: "<!doctype html><html><body><p>Files Browser Ready</p></body></html>" }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/ui/board.html`, (r) => r.fulfill({ status: 200, contentType: "text/html", body: "<!doctype html><html><body><p>Demo Board Content</p></body></html>" }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/blob/b-pdf`, (r) => r.fulfill({ status: 200, contentType: "application/pdf", body: pdf }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/blob/b-docx`, (r) => r.fulfill({ status: 200, contentType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", body: docx }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/blob/b-xlsx`, (r) => r.fulfill({ status: 200, contentType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", body: xlsx }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/blob/b-pptx`, (r) => r.fulfill({ status: 200, contentType: "application/vnd.openxmlformats-officedocument.presentationml.presentation", body: pptx }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/blob/b-obj`, (r) => r.fulfill({ status: 200, contentType: "text/plain", body: MINIMAL_OBJ }));
}

async function openPluginPanel(page: Page) {
  await openChat(page, baseTape(), () => installPluginPanels(page));
  return openSidePanel(page, "Artifacts");
}

test.describe("side panel and viewers", () => {
  test("Artifacts, Files, and custom plugin panel render inside opaque frames", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await expect(panel.locator("iframe").first().contentFrame().getByText("Demo Extension Panel")).toBeVisible();

    const filesPanel = await switchSidePanel(page, panel, "Files");
    await expect(filesPanel.locator("iframe").first().contentFrame().getByText("Files Browser Ready")).toBeVisible();
  });

  test("CSV viewer shows table cells", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "CSV" }).click();
    const view = await previewSurface(page, panel);
    await expect(view.getByRole("cell", { name: "Jakarta" })).toBeVisible();
    await expect(view.getByRole("cell", { name: "88" })).toBeVisible();
  });

  test("PDF viewer mounts preview", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "PDF" }).click();
    const view = await previewSurface(page, panel);
    await expect(view.getByText("sample.pdf").first()).toBeVisible();
  });

  test("Word viewer renders document text", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "Word" }).click();
    const view = await previewSurface(page, panel);
    const docxFrame = view.getByTestId("docx-sandbox-iframe").or(view.locator("iframe")).first().contentFrame();
    await expect(docxFrame.getByText("Quarterly Report Heading")).toBeVisible({ timeout: 10_000 });
  });

  test("Excel viewer renders worksheet cells", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "Excel" }).click();
    const view = await previewSurface(page, panel);
    await expect(view.getByText("Revenue99")).toBeVisible({ timeout: 10_000 });
  });

  test("PowerPoint viewer renders slide text", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "PowerPoint" }).click();
    const view = await previewSurface(page, panel);
    await expect(view.getByText("Deck Title Slide")).toBeVisible({ timeout: 10_000 });
  });

  test("3D viewer mounts canvas or fallback", async ({ page }) => {
    const panel = await openPluginPanel(page);
    await panel.locator("iframe").first().contentFrame().getByRole("button", { name: "3D" }).click();
    const view = await previewSurface(page, panel);
    await expect(view.getByText("tri.obj").first()).toBeVisible();
    await expect(view.locator("canvas").or(view.getByText(/webgl|3d|download/i)).first()).toBeVisible({ timeout: 10_000 });
  });
});
