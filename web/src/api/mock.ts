import type { RoleRule,
  Approval, AttachmentInfo, AuthResult, AuthState, BoardItem, BoardItemInput, BoardItemPatch, ChatEvent, ConfigSchema, CustomSkill,
  AliasModel, LearnedSkill, MarketplaceEntry, OwnerReplyResponse, PluginInfo,
  ProviderInfo, PersonAbilities, Conversation, Job, Soul, StatusResponse, TakeoverReturnResponse, TakeoverState, TurnPart, UiMessage,
} from "./types";

/* -- local owner auth (mock) -------------------------------------------
 * Stored under `mono_mock_auth` as JSON {registered, username, password,
 * authenticated}. Absent => preview convenience default: a registered,
 * authenticated "owner" (so standalone preview opens straight into the
 * app). Seed `{"registered":false,...}` to exercise the AuthGate. */
interface MockAuthRecord { registered: boolean; username?: string; password?: string; authenticated: boolean }

function readMockAuth(): MockAuthRecord {
  try {
    const raw = localStorage.getItem("mono_mock_auth");
    if (raw) return JSON.parse(raw) as MockAuthRecord;
  } catch { /* noop */ }
  return { registered: true, username: "owner", authenticated: true };
}
function writeMockAuth(a: MockAuthRecord): void {
  try { localStorage.setItem("mono_mock_auth", JSON.stringify(a)); } catch { /* noop */ }
}

export function mockAuthState(): AuthState {
  const a = readMockAuth();
  return {
    registered: a.registered,
    authenticated: a.registered ? a.authenticated : false,
    username: a.username,
    needs_setup: mockStatus().needs_setup,
  };
}
export function mockRegister(username: string, password: string): AuthResult {
  if (password.length < 8) return { ok: false, message: "Password must be at least 8 characters" };
  writeMockAuth({ registered: true, username, password, authenticated: true });
  try { localStorage.setItem("mono_mock_needs_setup", "1"); } catch { /* noop */ }
  return { ok: true, username, needs_setup: true };
}
export function mockLogin(username: string, password: string): AuthResult {
  const a = readMockAuth();
  if (!a.registered) return { ok: false, message: "No owner account yet" };
  if (a.password && a.password !== password) return { ok: false, message: "Invalid username or password" };
  if (a.username && username && a.username !== username) return { ok: false, message: "Invalid username or password" };
  writeMockAuth({ ...a, authenticated: true });
  return { ok: true, username: a.username ?? username };
}
export function mockLogout(): void {
  const a = readMockAuth();
  writeMockAuth({ ...a, authenticated: false });
}

/* -- config schema / rbac / runtime / contributions (mock) ------------ */

