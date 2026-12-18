import { expect, test, type Page } from "@playwright/test";
import {
  checkA11y, composer, expectLiveEqualsReload, expectScreenshot, loadTape, openChat, sendPrompt, snapshotParts, waitForLayoutSettled, type Tape,
} from "./harness";

// Every scenario replays a tape derived from a real recorded turn (see
// e2e/README.md) through the production bundle; assertions target stable
// data-testid selectors. Bug ids refer to WAVE7-AUDIT-TASKS.md / research/2026-12-18-uiux-audit.md.

function questionAnswers(tape: Tape, id: string): string[] {
  const assistant = tape.messagesAfter.find((m) => m.role === "assistant") as { parts?: { kind: string; question?: { id: string; answers?: string[] } }[] };
  const part = assistant.parts?.find((p) => p.kind === "question" && p.question?.id === id);
  return part?.question?.answers ?? [];
}

function question(page: Page, id: string) {
  return page.locator(`[data-testid=turn-question-card][data-question-id="${id}"]`);
}

async function waitTurnSettled(page: Page) {
  await expect(page.getByTestId("ordered-turn-parts").first()).toBeVisible();
  await expect(page.getByTestId("ordered-turn-status")).toHaveCount(0, { timeout: 10_000 });
}

test.describe("chat turn tapes", () => {
  test("T30: two Ask cards in one turn stay live and match reload", async ({ page }, testInfo) => {
    const tape = loadTape("two-questions");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);

    const first = question(page, "ix-1");
    await expect(first.getByRole("button", { name: "Submit" })).toBeVisible();
    await first.getByRole("button", { name: questionAnswers(tape, "ix-1")[0], exact: false }).click();
    await first.getByRole("button", { name: "Submit" }).click();

    // After answering, the turn resumes and parks again on the 2nd question.
    await expect(first, "T30: first Ask card must show its answer live").toContainText("Answered");
    const second = question(page, "ix-2");
    await expect(second, "T30: second Ask card must appear live without reload").toBeVisible();
    await expect(page.getByTestId("turn-tool-group"), "One tool segment between questions").toHaveCount(1);
    // Pinned task card: docked above the composer while the turn is active, not inline.
    await expect(page.getByTestId("pinned-task-list"), "tasks pinned above the composer while active").toBeVisible();
    await expect(page.getByTestId("chat-thread").getByTestId("turn-task-list")).toHaveCount(0);
    await expect(page.getByTestId("turn-tool-activity").filter({ hasText: /Asked for input/ }), "U5: no tool row for the Ask card").toHaveCount(0);
    await expectScreenshot(page, "two-questions-live-pinned");

    await second.locator("textarea, input[type=text]").first().fill(questionAnswers(tape, "ix-2")[0] ?? "notes");
    await second.getByRole("button", { name: "Submit" }).click();
    await waitTurnSettled(page);
    await expect(second).toContainText("Answered");
    await expect(page.getByTestId("pinned-task-list"), "pinned card returns to history when the turn ends").toHaveCount(0);
    await expect(page.getByTestId("turn-task-list")).toHaveCount(1);

    await expectScreenshot(page, "two-questions");
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("reload mid-turn: parked on an Ask card restores the same parts and stays answerable", async ({ page }) => {
    const tape = loadTape("two-questions");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    const first = question(page, "ix-1");
    await expect(first.getByRole("button", { name: "Submit" })).toBeVisible();
    const before = await snapshotParts(page);
    expect(before.some((p) => p.startsWith("question:ix-1 | question | running"))).toBe(true);

    await page.reload();
    await expect(question(page, "ix-1").getByRole("button", { name: "Submit" })).toBeVisible();
    expect(await snapshotParts(page), "parts after reload-mid-turn must equal the live parts").toEqual(before);
    expect(backend.requests.filter((r) => r.startsWith("GET /api/turns/") && r.includes("/stream")).length).toBeGreaterThanOrEqual(1);

    await question(page, "ix-1").getByRole("button", { name: questionAnswers(tape, "ix-1")[0], exact: false }).click();
    await question(page, "ix-1").getByRole("button", { name: "Submit" }).click();
    await expect(question(page, "ix-2"), "the second Ask card appears after answering post-reload").toBeVisible();
  });

  test("T33/T21: mixed tool statuses show an honest breakdown in one group", async ({ page }, testInfo) => {
    const tape = loadTape("mixed-tools");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await waitTurnSettled(page);

    const group = page.getByTestId("turn-tool-group");
    await expect(group, "One contiguous tool segment").toHaveCount(1);
    const header = group.locator("summary").first();
    await expect(header, "T33: header must break statuses down").toContainText("5 ✓");
    await expect(header, "T33: header must break statuses down").toContainText("1 ✕");
    await expect(header).not.toContainText("6 ✕");
    await group.locator("summary").first().click();
    await expect(group.getByTestId("turn-tool-activity")).toHaveCount(6);

    // Opening the offscreen summary can scroll the thread before the screenshot.
    await page.getByTestId("chat-thread").evaluate((thread) => {
      const viewport = thread.parentElement;
      if (viewport) viewport.scrollTop = viewport.scrollHeight;
    });
    await expectScreenshot(page, "mixed-tools");
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("T34: waiting on a background job keeps logo + 'Waiting · elapsed' visible", async ({ page }, testInfo) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);

    const status = page.getByTestId("ordered-turn-status");
    await expect(status, "T34: waiting indicator must appear when the turn parks").toContainText("Waiting");
    await expect(status.locator("svg").first(), "T34: Mono logo in the waiting row").toBeVisible();
    const elapsed = page.getByTestId("waiting-elapsed");
    const before = await elapsed.innerText();
    // Sample the whole wait: the indicator must never disappear.
    for (let i = 0; i < 6; i += 1) {
      await expect(status, `T34: indicator vanished during the wait (sample ${i})`).toBeVisible({ timeout: 100 });
      await page.waitForTimeout(400);
    }
    await expect.poll(() => elapsed.innerText(), { message: "T34: wait timer must tick" }).not.toBe(before);
    await expect(page.getByTestId("background-job-card")).toHaveCount(1);
    await expectScreenshot(page, "background-waiting");
    await checkA11y(page, testInfo);

    backend.resume();
    await expect(page.getByTestId("chat-inline-error")).toBeVisible({ timeout: 10_000 });
    await expect(status).toHaveCount(0);
  });

  test("provider error mid-turn: error card with Retry, live == reload", async ({ page }, testInfo) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await expect(page.getByTestId("waiting-elapsed")).toBeVisible();
    backend.resume();

    const card = page.getByTestId("chat-inline-error");
    await expect(card).toBeVisible({ timeout: 10_000 });
    await expect(card.getByRole("button", { name: "Retry" })).toBeVisible();
    await waitTurnSettled(page);
    // The error is already on screen as the inline card: no duplicate toast.
    await expect(page.getByTestId("toast")).toHaveCount(0);

    await expectScreenshot(page, "provider-error");
    for (const summary of await page.locator("details:has([data-testid=background-job-card]) > summary").all()) {
      await summary.click();
    }
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("U4: task progress must not stay 'In progress' after a failed turn", async ({ page }) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await expect(page.getByTestId("waiting-elapsed")).toBeVisible();
    backend.resume();
    await expect(page.getByTestId("chat-inline-error")).toBeVisible({ timeout: 10_000 });
    const tasks = page.getByTestId("turn-task-list");
    await expect(tasks).toBeVisible();
    await expect(tasks, "U4: non-final tasks must read Stopped after a terminal error").not.toContainText(/In progress|Pending/);
    await expect(tasks).toContainText("Stopped");
  });

  test("HTML artifact delivery renders a card, live == reload", async ({ page }, testInfo) => {
    const tape = loadTape("html-artifact");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await waitTurnSettled(page);

    const delivery = page.locator("[data-testid=media-artifact-card], [data-testid=media-inline-interactive], [data-testid=linked-artifact-card]");
    await expect(delivery.first()).toBeVisible();
    await expect(page.frameLocator("iframe[data-testid=inline-html-iframe]").locator("output")).toHaveText("1 + 2");
    const groups = page.getByTestId("turn-tool-group");
    await expect(groups, "Opening speech separates the two tool segments").toHaveCount(2);
    await expect(groups.first().getByTestId("turn-tool-activity")).toHaveCount(1);
    await expect(groups.last().getByTestId("turn-tool-activity")).toHaveCount(3);
    await expect(page.locator("[data-testid=turn-tool-group][open]")).toHaveCount(0);
    const changes = page.getByTestId("turn-changes-card");
    await expect(changes, "one changes card listing the written file (mkdir/run are not changes)").toHaveCount(1);
    await expect(changes.getByTestId("turn-changes-file")).toHaveText(["kalkulator.html"]);
    await expect(changes.getByTestId("turn-changes-file")).toHaveAttribute("title", "audit6r3/skills/kalkulator.html");

    await expectScreenshot(page, "html-artifact");
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("T32: HTML artifact renders inline (iframe) and keeps its card", async ({ page }) => {
    const tape = loadTape("html-artifact");
    await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await waitTurnSettled(page);
    const frame = page.getByTestId("ordered-turn-parts").locator("iframe");
    await expect(frame).toHaveAttribute("sandbox", "allow-scripts");
    await frame.contentFrame().getByRole("button", { name: "=" }).click();
    await expect(frame.contentFrame().locator("output")).toHaveText("3");
    const card = page.getByTestId("media-artifact-card");
    await expect(card.getByRole("button", { name: "Preview" })).toBeVisible();
    await expect(card.locator("a[download]")).toHaveAttribute("download", "kalkulator.html");
  });
});

test.describe("composer", () => {
  test("T31: long multi-line text shows no native scrollbar arrows", async ({ page }, testInfo) => {
    await openChat(page, loadTape("html-artifact"));
    const input = composer(page);
    await input.fill(Array.from({ length: 40 }, (_, i) => `line ${i + 1} of a long multi-line prompt`).join("\n"));
    const metrics = await input.evaluate((el) => {
      const style = getComputedStyle(el);
      const webkit = getComputedStyle(el, "::-webkit-scrollbar");
      return {
        overflows: el.scrollHeight > el.clientHeight,
        overflowY: style.overflowY,
        scrollbarWidth: style.scrollbarWidth,
        webkitDisplay: webkit.display,
        webkitWidth: webkit.width,
      };
    });
    await testInfo.attach("composer-scrollbar.json", { body: JSON.stringify(metrics, null, 2), contentType: "application/json" });
    expect(metrics.overflows, "fixture must overflow the composer").toBe(true);
    const hidden = metrics.scrollbarWidth === "none" || metrics.webkitDisplay === "none" || metrics.overflowY === "hidden";
    expect(hidden, `T31: composer textarea shows the native scrollbar (${JSON.stringify(metrics)})`).toBe(true);
    await waitForLayoutSettled(page);
    await expect(page.getByTestId("chat-composer-dropzone")).toHaveScreenshot("composer-multiline.png");
  });
});
