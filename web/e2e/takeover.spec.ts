import path from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { checkA11y, waitForLayoutSettled } from "./harness";

const PLACE = "bridge:dm:bu-ratna";
const SHOT_DIR = process.env.TAKEOVER_SHOT_DIR ?? "";

interface TakeoverFixtureState {
  active: boolean;
  expiresAtMs: number | null;
  startedAtMs: number | null;
  source: "explicit" | "owner_reply" | null;
  durationMinutes: number;
  canReply: boolean;
}

async function setupAppChat(
  page: Page,
  opts: { locale?: "en" | "id"; initialTakeover?: Partial<TakeoverFixtureState>; failOwnerReplyStatus?: number } = {},
) {
  const locale = opts.locale ?? "en";
  const now = Date.now();
  const state: TakeoverFixtureState = {
    active: opts.initialTakeover?.active ?? false,
    expiresAtMs: opts.initialTakeover?.expiresAtMs ?? null,
    startedAtMs: opts.initialTakeover?.startedAtMs ?? null,
    source: opts.initialTakeover?.source ?? null,
    durationMinutes: opts.initialTakeover?.durationMinutes ?? 15,
    canReply: opts.initialTakeover?.canReply ?? true,
  };

  const messages: Record<string, unknown>[] = [
    {
      id: "m-1",
      role: "user",
      text: locale === "id" ? "Halo, apakah pesanan kue untuk besok sudah siap?" : "Hi, is the cake order for tomorrow ready?",
      sender: "Bu Ratna",
      app: { type: "text" },
      timestamp_ms: now - 4 * 60_000,
    },
    {
      id: "m-2",
      role: "assistant",
      soul_id: "soul",
      text: locale === "id"
        ? "Halo Bu Ratna, saya cek dulu jadwal dapur untuk besok pagi ya."
        : "Hi Bu Ratna, let me check the kitchen schedule for tomorrow morning.",
      status: "completed",
      parts: [
        {
          id: "speech:final",
          seq: 1,
          step: 1,
          status: "done",
          t0: now - 3 * 60_000,
          t1: now - 3 * 60_000 + 800,
          kind: "speech",
          role: "final",
          text: locale === "id"
            ? "Halo Bu Ratna, saya cek dulu jadwal dapur untuk besok pagi ya."
            : "Hi Bu Ratna, let me check the kitchen schedule for tomorrow morning.",
        },
      ],
      timestamp_ms: now - 3 * 60_000,
    },
    {
      id: "m-3",
      role: "user",
      text: locale === "id" ? "Kalau bisa diambil jam 9 pagi ya." : "Could I pick it up around 9 AM?",
      sender: "Bu Ratna",
      app: { type: "text" },
      timestamp_ms: now - 90_000,
    },
  ];

  const snapshot = () => {
    const curNow = Date.now();
    const remaining = state.active && state.expiresAtMs ? Math.max(0, Math.ceil((state.expiresAtMs - curNow) / 1000)) : 0;
    const isActive = state.active && remaining > 0;
    return {
      place: PLACE,
      active: isActive,
      holder: isActive ? "owner" : "assistant",
      expires_at_ms: isActive ? state.expiresAtMs : null,
      remaining_seconds: remaining,
      duration_minutes: state.durationMinutes,
      can_reply: state.canReply,
      started_at_ms: isActive ? state.startedAtMs : null,
      source: isActive ? state.source : null,
    };
  };

  await page.addInitScript((loc) => {
    localStorage.setItem("mono_theme", "system");
    localStorage.setItem("mono_locale", loc);
  }, locale);

  await page.route("**/api/**", async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.slice(Math.max(0, url.pathname.indexOf("/api/")));
    const method = req.method();
    const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });

    if (p === "/api/events/stream") {
      return route.fulfill({
        status: 200,
        headers: { "content-type": "text/event-stream", "cache-control": "no-cache" },
        body: "",
      });
    }
    if (method === "GET" && p === `/api/sessions/${encodeURIComponent(PLACE)}/takeover`) {
      return json(snapshot());
    }
    if (method === "POST" && p === `/api/sessions/${encodeURIComponent(PLACE)}/takeover`) {
      const tNow = Date.now();
      state.active = true;
      state.startedAtMs = tNow;
      state.expiresAtMs = tNow + state.durationMinutes * 60_000 - 28_000;
      state.source = "explicit";
      return json(snapshot());
    }
    if (method === "POST" && p === `/api/sessions/${encodeURIComponent(PLACE)}/return`) {
      state.active = false;
      state.startedAtMs = null;
      state.expiresAtMs = null;
      state.source = null;
      return json({ ...snapshot(), catchup_triggered: true });
    }
    if (method === "POST" && p === `/api/sessions/${encodeURIComponent(PLACE)}/owner-reply`) {
      if (opts.failOwnerReplyStatus) {
        return json({ code: "send_failed", error: "send_failed: phone is offline" }, opts.failOwnerReplyStatus);
      }
      const body = req.postDataJSON() as { text?: string };
      const replyText = String(body.text ?? "").trim();
      const tNow = Date.now();
      const msgId = `owner-${messages.length + 1}`;
      messages.push({
        id: msgId,
        role: "user",
        text: replyText,
        app: { type: "text" },
        timestamp_ms: tNow,
      });
      state.active = true;
      state.startedAtMs = state.startedAtMs ?? tNow;
      state.expiresAtMs = tNow + state.durationMinutes * 60_000;
      state.source = "owner_reply";
      return json({
        place: PLACE,
        message_id: msgId,
        text: replyText,
        timestamp_ms: tNow,
        takeover: snapshot(),
      });
    }
    if (method !== "GET") return json({ ok: true });

    switch (p) {
      case "/api/auth/state":
        return json({ registered: true, authenticated: true, username: "owner", needs_setup: false });
      case "/api/status":
        return json({ version: "0.1.0-e2e", csrf_token: "e2e-csrf", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 });
      case "/api/souls":
        return json([{ id: "soul", name: "Mono", is_default: true }]);
      case "/api/plugins":
        return json({
          plugins: [
            {
              id: "plugin-bridge",
              name: "Messaging",
              display_name: "Messaging",
              kind: "link",
              status: "running",
              enabled: true,
              icon_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M21 11.5a8.38 8.38 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.38 8.38 0 0 1-3.8-.9L3 21l1.9-5.7a8.38 8.38 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.38 8.38 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8v.5z"/></svg>',
            },
          ],
        });
      case "/api/conversations":
        return json({
          contacts: [{ place: "web:soul", kind: "contact", title: "Mono", members: ["soul"], main: "soul", last_message: { text: "Ready to help.", from: "soul", timestamp_ms: now - 10 * 60_000 }, unread_count: 0, active_schedule_count: 0, running: [] }],
          channels: [],
          pairs: [],
          other: [
            {
              place: PLACE,
              kind: "app",
              title: "Bu Ratna",
              plugin: "plugin-bridge",
              members: ["soul"],
              main: "soul",
              last_message: { text: String(messages[messages.length - 1]?.text ?? ""), from: "person", timestamp_ms: now - 90_000 },
              unread_count: 0,
              active_schedule_count: 0,
              running: [],
              takeover: snapshot(),
            },
          ],
        });
      case `/api/sessions/${encodeURIComponent(PLACE)}/messages`:
        return json({ messages });
      case "/api/turns/active":
        return json({ turns: [] });
      case "/api/models":
        return json({ models: [] });
      case "/api/providers":
        return json({ current: { provider: null, model: "" }, providers: [] });
      default:
        return json({});
    }
  });

  await page.goto(`/?place=${encodeURIComponent(PLACE)}`);
  await expect(page.getByTestId("app-shell")).toBeVisible();
  await expect(page.getByText("Bu Ratna").first()).toBeVisible();
}

