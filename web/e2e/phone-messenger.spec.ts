import { expect, test, type Page } from "@playwright/test";
import { conversations, loadTape, openChat, TapeBackend } from "./harness";

async function installMessengerRoutes(page: Page, unreadByChat = { c1: 2, c2: 1 }) {
  const tape = loadTape("html-artifact");
  const backend = new TapeBackend(page, tape);
  await backend.install();
  const base = Date.now();
  const msgs = Array.from({ length: 18 }, (_, i) => ({
    id: `m-${i + 1}`,
    role: i % 2 === 0 ? "user" : "assistant",
    text: i === 17 ? "FINAL-SENTINEL-MESSAGE" : `Message number ${i + 1} with enough words to fill the thread.`,
    status: "completed",
    timestamp_ms: base - (20 - i) * 60_000,
  }));
  await page.route("**/api/conversations", (r) =>
    r.fulfill({
      status: 200,
      json: conversations(tape, [
        { place: "web:soul:c1", title: "Alpha Notes", last_message: { text: "Hey", from: "soul", timestamp_ms: base - 1000 }, unread_count: unreadByChat.c1 },
        { place: "web:soul:c2", title: "Beta Ideas", last_message: { text: "Yo", from: "soul", timestamp_ms: base - 2000 }, unread_count: unreadByChat.c2 },
      ]),
    }),
  );
  await page.route("**/api/sessions/*/messages", (r) => r.fulfill({ status: 200, json: { messages: msgs } }));
  await page.route("**/api/schedules", (r) => r.fulfill({ status: 200, json: { schedules: [] } }));
  await page.route("**/api/plugins*", (r) => r.fulfill({ status: 200, json: { plugins: [] } }));
  await page.route("**/api/marketplace*", (r) => r.fulfill({ status: 200, json: { entries: [] } }));
  return { tape, backend };
}

