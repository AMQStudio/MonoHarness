import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { openChat, type Tape } from "./harness";
import { openSidePanel } from "./page";

const PLACE = "web:soul:board";

interface BoardRecord {
  id: string;
  kind: "note" | "decision" | "reference";
  title: string;
  body: string;
  created_at_ms: number;
  updated_at_ms: number;
}

function boardTape(): Tape {
  return {
    version: 2,
    name: "board",
    soul: { id: "soul", name: "Mono" },
    place: PLACE,
    title: "Q1 Product Planning",
    turnId: "t-board-1",
    startedAtMs: Date.now() - 120_000,
    userText: "Let's track our room decisions separately from scheduled tasks.",
    messagesBefore: [
      {
        id: "m-board-1",
        role: "assistant",
        text: "Agreed. Pin notes, decisions, and references on the Board so I stay aligned in every turn.",
        status: "completed",
        timestamp_ms: Date.now() - 90_000,
      },
    ],
    segments: [],
    messagesAfter: [],
  };
}

async function installBoardRoutes(page: Page, items: BoardRecord[]) {
  await page.route("**/api/board**", async (route) => {
    const req = route.request();
    const method = req.method();
    const url = new URL(req.url());
    if (method === "GET") {
      await route.fulfill({ json: { soul_id: url.searchParams.get("soul_id") ?? "soul", place: url.searchParams.get("place") ?? PLACE, items } });
      return;
    }
    if (method === "POST") {
      const body = req.postDataJSON() as { kind: BoardRecord["kind"]; title: string; body?: string };
      const now = Date.now();
      const item: BoardRecord = {
        id: `brd_${now}`,
        kind: body.kind,
        title: body.title.trim(),
        body: (body.body ?? "").trim(),
        created_at_ms: now,
        updated_at_ms: now,
      };
      items.unshift(item);
      await route.fulfill({ status: 201, json: { item } });
      return;
    }
    if (method === "PATCH") {
      const id = url.pathname.split("/").pop() ?? "";
      const body = req.postDataJSON() as Partial<Pick<BoardRecord, "kind" | "title" | "body">>;
      const target = items.find((x) => x.id === id);
      if (!target) {
        await route.fulfill({ status: 404, json: { error: "board_item_not_found" } });
        return;
      }
      if (body.kind) target.kind = body.kind;
      if (body.title !== undefined) target.title = body.title.trim();
      if (body.body !== undefined) target.body = body.body.trim();
      target.updated_at_ms = Date.now();
      await route.fulfill({ json: { item: target } });
      return;
    }
    if (method === "DELETE") {
      const id = url.pathname.split("/").pop() ?? "";
      const idx = items.findIndex((x) => x.id === id);
      if (idx >= 0) items.splice(idx, 1);
      await route.fulfill({ json: { ok: true, deleted_id: id } });
      return;
    }
    await route.continue();
  });
}

