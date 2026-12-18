import type {
  Approval, Artifact, AttachmentInfo, AuthResult, AuthState, ChatEvent, ConfigSchema, CustomSkill,
  Delegation, LearnedSkill, MarketplaceEntry, ModelPreferencesMap, PluginContribution, PluginContributions, PluginInfo,
  ProviderInfo, RbacState, ScheduleJob, Session, Soul, StatusResponse, TurnPart, UiMessage, WorkspaceFileEntry,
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
    { id: "soul", label: "Soul & Brain" },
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
    { key: "soul.name", label: "Soul name", description: "Display name for this bot.", section: "soul", subsection: "Soul Identity", kind: { type: "text" }, tier: "primary", apply_mode: "live" },
    { key: "soul.timezone", label: "Timezone", description: "IANA timezone, e.g. Asia/Jakarta.", section: "soul", subsection: "Soul Identity", kind: { type: "text" }, tier: "primary", apply_mode: "live", default_value: "Asia/Jakarta" },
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

export const mockRbac: RbacState = {
  roles: ["owner", "member", "guest"],
  domains: ["chat.converse", "memory.read", "memory.write", "workspace.read", "workspace.write", "plugin-workspace", "plugin-whatsapp"],
  custom_patterns: ["notes.*"],
  matrix: {
    "chat.converse": { owner: "allow", member: "allow", guest: "fallback" },
    "memory.write": { owner: "allow", member: "deny", guest: "deny" },
    "workspace.write": { owner: "allow", member: "fallback", guest: "deny" },
  },
  actors: [
    { id: "owner", kind: "user", roles: ["owner"] },
    { id: "family", kind: "group", roles: ["member"] },
  ],
  places: [
    { id: "web:home", roles: ["owner"] },
    { id: "telegram:family", roles: ["member"] },
  ],
};

const contrib = (id: string, plugin_id: string, title: string, entry?: string): PluginContribution =>
  ({ id, plugin_id, title, entry });

/** Server-exact grouped shape (`GET /api/plugins/contributions`). The mock
 * client flattens this through the same `flattenContributions` used live,
 * so frontend tests exercise the real contract instead of a flat fiction. */
export const mockContributionsGrouped = {
  contributions: [
    {
      plugin_id: "plugin-workspace",
      plugin_name: "Workspace",
      sidebar_views: [{ id: "ws-explorer", title: "Workspace Explorer", entry: "explorer.html" }],
      right_panels: [{ id: "ws-preview", title: "Workspace Preview", entry: "preview.html" }],
      status_bar: [{ id: "ws-status", title: "Workspace · 3 files" }],
      settings_sections: [{ id: "ws-settings", title: "Workspace storage", entry: "settings.html" }],
      commands: [{ id: "ws-search", title: "Workspace: Search files", entry: "search-files" }],
    },
  ],
};

export const mockContributions: PluginContributions = {
  sidebar_views: [contrib("ws-explorer", "plugin-workspace", "Workspace Explorer", "explorer.html")],
  right_panels: [contrib("ws-preview", "plugin-workspace", "Workspace Preview", "preview.html")],
  status_bar: [contrib("ws-status", "plugin-workspace", "Workspace · 3 files")],
  settings_sections: [contrib("ws-settings", "plugin-workspace", "Workspace storage", "settings.html")],
  commands: [contrib("ws-search", "plugin-workspace", "Workspace: Search files", "search-files")],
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
  by_model: [{ model: "meta/muse-ember-1.1:free", tokens: 128400, cost_usd: 0 }],
};

export const mockPeople: Record<string, unknown>[] = [
  { id: "person-owner", name: "Owner", places: ["web:home", "telegram:dm"], linked: true },
  { id: "person-family", name: "Family (Telegram)", places: ["telegram:family"], linked: false },
];

export const mockPromises: Record<string, unknown>[] = [
  { id: "pr-1", text: "Send the project summary by Friday", status: "open", soul_id: "soul" },
];

export const mockJobs: ScheduleJob[] = [];

export const mockActivity: Record<string, unknown>[] = [
  { id: "ev-1", type: "chat.completed", summary: "Mono answered in Welcome", created_at: "2026-12-14T09:05:00Z" },
  { id: "ev-2", type: "approval.decided", summary: "workspace.write approved (R2)", created_at: "2026-12-14T09:06:00Z" },
];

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
  { id: "soul", name: "Mono", instructions: "You are Mono, the default soul.", is_default: true, model: "meta/muse-ember-1.1:free", effort: "medium", memory_events: 128, memory_facts: 42, memory_embeddings: 128 },
  { id: "sushi", name: "Sushi", instructions: "Thoughtful food companion.", is_default: false, memory_events: 16, memory_facts: 5, memory_embeddings: 16 },
];

