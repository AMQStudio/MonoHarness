import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page, type Route, type TestInfo } from "@playwright/test";

type Json = Record<string, unknown>;

export interface TapeSegment {
  /** `chat` answers POST /api/sessions/:place/chat; `turn` answers GET /api/turns/:id/stream. */
  route: "chat" | "turn";
  /** Optional latency before the segment is delivered. */
  delayMs?: number;
  /** v2 turn envelopes (`{v, turn_id, seq, ts, ev}`), exactly as the server frames them. */
  events: Json[];
}

export interface Tape {
  version: 2;
  name: string;
  source?: string;
  soul: { id: string; name: string };
  place: string;
  title: string;
  turnId: string;
  startedAtMs: number;
  userText: string;
  messagesBefore: Json[];
  segments: TapeSegment[];
  messagesAfter: Json[];
}

const HERE = path.dirname(fileURLToPath(import.meta.url));
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Loads a tape and shifts its recorded clock so the turn "finished just now":
 * relative timestamps then render identically live and after reload.
 */
export function loadTape(name: string): Tape {
  const tape = JSON.parse(readFileSync(path.join(HERE, "tapes", `${name}.json`), "utf8")) as Tape;
  const metaOf = (m: Json) => (m.meta ?? {}) as Json;
  const finished = tape.messagesAfter
    .map((m) => Date.parse(String(metaOf(m).finished_at ?? "")))
    .find((ms) => Number.isFinite(ms));
  const offset = finished === undefined ? 0 : Date.now() - finished;
  const shiftIso = (v: unknown) => (typeof v === "string" && Number.isFinite(Date.parse(v)) ? new Date(Date.parse(v) + offset).toISOString() : v);
  tape.startedAtMs += offset;
  tape.messagesAfter = tape.messagesAfter.map((m) => ({
    ...m,
    ...(m.meta ? { meta: { ...metaOf(m), ...(metaOf(m).started_at ? { started_at: shiftIso(metaOf(m).started_at) } : {}), ...(metaOf(m).finished_at ? { finished_at: shiftIso(metaOf(m).finished_at) } : {}) } } : {}),
    ...(typeof m.timestamp_ms === "number" ? { timestamp_ms: m.timestamp_ms + offset } : {}),
  }));
  return tape;
}

const isDurable = (ev: Json) => {
  const type = (ev.ev as Json | undefined)?.type;
  return type === "turn.status" || type === "part.upsert";
};

/** SSE framing identical to the server: `event:` = envelope type, `id:` only on durable frames. */
function sseBody(events: Json[]): string {
  return events
    .map((env) => `event: ${String((env.ev as Json).type)}\n${isDurable(env) ? `id: ${String(env.seq)}\n` : ""}data: ${JSON.stringify(env)}\n\n`)
    .join("");
}

/** Park reason when the segment's last durable event is `turn.status requires_action`. */
function parkReasonOf(events: Json[]): string | null {
  const last = [...events].reverse().find((env) => (env.ev as Json).type === "turn.status");
  const ev = last?.ev as Json | undefined;
  return ev?.status === "requires_action" ? String(ev.reason ?? "question") : null;
}

/**
 * Replaces the MonoHarness backend for one page. REST endpoints answer from
 * the tape (or neutral defaults); SSE endpoints replay tape segments in order.
 * A parked turn (`requires_action`) holds its stream open: the segment ends the
 * way an idle close would, and the client's cursor reconnect (`?after=`) is held
 * by the backend until a resume — a question reply POST, or `resume()` from the
 * test — exactly like a real open stream waiting for the next event.
 */
export class TapeBackend {
  private cursor = 0;
  private parked: string | null = null;
  private resumed = false;
  private finished = false;
  private sent = false;
  private readonly delivered: Json[] = [];
  private resumeWaiters: (() => void)[] = [];
  private readonly globalQueue: Json[] = [];
  private globalWaiter: (() => void) | null = null;
  private closed = false;
  readonly requests: string[] = [];

  constructor(private readonly page: Page, readonly tape: Tape) {}

  async install(): Promise<void> {
    await this.page.addInitScript(() => {
      // Same production bundle; only pin client-side preferences.
      localStorage.setItem("mono_theme", "system");
      localStorage.setItem("mono_locale", "en");
    });
    this.page.once("close", () => {
      this.closed = true;
      this.globalWaiter?.();
      this.releaseResumeWaiters();
    });
    await this.page.route("**/api/**", (route) => this.handle(route));
  }

  /** Resumes a parked turn: releases the held stream so the next segment is delivered. */
  resume(): void {
    this.resumed = true;
    this.releaseResumeWaiters();
  }

  private releaseResumeWaiters(): void {
    for (const release of this.resumeWaiters.splice(0)) release();
  }