test("living Board starts closed, manages items, resizes on desktop, and passes axe", async ({ page }, info) => {
  const isMobile = info.project.name.startsWith("mobile");
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(msg.text());
  });

  const now = Date.now();
  const items: BoardRecord[] = [
    { id: "brd_1", kind: "decision", title: "Ship Board closed by default", body: "Keep chats calm on first open.", created_at_ms: now - 30_000, updated_at_ms: now - 30_000 },
    { id: "brd_2", kind: "reference", title: "Design spec", body: "https://docs.amqs.net", created_at_ms: now - 60_000, updated_at_ms: now - 60_000 },
  ];

  await openChat(page, boardTape(), () => installBoardRoutes(page, items));

  // Only ONE right-sidebar toggle exists (no competing board-toggle-button).
  await expect(page.getByTestId("board-toggle-button")).toHaveCount(0);
  if (!isMobile) {
    const toggle = page.getByTestId("side-panel-button");
    await expect(toggle).toHaveCount(1);
    await expect(toggle).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
  }
  await expect(page.getByTestId("side-panel")).toHaveCount(0);
  await expect(page.getByTestId("board-panel")).toHaveCount(0);

  const sidePanel = await openSidePanel(page, "Board");
  await expect(sidePanel.getByRole("tab").allTextContents()).resolves.toEqual(["Tasks", "Board", "Files", "Profile"]);
  if (!isMobile) {
    await expect(page.getByTestId("side-panel-button")).toHaveAttribute("aria-expanded", "true");
  }
  const panel = sidePanel.getByTestId("board-panel");
  await expect(panel).toBeVisible();
  await expect(panel.getByTestId("board-item")).toHaveCount(2);

  // Add a Note item.
  await panel.getByRole("button", { name: "Add item" }).click();
  const form = panel.getByTestId("board-form");
  await form.getByRole("radio", { name: /^Note/ }).click();
  await form.getByPlaceholder("Short title…").fill("Keep Tasks separate");
  await form.getByPlaceholder(/Context, reasoning/i).fill("Scheduled reminders stay under Tasks.");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(panel.getByTestId("board-item")).toHaveCount(3);

  // Filter to Decision only.
  await panel.getByRole("radio", { name: /^Decision/ }).click();
  await expect(panel.getByTestId("board-item")).toHaveCount(1);
  await panel.getByRole("radio", { name: "All" }).click();
  await expect(panel.getByTestId("board-item")).toHaveCount(3);

  // Desktop: verify keyboard resize widens the right sidebar cleanly.
  if (!isMobile) {
    const handle = page.getByTestId("side-panel").getByRole("separator", { name: /resize/i });
    const before = await page.getByTestId("side-panel").evaluate((el) => Math.round(el.getBoundingClientRect().width));
    await handle.focus();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowLeft");
    await expect.poll(async () => page.getByTestId("side-panel").evaluate((el) => Math.round(el.getBoundingClientRect().width))).toBeGreaterThan(before);
  }

  // Delete the newly added note with inline confirmation.
  const added = panel.getByTestId("board-item").filter({ hasText: "Keep Tasks separate" });
  if (!isMobile) await added.hover();
  await added.getByRole("button", { name: "Delete item" }).click();
  await added.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(panel.getByTestId("board-item")).toHaveCount(2);

  const axe = await new AxeBuilder({ page }).include('[data-testid="board-panel"]').analyze();
  expect(axe.violations, JSON.stringify(axe.violations, null, 2)).toEqual([]);
  expect(errors).toEqual([]);
});

test("floating Settings modal and collapsible sidebar groups persist and pass axe", async ({ page }, info) => {
  const isMobile = info.project.name.startsWith("mobile");
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(msg.text());
  });

  await openChat(page, boardTape(), () => installBoardRoutes(page, []));

  if (!isMobile) {
    // Collapse the top assistants group and confirm aria-expanded updates + persists in localStorage.
    const toggle = page.getByTestId("group-toggle-contact");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    const stored = await page.evaluate(() => localStorage.getItem("mono.sidebar.collapsedGroups"));
    expect(JSON.parse(stored ?? "[]")).toContain("contact");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");

    // Open Settings via shortcut and verify centered floating dialog with search & Escape dismissal.
    await page.keyboard.press("Control+Shift+,");
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAttribute("data-testid", "settings-page");
    const box = await dialog.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.width).toBeLessThanOrEqual(1024);
    expect(box!.height).toBeLessThanOrEqual(800);

    const search = page.getByTestId("settings-search");
    await search.fill("bahasa");
    await expect(page.getByTestId("settings-general")).toBeVisible();
    await search.fill("");

    const axe = await new AxeBuilder({ page }).include('[data-testid="settings-page"]').analyze();
    expect(axe.violations, JSON.stringify(axe.violations, null, 2)).toEqual([]);

    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
  } else {
    // Mobile: return to the chat list to reveal bottom nav, then open Settings -> General -> Back pill.
    await page.getByRole("button", { name: /^Show chat list/ }).click();
    await page.getByTestId("bottom-nav").getByRole("button", { name: "Settings" }).click();
    await expect(page.getByTestId("settings-page")).toBeVisible();
    await page.getByTestId("settings-general").click();
    await expect(page.getByRole("button", { name: "Back to settings" })).toContainText("Back");
  }

  expect(errors).toEqual([]);
});
