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
  await expect(page.getByTestId("turn").first()).toBeVisible();
  await expect(page.getByTestId("turn-status")).toHaveCount(0, { timeout: 10_000 });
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
    await expect(page.getByTestId("turn-steps"), "the thought, then one group of steps between the questions").toHaveCount(2);
    await expect(page.getByTestId("chat-thread").getByTestId("turn-plan"), "the plan stands in the turn").toBeVisible();
    await expect(page.getByTestId("turn-step").filter({ hasText: /Asked for input/ }), "U5: no tool row for the Ask card").toHaveCount(0);
    await expectScreenshot(page, "two-questions-live-pinned");

    await second.locator("textarea, input[type=text]").first().fill(questionAnswers(tape, "ix-2")[0] ?? "notes");
    await second.getByRole("button", { name: "Submit" }).click();
    await waitTurnSettled(page);
    await expect(second).toContainText("Answered");
    await expect(page.getByTestId("turn-plan")).toHaveCount(1);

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

    await expect(page.getByTestId("turn-steps"), "the thought, then one group of steps after the opening words").toHaveCount(2);
    const group = page.getByTestId("turn-steps").last();
    const header = group.locator("summary").first();
    await expect(header, "T33: the summary counts what did not work, never the total").toContainText("1 didn’t work");
    await group.locator("summary").first().click();
    await expect(group.getByTestId("turn-step"), "six actions and the background job").toHaveCount(7);

    // Opening the summary can scroll the thread, and it grows while it opens.
    await page.getByTestId("chat-thread").evaluate(async (thread) => {
      await Promise.all(thread.getAnimations({ subtree: true }).map((a) => a.finished));
      const viewport = thread.parentElement;
      if (viewport) viewport.scrollTop = viewport.scrollHeight;
    });
    await expectScreenshot(page, "mixed-tools");
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("a message sent during the turn stays where it was said, live == reload", async ({ page }) => {
    const tape = loadTape("steering");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    const joined = page.getByTestId("joined-message");
    await expect(joined).toHaveText("Use the staging notes, not production.");
    await expectLiveEqualsReload(page, backend);
    await expect(joined).toHaveCount(1);
  });

  test("T34: waiting on a background job keeps the status line and its time visible", async ({ page }, testInfo) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);

    const status = page.getByTestId("turn-status");
    await expect(status, "T34: waiting indicator must appear when the turn parks").toContainText("in the background");
    const elapsed = page.getByTestId("turn-elapsed");
    const before = await elapsed.innerText();
    // Sample the whole wait: the indicator must never disappear.
    for (let i = 0; i < 6; i += 1) {
      await expect(status, `T34: indicator vanished during the wait (sample ${i})`).toBeVisible({ timeout: 100 });
      await page.waitForTimeout(400);
    }
    await expect.poll(() => elapsed.innerText(), { message: "T34: wait timer must tick" }).not.toBe(before);
    await expectScreenshot(page, "background-waiting");
    await checkA11y(page, testInfo);

    backend.resume();
    await expect(page.getByTestId("turn-failure")).toBeVisible({ timeout: 10_000 });
    await expect(status).toHaveCount(0);
  });

  test("provider error mid-turn: error card with Retry, live == reload", async ({ page }, testInfo) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await expect(page.getByTestId("turn-elapsed")).toBeVisible();
    backend.resume();

    const card = page.getByTestId("turn-failure");
    await expect(card).toBeVisible({ timeout: 10_000 });
    await expect(card.getByRole("button", { name: /^(Continue|Try again)$/ }).first()).toBeVisible();
    await waitTurnSettled(page);
    // The error is already on screen as the inline card: no duplicate toast.
    await expect(page.getByTestId("toast")).toHaveCount(0);

    await expectScreenshot(page, "provider-error");
    for (const steps of await page.getByTestId("turn-steps").all()) await steps.locator("summary").first().click();
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("U4: task progress must not stay 'In progress' after a failed turn", async ({ page }) => {
    const tape = loadTape("background-wait-error");
    const backend = await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await expect(page.getByTestId("turn-elapsed")).toBeVisible();
    backend.resume();
    await expect(page.getByTestId("turn-failure")).toBeVisible({ timeout: 10_000 });
    const tasks = page.getByTestId("turn-plan");
    await expect(tasks).toBeVisible();
    await expect(tasks, "U4: a plan step left open after a terminal error reads as not finished").toContainText("not finished");
  });

  test("HTML artifact delivery renders a card, live == reload", async ({ page }, testInfo) => {
    const tape = loadTape("html-artifact");
    const made = { state: "applied", running: false, skipped: [], files: [{ path: "audit6r3/skills/kalkulator.html", kind: "created" }] };
    const backend = await openChat(page, tape, async () => { await page.route("**/api/tasks/*/changes*", (r) => r.fulfill({ status: 200, json: made })); });
    await sendPrompt(page, tape.userText);
    await waitTurnSettled(page);

    const delivery = page.locator("[data-testid=media-artifact-card], [data-testid=media-inline-interactive], [data-testid=linked-artifact-card]");
    await expect(delivery.first()).toBeVisible();
    await expect(page.frameLocator("iframe[data-testid=inline-html-iframe]").locator("output")).toHaveText("1 + 2");
    const groups = page.getByTestId("turn-steps");
    await expect(groups, "Opening speech separates the two tool segments").toHaveCount(2);
    await expect(groups.first().getByTestId("turn-step")).toHaveCount(2);
    await expect(groups.last().getByTestId("turn-step")).toHaveCount(3);
    await expect(page.locator("[data-testid=turn-steps][open]")).toHaveCount(0);
    const changes = page.getByTestId("turn-changes");
    await expect(changes, "one changes card listing the file, neither its folder nor the command").toHaveCount(1);
    await expect(changes.getByRole("listitem")).toHaveText(["Kalkulator"]);

    await expectScreenshot(page, "html-artifact");
    await checkA11y(page, testInfo);
    await expectLiveEqualsReload(page, backend);
  });

  test("T32: HTML artifact renders inline (iframe) and keeps its card", async ({ page }) => {
    const tape = loadTape("html-artifact");
    await openChat(page, tape);
    await sendPrompt(page, tape.userText);
    await waitTurnSettled(page);
    const frame = page.getByTestId("turn").locator("iframe");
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
    await expect(page.getByTestId("composer")).toHaveScreenshot("composer-multiline.png");
  });
});