export const mockConfigSchema: ConfigSchema = {
  version: 1,
  sections: [
    { id: "appearance", label: "Appearance" },
    { id: "soul", label: "Assistants" },
    { id: "embeddings", label: "Embeddings" },
    { id: "model", label: "Model" },
    { id: "valve", label: "Valve" },
    { id: "rbac", label: "RBAC" },
    { id: "providers", label: "Providers" },
    { id: "plugins", label: "Plugins" },
    { id: "runtime", label: "Runtime" },
    { id: "identity", label: "Identity" },
  ],
  settings: [
    { key: "appearance.theme", label: "Theme", description: "Light, dark, or follow the system.", section: "appearance", subsection: "Theme & Layout", kind: { type: "enum", options: [{ value: "light", label: "Light" }, { value: "dark", label: "Dark" }, { value: "system", label: "System" }] }, tier: "primary", apply_mode: "live" },
    { key: "appearance.reduce_motion", label: "Reduce motion", description: "Calm down animations and shimmer.", section: "appearance", subsection: "Motion & Shimmer", kind: { type: "bool" }, tier: "primary", apply_mode: "live", default_value: false },
    { key: "soul.language", label: "Notice language", description: "en or id.", section: "soul", subsection: "All assistants", kind: { type: "text" }, tier: "primary", apply_mode: "live" },
    { key: "soul.seed", label: "Seed", description: "Seed for replay.", section: "soul", subsection: "All assistants", kind: { type: "text" }, tier: "primary", apply_mode: "live", default_value: "1" },
    { key: "embeddings.model", label: "Embedding model", description: "Multilingual embedding model for recall.", section: "embeddings", subsection: "Embeddings", kind: { type: "text" }, tier: "advanced", apply_mode: "restart_required" },
    { key: "model.provider", label: "Provider", description: "Default model provider.", section: "model", subsection: "Provider & Model", kind: { type: "text" }, tier: "primary", apply_mode: "live" },
    { key: "model.reasoning_effort", label: "Reasoning effort", description: "How hard the model thinks per reply.", section: "model", subsection: "Provider & Model", kind: { type: "enum", options: [{ value: "auto", label: "Auto" }, { value: "low", label: "Low" }, { value: "medium", label: "Medium" }, { value: "high", label: "High" }, { value: "max", label: "Max" }] }, tier: "primary", apply_mode: "live", default_value: "medium" },
    { key: "model.max_output_tokens", label: "Max output tokens", description: "Upper bound for one reply.", section: "model", subsection: "Output Limits", kind: { type: "number", min: 256, max: 128000, is_float: false }, tier: "advanced", apply_mode: "live", default_value: 8192 },
    { key: "model.fallback_targets", label: "Fallback targets", description: "provider/model list tried when the primary fails.", section: "model", subsection: "Budget & Headers", kind: { type: "list" }, tier: "advanced", apply_mode: "live" },
    { key: "valve.mode", label: "Enforcement mode", description: "How the Valve gates risky actions.", section: "valve", subsection: "Enforcement", kind: { type: "enum", options: [{ value: "enforcing", label: "Enforcing" }, { value: "partial", label: "Partial" }, { value: "off", label: "Off" }] }, tier: "primary", apply_mode: "live", default_value: "enforcing" },
    { key: "valve.pending_approval", label: "Require approval", description: "Hold risky actions for owner approval.", section: "valve", subsection: "Enforcement", kind: { type: "bool" }, tier: "primary", apply_mode: "live", default_value: true },
    { key: "valve.chain_brake", label: "Chain brake", description: "Stop chains of self-triggered wakes.", section: "valve", subsection: "Rule Toggles", kind: { type: "bool" }, tier: "primary", apply_mode: "live", default_value: false },
    { key: "valve.quiet_hours", label: "Quiet hours", description: "Hold non-urgent notifications during quiet hours.", section: "valve", subsection: "Enforcement", kind: { type: "bool" }, tier: "primary", apply_mode: "live", default_value: false },
    { key: "valve.max_chain_wakes", label: "Max chain wakes", description: "Circuit-breaker limit for consecutive self-triggered wakes.", section: "valve", subsection: "Enforcement", kind: { type: "number", min: 1, max: 1000, is_float: false }, tier: "advanced", apply_mode: "live", default_value: 8 },
    { key: "runtime.request_timeout_s", label: "Request timeout (s)", description: "How long a model request may take.", section: "runtime", subsection: "Timeouts & Cues", kind: { type: "number", min: 5, max: 600, is_float: false }, tier: "primary", apply_mode: "restart_required", default_value: 120 },
    { key: "runtime.data_dir", label: "Data directory", description: "Where souls, memory, and artifacts live.", section: "runtime", subsection: "Storage", kind: { type: "path" }, tier: "advanced", apply_mode: "restart_required" },
    { key: "identity.linking_enabled", label: "Identity linking", description: "Link the same person across places.", section: "identity", subsection: "Identity Linking", kind: { type: "bool" }, tier: "primary", apply_mode: "live", default_value: true },
  ],
  exclusions: [{ key: "gateway.bind", reason: "Managed by the gateway service, not user settings." }],
};

