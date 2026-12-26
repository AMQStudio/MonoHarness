import { expect, test, type Page } from "@playwright/test";
import { conversations, openChat, type Tape } from "./harness";
import {
  clickMenuAction,
  collapseAndExpandSidebar,
  ensureSidebarOpen,
  openChatContextMenu,
  openSchedules,
} from "./page";

const PLUGIN_ID = "demo-ext";

function baseTape(): Tape {
  return {
    version: 2,
    name: "sidebar",
    soul: { id: "soul", name: "Mono" },
    place: "web:soul:chat-1",
    title: "Alpha Chat",
    turnId: "t-sb-1",
    startedAtMs: Date.now() - 2000,
    userText: "hi",
    messagesBefore: [{ id: "m-1", role: "assistant", text: "Hi there.", status: "completed", timestamp_ms: Date.now() - 1000 }],
    segments: [],
    messagesAfter: [],
  };
}

async function setupSidebarRoutes(page: Page) {
  let sessions = [
    { place: "web:soul:chat-1", title: "Alpha Chat", last_message: { text: "Hi there.", from: "soul", timestamp_ms: Date.now() - 1000 }, active_schedule_count: 1 },
    { place: "web:soul:chat-2", title: "Beta Notes", last_message: { text: "Two ideas.", from: "soul", timestamp_ms: Date.now() - 2000 }, unread_count: 2 },
  ];
  const calls: string[] = [];

  await page.route("**/api/conversations", (r) => r.fulfill({ status: 200, json: conversations(baseTape(), sessions) }));
  await page.route("**/api/sessions/*/messages", (r) => r.fulfill({ status: 200, json: { messages: baseTape().messagesBefore } }));
  await page.route("**/api/sessions/*", async (r) => {
    const method = r.request().method();
    const url = new URL(r.request().url());
    const place = decodeURIComponent(url.pathname.split("/").pop() ?? "");
    if (method === "PATCH") {
      const body = JSON.parse(r.request().postData() ?? "{}") as { title?: string };
      calls.push(`rename:${place}:${body.title ?? ""}`);
      sessions = sessions.map((s) => (s.place === place ? { ...s, title: body.title ?? s.title } : s));
      return r.fulfill({ status: 200, json: { ok: true } });
    }
    if (method === "DELETE") {
      calls.push(`delete:${place}`);
      sessions = sessions.filter((s) => s.place !== place);
      return r.fulfill({ status: 200, json: { ok: true } });
    }
    return r.continue();
  });
  const scheduleItem = {
    id: "sched-1",
    soul_id: "soul",
    place: "web:soul:chat-1",
    label: "Morning Brief",
    text: "Morning Brief",
    prompt: "Summarize today",
    cron: "0 9 * * *",
    status: "active",
    next_due_ms: Date.now() + 3_600_000,
  };
  await page.route("**/api/jobs*", (r) => r.fulfill({ status: 200, json: { jobs: [scheduleItem] } }));
  await page.route("**/api/promises*", (r) => r.fulfill({ status: 200, json: { promises: [scheduleItem] } }));
  await page.route("**/api/schedules", (r) => r.fulfill({ status: 200, json: { schedules: [scheduleItem] } }));
  await page.route("**/api/plugins/contributions*", (r) => r.fulfill({
    status: 200,
    json: {
      contributions: [
        {
          plugin_id: PLUGIN_ID,
          plugin_name: "Demo Ext",
          chat_panels: [],
          sidebar_views: [{ id: "board", title: "Demo Board", entry: "board.html" }],
          composer_actions: [],
          status_bar: [],
          commands: [],
          message_parts: [],
        },
      ],
    },
  }));
  await page.route(`**/api/plugins/${PLUGIN_ID}/ui/board.html`, (r) => r.fulfill({ status: 200, contentType: "text/html", body: "<!doctype html><html><body>Demo Board Ready</body></html>" }));
  return calls;
}