test.describe("phone messenger", () => {
  test.beforeEach(({ browserName: _ }, testInfo) => {
    void _;
    test.skip(!testInfo.project.name.startsWith("mobile"), "phone-only layout");
  });

  test("settings keep their words whole on a narrow phone", async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 640 });
    await installMessengerRoutes(page);
    await page.goto("/");
    await page.getByTestId("bottom-nav").getByRole("button", { name: "Settings" }).click();
    await page.getByRole("button", { name: "General" }).click();

    const language = page.getByText("Language", { exact: true });
    await expect(language).toBeVisible();
    expect(await language.evaluate((el) => { const text = document.createRange(); text.selectNodeContents(el); return text.getClientRects().length; })).toBe(1);
    const cut = await page.getByRole("radiogroup", { name: "Theme" }).getByRole("radio").locator("span")
      .evaluateAll((labels) => labels.filter((el) => el.scrollWidth > el.clientWidth).map((el) => el.textContent));
    expect(cut).toEqual([]);
  });

  test("opens on chat list with floating tabs, unread chat count, and grouped settings", async ({ page }) => {
    await installMessengerRoutes(page);
    await page.goto("/");

    const nav = page.getByTestId("bottom-nav");
    await expect(nav).toBeVisible();
    await expect(page.getByTestId("sidebar")).toBeVisible();
    await expect(page.getByTestId("phone-add-fab")).toBeVisible();
    await expect(page.getByRole("main")).toHaveCount(0);
    // Count of unread chats (2), not sum of unread messages (3).
    await expect(nav.getByTestId("nav-unread-badge")).toContainText("2");

    // Scheduled tab keeps floating bar with no back-to-chat button.
    await nav.getByRole("button", { name: "Scheduled" }).click();
    await expect(page.getByTestId("scheduled-page")).toBeVisible();
    await expect(nav).toBeVisible();
    await expect(page.getByRole("button", { name: /back to chat/i })).toHaveCount(0);

    // Apps tab shows plugins directly with floating bar still visible.
    await nav.getByRole("button", { name: "Apps" }).click();
    await expect(page.getByTestId("settings-page")).toBeVisible();
    await expect(nav).toBeVisible();
    await expect(page.getByRole("button", { name: /back to chat/i })).toHaveCount(0);

    // Settings tab shows grouped rows (no tab strip, no back-to-chat), and opens section with round back.
    await nav.getByRole("button", { name: "Settings" }).click();
    await expect(page.getByTestId("settings-groups-main")).toBeVisible();
    await expect(page.getByRole("tablist")).toHaveCount(0);
    await page.getByTestId("settings-general").click();
    const backToSettings = page.getByRole("button", { name: /back to settings/i });
    await expect(backToSettings).toBeVisible();
    await backToSettings.click();
    await expect(page.getByTestId("settings-groups-main")).toBeVisible();
  });

  test("back button order: dialog -> panel -> chat -> list -> tab before", async ({ page }) => {
    await installMessengerRoutes(page);
    await page.goto("/");

    const nav = page.getByTestId("bottom-nav");
    await nav.getByRole("button", { name: "Scheduled" }).click();
    await expect(page.getByTestId("scheduled-page")).toBeVisible();

    await nav.getByRole("button", { name: /Chats/ }).click();
    await page.getByTestId("session-row-web:soul:c1").getByRole("button").click();
    await expect(page.getByRole("main")).toBeVisible();
    await expect(page.locator("[inert] [data-testid='bottom-nav']")).toHaveCount(1);

    // Open side panel via header menu.
    await page.getByTestId("chat-header-menu-button").click();
    await page.getByRole("menuitem", { name: /side panel/i }).click();
    await expect(page.getByTestId("side-panel")).toBeVisible();

    // Open a dialog over the side panel (via keyboard shortcut Ctrl+K).
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("dialog")).toBeVisible();

    await page.goBack();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.getByTestId("side-panel")).toBeVisible();

    await page.goBack();
    await expect(page.getByTestId("side-panel")).toHaveCount(0);
    await expect(page.getByRole("main")).toBeVisible();

    await page.goBack();
    await expect(page.getByRole("main")).toHaveCount(0);
    await expect(nav).toBeVisible();

    await page.goBack();
    await expect(page.getByTestId("scheduled-page")).toBeVisible();
  });

  test("chat opened by link shows chat directly with other unread count on back button", async ({ page }) => {
    await installMessengerRoutes(page);
    await page.goto("/?place=web%3Asoul%3Ac1");
    await expect(page.getByRole("main")).toBeVisible();
    await expect(page.locator("[inert] [data-testid='bottom-nav']")).toHaveCount(1);
    await expect(page.getByTestId("back-unread-badge")).toHaveText("1");
    await page.getByRole("button", { name: /show chat list/i }).click();
    await expect(page.getByRole("main")).toHaveCount(0);
    await expect(page.getByTestId("bottom-nav")).toBeVisible();
  });

  test("left-edge swipe drags chat back, can turn round halfway, and closes past halfway", async ({ page }) => {
    await installMessengerRoutes(page);
    await page.goto("/?place=web%3Asoul%3Ac1");
    const stage = page.locator("[data-chat-stage]");
    await expect(stage).toBeVisible();

    const drag = async (points: number[]) => {
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: points[0], y: 360 }] });
      for (let i = 1; i < points.length; i += 1) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: points[i], y: 360 }] });
        await page.waitForTimeout(16);
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    };

    // Pull right, turn round back left, keep chat open.
    await drag([28, 80, 140, 180, 120, 60, 40]);
    await page.waitForTimeout(200);
    await expect(stage).toBeVisible();
    await expect(page.getByRole("main")).toBeVisible();

    // Pull past halfway and release: returns to list.
    await drag([28, 120, 220, 300, 340]);
    await expect(page.getByRole("main")).toHaveCount(0);
    await expect(page.getByTestId("bottom-nav")).toBeVisible();
  });

  test("last message stays completely above a grown composer with quote and attachments", async ({ page }) => {
    await installMessengerRoutes(page);
    await page.goto("/?place=web%3Asoul%3Ac1");
    await expect(page.getByText("FINAL-SENTINEL-MESSAGE")).toBeVisible();

    const input = page.getByTestId("chat-composer-input");
    const fontSize = await input.evaluate((el) => getComputedStyle(el).fontSize);
    expect(fontSize).toBe("16px");

    await input.fill(Array.from({ length: 8 }, (_, i) => `Line ${i + 1} of grown composer`).join("\n"));
    await page.waitForTimeout(200);

    const clear = await page.evaluate(() => {
      const msg = [...document.querySelectorAll("[data-message-id]")].at(-1);
      const vp = msg?.closest("[class*=overflow-y-auto]");
      const composer = document.querySelector("[data-testid=composer]");
      if (!msg || !vp || !composer) return null;
      return {
        msgBottom: Math.round(msg.getBoundingClientRect().bottom),
        composerTop: Math.round(composer.getBoundingClientRect().top),
      };
    });
    expect(clear).not.toBeNull();
    expect(clear!.msgBottom).toBeLessThanOrEqual(clear!.composerTop);
  });

  test("AMQ-76: every message bubble and card wraps long links, words, and minified JSON at 390 and 320", async ({ page }) => {
    const link200 = `https://example.test/${"a".repeat(179)}`;
    const word200 = "w".repeat(200);
    const minJson = `{"items":[${Array.from({ length: 6 }, (_, i) => `{"id":${i},"nama":"nastar","status":"lunas","catatan":"kirim"}`).join(",")}]}`;
    const longName = `${"f".repeat(200)}.pdf`;
    const tinyPng = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      "base64",
    );
    const cols = Array.from({ length: 10 }, (_, i) => `ColumnHeader${i + 1}`);
    const wideTable = `| ${cols.join(" | ")} |\n| ${cols.map(() => "---").join(" | ")} |\n| ${cols.map((_, i) => `ValueCell_${i + 1}_wide`).join(" | ")} |`;
    const wideCode = `\`\`\`ts\nconst veryLongIdentifierLine = "${"x".repeat(180)}";\n\`\`\``;
    const base = Date.now();
    const msgs = [
      {
        id: "u-own-1",
        role: "user",
        text: `${link200}\n${word200}\n${minJson}`,
        status: "completed",
        timestamp_ms: base - 10_000,
        reply_to: { id: "a-plain", from: "soul", text: word200 },
        attachments: [{ handle: "att-long", filename: longName, mime_type: "application/pdf", size_bytes: 2048, kind: "file" }],
        artifact_ids: [`artifact-${word200}`],
      },
      {
        id: "a-plain",
        role: "assistant",
        text: `${link200}\n\n${word200}\n\n${minJson}\n\n${wideTable}\n\n${wideCode}`,
        status: "completed",
        timestamp_ms: base - 9000,
        reply_to: { id: "u-own-1", from: "person", text: link200 },
        media: [
          { kind: "file", filename: longName, title: word200, caption: minJson, mime_type: "application/pdf", handle: "att-long", size_bytes: 2048 },
          { kind: "image", filename: `${"p".repeat(180)}.png`, caption: word200, mime_type: "image/png", handle: "att-img", url: "/api/attachments/att-img" },
        ],
        proposal: {
          proposal_id: "prop-1",
          state: "open",
          risk: "normal",
          consequence: `Consequence ${word200}`,
          rows: [
            { id: "a.link", name: `Rule ${word200}`, from: minJson, to: link200 },
            { id: "a.word", name: "Notes", to: word200 },
          ],
        },
      },
      {
        id: "a-joined-q",
        role: "assistant",
        turn_id: "t-joined-q",
        text: "Done.",
        status: "completed",
        timestamp_ms: base - 8000,
        parts: [
          { id: "msg:1", seq: 1, kind: "message", text: `${link200}\n${word200}\n${minJson}`, attachments: [{ handle: "att-j", filename: longName, mime_type: "application/pdf", size_bytes: 512, kind: "file" }] },
          {
            id: "question:q-ans",
            seq: 2,
            kind: "question",
            status: "running",
            question: {
              id: "q-ans",
              header: `Header ${word200}`,
              question: `${link200} ${word200} ${minJson}`,
              options: [
                { label: `Option ${word200}`, description: minJson },
                { label: link200, description: word200 },
              ],
            },
          },
          {
            id: "question:q-form",
            seq: 3,
            kind: "question",
            status: "running",
            question: {
              id: "q-form",
              header: `Form ${link200}`,
              question: `${word200} ${minJson}`,
              options: [],
              fields: [
                { key: "f1", label: `Field ${word200}`, description: link200, options: [`Pick_${word200}`] },
              ],
            },
          },
          { id: "speech:1", seq: 4, kind: "speech", status: "done", text: `${word200} ${minJson}` },
        ],
      },
      {
        id: "app-in",
        role: "user",
        sender: `Bu ${"R".repeat(80)}`,
        text: `${link200}\n${word200}\n${minJson}`,
        created_at: new Date(base - 7000).toISOString(),
        app: { type: "text", quoted_from: { name: "Pak Budi" }, quoted_text: word200 },
      },
      {
        id: "app-out-doc",
        role: "user",
        text: minJson,
        created_at: new Date(base - 6000).toISOString(),
        app: { type: "media", kind: "document", filename: longName, message_id: "wa-doc-1" },
      },
    ];
    const approval = {
      id: "apr-overflow-1",
      soul_id: "soul",
      chat: "web:soul:c1",
      action: "net.fetch",
      human_prompt: `Allow fetching ${link200} ${word200}`,
      label: "Fetch URL",
      kind: "network",
      subject: minJson,
      arguments: { url: link200, token_hint: word200, payload: minJson },
      warning: `Warning ${word200}`,
      status: "pending",
      timestamp_ms: base - 5000,
    };

    const { tape } = await installMessengerRoutes(page);
    await page.route("**/api/attachments/att-img*", (r) => r.fulfill({ status: 200, contentType: "image/png", body: tinyPng }));
    await page.route("**/api/sessions/*/messages", (r) => r.fulfill({ status: 200, json: { messages: msgs } }));
    await page.route("**/api/approvals", (r) => r.fulfill({ status: 200, json: { approvals: [approval] } }));
    await page.route("**/api/conversations", (r) =>
      r.fulfill({
        status: 200,
        json: conversations(tape, [{ place: "web:soul:c1", title: "Overflow Check", last_message: { text: "ok", from: "soul", timestamp_ms: base } }]),
      }),
    );

    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto("/?place=web%3Asoul%3Ac1");
      await expect(page.getByTestId("approval-request")).toBeVisible();
      await expect(page.getByTestId("proposal-card")).toBeVisible();
      await expect(page.getByTestId("joined-message")).toBeVisible();
      await expect(page.getByTestId("app-message")).toHaveCount(2);
      await expect(page.getByTestId("turn-question-card")).toHaveCount(2);

      const report = await page.evaluate((vw) => {
        const selectors = [
          ".mono-msg",
          ".mono-who",
          "[data-testid=quote-line]",
          "[data-testid=user-attachment-file]",
          "[data-testid=media-artifact-card]",
          "[data-testid=media-image-card]",
          "[data-testid=proposal-card]",
          "[data-testid=approval-request]",
          "[data-testid=turn-question-card]",
          "[data-testid=app-message]",
        ];
        const violations: { selector: string; index: number; left: number; right: number; vw: number }[] = [];
        for (const selector of selectors) {
          document.querySelectorAll(selector).forEach((el, index) => {
            const r = el.getBoundingClientRect();
            if (r.width === 0 && r.height === 0) return;
            if (Math.ceil(r.right) > vw + 1 || Math.floor(r.left) < -1) {
              violations.push({ selector, index, left: Math.round(r.left), right: Math.round(r.right), vw });
            }
          });
        }
        const thread = document.querySelector("[data-testid=chat-thread]");
        const vp = thread?.parentElement;
        const tableWrap = document.querySelector(".md table")?.parentElement;
        const pre = document.querySelector(".md pre");
        return {
          docOverflow: document.documentElement.scrollWidth - vw,
          vpOverflow: vp ? vp.scrollWidth - vp.clientWidth : 0,
          violations,
          tableWrap: tableWrap
            ? {
                right: Math.round(tableWrap.getBoundingClientRect().right),
                scrolls: tableWrap.scrollWidth > tableWrap.clientWidth,
              }
            : null,
          codePre: pre
            ? {
                right: Math.round(pre.getBoundingClientRect().right),
                scrolls: pre.scrollWidth > pre.clientWidth,
              }
            : null,
        };
      }, width);

      expect(report.docOverflow, `viewport ${width}: document horizontal overflow`).toBeLessThanOrEqual(0);
      expect(report.vpOverflow, `viewport ${width}: thread viewport horizontal overflow`).toBeLessThanOrEqual(0);
      expect(report.violations, `viewport ${width}: element bounds overflow`).toEqual([]);
      expect(report.tableWrap, `viewport ${width}: table wrapper exists`).not.toBeNull();
      expect(report.tableWrap!.right, `viewport ${width}: table stays inside viewport`).toBeLessThanOrEqual(width + 1);
      expect(report.tableWrap!.scrolls, `viewport ${width}: wide table scrolls inside itself`).toBe(true);
      expect(report.codePre, `viewport ${width}: code pre exists`).not.toBeNull();
      expect(report.codePre!.right, `viewport ${width}: code stays inside viewport`).toBeLessThanOrEqual(width + 1);
      expect(report.codePre!.scrolls, `viewport ${width}: wide code scrolls inside itself`).toBe(true);
    }
  });

  test("AMQ-73: step line answers over its full 44 px touch height without stealing presses", async ({ page }) => {
    const base = Date.now();
    const msgs = [
      { id: "u-top", role: "user", text: "Please update the two notes and read the checklist.", status: "completed", timestamp_ms: base - 4000 },
      {
        id: "a-steps",
        role: "assistant",
        turn_id: "t-steps",
        text: "All done.",
        status: "completed",
        timestamp_ms: base - 3000,
        parts: [
          { id: "tool:1", seq: 1, kind: "tool", name: "files.write", state: "completed", action: { kind: "write", label: "Write", subject: "a.md" }, result: "ok" },
          { id: "tool:2", seq: 2, kind: "tool", name: "files.write", state: "completed", action: { kind: "write", label: "Write", subject: "b.md" }, result: "ok" },
          { id: "tool:3", seq: 3, kind: "tool", name: "files.read", state: "completed", action: { kind: "read", label: "Read", subject: "c.md" }, result: "ok" },
          { id: "speech:1", seq: 4, kind: "speech", status: "done", text: "See [the report](https://example.test/report) for details.\n\n```txt\nhello\n```" },
          { id: "tool:4", seq: 5, kind: "tool", name: "files.read", state: "completed", action: { kind: "read", label: "Read", subject: "d.md" }, result: "ok" },
          { id: "speech:2", seq: 6, kind: "speech", status: "done", text: "Final [link](https://example.test/final) ready." },
        ],
      },
    ];
    await installMessengerRoutes(page);
    await page.route("**/api/sessions/*/messages", (r) => r.fulfill({ status: 200, json: { messages: msgs } }));
    await page.goto("/?place=web%3Asoul%3Ac1");

    const groups = page.getByTestId("turn-steps");
    await expect(groups).toHaveCount(2);

    const check = await page.evaluate(() => {
      const coarse = window.matchMedia("(pointer: coarse)").matches;
      const summaries = [...document.querySelectorAll<HTMLElement>("[data-testid=turn-steps] > summary")];
      const summaryChecks = summaries.map((summary, idx) => {
        summary.scrollIntoView({ block: "center" });
        const r = summary.getBoundingClientRect();
        const cx = Math.round(r.left + Math.min(r.width / 2, 60));
        const missedY: { y: number; offset: number; hitTag: string | null }[] = [];
        const top = Math.ceil(r.top);
        const bottom = Math.floor(r.bottom) - 1;
        for (let y = top; y <= bottom; y += 1) {
          const hit = document.elementFromPoint(cx, y);
          if (!hit || hit.closest("summary") !== summary) {
            missedY.push({ y, offset: y - top, hitTag: hit?.tagName ?? null });
          }
        }
        return { idx, height: Math.round(r.height), top, bottom, missedY };
      });

      // Check toolbar buttons of the user message above the first step line.
      const userMsg = document.querySelector("[data-message-id='u-top']");
      const toolbarButtons = [...(userMsg?.querySelectorAll<HTMLButtonElement>("[data-testid=message-toolbar] button") ?? [])];
      const toolbarMissed = toolbarButtons.flatMap((btn) => {
        btn.scrollIntoView({ block: "center" });
        const r = btn.getBoundingClientRect();
        const hit = document.elementFromPoint(Math.round(r.left + r.width / 2), Math.round(r.top + r.height / 2));
        return hit?.closest("button") === btn ? [] : [{ label: btn.getAttribute("aria-label"), hitTag: hit?.tagName ?? null }];
      });

      // Check links and copy button inside the speech bubbles adjacent to step lines.
      const bubbleTargets = [...document.querySelectorAll<HTMLElement>(".mono-committed-speech a, .mono-committed-speech button")];
      const bubbleMissed = bubbleTargets.flatMap((el) => {
        el.scrollIntoView({ block: "center" });
        const r = el.getBoundingClientRect();
        const hit = document.elementFromPoint(Math.round(r.left + r.width / 2), Math.round(r.top + r.height / 2));
        return hit && (hit === el || el.contains(hit)) ? [] : [{ text: el.textContent?.trim(), hitTag: hit?.tagName ?? null }];
      });

      return { coarse, summaryChecks, toolbarCount: toolbarButtons.length, toolbarMissed, bubbleCount: bubbleTargets.length, bubbleMissed };
    });

    expect(check.coarse, "mobile project must match (pointer: coarse)").toBe(true);
    for (const sc of check.summaryChecks) {
      expect(sc.height, `summary[${sc.idx}] must be at least 44 px tall`).toBeGreaterThanOrEqual(44);
      expect(sc.missedY, `summary[${sc.idx}] missed pixels along its 44 px height`).toEqual([]);
    }
    expect(check.toolbarCount).toBeGreaterThan(0);
    expect(check.toolbarMissed, "message buttons above must stay clickable").toEqual([]);
    expect(check.bubbleCount).toBeGreaterThan(0);
    expect(check.bubbleMissed, "bubble links and buttons must stay clickable").toEqual([]);

    // Actually tap the lowest pixel (bottom - 2) of the first step line and verify it opens.
    const firstSummary = groups.first().locator("summary").first();
    await firstSummary.scrollIntoViewIfNeeded();
    const box = await firstSummary.boundingBox();
    expect(box).not.toBeNull();
    await page.touchscreen.tap(Math.round(box!.x + Math.min(box!.width / 2, 60)), Math.round(box!.y + box!.height - 2));
    await expect(groups.first()).toHaveAttribute("open", "");
  });
});

