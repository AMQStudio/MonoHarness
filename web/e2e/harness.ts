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
  events: Json[];
}

export interface Tape {
  version: 1;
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
const PARK_REASONS = new Set(["waiting_for_question", "waiting_background", "awaiting_approval"]);
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Loads a tape and shifts its recorded clock so the turn "finished just now":
 * relative timestamps then render identically live and after reload.
 */
export function loadTape(name: string): Tape {
  const tape = JSON.parse(readFileSync(path.join(HERE, "tapes", `${name}.json`), "utf8")) as Tape;
  const finished = tape.messagesAfter
    .map((m) => Date.parse(String(m.finished_at ?? "")))
    .find((ms) => Number.isFinite(ms));
  const offset = finished === undefined ? 0 : Date.now() - finished;
  const shiftIso = (v: unknown) => (typeof v === "string" && Number.isFinite(Date.parse(v)) ? new Date(Date.parse(v) + offset).toISOString() : v);
  tape.startedAtMs += offset;
  tape.messagesAfter = tape.messagesAfter.map((m) => ({
    ...m,
    ...(m.started_at ? { started_at: shiftIso(m.started_at) } : {}),
    ...(m.finished_at ? { finished_at: shiftIso(m.finished_at) } : {}),
    ...(typeof m.timestamp_ms === "number" ? { timestamp_ms: m.timestamp_ms + offset } : {}),
  }));
  return tape;
}

function sseBody(events: Json[]): string {
  return events.map((ev) => `event: ${String(ev.type ?? "message")}\ndata: ${JSON.stringify(ev)}\n\n`).join("");
}

function parkReasonOf(events: Json[]): string | null {
  const last = [...events].reverse().find((ev) => ev.type === "turn_exit" || ev.type === "done");
  const reason = last?.type === "turn_exit" ? String(last.exit_reason) : "";
  return PARK_REASONS.has(reason) ? reason : null;
}

/**
 * Replaces the MonoHarness backend for one page. REST endpoints answer from
 * the tape (or neutral defaults); SSE endpoints replay tape segments in order.
 * Parked turns (question/background/approval) only advance after a resume —
 * a question reply POST, or `resume()` from the test — exactly like the real
 * turn registry, which replays the parked state on early reattach.
 */
export class TapeBackend {
  private cursor = 0;
  private parked: string | null = null;
  private resumed = false;
  private finished = false;
  private sent = false;
  private readonly delivered: Json[] = [];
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
    });
    await this.page.route("**/api/**", (route) => this.handle(route));
  }

  /** Resumes a parked turn the way the gateway does: global `turn.resumed`. */
  resume(): void {
    this.resumed = true;
    this.emitGlobal({ type: "turn.resumed", turn_id: this.tape.turnId, soul_id: this.tape.soul.id, place: this.tape.place, previous_exit_reason: this.parked });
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
      if (this.parked && !this.resumed) return this.sse(route, this.parkedReplay());
      return this.deliver(route);
    }
    if (method === "POST" && /^\/api\/questions\/[^/]+\/(reply|dismiss)$/.test(p)) {
      this.resumed = true;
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
      case `/api/souls/${encodeURIComponent(tape.soul.id)}/sessions`:
        return json([{ place: tape.place, soul_id: tape.soul.id, title: tape.title, last_activity_ms: tape.startedAtMs }]);
      case `/api/sessions/${encodeURIComponent(tape.place)}/messages`:
        return json(this.messages());
      case "/api/turns/active":
        return json({ turns: this.activeTurns() });
      default:
        break;
    }
    if (p.startsWith("/api/attachments/")) {
      return route.fulfill({ status: 200, contentType: "text/html", body: "<!doctype html><title>fixture</title><p>fixture</p>" });
    }
    // Neutral default for every other read endpoint (plugins, jobs, config, ...).
    return json({});
  }

  private messages(): Json[] {
    const { tape } = this;
    if (this.finished) return tape.messagesAfter;
    if (!this.sent) return tape.messagesBefore;
    // Mid-turn the event log only holds the user prompt (trace not yet persisted).
    return [...tape.messagesBefore, ...tape.messagesAfter.filter((m) => m.role === "user")];
  }

  private activeTurns(): Json[] {
    if (!this.sent || this.finished) return [];
    return [{
      turn_id: this.tape.turnId, soul_id: this.tape.soul.id, place: this.tape.place,
      started_at_ms: this.tape.startedAtMs, status: "running",
      phase: { phase: this.parked && !this.resumed ? this.parked : "waiting_model" },
    }];
  }

  private parkedReplay(): Json[] {
    const parts = new Map<string, Json>();
    for (const ev of this.delivered) {
      if (ev.type === "turn_part") parts.set(String((ev.part as Json).id), ev);
    }
    return [
      { type: "turn_started", turn_id: this.tape.turnId },
      { type: "phase", phase: this.parked },
      ...parts.values(),
      { type: "turn_exit", exit_reason: this.parked },
    ];
  }

  private async deliver(route: Route): Promise<void> {
    const seg = this.tape.segments[this.cursor];
    if (!seg) return this.sse(route, [{ type: "done", ok: true }]);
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

export async function openChat(page: Page, tape: Tape): Promise<TapeBackend> {
  const backend = new TapeBackend(page, tape);
  await backend.install();
  await page.goto("/");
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

const TRANSIENT = new Set(["streaming-caret", "waiting-elapsed", "assistant-live-region", "continuum-loader"]);

/** Normalizes durations/clock times so live and reload snapshots are comparable. */
export function normalizeText(text: string): string {
  return text
    .replace(/\d+(?:\.\d+)?\s?(?:ms|s|m|h)(?![a-z])/g, "#")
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

/** Live DOM must equal the DOM rebuilt from GET /messages after a reload. */
export async function expectLiveEqualsReload(page: Page, backend: TapeBackend): Promise<void> {
  expect(backend.isFinished, "tape must be fully replayed before the reload comparison").toBe(true);
  await expect(page.getByTestId("ordered-turn-status")).toHaveCount(0);
  const live = await threadOutline(page);
  await page.reload();
  await expect(page.getByTestId("ordered-turn-parts").first()).toBeVisible();
  await expect.poll(() => threadOutline(page).then((o) => o.length)).toBeGreaterThanOrEqual(Math.min(live.length, 1));
  const reloaded = await threadOutline(page);
  const outlinePath = test.info().outputPath("thread-outline.json");
  writeFileSync(outlinePath, JSON.stringify({ live, reloaded }, null, 2));
  await test.info().attach("thread-outline.json", { path: outlinePath, contentType: "application/json" });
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

/** Visual baseline of the viewport; only live-clock text (wait timer, thought duration) is masked. */
export async function expectScreenshot(page: Page, name: string): Promise<void> {
  await expect(page).toHaveScreenshot(`${name}.png`, {
    mask: [
      page.getByTestId("waiting-elapsed"),
      page.locator("[data-testid=reasoning-block] > summary"),
      page.locator("time"),
    ],
  });
}