test.describe("sidebar", () => {
  test("search, unread, plugin entries, and schedules", async ({ page }) => {
    await openChat(page, baseTape(), async () => { await setupSidebarRoutes(page); });
    const sidebar = await ensureSidebarOpen(page);

    // Unread indicator on Beta Notes
    const betaRow = sidebar.getByTestId("session-row-web:soul:chat-2").or(sidebar.getByRole("button", { name: "Beta Notes" })).first();
    await expect(betaRow).toBeVisible();
    await expect(page.getByTestId("chat-state-new").or(page.getByTestId("session-unread-dot")).first()).toBeVisible();

    // Plugin entry opens plugin view (inside the list header menu on phones).
    const directView = sidebar.getByRole("button", { name: "Demo Board" });
    if (await directView.isVisible().catch(() => false)) {
      await directView.click();
    } else {
      await sidebar.getByRole("button", { name: "More" }).click();
      await clickMenuAction(page, /demo board/i);
    }
    await expect(page.locator("iframe").first().contentFrame().getByText("Demo Board Ready")).toBeVisible();

    // Search via QuickSearch
    await ensureSidebarOpen(page);
    await sidebar.getByRole("button", { name: /search/i }).click();
    const searchInput = page.getByRole("combobox").or(page.getByRole("searchbox")).or(page.locator("[role=dialog] input")).first();
    await expect(searchInput).toBeVisible();
    await searchInput.fill("Beta");
    await expect(page.getByRole("dialog").getByText("Beta Notes")).toBeVisible();
    await page.keyboard.press("Escape");

    // Schedules surface
    const schedules = await openSchedules(page);
    await expect(schedules.getByText("Morning Brief")).toBeVisible();
  });

  test("pin, rename, right-click menu, keyboard Escape, and delete", async ({ page }) => {
    let calls: string[] = [];
    await openChat(page, baseTape(), async () => { calls = await setupSidebarRoutes(page); });
    const sidebar = await ensureSidebarOpen(page);

    // Open menu via right click on Alpha Chat, close via Escape
    const menu = await openChatContextMenu(page, "Alpha Chat");
    await page.keyboard.press("Escape");
    await expect(menu).not.toBeVisible();

    // Pin via right click
    await openChatContextMenu(page, "Alpha Chat");
    await clickMenuAction(page, /pin/i);
    await expect(sidebar.getByRole("img", { name: /pin/i }).first()).toBeVisible();

    // Rename
    await openChatContextMenu(page, "Alpha Chat");
    await clickMenuAction(page, /rename/i);
    const renameInput = sidebar.getByRole("textbox").first();
    await renameInput.fill("Gamma Chat");
    await renameInput.press("Enter");
    await expect.poll(() => calls.some((c) => c.startsWith("rename:web:soul:chat-1:Gamma Chat"))).toBe(true);

    // Delete with confirmation
    await openChatContextMenu(page, "Gamma Chat");
    await clickMenuAction(page, /delete/i);
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: /delete/i }).click();
    await expect.poll(() => calls.includes("delete:web:soul:chat-1")).toBe(true);
  });

  test("collapse, expand, and resize sidebar on desktop", async ({ page }, testInfo) => {
    test.skip(testInfo.project.name.startsWith("mobile"), "desktop sidebar collapse and resize");
    await openChat(page, baseTape(), async () => { await setupSidebarRoutes(page); });
    const sidebar = await ensureSidebarOpen(page);
    const beforeWidth = await sidebar.evaluate((el) => Math.round(el.getBoundingClientRect().width));

    // Resize via keyboard arrow key on separator/resize handle (new in redesign)
    const handle = sidebar.getByRole("separator").first();
    if (await handle.isVisible().catch(() => false)) {
      await handle.focus();
      await page.keyboard.press("ArrowRight");
      await expect.poll(async () => Math.round(await sidebar.evaluate((el) => el.getBoundingClientRect().width))).toBeGreaterThan(beforeWidth);
    }

    await collapseAndExpandSidebar(page);
  });
});