  emitGlobal(ev: Json): void {
    this.globalQueue.push(ev);
    this.globalWaiter?.();
  }

  get isFinished(): boolean {
    return this.finished;
  }

  private async handle(route: Route): Promise<void> {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.slice(Math.max(0, url.pathname.indexOf("/api/")));
    const method = req.method();
    this.requests.push(`${method} ${p}`);
    const { tape } = this;
    const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });

    if (p === "/api/events/stream") return this.globalStream(route);
    if (method === "POST" && p === `/api/sessions/${encodeURIComponent(tape.place)}/chat`) {
      this.sent = true;
      return this.deliver(route);
    }
    if (method === "GET" && p === `/api/turns/${encodeURIComponent(tape.turnId)}/stream`) {
      if (this.parked && !this.resumed) {
        await new Promise<void>((resolve) => { this.resumeWaiters.push(resolve); });
        if (this.closed) return;
      }
      return this.deliver(route);
    }
    if (method === "POST" && /^\/api\/questions\/[^/]+\/(reply|dismiss)$/.test(p)) {
      this.resume();
      return json({ ok: true, turn_id: tape.turnId, place: tape.place });
    }
    if (method !== "GET") return json({ ok: true });

    switch (p) {
      case "/api/auth/state":
        return json({ registered: true, authenticated: true, username: "owner", needs_setup: false });
      case "/api/status":
        return json({ version: "0.0.0-e2e", csrf_token: "e2e-csrf", default_soul_id: tape.soul.id, needs_setup: false, gateway_online: true, pending_approvals: 0 });
      case "/api/souls":
        return json([{ id: tape.soul.id, name: tape.soul.name, is_default: true }]);
      case "/api/conversations":
        return json(conversations(tape));
      case `/api/sessions/${encodeURIComponent(`web:${tape.soul.id}`)}/messages`:
        return json({ messages: [] });
      case `/api/sessions/${encodeURIComponent(tape.place)}/messages`:
        return json({ messages: this.messages() });
      case "/api/turns/active":
        return json({ turns: this.activeTurns() });
      // Real shapes of the registry endpoints (aliases only, key state only); empty registry by default.
      case "/api/models":
        return json({ models: [] });
      case "/api/providers":
        return json({ current: { provider: null, model: "" }, providers: [] });
      default:
        break;
    }
    if (p.startsWith("/api/attachments/")) {
      return route.fulfill({ status: 200, contentType: "text/html", body: `<!doctype html><html lang="en">
        <title>Calculator</title><style>:root{color-scheme:light dark}body{margin:1rem;font:1.2rem system-ui}
        h1{font:inherit;margin:0;padding:.5rem}button{font:inherit;padding:.25rem 1rem}</style>
        <main><h1><output id="sum">1 + 2</output></h1><button onclick="document.getElementById('sum').value=1+2">=</button></main></html>` });
    }
    // Neutral default for every other read endpoint (plugins, jobs, config, ...).
    return json({});
  }

  private messages(): Json[] {
    const { tape } = this;
    if (this.finished) return tape.messagesAfter;
    if (!this.sent) return tape.messagesBefore;
    // Mid-turn the history carries the user prompt plus the running turn folded from the frames so far.
    return [...tape.messagesBefore, ...tape.messagesAfter.filter((m) => m.role === "user"), ...this.runningAssistant()];
  }

  /** Assistant row of the active turn: parts upserted so far, in first-seen order (live registry view). */
  private runningAssistant(): Json[] {
    const parts: Json[] = [];
    let status = "running";
    let reason: string | undefined;
    for (const env of this.delivered) {
      const ev = env.ev as Json;
      if (ev.type === "part.upsert") {
        const part = ev.part as Json;
        const at = parts.findIndex((p) => p.id === part.id);
        if (at >= 0) parts[at] = { ...part, seq: parts[at].seq };
        else parts.push({ ...part, seq: env.seq });
      } else if (ev.type === "turn.status") {
        status = String(ev.status);
        reason = ev.reason ? String(ev.reason) : undefined;
      }
    }
    if (parts.length === 0) return [];
    const text = parts.filter((p) => p.kind === "speech").map((p) => String(p.text)).join("\n\n");
    return [{ id: `turn-${this.tape.turnId}`, role: "assistant", turn_id: this.tape.turnId, text, status, ...(reason ? { park_reason: reason } : {}), parts, meta: {} }];
  }

  private activeTurns(): Json[] {
    if (!this.sent || this.finished) return [];
    const parked = this.parked && !this.resumed;
    return [{
      turn_id: this.tape.turnId, soul_id: this.tape.soul.id, place: this.tape.place,
      started_at_ms: this.tape.startedAtMs, status: parked ? "requires_action" : "running",
      ...(parked ? { reason: this.parked } : {}),
    }];
  }

  private async deliver(route: Route): Promise<void> {
    const seg = this.tape.segments[this.cursor];
    if (!seg) return this.sse(route, []);
    this.cursor += 1;
    if (seg.delayMs) await sleep(seg.delayMs);
    this.delivered.push(...seg.events);
    this.parked = parkReasonOf(seg.events);
    this.resumed = false;
    this.finished = !this.parked && this.cursor >= this.tape.segments.length;
    return this.sse(route, seg.events);
  }

  private sse(route: Route, events: Json[]): Promise<void> {
    return route.fulfill({ status: 200, headers: { "content-type": "text/event-stream", "cache-control": "no-cache" }, body: sseBody(events) });
  }

  /** Long-lived global stream: held open until the test emits, then delivered (client reconnects). */
  private async globalStream(route: Route): Promise<void> {
    while (this.globalQueue.length === 0) {
      if (this.closed) return;
      await new Promise<void>((resolve) => { this.globalWaiter = resolve; });
      this.globalWaiter = null;
    }
    const batch = this.globalQueue.splice(0);
    await this.sse(route, batch).catch(() => undefined);
  }
}