test.describe("MN-0010 Owner Takeover", () => {
  test("takes over a connected-app chat, sends direct owner reply, preserves state across reload, and returns to Mono", async ({ page }, testInfo) => {
    await setupAppChat(page, { locale: "en" });

    // Assistant answering state.
    await expect(page.getByTestId("header-takeover-status")).toContainText("Mono is answering");
    await expect(page.getByTestId("takeover-start")).toBeVisible();
    await checkA11y(page, testInfo);

    if (SHOT_DIR) {
      await waitForLayoutSettled(page);
      await page.screenshot({ path: path.join(SHOT_DIR, `takeover-assistant-${testInfo.project.name}.png`) });
    }

    // Click Take over -> unlocks owner reply composer + live countdown.
    await page.getByTestId("takeover-start").click();
    await expect(page.getByTestId("takeover-bar")).toBeVisible();
    await expect(page.getByTestId("takeover-holder")).toContainText("You are answering");
    await expect(page.getByTestId("takeover-countdown")).toContainText(/\d{2}:\d{2} left/);
    await expect(page.getByTestId("takeover-return")).toContainText("Return to Mono");
    await expect(page.getByTestId("chat-composer-input")).toBeVisible();
    await checkA11y(page, testInfo);

    // Send direct reply as owner -> message appears and timer resets to ~15:00.
    const reply = "Yes Bu Ratna, 9 AM works — we will have it packed and ready.";
    await page.getByTestId("chat-composer-input").fill(reply);
    await page.getByTestId("owner-reply-send").click();
    await expect(page.getByText(reply)).toBeVisible();
    await expect(page.getByTestId("chat-composer-input")).toHaveValue("");
    await expect(page.getByTestId("takeover-countdown")).toContainText(/1[45]:\d{2} left/);

    if (SHOT_DIR) {
      await waitForLayoutSettled(page);
      await page.screenshot({ path: path.join(SHOT_DIR, `takeover-owner-${testInfo.project.name}.png`) });
    }

    // Reload parity: active takeover persists cleanly across page reload.
    await page.reload();
    await expect(page.getByTestId("takeover-bar")).toBeVisible();
    await expect(page.getByText(reply)).toBeVisible();

    // Return to Mono.
    await page.getByTestId("takeover-return").click();
    await expect(page.getByTestId("takeover-bar")).toHaveCount(0);
    await expect(page.getByTestId("takeover-start")).toBeVisible();
    await expect(page.getByTestId("header-takeover-status")).toContainText("Mono is answering");
  });

  test("renders full Indonesian localization for takeover and owner reply", async ({ page }, testInfo) => {
    await setupAppChat(page, { locale: "id" });

    await expect(page.getByTestId("header-takeover-status")).toContainText("Mono menjawab");
    await expect(page.getByTestId("takeover-start")).toContainText("Ambil alih");

    await page.getByTestId("takeover-start").click();
    await expect(page.getByTestId("takeover-holder")).toContainText("Kamu menjawab");
    await expect(page.getByTestId("takeover-countdown")).toContainText(/\d{2}:\d{2} tersisa/);
    await expect(page.getByTestId("takeover-return")).toContainText("Kembalikan ke Mono");
    await expect(page.getByTestId("chat-composer-input")).toHaveAttribute("placeholder", "Balas ke Bu Ratna sebagai kamu…");

    if (SHOT_DIR && testInfo.project.name === "desktop-light") {
      await waitForLayoutSettled(page);
      await page.screenshot({ path: path.join(SHOT_DIR, "takeover-owner-id-desktop-light.png") });
    }
    await checkA11y(page, testInfo);
  });

  test("keeps typed draft and shows plain error when owner reply fails with HTTP 502", async ({ page }) => {
    await setupAppChat(page, { locale: "en", failOwnerReplyStatus: 502 });
    await page.getByTestId("takeover-start").click();
    await expect(page.getByTestId("takeover-bar")).toBeVisible();

    const draft = "Draft reply while app is offline";
    await page.getByTestId("chat-composer-input").fill(draft);
    await page.getByTestId("owner-reply-send").click();

    await expect(page.getByText("Your reply could not be delivered. Check the app connection and try again.")).toBeVisible();
    await expect(page.getByTestId("chat-composer-input")).toHaveValue(draft);
    await expect(page.getByTestId("chat-thread").getByText(draft)).toHaveCount(0);
  });
});