export const mockAbilities: PersonAbilities = {
  owner: false,
  groups: [
    { id: "core", label: "Core", abilities: [{ id: "agent.converse", label: "Chat with the assistant", allowed: true, fixed: false }] },
    { id: "demo", label: "Demo", abilities: [{ id: "demo.read", label: "Read files", allowed: false, fixed: false }] },
  ],
};

/** Server-exact grouped shape (`GET /api/plugins/contributions`). The mock
 * client flattens this through the same `flattenContributions` used live,
 * so frontend tests exercise the real contract instead of a flat fiction. */
export const mockContributionsGrouped = {
  contributions: [
    {
      plugin_id: "plugin-workspace",
      plugin_name: "Workspace",
      sidebar_views: [{ id: "ws-explorer", title: "Workspace Explorer", entry: "explorer.html" }],
      chat_panels: [{ id: "ws-preview", title: "Workspace Preview", entry: "preview.html" }],
      status_bar: [{ id: "ws-status", title: "Workspace · 3 files" }],
      settings_sections: [{ id: "ws-settings", title: "Workspace storage", entry: "settings.html" }],
      commands: [{ id: "ws-search", title: "Workspace: Search files", entry: "search-files" }],
    },
  ],
};

/** Hidden plugin-UI contribution keys (mock of `web_plugin_ui.json`). */
export const mockHiddenPluginUi: string[] = [];

export const mockDoctor: Record<string, unknown> = {
  overall: "healthy",
  checks: [
    { name: "Gateway", status: "ok", detail: "localhost socket reachable" },
    { name: "Store", status: "ok", detail: "SQLite WAL, 128 events" },
    { name: "Providers", status: "warn", detail: "1 of 26 providers configured" },
  ],
};

export const mockUsage: Record<string, unknown> = {
  window: "30d",
  total_tokens: 128400,
  total_cost_usd: 1.284,
  by_model: [{ model: "muse-ember-1.1", tokens: 128400, cost_usd: 0 }],
};

export const mockPeople: Record<string, unknown>[] = [
  { id: "person-owner", name: "Owner", places: ["web:home", "demo:dm"], linked: true },
  { id: "person-family", name: "Family", places: ["demo:family"], linked: false },
];


export const mockActivity: Record<string, unknown>[] = [
  { id: "ev-1", type: "chat.completed", summary: "Mono answered in Welcome", created_at: "2026-12-14T09:05:00Z" },
  { id: "ev-2", type: "approval.decided", summary: "workspace.write approved (R2)", created_at: "2026-12-14T09:06:00Z" },
];

export const mockRoles: Record<string, RoleRule> = {
  member: { base: "member", allow: [], deny: ["memory.write"] },
  guest: { base: "guest", allow: ["chat.*"], deny: ["files.*"] },
};

export const mockPolicy: Record<string, unknown> = {
  engine: "cedar",
  policy_count: 3,
  policies: [
    { id: "pol-owner", description: "Owner may run any capability.", effect: "permit" },
    { id: "pol-guest", description: "Guests are read-only by default.", effect: "forbid" },
  ],
};

/** In-memory mock backend for standalone preview/tests (localStorage mono_mock_api=1). */
let counter = 100;
const nextId = (p: string) => `${p}-${++counter}`;

export const mockSouls: Soul[] = [
  { id: "soul", name: "Mono", instructions: "You are Mono, the default soul.", is_default: true, model: "muse-ember-1.1", effort: "medium", peers: true, usage: { today: 0.52, month: 6.1, limit: 0.6060606060606061 }, memory_events: 128, memory_facts: 42, memory_embeddings: 128 },
  { id: "sushi", name: "Sushi", instructions: "Thoughtful food companion.", is_default: false, peers: true, usage: { today: 0.07, month: 0.9, limit: null }, trouble: { code: "key_refused", provider: "openrouter" }, memory_events: 16, memory_facts: 5, memory_embeddings: 16 },
];

