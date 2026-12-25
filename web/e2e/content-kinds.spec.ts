import { expect, test, type Page } from "@playwright/test";
import { openChat, type Tape } from "./harness";
import { openHeaderChatMenuAndFork, toggleFirstTurnStep } from "./page";

const PLACE = "web:soul:content-kinds";
const SOUL = { id: "soul", name: "Mono" };

const TINY_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);
// Minimal valid silent WAV (44-byte header + 160 samples)
const TINY_WAV = (() => {
  const samples = 160;
  const buf = Buffer.alloc(44 + samples * 2);
  buf.write("RIFF", 0);
  buf.writeUInt32LE(36 + samples * 2, 4);
  buf.write("WAVE", 8);
  buf.write("fmt ", 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20);
  buf.writeUInt16LE(1, 22);
  buf.writeUInt32LE(8000, 24);
  buf.writeUInt32LE(16000, 28);
  buf.writeUInt16LE(2, 32);
  buf.writeUInt16LE(16, 34);
  buf.write("data", 36);
  buf.writeUInt32LE(samples * 2, 40);
  return buf;
})();

function makeTape(messagesBefore: Record<string, unknown>[], segments: Tape["segments"] = [], messagesAfter?: Record<string, unknown>[]): Tape {
  return {
    version: 2,
    name: "content-kinds",
    soul: SOUL,
    place: PLACE,
    title: "Content Kinds",
    turnId: "t-ck-1",
    startedAtMs: Date.now() - 5000,
    userText: "Run again",
    messagesBefore,
    segments,
    messagesAfter: messagesAfter ?? messagesBefore,
  };
}

function assistantMsg(id: string, text: string, extra: Record<string, unknown> = {}) {
  return {
    id,
    role: "assistant",
    text,
    status: "completed",
    timestamp_ms: Date.now() - 3000,
    ...extra,
  };
}