/* ---------------------------------------------------------------- page helpers */

/**
 * Serves `tape`, opens the app and waits for the shell. `routes` registers extra handlers after
 * the tape's, so they take precedence over its defaults.
 */
/** `GET /api/conversations`: the assistant's own chat and the chat of the tape among the earlier ones. */
export function conversations(tape: Tape, other: object[] = [{ place: tape.place, title: tape.title, last_message: { text: tape.userText, from: "person", timestamp_ms: tape.startedAtMs } }]) {
  const base = { members: [tape.soul.id], main: tape.soul.id, last_message: null, unread_count: 0, active_schedule_count: 0, running: [] };
  return {
    contacts: [{ ...base, place: `web:${tape.soul.id}`, kind: "contact", title: tape.soul.name }],
    channels: [],
    pairs: [],
    other: other.map((c) => ({ ...base, kind: "other", ...c })),
  };
}

export async function openChat(page: Page, tape: Tape, routes?: () => Promise<void>): Promise<TapeBackend> {
  const backend = new TapeBackend(page, tape);
  await backend.install();
  await routes?.();
  await page.goto(`/?place=${encodeURIComponent(tape.place)}`);
  await expect(page.getByTestId("app-shell")).toBeVisible();
  return backend;
}

export function composer(page: Page) {
  return page.getByTestId("chat-composer-input");
}

export async function sendPrompt(page: Page, text: string): Promise<void> {
  await composer(page).fill(text);
  // Click (not Enter): on touch viewports Enter inserts a newline by design.
  await page.getByRole("button", { name: "Send message" }).click();
}

const TRANSIENT = new Set(["turn-elapsed", "assistant-live-region"]);

/** Normalizes durations/clock times so live and reload snapshots are comparable. */
export function normalizeText(text: string): string {
  return text
    .replace(/\d+(?:\.\d+)? ?(?:ms|[smh])\b/g, "#")
    .replace(/\b\d{1,2}:\d{2}(?::\d{2})?\b/g, "#:#")
    .replace(/\s+/g, " ")
    .trim();
}

/** Ordered `[data-testid]` outline of the chat thread with normalized text. */
export async function threadOutline(page: Page): Promise<string[]> {
  const raw = await page.getByTestId("chat-thread").evaluate((root) =>
    Array.from(root.querySelectorAll<HTMLElement>("[data-testid]")).map((el) => ({
      id: el.dataset.testid ?? "",
      // textContent: independent of <details> open/closed state.
      text: el.textContent ?? "",
    })),
  );
  return raw.filter((r) => !TRANSIENT.has(r.id)).map((r) => `${r.id} | ${normalizeText(r.text)}`);
}

/** Ordered `[data-part-id, data-part-kind, data-part-status]` of the assistant message (live == reload invariant). */
export async function snapshotParts(page: Page): Promise<string[]> {
  return page.getByTestId("chat-thread").evaluate((root) =>
    Array.from(root.querySelectorAll<HTMLElement>("[data-part-id]")).map(
      (el) => `${el.dataset.partId} | ${el.dataset.partKind} | ${el.dataset.partStatus}`,
    ),
  );
}