const ago = (minutes: number) => Date.now() - minutes * 60_000;
export const mockConversations: Conversation[] = [
  { place: "web:soul", kind: "contact", title: "Mono", members: ["soul"], main: "soul", last_message: { text: "Hello. How can I help today?", from: "soul", timestamp_ms: ago(4) }, unread_count: 0, active_schedule_count: 1, running: [] },
  { place: "web:sushi", kind: "contact", title: "Sushi", members: ["sushi"], main: "sushi", last_message: { text: "Shall we plan dinner?", from: "sushi", timestamp_ms: ago(1500) }, unread_count: 2, active_schedule_count: 0, running: [] },
  { place: "web:ch-home", kind: "channel", title: "Weekend at home", members: ["soul", "sushi"], main: "soul", last_message: { text: "Soup on Saturday, then.", from: "person", timestamp_ms: ago(90) }, unread_count: 0, active_schedule_count: 0, running: [], level: "called" },
  { place: "web:pair-soul+sushi", kind: "pair", title: "", members: ["soul", "sushi"], main: "soul", last_message: { text: "Rice for four: 320 g.", from: "sushi", timestamp_ms: ago(95) }, unread_count: 0, active_schedule_count: 0, running: [] },
];

export const mockJobs: Job[] = [
  { id: "job-1", title: "Compare three suppliers", state: "running", soul_id: "soul", place: "web:soul", step: "Reading the second offer" },
  { id: "job-2", title: "Shopping list for Saturday", state: "done", soul_id: "sushi", place: "web:ch-home", step: "12 items", ended_ms: ago(30) },
];

export const mockMessages: Record<string, UiMessage[]> = {
  "web:soul": [
    { id: "m1", role: "user", text: "Hello Mono" },
    { id: "m2", role: "assistant", text: "Hello. How can I help today?" },
  ],
  "web:sushi": [{ id: "m3", role: "assistant", text: "Shall we plan dinner?" }],
  "web:ch-home": [
    { id: "m4", role: "user", text: "How much rice for four people?", route: { to: ["sushi"], in_turn: false, sure: true, why: "director" } },
    { id: "m5", role: "assistant", soul_id: "sushi", text: "320 g, or a little more if somebody is hungry.", asked: [{ pair_place: "web:pair-soul+sushi", to: "soul", message_ids: ["p1", "p2"], reused: false, cost_usd: 0.0021, state: "done" }], kept: { id: "k1", text: "Four people eat on Saturday" } },
    { id: "m6", role: "assistant", soul_id: "soul", text: "Shall I tidy up here?", proposal: { proposal_id: "pr1", title: "Change this channel", risk: "normal", rows: [{ name: "Name", from: "Weekend at home", to: "Weekend" }, { name: "They speak", from: "Only when called", to: "As host" }], state: "open" } },
    { id: "m7", role: "user", text: "Soup on Saturday, then.", route: { to: ["soul"], in_turn: false, sure: false, why: "unsure" } },
  ],
  "web:pair-soul+sushi": [
    { id: "p1", role: "assistant", soul_id: "sushi", text: "How many people eat on Saturday?" },
    { id: "p2", role: "assistant", soul_id: "soul", text: "Four." },
  ],
};

export const mockTakeovers: Record<string, TakeoverState> = {};

function mockDefaultDurationMinutes(): number {
  const valve = mockConfig.valve as { owner_takeover_minutes?: unknown } | undefined;
  const mins = Number(valve?.owner_takeover_minutes);
  return Number.isFinite(mins) && mins >= 1 ? Math.min(1440, Math.round(mins)) : 15;
}