async function openWithMediaRoutes(page: Page, tape: Tape, extraRoutes?: () => Promise<void>) {
  return openChat(page, tape, async () => {
    await page.route("**/api/attachments/att-img*", (r) => r.fulfill({ status: 200, contentType: "image/png", body: TINY_PNG }));
    await page.route("**/api/attachments/att-svg*", (r) => r.fulfill({ status: 200, contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#2563eb"/><text x="10" y="24" fill="#fff">Badge</text></svg>' }));
    await page.route("**/api/attachments/att-wav*", (r) => r.fulfill({ status: 200, contentType: "audio/wav", body: TINY_WAV }));
    await page.route("**/api/attachments/att-mp4*", (r) => r.fulfill({ status: 200, contentType: "video/mp4", body: Buffer.from("00000018667479706d703432", "hex") }));
    await page.route("**/api/attachments/att-txt*", (r) => r.fulfill({ status: 200, contentType: "text/plain", body: "hello attachment" }));
    await extraRoutes?.();
  });
}

test.describe("content kinds", () => {
  test("inline HTML artifact runs script in opaque frame and ignores cross-origin height postMessage", async ({ page }) => {
    const html = [
      "```html",
      '<div id="probe" style="height:80px">before</div>',
      '<script>document.getElementById("probe").textContent="script-ran";</script>',
      "```",
    ].join("\n");
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-html", html)]));

    const iframe = page.getByTestId("inline-html-iframe").first();
    await expect(iframe).toBeVisible();
    await expect(iframe).toHaveAttribute("sandbox", "allow-scripts");
    const frame = iframe.contentFrame();
    await expect(frame.locator("#probe")).toHaveText("script-ran");

    const beforeHeight = await iframe.evaluate((el) => Math.round(el.getBoundingClientRect().height));
    // Dispatch a height postMessage with a non-null origin from the parent window: must be ignored.
    await page.evaluate(() => {
      window.dispatchEvent(new MessageEvent("message", {
        origin: "https://evil.example",
        data: { type: "mono:diagram_height", id: "mono-html-spoof", height: 555 },
      }));
    });
    const afterHeight = await iframe.evaluate((el) => Math.round(el.getBoundingClientRect().height));
    expect(afterHeight).toBe(beforeHeight);
  });

  test("mermaid diagram renders an svg with nodes", async ({ page }) => {
    const md = "```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```";
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-mmd", md)]));
    const svg = page.locator("svg").filter({ hasText: /Start/ }).first();
    await expect(svg).toBeVisible({ timeout: 15_000 });
    await expect(svg).toContainText("End");
  });

  test("inline SVG renders inside preview", async ({ page }) => {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#2563eb"/><text x="10" y="24" fill="#fff">Badge</text></svg>';
    const msg = assistantMsg("m-svg", "Here is the badge.", {
      media: [{ kind: "svg", filename: "badge.svg", mime_type: "image/svg+xml", content: svg }],
    });
    await openWithMediaRoutes(page, makeTape([msg]));
    const iframe = page.getByTestId("inline-html-iframe").first();
    await expect(iframe).toBeVisible();
    await expect(iframe.contentFrame().getByText("Badge")).toBeVisible();
  });

  test("formulas render with KaTeX", async ({ page }) => {
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-math", "Inline $E = mc^2$ and block:\n\n$$\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n$$")]));
    await expect(page.locator(".katex").first()).toBeVisible();
    await expect(page.locator(".katex-display").first()).toBeVisible();
  });

  test("wide table renders all columns and scrolls horizontally", async ({ page }) => {
    const cols = Array.from({ length: 10 }, (_, i) => `Col${i + 1}`);
    const header = `| ${cols.join(" | ")} |`;
    const sep = `| ${cols.map(() => "---").join(" | ")} |`;
    const row = `| ${cols.map((_, i) => `Val${i + 1}`).join(" | ")} |`;
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-tbl", `${header}\n${sep}\n${row}`)]));
    const table = page.getByRole("table").first();
    await expect(table).toBeVisible();
    await expect(table.getByRole("columnheader", { name: "Col1", exact: true })).toBeVisible();
    await expect(table.getByRole("columnheader", { name: "Col10", exact: true })).toBeVisible();
    await expect(table.getByRole("cell", { name: "Val10", exact: true })).toBeVisible();
  });

  test("long code block renders with copy button", async ({ page }) => {
    const body = Array.from({ length: 40 }, (_, i) => `export const line_${i} = ${i};`).join("\n");
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-code", `\`\`\`ts\n${body}\n\`\`\``)]));
    await expect(page.getByText("export const line_39 = 39;")).toBeVisible();
    const copyBtn = page.getByRole("button", { name: /copy/i }).first();
    await expect(copyBtn).toBeVisible();
    await copyBtn.click();
  });

  test("image, audio, and video assistant media render", async ({ page }) => {
    const msg = assistantMsg("m-media", "Here are the files.", {
      media: [
        { kind: "image", filename: "shot.png", mime_type: "image/png", handle: "att-img", url: "/api/attachments/att-img" },
        { kind: "audio", filename: "clip.wav", mime_type: "audio/wav", handle: "att-wav", url: "/api/attachments/att-wav" },
        { kind: "video", filename: "demo.mp4", mime_type: "video/mp4", handle: "att-mp4", url: "/api/attachments/att-mp4" },
      ],
    });
    await openWithMediaRoutes(page, makeTape([msg]));
    await expect(page.locator("img[alt*='shot.png'], img[src*='att-img']").first()).toBeVisible();
    await expect(page.locator("audio").first()).toBeVisible();
    await expect(page.locator("video").first()).toBeVisible();
  });

  test("person attachment renders on user message bubble", async ({ page }) => {
    const user = {
      id: "u-att",
      role: "user",
      text: "Check this file",
      timestamp_ms: Date.now() - 4000,
      attachments: [{ handle: "att-txt", filename: "notes.txt", mime_type: "text/plain", size_bytes: 16 }],
    };
    await openWithMediaRoutes(page, makeTape([user, assistantMsg("m-ok", "Got it.")]));
    await expect(page.getByText("notes.txt")).toBeVisible();
  });

  test("work steps open and close", async ({ page }) => {
    const msg = assistantMsg("m-steps", "Done checking.", {
      parts: [
        {
          id: "tool-1",
          seq: 1,
          kind: "tool",
          name: "files.read",
          label: "Read README.md",
          state: "done",
          input: { path: "README.md" },
          result: "UNIQUE_STEP_OUTPUT_42",
        },
        { id: "s-1", seq: 2, kind: "speech", text: "Done checking." },
      ],
    });
    await openWithMediaRoutes(page, makeTape([msg]));
    await toggleFirstTurnStep(page, "UNIQUE_STEP_OUTPUT_42");
  });

  test("question with choices accepts selection and submits", async ({ page }) => {
    const replied: string[] = [];
    const msg = assistantMsg("m-q", "", {
      status: "requires_action",
      park_reason: "question",
      parts: [
        {
          id: "question:q-1",
          seq: 1,
          kind: "question",
          status: "running",
          question: { id: "q-1", question: "Which environment?", options: ["Staging", "Production"] },
        },
      ],
    });
    await openWithMediaRoutes(page, makeTape([msg]), async () => {
      await page.route("**/api/questions/q-1/reply", async (r) => {
        replied.push(r.request().postData() ?? "");
        return r.fulfill({ status: 200, json: { ok: true } });
      });
    });
    const card = page.getByTestId("turn-question-card").first();
    await expect(card).toBeVisible();
    await card.getByRole("button", { name: "Staging" }).click();
    await card.getByRole("button", { name: "Submit" }).click();
    await expect.poll(() => replied.length).toBe(1);
    expect(replied[0]).toContain("Staging");
  });

  test("approval handles approve, deny, and undisplayable request", async ({ page }) => {
    const resolved: { id: string; body: string }[] = [];
    let approvals = [
      {
        id: "ap-1",
        status: "pending",
        soul_id: "soul",
        soul_name: "Mono",
        chat: PLACE,
        places: [PLACE],
        capability_id: "shell.run",
        kind: "exec",
        label: "Run command",
        subject: "echo hi",
        arguments: { cmd: "echo hi" },
      },
      {
        id: "ap-2",
        status: "pending",
        soul_id: "soul",
        soul_name: "Mono",
        chat: PLACE,
        places: [PLACE],
        capability_id: "shell.run",
        kind: "exec",
        label: "Delete temp",
        subject: "rm /tmp/x",
        arguments: { cmd: "rm /tmp/x" },
      },
      {
        id: "ap-3",
        status: "pending",
        soul_id: "soul",
        soul_name: "Mono",
        chat: PLACE,
        places: [PLACE],
        capability_id: "unknown.op",
      },
    ];
    await openWithMediaRoutes(page, makeTape([assistantMsg("m-ap", "Waiting for approval.")]), async () => {
      await page.route("**/api/approvals", (r) => r.fulfill({ status: 200, json: { approvals } }));
      await page.route("**/api/approvals/*/resolve", async (r) => {
        const id = new URL(r.request().url()).pathname.split("/").at(-2) ?? "";
        resolved.push({ id, body: r.request().postData() ?? "" });
        approvals = approvals.filter((a) => a.id !== id);
        return r.fulfill({ status: 200, json: { ok: true, applied: true } });
      });
    });

    const card = page.getByTestId("approval-request").or(page.getByTestId("composer-approval-bar")).first();
    await expect(card).toBeVisible();
    await expect(card).toContainText("echo hi");
    await card.getByRole("button", { name: /allow once|approve/i }).click();
    await expect.poll(() => resolved.some((x) => x.id === "ap-1")).toBe(true);
    expect(resolved.find((x) => x.id === "ap-1")?.body).toContain('"approved":true');

    await expect(card).toContainText("rm /tmp/x");
    await card.getByRole("button", { name: /don['’]t allow|deny/i }).click();
    await expect.poll(() => resolved.some((x) => x.id === "ap-2")).toBe(true);
    expect(resolved.find((x) => x.id === "ap-2")?.body).toContain('"approved":false');

    // Third approval has no displayable request: Allow button must be disabled.
    const allowBtn = card.getByRole("button", { name: /allow once|approve/i });
    await expect(allowBtn).toBeDisabled();
  });

  test("fork, ask again, stop, and error with retry", async ({ page }) => {
    const calls: string[] = [];
    const user = { id: "u-1", role: "user", text: "Hello there", timestamp_ms: Date.now() - 5000 };
    const failed = assistantMsg("m-err", "", {
      status: "failed",
      meta: { error: { message: "Provider timed out", code: "timeout" } },
    });
    const tape = makeTape([user, failed], [{
      route: "chat",
      delayMs: 3000,
      events: [{ v: 2, turn_id: "t-ck-1", seq: 1, ts: Date.now(), ev: { type: "turn.status", status: "running" } }],
    }]);
    await openWithMediaRoutes(page, tape, async () => {
      await page.route(`**/api/sessions/${encodeURIComponent(PLACE)}/fork`, (r) => {
        calls.push("fork");
        return r.fulfill({ status: 200, json: { place: "web:forked", soul_id: "soul", title: "Forked" } });
      });
      await page.route(`**/api/sessions/${encodeURIComponent(PLACE)}/cancel`, (r) => {
        calls.push("stop");
        return r.fulfill({ status: 200, json: { ok: true } });
      });
    });

    // Error with retry button
    const err = page.getByTestId("turn-failure").or(page.getByRole("alert")).first();
    await expect(err).toBeVisible();
    await page.getByRole("button", { name: /retry|try again/i }).first().click();
    // Stop running turn
    const stopBtn = page.getByRole("button", { name: /stop/i }).first();
    await expect(stopBtn).toBeVisible({ timeout: 5000 });
    await stopBtn.click();
    await expect.poll(() => calls.includes("stop")).toBe(true);

    // Fork from chat menu
    await openHeaderChatMenuAndFork(page);
    await expect.poll(() => calls.includes("fork")).toBe(true);
  });
});