test.describe("channel multi-assistant rendering", () => {
  test("keeps two slow assistants ordered, hides internal wake text, and replaces a retried failure identically on reload", async ({ page }) => {
    const place = "web:ch-ops";
    const now = Date.now();
    const channelMessages: Record<string, unknown>[] = [
      {
        id: "u-1",
        role: "user",
        text: "First question for both assistants",
        route: { to: ["soul", "bot-2"], in_turn: false, sure: true, why: "director" },
        timestamp_ms: now - 30_000,
      },
      {
        id: "a-late-2",
        role: "assistant",
        soul_id: "bot-2",
        text: "Answer from second assistant",
        status: "completed",
        reply_to: { id: "u-1", from: "person", text: "First question for both assistants" },
        parts: [{ id: "speech:1", seq: 1, step: 1, status: "done", t0: now - 25_000, t1: now - 24_000, kind: "speech", role: "final", text: "Answer from second assistant" }],
        meta: { started_at: new Date(now - 25_000).toISOString(), finished_at: new Date(now - 24_000).toISOString() },
        timestamp_ms: now - 24_000,
      },
      {
        id: "u-2",
        role: "user",
        text: "Follow-up after first answer",
        route: { to: ["soul"], in_turn: false, sure: true, why: "director" },
        timestamp_ms: now - 20_000,
      },
      {
        id: "a-fail",
        role: "assistant",
        soul_id: "soul",
        text: "",
        status: "failed",
        error: "Could not reach provider",
        error_code: "provider_unreachable",
        parts: [],
        meta: {
          started_at: new Date(now - 19_000).toISOString(),
          finished_at: new Date(now - 18_000).toISOString(),
          error: { code: "provider_unreachable", message: "Could not reach provider" },
        },
        timestamp_ms: now - 18_000,
      },
    ];
    let retried = false;

    await page.addInitScript(() => {
      localStorage.setItem("mono_theme", "system");
      localStorage.setItem("mono_locale", "en");
    });

    await page.route("**/api/**", async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      const p = url.pathname.slice(Math.max(0, url.pathname.indexOf("/api/")));
      const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });
      if (p === "/api/events/stream") {
        return route.fulfill({ status: 200, headers: { "content-type": "text/event-stream", "cache-control": "no-cache" }, body: "" });
      }
      if (req.method() === "POST" && p === `/api/sessions/${encodeURIComponent(place)}/chat`) {
        retried = true;
        const part = {
          id: "speech:1",
          seq: 2,
          step: 1,
          status: "done",
          t0: now - 10_000,
          t1: now - 9_000,
          kind: "speech",
          role: "final",
          text: "Recovered answer from Mono",
        };
        channelMessages[3] = {
          id: "a-fail",
          role: "assistant",
          soul_id: "soul",
          text: "Recovered answer from Mono",
          status: "completed",
          parts: [part],
          meta: { started_at: new Date(now - 10_000).toISOString(), finished_at: new Date(now - 9_000).toISOString() },
          timestamp_ms: now - 9_000,
        };
        const sse = [
          { v: 2, turn_id: "turn-retry", seq: 1, ts: now - 10_000, ev: { type: "turn.status", status: "running" } },
          { v: 2, turn_id: "turn-retry", seq: 2, ts: now - 9_500, ev: { type: "part.upsert", part } },
          { v: 2, turn_id: "turn-retry", seq: 3, ts: now - 9_000, ev: { type: "turn.status", status: "completed" } },
        ]
          .map((env) => `event: ${env.ev.type}\nid: ${env.seq}\ndata: ${JSON.stringify(env)}\n\n`)
          .join("");
        return route.fulfill({
          status: 200,
          headers: { "content-type": "text/event-stream", "cache-control": "no-cache" },
          body: sse,
        });
      }
      if (p === `/api/sessions/${encodeURIComponent(place)}/messages`) {
        return json({ messages: channelMessages });
      }
      switch (p) {
        case "/api/auth/state":
          return json({ registered: true, authenticated: true, username: "owner", needs_setup: false });
        case "/api/status":
          return json({ version: "0.1.0-e2e", csrf_token: "e2e-csrf", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 });
        case "/api/souls":
          return json([{ id: "soul", name: "Mono", is_default: true }, { id: "bot-2", name: "Helper", is_default: false }]);
        case "/api/conversations":
          return json({
            contacts: [{ place: "web:soul", kind: "contact", title: "Mono", members: ["soul"], main: "soul", last_message: { text: "Ready.", from: "soul", timestamp_ms: now - 60_000 }, unread_count: 0, active_schedule_count: 0, running: [] }],
            channels: [{ place, kind: "channel", title: "Ops", members: ["soul", "bot-2"], main: "soul", director: "auto", level: "host", last_message: { text: retried ? "Recovered answer from Mono" : "Follow-up after first answer", from: retried ? "soul" : "person", timestamp_ms: now - 18_000 }, unread_count: 0, active_schedule_count: 0, running: [] }],
            pairs: [],
            other: [],
          });
        case "/api/turns/active":
          return json({ turns: [] });
        default:
          return json({});
      }
    });

    await page.goto(`/?place=${encodeURIComponent(place)}`);
    const thread = page.getByTestId("chat-thread");
    await expect(thread).toBeVisible();
    await expect(thread).not.toContainText("Please respond to the latest message");
    await expect(page.getByTestId("route-finding")).toHaveCount(0);
    await expect(page.getByTestId("turn-failure")).toHaveCount(1);

    await page.getByRole("button", { name: /Retry|Try again/i }).click();
    await expect(page.getByTestId("turn-failure")).toHaveCount(0);
    await expect(thread).toContainText("Recovered answer from Mono");
    const liveTexts = await thread.locator(".mono-msg").allInnerTexts();

    await page.reload();
    await expect(thread).toContainText("Recovered answer from Mono");
    await expect(page.getByTestId("turn-failure")).toHaveCount(0);
    await expect(page.getByTestId("route-finding")).toHaveCount(0);
    const reloadTexts = await thread.locator(".mono-msg").allInnerTexts();
    expect(reloadTexts).toEqual(liveTexts);
  });
});