export function mockGetTakeover(place: string): TakeoverState {
  const now = Date.now();
  const cur = mockTakeovers[place];
  const duration = cur?.duration_minutes ?? mockDefaultDurationMinutes();
  const chat = mockConversations.find((c) => c.place === place);
  const canReply = cur?.can_reply ?? (chat ? chat.kind === "app" : true);
  if (cur?.active && cur.expires_at_ms !== null && cur.expires_at_ms > now) {
    return { ...cur, remaining_seconds: Math.max(0, Math.ceil((cur.expires_at_ms - now) / 1000)) };
  }
  const idle: TakeoverState = {
    place,
    active: false,
    holder: "assistant",
    expires_at_ms: null,
    remaining_seconds: 0,
    duration_minutes: duration,
    can_reply: canReply,
    started_at_ms: null,
    source: null,
  };
  mockTakeovers[place] = idle;
  return idle;
}

export function mockTakeoverChat(place: string, durationMinutes?: number): TakeoverState {
  const now = Date.now();
  const duration = durationMinutes && durationMinutes >= 1 ? Math.min(1440, Math.round(durationMinutes)) : mockDefaultDurationMinutes();
  const next: TakeoverState = {
    place,
    active: true,
    holder: "owner",
    expires_at_ms: now + duration * 60_000,
    remaining_seconds: duration * 60,
    duration_minutes: duration,
    can_reply: true,
    started_at_ms: now,
    source: "explicit",
  };
  mockTakeovers[place] = next;
  const chat = mockConversations.find((c) => c.place === place);
  if (chat) chat.takeover = next;
  return next;
}

export function mockReturnToAssistant(place: string): TakeoverReturnResponse {
  const duration = mockTakeovers[place]?.duration_minutes ?? mockDefaultDurationMinutes();
  const next: TakeoverReturnResponse = {
    place,
    active: false,
    holder: "assistant",
    expires_at_ms: null,
    remaining_seconds: 0,
    duration_minutes: duration,
    can_reply: true,
    started_at_ms: null,
    source: null,
    catchup_triggered: false,
  };
  mockTakeovers[place] = next;
  const chat = mockConversations.find((c) => c.place === place);
  if (chat) chat.takeover = next;
  return next;
}

export function mockSendOwnerReply(place: string, text: string): OwnerReplyResponse {
  const now = Date.now();
  const duration = mockTakeovers[place]?.duration_minutes ?? mockDefaultDurationMinutes();
  const takeover: TakeoverState = {
    place,
    active: true,
    holder: "owner",
    expires_at_ms: now + duration * 60_000,
    remaining_seconds: duration * 60,
    duration_minutes: duration,
    can_reply: true,
    started_at_ms: mockTakeovers[place]?.started_at_ms ?? now,
    source: "owner_reply",
  };
  mockTakeovers[place] = takeover;
  const messageId = nextId("owner");
  const msg: UiMessage = {
    id: messageId,
    role: "user",
    text,
    created_at: new Date(now).toISOString(),
    sent_at: now,
    app: { type: "text" },
  };
  mockMessages[place] = [...(mockMessages[place] ?? []), msg];
  const chat = mockConversations.find((c) => c.place === place);
  if (chat) {
    chat.takeover = takeover;
    chat.last_message = { text, from: "person", timestamp_ms: now };
  }
  return { place, message_id: messageId, text, timestamp_ms: now, takeover };
}

export function removeMockChat(place: string): void {
  const i = mockConversations.findIndex((c) => c.place === place);
  if (i >= 0) mockConversations.splice(i, 1);
  delete mockMessages[place];
  delete mockTakeovers[place];
}

export const mockProviders: ProviderInfo[] = [
  { id: "openrouter", name: "openrouter", dialect: "openai", keyless: false, configured: true, key_source: "secrets", current: true },
  { id: "deepseek", name: "deepseek", dialect: "openai", keyless: false, configured: false, current: false },
  { id: "ollama", name: "ollama", dialect: "openai", keyless: true, configured: false, current: false },
];

export const mockModels: AliasModel[] = [
  { alias: "muse-ember-1.1", display_name: "Muse Ember 1.1", efforts: ["minimal", "low", "medium", "high"], supports_reasoning: true, floating: false, retired: false, current: true },
  { alias: "deepseek-flash-latest", display_name: "DeepSeek Flash (latest)", supports_reasoning: true, floating: true, retired: false, current: false },
  { alias: "llama-3.3-local", display_name: "Llama 3.3 (local)", supports_reasoning: false, floating: false, retired: false, current: false },
];

