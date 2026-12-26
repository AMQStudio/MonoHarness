import { expect, type Locator, type Page } from "@playwright/test";

/** Where things are on the page. What they must do is asserted in the specs, so a change of layout is a change here. */

export async function ensureSidebarOpen(page: Page): Promise<Locator> {
  const sidebar = page.getByTestId("sidebar");
  // On a phone an open panel covers the chat and its way back to the list.
  // One that is closing is inert and may be gone a moment later, so both are asked at once.
  const panel = page.locator('[data-testid="side-panel"]:not([inert])');
  if (await panel.isVisible()) {
    const back = panel.getByRole("button", { name: "Back to chat" });
    if (await back.isVisible().catch(() => false)) await back.click();
  }
  if (!(await sidebar.isVisible().catch(() => false)) || (await sidebar.getAttribute("inert")) !== null) {
    await page
      .getByRole("button", { name: /show chat list|open sidebar|expand sidebar|menu|toggle sessions/i })
      .first()
      .click();
  }
  await expect(sidebar).toBeVisible();
  await expect(sidebar).not.toHaveAttribute("inert", "");
  return sidebar;
}

export async function collapseAndExpandSidebar(page: Page): Promise<void> {
  const sidebar = await ensureSidebarOpen(page);
  const beforeWidth = await sidebar.evaluate((el) => Math.round(el.getBoundingClientRect().width));
  await sidebar.getByRole("button", { name: /hide chat list|collapse sidebar/i }).first().click();
  // Redesign unmounts the sidebar; pre-redesign shrinks it to a narrow rail.
  // Measured in one step: it may be gone between looking for it and measuring it.
  const width = () => page.evaluate(() => document.querySelector("[data-testid=sidebar]")?.getBoundingClientRect().width ?? 0);
  await expect.poll(width).toBeLessThan(beforeWidth);
  await page.getByRole("button", { name: /show chat list|expand sidebar/i }).first().click();
  await expect(sidebar).toBeVisible();
}

/** Opens the side panel, which starts on the tasks, and goes to one of its tabs. */
export async function openSidePanel(page: Page, title: string): Promise<Locator> {
  const panel = page.getByTestId("side-panel");
  const direct = page.getByTestId("side-panel-button");
  const menuBtn = page.getByTestId("chat-header-menu-button");
  // After a reload the panel comes back by itself, once the chats are here.
  await expect(direct.or(menuBtn).first()).toBeVisible();
  if (!page.url().includes("panel=")) {
    if (await direct.isVisible().catch(() => false)) {
      await direct.click();
    } else {
      await menuBtn.click();
      await clickMenuAction(page, /side panel/i);
    }
  }
  await expect(panel).toBeVisible();
  return switchSidePanel(panel, title);
}

/** The chat has a tab for its own files; a plugin's tab of the same name comes after it. */
export async function switchSidePanel(panel: Locator, title: string): Promise<Locator> {
  await panel.getByRole("tab", { name: title }).last().click();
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
  await clickMenuAction(page, /duplicate chat/i);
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

export async function openSchedules(page: Page): Promise<Locator> {
  await ensureSidebarOpen(page);
  await page.getByTestId("bottom-nav").getByRole("button", { name: "Scheduled", exact: true }).click();
  const view = page.getByTestId("scheduled-page");
  await expect(view).toBeVisible();
  return view;
}