export const mockSessions: Session[] = [
  { place: "cli:terminal", soul_id: "soul", title: "Welcome", last_activity_ms: 1700000002000 },
  { place: "web:sushi-1", soul_id: "sushi", title: "Dinner ideas", last_activity_ms: 1700000001000 },
];

export const mockMessages: Record<string, UiMessage[]> = {
  "cli:terminal": [
    { id: "m1", role: "user", text: "Hello Mono" },
    { id: "m2", role: "assistant", text: "Hello. How can I help today?", reasoning: "Greet the operator warmly." },
  ],
  "web:sushi-1": [{ id: "m3", role: "assistant", text: "Shall we plan dinner?" }],
};

export const mockProviders: ProviderInfo[] = [
  "OpenRouter", "OpenAI", "Anthropic", "Google Gemini", "Groq", "Mistral", "Cohere",
  "Together AI", "Fireworks AI", "DeepSeek", "xAI", "Perplexity", "Azure OpenAI",
  "AWS Bedrock", "Vertex AI", "Ollama", "LM Studio", "Hugging Face", "Replicate",
  "SiliconFlow", "Novita AI", "Cloudflare Workers AI", "GitHub Models", "NVIDIA NIM",
  "Voyage AI", "Modal",
].map((name, i) => ({
  id: name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
  name,
  configured: i === 0,
  enabled: i === 0,
  current: i === 0,
  current_model: i === 0 ? "meta/muse-ember-1.1:free" : undefined,
  models: [
    { id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1 (free)", supports_reasoning: true, supported_efforts: ["minimal", "low", "medium", "high"], enabled_in_selector: true },
    { id: "default", name: "Default", supports_reasoning: false, enabled_in_selector: true },
  ],
}));

export const mockModelPreferences: ModelPreferencesMap = {};

export const mockPlugins: PluginInfo[] = [
  {
    id: "plugin-workspace",
    name: "Workspace",
    status: "running",
    enabled: true,
    version: "0.1.0",
    assistant_scope: "all_assistants",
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
  { id: "mono-mcp-bridge", name: "MCP Bridge", description: "MCP client bridge", repo: "AMQStudio/mono-mcp-bridge" },
];

export const mockApprovals: Approval[] = [
  {
    id: "ap-1",
    soul_id: "soul",
    soul_name: "Mono",
    action: "workspace.write",
    summary: "Write notes.md",
    human_prompt: "May I write the project summary to notes.md?",
    risk_tier: "R2",
    h_act: "H_act:workspace.write:notes.md",
    payload: { path: "notes.md", content: "# Project summary\n\nMonoHarness approvals are now human-first." },
    status: "pending",
    created_at: "2026-12-14T09:00:00Z",
  },
];

export const mockDelegations: Delegation[] = [
  { id: "d1", from_soul: "Mono", to_soul: "Sushi", status: "completed", result_summary: "Suggested three dinner ideas.", created_at: "2026-12-14T09:00:00Z" },
];

export const mockCustomSkills: CustomSkill[] = [];
export const mockPluginSkills: CustomSkill[] = [];
export const mockLearnedSkills: LearnedSkill[] = [];

export const mockArtifacts: Artifact[] = [
  {
    id: "art-1",
    title: "Welcome page",
    kind: "html",
    content: "<!doctype html><html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello</h1><p>Artifact preview</p></body></html>",
    current_version: 1,
    versions: [{ version: 1, content: "<!doctype html><html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello</h1><p>Artifact preview</p></body></html>" }],
    pinned: true,
    origin: "manual",
    updated_at_ms: 1700000002000,
  },
];

export const mockWorkspaceFiles: { entry: WorkspaceFileEntry; contentBase64?: string }[] = [
  { entry: { name: "docs", path: "docs", kind: "dir", modified_ms: 1700000000000 } },
  {
    entry: { name: "notes.md", path: "notes.md", kind: "file", size_bytes: 28, modified_ms: 1700000001000, mime: "text/markdown" },
    contentBase64: typeof btoa === "function" ? btoa("# Workspace notes\n\nReady.\n") : "",
  },
  {
    entry: { name: "readme.txt", path: "docs/readme.txt", kind: "file", size_bytes: 18, modified_ms: 1700000002000, mime: "text/plain" },
    contentBase64: typeof btoa === "function" ? btoa("Docs folder file.\n") : "",
  },
];

export const mockConfig: Record<string, unknown> = {
  theme: "system", locale: "auto", model: "meta/muse-ember-1.1:free", effort: "medium",
  timezone: "Asia/Jakarta",
  valve: {
    mode: "partial", pending_approval: false, chain_brake: false,
    quiet_hours: false, quiet_hours_start: "22:00", quiet_hours_end: "07:00",
    max_chain_wakes: 8, guest_access: true, cedar_abac: true, line2_scope: true,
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