/** Live DOM must equal the DOM rebuilt from GET /messages after a reload. */
export async function expectLiveEqualsReload(page: Page, backend: TapeBackend): Promise<void> {
  expect(backend.isFinished, "tape must be fully replayed before the reload comparison").toBe(true);
  await expect(page.getByTestId("turn-status")).toHaveCount(0);
  const live = await threadOutline(page);
  const liveParts = await snapshotParts(page);
  await page.reload();
  await expect(page.getByTestId("turn").first()).toBeVisible();
  // Wait on state, not a single early sample: poll until the rebuilt DOM stops changing
  // (or matches live); a mismatch still fails on the explicit assertions below.
  let reloaded: string[] = [];
  let reloadedParts: string[] = [];
  await expect.poll(async () => {
    reloaded = await threadOutline(page);
    reloadedParts = await snapshotParts(page);
    return JSON.stringify([reloaded, reloadedParts]) === JSON.stringify([live, liveParts]);
  }, { timeout: 10_000 }).toBe(true).catch(() => undefined);
  const outlinePath = test.info().outputPath("thread-outline.json");
  writeFileSync(outlinePath, JSON.stringify({ live, reloaded }, null, 2));
  await test.info().attach("thread-outline.json", { path: outlinePath, contentType: "application/json" });
  expect(reloadedParts, "part ids/kinds/statuses differ after reload (live != reload)").toEqual(liveParts);
  expect(reloaded, "live DOM differs from DOM after reload (live != reload)").toEqual(live);
}

/**
 * Serious axe findings that already exist upstream and are tracked as bugs.
 * Matching nodes are reported (attachment + annotation) but do not fail the
 * run; any other serious/critical node fails. Remove an entry once fixed.
 */
const KNOWN_A11Y: { rule: string; target?: string; bug: string }[] = [];

function knownA11y(rule: string, target: string): string | undefined {
  return KNOWN_A11Y.find((k) => k.rule === rule && (!k.target || target.includes(k.target)))?.bug;
}

/** axe scan: attach every violation, fail only on new serious/critical nodes. */
export async function checkA11y(page: Page, testInfo: TestInfo): Promise<void> {
  // Motion's fades keep running under reducedMotion (it only drops transform/layout), so an
  // element that just appeared can sit at a fraction of its opacity and fail color-contrast.
  // Jump every finite animation to its end state before scanning; endless ones are left alone.
  await page.evaluate(() => {
    for (const animation of document.getAnimations()) {
      if (Number.isFinite(Number(animation.effect?.getComputedTiming().endTime))) animation.finish();
    }
  });
  const results = await new AxeBuilder({ page }).include("[data-testid=app-shell]").analyze();
  const nodes = results.violations.flatMap((v) => v.nodes.map((n) => ({
    impact: v.impact ?? "?", rule: v.id, target: `${n.target.join(" ")} ${n.html.slice(0, 160)}`,
  })));
  await testInfo.attach("axe-violations.txt", {
    body: nodes.map((n) => `${n.impact} ${n.rule}: ${n.target}`).join("\n") || "none",
    contentType: "text/plain",
  });
  const serious = nodes.filter((n) => n.impact === "serious" || n.impact === "critical");
  const known = new Set(serious.map((n) => knownA11y(n.rule, n.target)).filter((bug): bug is string => Boolean(bug)));
  for (const bug of known) testInfo.annotations.push({ type: "known-a11y", description: bug });
  const blocking = serious.filter((n) => !knownA11y(n.rule, n.target)).map((n) => `${n.impact} ${n.rule}: ${n.target}`);
  expect.soft(blocking, "new serious/critical axe violations").toEqual([]);
}

/** Visual baseline of the viewport; only live-clock text (wait timer, timestamps) is masked. */
/**
 * Resolves once webfonts are loaded and the layout signature (iframe heights,
 * thread scroll offset/height) has been unchanged for a quiet window. Sandboxed
 * auto-resize iframes post their height from load + 60ms + 250ms timers and
 * ResizeObserver, so a shot taken earlier can catch a mid-resize frame.
 */
export async function waitForLayoutSettled(page: Page, quietMs = 400): Promise<void> {
  await page.evaluate(async (quiet) => {
    await document.fonts.ready;
    const signature = () => {
      const frames = Array.from(document.querySelectorAll("iframe")).map((f) => Math.round(f.getBoundingClientRect().height));
      const thread = document.querySelector<HTMLElement>("[data-testid=chat-thread]");
      const scroller = thread?.closest<HTMLElement>("[data-testid=chat-scroll], [data-scroll-container]") ?? thread;
      return JSON.stringify([frames, scroller?.scrollTop ?? 0, scroller?.scrollHeight ?? 0, document.documentElement.scrollHeight]);
    };
    let last = signature();
    let since = performance.now();
    await new Promise<void>((resolve) => {
      const tick = () => {
        const now = signature();
        if (now !== last) { last = now; since = performance.now(); }
        if (performance.now() - since >= quiet) resolve();
        else requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });
  }, quietMs);
}

export async function expectScreenshot(page: Page, name: string): Promise<void> {
  await waitForLayoutSettled(page);
  await expect(page).toHaveScreenshot(`${name}.png`, {
    mask: [
      page.getByTestId("waiting-elapsed"),
      page.locator("time"),
    ],
  });
}
