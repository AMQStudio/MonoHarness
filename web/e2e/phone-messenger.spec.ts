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