test.describe("composer clearance on desktop", () => {
  test.beforeEach(({ browserName: _ }, testInfo) => {
    void _;
    test.skip(testInfo.project.name.startsWith("mobile"), "desktop only");
  });

  test("last message clears floating grown composer", async ({ page }) => {
    const tape = loadTape("html-artifact");
    await openChat(page, tape, async () => {
      const msgs = Array.from({ length: 16 }, (_, i) => ({
        id: `d-${i + 1}`,
        role: i % 2 === 0 ? "user" : "assistant",
        text: i === 15 ? "DESKTOP-FINAL" : `Row ${i + 1} body text`,
        status: "completed",
      }));
      await page.route("**/api/sessions/*/messages", (r) => r.fulfill({ status: 200, json: { messages: msgs } }));
    });
    await expect(page.getByText("DESKTOP-FINAL")).toBeVisible();
    await page.getByTestId("chat-composer-input").fill(Array.from({ length: 7 }, (_, i) => `Draft ${i + 1}`).join("\n"));
    await page.waitForTimeout(200);
    const clear = await page.evaluate(() => {
      const msg = [...document.querySelectorAll("[data-message-id]")].at(-1);
      const vp = msg?.closest("[class*=overflow-y-auto]");
      const composer = document.querySelector("[data-testid=composer]");
      if (!msg || !vp || !composer) return null;
      return {
        msgBottom: Math.round(msg.getBoundingClientRect().bottom),
        composerTop: Math.round(composer.getBoundingClientRect().top),
      };
    });
    expect(clear).not.toBeNull();
    expect(clear!.msgBottom).toBeLessThanOrEqual(clear!.composerTop);
  });

  test("AMQ-77: chat stage and main never overflow or slide sideways on desktop", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const tape = loadTape("html-artifact");
    const base = Date.now();
    const approval = {
      id: "apr-77",
      soul_id: tape.soul.id,
      chat: tape.place,
      action: "workspace.run",
      human_prompt: "Mono wants to run a command",
      label: "Run command",
      kind: "exec",
      subject: "curl -s http://127.0.0.1:4751/stok",
      arguments: { command: "curl -s http://127.0.0.1:4751/stok" },
      status: "pending",
      timestamp_ms: base - 1000,
    };
    await openChat(page, tape, async () => {
      await page.route("**/api/sessions/*/messages", (r) =>
        r.fulfill({
          status: 200,
          json: {
            messages: [
              { id: "m-1", role: "user", text: "Check stock", status: "completed", timestamp_ms: base - 3000 },
              { id: "m-2", role: "assistant", text: "Checking now.", status: "completed", timestamp_ms: base - 2000 },
            ],
          },
        }),
      );
      await page.route("**/api/approvals", (r) => r.fulfill({ status: 200, json: { approvals: [approval] } }));
    });
    await expect(page.getByTestId("approval-request")).toBeVisible();

    const measure = () =>
      page.evaluate(() => {
        const main = document.querySelector("main")!;
        const stage = document.querySelector("[data-chat-stage]")!;
        const shell = document.querySelector("[data-testid=app-shell]")!;
        const mainR = main.getBoundingClientRect();
        const overRight = [...main.querySelectorAll("*")].filter((el) => {
          const r = el.getBoundingClientRect();
          return r.width > 0 && r.height > 0 && r.right > mainR.right + 1;
        }).length;
        return {
          mainOverflowX: main.scrollWidth - main.clientWidth,
          mainScrollLeft: main.scrollLeft,
          stageScrollLeft: stage.scrollLeft,
          shellScrollLeft: shell.scrollLeft,
          overRight,
        };
      });

    // 1. Settled with sidebar open: nothing inside <main> may stick out to the right.
    const initial = await measure();
    expect(initial.mainOverflowX, "main must not have horizontal overflow").toBeLessThanOrEqual(0);
    expect(initial.overRight, "no child of main may extend past main right edge").toBe(0);

    // 2. Programmatic scrollIntoView({ inline: "center" }) (as Playwright / Find-in-page does)
    // and direct scrollLeft assignment must not shift <main>, stage, or shell sideways.
    await page.evaluate(() => {
      const target = document.querySelector("[data-testid=chat-composer-dropzone]")?.parentElement;
      target?.scrollIntoView({ inline: "center", block: "nearest" });
      for (const sel of ["main", "[data-chat-stage]", "[data-testid=app-shell]"]) {
        const el = document.querySelector(sel);
        if (el) el.scrollLeft = 200;
      }
    });
    const afterScroll = await measure();
    expect(afterScroll.mainScrollLeft, "main must not be horizontally scrollable").toBe(0);
    expect(afterScroll.stageScrollLeft, "stage must not be horizontally scrollable").toBe(0);
    expect(afterScroll.shellScrollLeft, "shell must not be horizontally scrollable").toBe(0);

    // 3. Open side panel, verify during transition and settled, then close.
    await page.getByTestId("side-panel-button").click();
    await page.waitForTimeout(80);
    await page.evaluate(() => {
      for (const sel of ["main", "[data-chat-stage]", "[data-testid=app-shell]"]) {
        const el = document.querySelector(sel);
        if (el) el.scrollLeft = 200;
      }
    });
    const duringOpen = await measure();
    expect(duringOpen.mainScrollLeft).toBe(0);
    expect(duringOpen.shellScrollLeft).toBe(0);
    await expect(page.getByTestId("side-panel")).toBeVisible();
    const settledOpen = await measure();
    expect(settledOpen.mainOverflowX).toBeLessThanOrEqual(0);
    expect(settledOpen.mainScrollLeft).toBe(0);
  });
});

test("a picture that loads late leaves the end in view, until somebody touches the chat", async ({ page }) => {
  await installMessengerRoutes(page);
  await page.goto("/?place=web%3Asoul%3Ac1");
  const last = page.getByText("FINAL-SENTINEL-MESSAGE");
  await expect(last).toBeInViewport();
  const thread = page.getByTestId("chat-thread");
  const grow = () => thread.evaluate((el) => { const late = document.createElement("div"); late.style.height = "600px"; el.prepend(late); });
  const fromEnd = () => thread.evaluate((el) => { const v = el.parentElement!; return Math.round(v.scrollHeight - v.scrollTop - v.clientHeight); });
  await thread.evaluate((el) => { el.parentElement!.style.overflowAnchor = "none"; });
  await grow();
  await expect.poll(fromEnd).toBeLessThan(4);
  await last.click();
  await grow();
  await page.waitForTimeout(200);
  expect(await fromEnd()).toBeGreaterThan(500);
});