export const mockPlugins: PluginInfo[] = [
  {
    id: "plugin-workspace",
    name: "Workspace",
    status: "running",
    enabled: true,
    version: "0.1.0",
    assistant_scope: "all_assistants",
    summary: { en: "Look things up on the web.", id: "Mencari di web." },
    icon_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 7v10a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-6l-2-2H5a2 2 0 0 0-2 2z"/></svg>',
    config_toml: "# workspace\ndefault_quota_bytes = 524288000\n",
    config_schema: [
      { key: "default_quota_bytes", type: "number", label: { en: "Default quota (bytes)", id: "Kuota default (byte)" }, default: 524288000 },
      { key: "run_enabled", type: "boolean", label: { en: "Enable sandbox execution", id: "Aktifkan eksekusi sandbox" }, default: false },
    ],
    needs: [],
    needs_pairing: false,
  },
  {
    id: "plugin-whatsapp",
    name: "WhatsApp",
    status: "stopped",
    enabled: true,
    version: "0.1.0",
    assistant_scope: "per_assistant",
    icon_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M21 11.5a8.38 8.38 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.38 8.38 0 0 1-3.8-.9L3 21l1.9-5.7a8.38 8.38 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.38 8.38 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8v.5z"/></svg>',
    config_toml: "# whatsapp\n",
    config_schema: [
      { key: "allow_groups", type: "boolean", label: { en: "Allow group chats", id: "Izinkan obrolan grup" }, default: false },
    ],
    needs: ["pairing"],
    needs_pairing: true,
  },
];

export const mockMarketplace: MarketplaceEntry[] = [
  { id: "mono-telegram", name: "Telegram", description: "Telegram bridge", repo: "AMQStudio/mono-telegram" },
  { id: "mono-web-search", name: "Web Search", description: "Search capability", repo: "AMQStudio/mono-web-search" },
];

export const mockApprovals: Approval[] = [
  {
    id: "ap-1",
    soul_id: "soul",
    soul_name: "Mono",
    action: "files.write",
    summary: "Write notes.md",
    human_prompt: "May I write the project summary to notes.md?",
    risk_tier: "R2",
    h_act: "H_act:files.write:notes.md",
    request: { kind: "write", label: "Write Files", arguments: { path: "notes.md", content: "# Project summary\n\nMonoHarness approvals are now human-first." } },
    payload: { path: "notes.md", content: "# Project summary\n\nMonoHarness approvals are now human-first." },
    status: "pending",
    created_at: "2026-12-14T09:00:00Z",
  },
];

export const mockCustomSkills: CustomSkill[] = [];
export const mockPluginSkills: CustomSkill[] = [];
export const mockLearnedSkills: LearnedSkill[] = [];

export const mockConfig: Record<string, unknown> = {
  theme: "system", locale: "auto", model: "muse-ember-1.1", effort: "medium",
  timezone: "Asia/Jakarta",
  valve: {
    mode: "partial", pending_approval: false, chain_brake: false,
    quiet_hours: false, quiet_hours_start: "22:00", quiet_hours_end: "07:00",
    max_chain_wakes: 8, owner_takeover_minutes: 15, answer_everyone: true, cedar_abac: true, line2_scope: true,
    taint_blocking: true, budget_guard: true, proactive_cap: true,
  },
  memory_events: 128, memory_facts: 42, memory_embeddings: 128,
};

export function mockStatus(): StatusResponse {
  const needs = typeof localStorage !== "undefined" && localStorage.getItem("mono_mock_needs_setup") === "1";
  return { version: "0.1.0", csrf_token: "mock-csrf", default_soul_id: "soul", needs_setup: needs, gateway_online: true, pending_approvals: mockApprovals.filter((a) => a.status === "pending").length };
}

