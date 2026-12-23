import { expect, type Locator, type Page } from "@playwright/test";

/**
 * Dual-interface UI helpers shared by Playwright specs so assertions stay
 * identical across the pre-redesign shell (`main` / b6c1fc80), the redesign
 * (`HEAD` / 8bc67653), and future layout iterations. Only selectors and
 * navigation mechanics live here; behaviour assertions remain in the specs.
 */

export async function ensureSidebarOpen(page: Page): Promise<Locator> {
  const sidebar = page.getByTestId("sidebar");
  if (!(await sidebar.isVisible().catch(() => false))) {
    await page
      .getByRole("button", { name: /show chat list|open sidebar|expand sidebar|menu|toggle sessions/i })
      .first()
      .click();
  }
  await expect(sidebar).toBeVisible();
  return sidebar;
}

export async function collapseAndExpandSidebar(page: Page): Promise<void> {
  const sidebar = await ensureSidebarOpen(page);
  const beforeWidth = await sidebar.evaluate((el) => Math.round(el.getBoundingClientRect().width));
  await sidebar.getByRole("button", { name: /hide chat list|collapse sidebar/i }).first().click();
  // Redesign unmounts the sidebar; pre-redesign shrinks it to a narrow rail.
  await expect
    .poll(async () => {
      if (!(await sidebar.isVisible().catch(() => false))) return 0;
      return Math.round(await sidebar.evaluate((el) => el.getBoundingClientRect().width));
    })
    .toBeLessThan(beforeWidth);
  await page.getByRole("button", { name: /show chat list|expand sidebar/i }).first().click();
  await expect(sidebar).toBeVisible();
}

export async function openSidePanel(page: Page, initialPanelName: string): Promise<Locator> {
  const toggle = page.getByTestId("side-panel-button").or(page.getByTestId("panel-picker-button")).first();
  await toggle.click();

  // Pre-redesign opens a picker menu before mounting the panel drawer.
  const picker = page.getByTestId("panel-picker-menu");
  if (await picker.isVisible({ timeout: 600 }).catch(() => false)) {
    await picker
      .getByRole("menuitem", { name: new RegExp(initialPanelName, "i") })
      .or(picker.getByRole("button", { name: new RegExp(initialPanelName, "i") }))
      .first()
      .click();
  }

  const panel = page
    .getByTestId("side-panel")
    .or(page.getByTestId("plugin-webview-panel"))
    .or(page.locator("[data-side=right]"))
    .first();
  await expect(panel).toBeVisible();
  return panel;
}

/** Switches to another plugin panel by visible title across tabs (redesign) or picker menu (main). */
export async function switchSidePanel(page: Page, currentPanel: Locator, title: string): Promise<Locator> {
  const tab = currentPanel
    .getByRole("tab", { name: title })
    .or(currentPanel.getByRole("button", { name: title }))
    .first();
  if (await tab.isVisible({ timeout: 600 }).catch(() => false)) {
    await tab.click();
    return currentPanel;
  }
  const closeBtn = currentPanel.getByRole("button", { name: /close/i }).first();
  if (await closeBtn.isVisible({ timeout: 400 }).catch(() => false)) {
    await closeBtn.click();
  }
  return openSidePanel(page, title);
}

/** Container where file previews appear: modal on pre-redesign, side panel on redesign. */
export async function previewSurface(page: Page, panel: Locator): Promise<Locator> {
  // Pre-redesign renders file previews in a modal portal when the drawer is open.
  if (await page.getByTestId("plugin-webview-panel").count()) {
    const modal = page.getByTestId("plugin-preview-modal");
    await expect(modal).toBeVisible();
    return modal;
  }
  return panel;
}

/** Opens the chat row context menu (right-click) and returns the menu container. */
export async function openChatContextMenu(page: Page, chatTitle: string): Promise<Locator> {
  const sidebar = await ensureSidebarOpen(page);
  await sidebar.getByText(chatTitle).first().click({ button: "right" });
  const menu = page.getByTestId("chat-menu").or(page.getByTestId("sidebar-context-menu")).first();
  await expect(menu).toBeVisible();
  return menu;
}

export async function clickMenuAction(scope: Page | Locator, pattern: RegExp): Promise<void> {
  await scope
    .getByRole("menuitem", { name: pattern })
    .or(scope.getByRole("button", { name: pattern }))
    .first()
    .click();
}

export async function openHeaderChatMenuAndFork(page: Page): Promise<void> {
  const moreBtn = page.getByRole("button", { name: /more actions/i }).first();
  await moreBtn.click();
  await clickMenuAction(page, /fork/i);
}

/** Expands a turn's step group and its first step detail across both Turn and TurnActivity DOMs. */
export async function toggleFirstTurnStep(page: Page, expectedOutput: string): Promise<void> {
  const group = page
    .getByTestId("turn-steps")
    .or(page.getByTestId("turn-tool-group"))
    .or(page.getByTestId("turn-activity"))
    .first();
  await expect(group).toBeVisible();
  if (await group.evaluate((el) => el.tagName === "DETAILS" && !(el as HTMLDetailsElement).open)) {
    await group.locator("summary").first().click();
  }
  const inner = page
    .locator("details[data-testid='turn-step'], details[data-testid='turn-tool-activity']")
    .first();
  const step = (await inner.count()) ? inner : group;
  if (await step.evaluate((el) => el.tagName === "DETAILS" && !(el as HTMLDetailsElement).open)) {
    await step.locator("summary").first().click();
  }
  await expect(page.getByText(expectedOutput)).toBeVisible();
  if (await step.evaluate((el) => el.tagName === "DETAILS")) {
    await step.locator("summary").first().click();
    await expect(page.getByText(expectedOutput)).not.toBeVisible();
  }
}

/** Opens the schedules surface: full Scheduled page on redesign, schedule menu on pre-redesign. */
export async function openSchedules(page: Page): Promise<Locator> {
  const sidebar = await ensureSidebarOpen(page);
  const trigger = sidebar
    .getByRole("button", { name: /scheduled|schedule/i })
    .or(page.getByTestId("session-schedules-trigger"))
    .first();
  await trigger.click();
  const view = page.getByTestId("scheduled-page").or(page.getByTestId("session-schedules-menu")).first();
  await expect(view).toBeVisible();
  return view;
}