export function mockUpload(file: File): AttachmentInfo {
  return { handle: nextId("att"), filename: file.name, mime_type: file.type || "application/octet-stream", size_bytes: file.size, kind: file.type.startsWith("image/") ? "image" : "file" };
}

export async function* mockStreamChat(text: string, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
  const tick = () => new Promise<void>((r) => setTimeout(r, 5));
  const wantsHtml = /html|artifact|page/i.test(text);
  const turnId = nextId("turn");
  let seq = 0;
  const frame = (ev: ChatEvent["ev"], durable = true): ChatEvent => {
    if (durable) seq += 1;
    return { v: 2, turn_id: turnId, seq, ts: Date.now(), ev };
  };
  const part = (id: string, body: Record<string, unknown>, status: TurnPart["status"] = "done") =>
    ({ id, seq: 0, step: 1, status, t0: Date.now(), ...body }) as TurnPart;
  yield frame({ type: "turn.status", status: "running" });
  yield frame({ type: "part.upsert", part: part("reasoning:1", { kind: "reasoning", text: "Thinking through the request step by step." }) });
  await tick(); if (signal?.aborted) return;
  const body = wantsHtml
    ? "Here is a small page you can open as an artifact:\n\n```html\n<!doctype html>\n<html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello from Mono</h1><p>Rendered safely in a sandbox.</p></body></html>\n```\n"
    : `You said: ${text}\n\nThis is a **mock** streaming reply from the standalone frontend preview.`;
  for (const chunk of body.match(/[\s\S]{1,24}/g) ?? []) {
    yield frame({ type: "part.delta", part_id: "speech:draft", field: "text", delta: chunk }, false);
    await tick();
    if (signal?.aborted) return;
  }
  yield frame({ type: "part.upsert", part: part("speech:final", { kind: "speech", role: "final", text: body }) });
  yield frame({ type: "turn.status", status: "completed" });
}

const mockBoards: Record<string, BoardItem[]> = {};

function boardKey(soulId: string, place: string): string {
  return `${soulId}::${place}`;
}

export function mockListBoard(soulId: string, place: string): BoardItem[] {
  return [...(mockBoards[boardKey(soulId, place)] ?? [])].sort(
    (a, b) => b.updated_at_ms - a.updated_at_ms || b.id.localeCompare(a.id),
  );
}

export function mockCreateBoardItem(soulId: string, place: string, input: BoardItemInput): BoardItem {
  const now = Date.now();
  const item: BoardItem = {
    id: nextId("brd"),
    kind: input.kind,
    title: input.title.trim().slice(0, 120),
    body: input.body.trim().slice(0, 2000),
    created_at_ms: now,
    updated_at_ms: now,
  };
  const key = boardKey(soulId, place);
  mockBoards[key] = [item, ...(mockBoards[key] ?? [])];
  return item;
}

export function mockUpdateBoardItem(soulId: string, place: string, id: string, patch: BoardItemPatch): BoardItem {
  const key = boardKey(soulId, place);
  const list = mockBoards[key] ?? [];
  const idx = list.findIndex((i) => i.id === id);
  if (idx < 0) throw new Error("board_item_not_found");
  const prev = list[idx];
  const updated: BoardItem = {
    ...prev,
    ...(patch.kind ? { kind: patch.kind } : {}),
    ...(patch.title !== undefined ? { title: patch.title.trim().slice(0, 120) } : {}),
    ...(patch.body !== undefined ? { body: patch.body.trim().slice(0, 2000) } : {}),
    updated_at_ms: Date.now(),
  };
  list[idx] = updated;
  mockBoards[key] = [...list];
  return updated;
}

export function mockDeleteBoardItem(soulId: string, place: string, id: string): void {
  const key = boardKey(soulId, place);
  mockBoards[key] = (mockBoards[key] ?? []).filter((i) => i.id !== id);
}

export function mockResetBoards(): void {
  for (const k of Object.keys(mockBoards)) delete mockBoards[k];
}
