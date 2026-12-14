import {
  mockApprovals, mockArtifacts, mockConfig, mockDelegations, mockMarketplace,
  mockMessages, mockPlugins, mockProviders, mockSessions, mockSouls, mockStatus,
  mockStreamChat, mockUpload,
} from "./mock";
import type {
  Approval, Artifact, AttachmentInfo, ChatEvent, Delegation, GlobalEvent,
  MarketplaceEntry, PluginInfo, ProviderInfo, ProviderModel, Session, SetupStatus,
  Soul, StatusResponse, UiMessage,
} from "./types";

export function isMockApi(): boolean {
  if (typeof import.meta !== "undefined" && import.meta.env?.VITE_MOCK_API === "1") return true;
  try {
    return typeof localStorage !== "undefined" && localStorage.getItem("mono_mock_api") === "1";
  } catch {
    return false;
  }
}

let csrfToken: string | null = null;
export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}
function readCsrf(): string {
  if (csrfToken) return csrfToken;
  if (typeof document !== "undefined") {
    const meta = document.querySelector<HTMLMetaElement>('meta[name="mono-csrf"]');
    if (meta?.content) return meta.content;
  }
  return "";
}

type Raw = Record<string, unknown>;
const rec = (v: unknown): Raw => (v && typeof v === "object" ? (v as Raw) : {});
const str = (v: unknown, fallback = ""): string =>
  typeof v === "string" ? v : v == null ? fallback : String(v);
const arr = <T,>(v: unknown): T[] => (Array.isArray(v) ? (v as T[]) : []);

function normSoul(r: Raw): Soul {
  return {
    id: str(r.id ?? r.soul_id),
    name: str(r.name ?? r.display_name ?? r.id ?? "Mono"),
    instructions: str(r.instructions),
    is_default: Boolean(r.is_default ?? r.isDefault ?? r.default),
    model: r.model ? str(r.model) : undefined,
    effort: r.effort ? str(r.effort) : undefined,
    timezone: r.timezone ? str(r.timezone) : undefined,
    created_at: r.created_at ? str(r.created_at) : undefined,
  };
}
function normSession(r: Raw): Session {
  return {
    place: str(r.place ?? r.id),
    soul_id: str(r.soul_id ?? r.soulId ?? r.bot_id),
    title: str(r.title ?? r.place ?? "New chat"),
    created_at: r.created_at ? str(r.created_at) : undefined,
    updated_at: r.updated_at ? str(r.updated_at) : undefined,
  };
}
function normMessage(r: Raw): UiMessage {
  const toolCalls = arr<Raw>(r.tool_calls ?? r.toolCalls).map((t) => ({
    id: str(t.id ?? t.toolCallId ?? "tool"),
    name: str(t.name ?? t.toolName ?? t.tool_name ?? "tool"),
    args: t.args,
    result: t.result,
    is_error: Boolean(t.is_error ?? t.isError),
    status: t.status ? str(t.status) : undefined,
  }));
  return {
    id: str(r.id ?? crypto.randomUUID?.() ?? "msg"),
    role: r.role === "assistant" ? "assistant" : "user",
    text: str(r.text ?? r.content ?? r.body),
    reasoning: r.reasoning ? str(r.reasoning) : undefined,
    tool_calls: toolCalls.length ? toolCalls : undefined,
    attachments: arr<Raw>(r.attachments).map((a) => normAttachment(a)),
    created_at: r.created_at ? str(r.created_at) : undefined,
  };
}
function normAttachment(r: Raw): AttachmentInfo {
  const mime = str(r.mime_type ?? r.mime);
  return {
    handle: str(r.handle ?? r.id),
    filename: str(r.filename ?? r.name ?? "file"),
    mime_type: mime,
    size_bytes: Number(r.size_bytes ?? r.sizeBytes ?? 0),
    kind: mime.startsWith("image/") || r.kind === "image" ? "image" : "file",
    url: r.url ? str(r.url) : undefined,
  };
}
function normArtifact(r: Raw): Artifact {
  const versions = arr<Raw>(r.versions).map((v) => ({
    version: Number(v.version ?? 1),
    content: str(v.content),
    created_at: v.created_at ? str(v.created_at) : undefined,
  }));
  return {
    id: str(r.id),
    title: str(r.title ?? "Artifact"),
    kind: str(r.kind ?? r.type ?? "markdown"),
    content: str(r.content),
    current_version: Number(r.current_version ?? versions.at(-1)?.version ?? 1),
    versions: versions.length ? versions : undefined,
    session_place: r.session_place ? str(r.session_place) : undefined,
    created_at: r.created_at ? str(r.created_at) : undefined,
  };
}
function normProvider(r: Raw): ProviderInfo {
  return {
    id: str(r.id),
    name: str(r.name ?? r.id),
    configured: Boolean(r.configured ?? r.has_secret ?? r.hasSecret),
    models: arr<Raw>(r.models).map((m) => ({ id: str(m.id), name: m.name ? str(m.name) : undefined })),
    docs_url: r.docs_url ? str(r.docs_url) : undefined,
  };
}
function normPlugin(r: Raw): PluginInfo {
  return {
    id: str(r.id),
    name: str(r.name ?? r.id),
    version: r.version ? str(r.version) : undefined,
    description: r.description ? str(r.description) : undefined,
    status: str(r.status ?? "stopped"),
    enabled: r.enabled == null ? true : Boolean(r.enabled),
    config_toml: r.config_toml ? str(r.config_toml) : undefined,
  };
}
function normPayloadText(v: unknown): unknown {
  if (typeof v !== "string") return v;
  try {
    return JSON.parse(v) as unknown;
  } catch {
    return v;
  }
}
function normApproval(r: Raw): Approval {
  const payload = r.payload ?? (r.canonical_payload_utf8 ? normPayloadText(str(r.canonical_payload_utf8)) : undefined);
  const humanPrompt = typeof r.human_prompt === "string" && r.human_prompt.trim() ? r.human_prompt.trim() : undefined;
  const soulName = typeof r.soul_name === "string" && r.soul_name.trim() ? r.soul_name.trim() : undefined;
  return {
    id: str(r.id ?? r.action_id),
    soul_id: r.soul_id ? str(r.soul_id) : undefined,
    soul_name: soulName,
    action: r.action ? str(r.action) : r.capability_id ? str(r.capability_id) : undefined,
    summary: r.summary ? str(r.summary) : typeof r.payload === "string" ? r.payload : undefined,
    human_prompt: humanPrompt,
    risk_tier: r.risk_tier ? str(r.risk_tier) : undefined,
    h_act: r.h_act ?? r.H_act ? str(r.h_act ?? r.H_act) : undefined,
    payload,
    status: str(r.status ?? "pending"),
    created_at: r.created_at ? str(r.created_at) : typeof r.timestamp_ms === "number" ? new Date(r.timestamp_ms).toISOString() : undefined,
  };
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const method = (init.method ?? "GET").toUpperCase();
  const headers = new Headers(init.headers);
  if (init.body && typeof init.body === "string") headers.set("Content-Type", "application/json");
  if (method !== "GET" && method !== "HEAD") {
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
  }
  const res = await fetch(path, { ...init, headers, credentials: "same-origin" });
  if (!res.ok) {
    let msg = `Request failed (${res.status})`;
    try {
      const data = (await res.json()) as Raw;
      msg = str(data.error ?? data.message, msg);
    } catch { /* keep status message */ }
    throw new Error(msg);
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

const json = (body: unknown): RequestInit => ({ headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
const post = (body?: unknown): RequestInit => (body === undefined ? { method: "POST" } : { method: "POST", ...json(body) });

/** Parse an SSE fetch response body, calling onEvent for each parsed data payload. */
export async function readSseStream(
  res: Response,
  onEvent: (data: Raw) => void,
): Promise<void> {
  const reader = res.body?.getReader();
  if (!reader) throw new Error("Streaming not supported by this response");
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.indexOf("\n\n")) >= 0) {
      const chunk = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 2);
      for (const line of chunk.split("\n")) {
        if (!line.startsWith("data:")) continue;
        const payload = line.slice(5).trim();
        if (!payload || payload === "[DONE]") continue;
        try { onEvent(JSON.parse(payload) as Raw); } catch { /* skip partial */ }
      }
    }
  }
}

function toChatEvent(r: Raw): ChatEvent | null {
  const type = str(r.type);
  if (type === "delta" || type === "draft") return { type: "delta", text: str(r.text ?? r.delta) };
  if (type === "reasoning") return { type: "reasoning", text: str(r.text) };
  if (type === "tool_call") {
    const t = rec(r.tool_call ?? r.toolCall ?? r);
    return { type: "tool_call", tool_call: { id: str(t.id ?? "tool"), name: str(t.name ?? t.tool_name ?? "tool"), args: t.args, result: t.result } };
  }
  if (type === "tool_result") {
    const t = rec(r.tool_call ?? r.toolCall ?? r);
    return { type: "tool_result", tool_call: { id: str(t.id ?? "tool"), name: str(t.name ?? t.tool_name ?? "tool"), args: t.args, result: t.result, status: t.status ? str(t.status) : "ok", is_error: Boolean(t.is_error) } };
  }
  if (type === "artifact") return { type: "artifact", artifact: normArtifact(rec(r.artifact ?? r)) };
  if (type === "error") return { type: "error", message: str(r.message ?? r.error ?? "Stream error") };
  if (type === "done") return { type: "done" };
  return null;
}

export const api = {
  isMock: isMockApi,

  async getStatus(): Promise<StatusResponse> {
    if (isMockApi()) { const s = mockStatus(); setCsrfToken(s.csrf_token); return s; }
    const s = await request<Raw>("/api/status");
    const status: StatusResponse = {
      version: str(s.version, "0.1.0"),
      csrf_token: str(s.csrf_token),
      default_soul_id: str(s.default_soul_id),
      needs_setup: Boolean(s.needs_setup),
      gateway_online: Boolean(s.gateway_online),
      pending_approvals: Number(s.pending_approvals ?? 0),
    };
    if (status.csrf_token) setCsrfToken(status.csrf_token);
    return status;
  },

  async getSetupStatus(): Promise<SetupStatus> {
    if (isMockApi()) return { needs_setup: mockStatus().needs_setup };
    return request<SetupStatus>("/api/setup/status");
  },

  async completeSetup(body: { locale?: string; theme?: string; provider_id?: string; api_key?: string }): Promise<void> {
    if (isMockApi()) { try { localStorage.removeItem("mono_mock_needs_setup"); } catch { /* noop */ } return; }
    await request("/api/setup/complete", post(body));
  },

  async listSouls(): Promise<Soul[]> {
    if (isMockApi()) return [...mockSouls];
    const r = await request<Raw | Raw[]>("/api/souls");
    return arr<Raw>(Array.isArray(r) ? r : r.souls).map(normSoul);
  },
  async createSoul(body: { name: string; instructions?: string; model?: string; effort?: string }): Promise<Soul> {
    if (isMockApi()) {
      const s: Soul = { id: body.name.toLowerCase().replace(/[^a-z0-9]+/g, "-") || "soul-x", name: body.name, instructions: body.instructions ?? "", is_default: false, model: body.model, effort: body.effort };
      mockSouls.push(s); return s;
    }
    return normSoul(rec(await request("/api/souls", post(body))));
  },
  async updateSoul(id: string, body: Partial<Soul>): Promise<Soul> {
    if (isMockApi()) {
      const s = mockSouls.find((x) => x.id === id);
      if (s) Object.assign(s, body);
      return s ?? normSoul({ id, ...body });
    }
    return normSoul(rec(await request(`/api/souls/${encodeURIComponent(id)}`, { method: "PATCH", ...json(body) })));
  },
  async deleteSoul(id: string): Promise<void> {
    if (isMockApi()) {
      const i = mockSouls.findIndex((x) => x.id === id && !x.is_default);
      if (i >= 0) mockSouls.splice(i, 1);
      return;
    }
    await request(`/api/souls/${encodeURIComponent(id)}`, { method: "DELETE" });
  },

  async listSessions(soulId: string): Promise<Session[]> {
    if (isMockApi()) return mockSessions.filter((s) => s.soul_id === soulId);
    const r = await request<Raw | Raw[]>(`/api/souls/${encodeURIComponent(soulId)}/sessions`);
    return arr<Raw>(Array.isArray(r) ? r : r.sessions).map(normSession);
  },
  async createSession(soulId: string): Promise<Session> {
    if (isMockApi()) {
      const s: Session = { place: `web:${soulId}-${Date.now()}`, soul_id: soulId, title: "New chat" };
      mockSessions.push(s); mockMessages[s.place] = []; return s;
    }
    return normSession(rec(await request(`/api/souls/${encodeURIComponent(soulId)}/sessions`, post({}))));
  },
  async renameSession(place: string, title: string): Promise<void> {
    if (isMockApi()) { const s = mockSessions.find((x) => x.place === place); if (s) s.title = title; return; }
    await request(`/api/sessions/${encodeURIComponent(place)}`, { method: "PATCH", ...json({ title }) });
  },
  async deleteSession(place: string): Promise<void> {
    if (isMockApi()) {
      const i = mockSessions.findIndex((x) => x.place === place);
      if (i >= 0) mockSessions.splice(i, 1);
      delete mockMessages[place];
      return;
    }
    await request(`/api/sessions/${encodeURIComponent(place)}`, { method: "DELETE" });
  },

  async listMessages(place: string): Promise<UiMessage[]> {
    if (isMockApi()) return [...(mockMessages[place] ?? [])];
    const r = await request<Raw | Raw[]>(`/api/sessions/${encodeURIComponent(place)}/messages`);
    return arr<Raw>(Array.isArray(r) ? r : r.messages).map(normMessage);
  },

  async *streamChat(
    place: string,
    body: { text: string; attachments?: string[]; model?: string; effort?: string },
    signal?: AbortSignal,
  ): AsyncGenerator<ChatEvent> {
    if (isMockApi()) {
      yield* mockStreamChat(body.text, signal);
      return;
    }
    const headers = new Headers({ "Content-Type": "application/json" });
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const res = await fetch(`/api/sessions/${encodeURIComponent(place)}/chat`, {
      method: "POST", headers, credentials: "same-origin",
      body: JSON.stringify(body), signal,
    });
    if (!res.ok) throw new Error(`Chat request failed (${res.status})`);
    const queue: ChatEvent[] = [];
    let failure: Error | null = null;
    let finished = false;
    void readSseStream(res, (r) => {
      const ev = toChatEvent(r);
      if (ev) queue.push(ev);
    }).then(() => { finished = true; }, (e: unknown) => { failure = e instanceof Error ? e : new Error(String(e)); finished = true; });
    for (;;) {
      while (queue.length) yield queue.shift() as ChatEvent;
      if (signal?.aborted) return;
      if (finished) break;
      await new Promise((r) => setTimeout(r, 10));
    }
    while (queue.length) yield queue.shift() as ChatEvent;
    if (failure) throw failure;
  },

  async cancelChat(place: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/sessions/${encodeURIComponent(place)}/cancel`, post({})).catch(() => undefined);
  },
  async regenerate(place: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/sessions/${encodeURIComponent(place)}/regenerate`, post({})).catch(() => undefined);
  },

  async uploadAttachment(file: File): Promise<AttachmentInfo> {
    if (isMockApi()) return mockUpload(file);
    const form = new FormData();
    form.append("file", file);
    const headers = new Headers();
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const res = await fetch("/api/attachments", { method: "POST", body: form, headers, credentials: "same-origin" });
    if (!res.ok) throw new Error(`Upload failed (${res.status})`);
    const r = rec(await res.json());
    return normAttachment(rec(r.attachment ?? r));
  },
  attachmentUrl(handle: string): string {
    return `/api/attachments/${encodeURIComponent(handle)}`;
  },

  async listArtifacts(): Promise<Artifact[]> {
    if (isMockApi()) return [...mockArtifacts];
    const r = await request<Raw | Raw[]>("/api/artifacts");
    return arr<Raw>(Array.isArray(r) ? r : r.artifacts).map(normArtifact);
  },
  async createArtifact(body: { title: string; kind: string; content: string; session_place?: string }): Promise<Artifact> {
    if (isMockApi()) {
      const a: Artifact = { id: `art-${Date.now()}`, title: body.title, kind: body.kind, content: body.content, current_version: 1, versions: [{ version: 1, content: body.content }] };
      mockArtifacts.push(a); return a;
    }
    return normArtifact(rec(await request("/api/artifacts", post(body))));
  },
  async getArtifact(id: string): Promise<Artifact> {
    if (isMockApi()) {
      const a = mockArtifacts.find((x) => x.id === id);
      if (!a) throw new Error("Artifact not found");
      return a;
    }
    const r = rec(await request<Raw>(`/api/artifacts/${encodeURIComponent(id)}`));
    return normArtifact(rec(r.artifact ?? r));
  },
  async addArtifactVersion(id: string, content: string): Promise<Artifact> {
    if (isMockApi()) {
      const a = mockArtifacts.find((x) => x.id === id);
      if (!a) throw new Error("Artifact not found");
      const v = a.current_version + 1;
      a.versions = [...(a.versions ?? []), { version: v, content }];
      a.content = content; a.current_version = v;
      return a;
    }
    return normArtifact(rec(await request(`/api/artifacts/${encodeURIComponent(id)}/versions`, post({ content }))));
  },

  async getConfigSchema(): Promise<unknown> {
    if (isMockApi()) return { type: "object" };
    return request("/api/config/schema");
  },
  async getConfig(soulId?: string): Promise<Record<string, unknown>> {
    if (isMockApi()) return { ...mockConfig };
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/config${q}`));
    return (rec(r.config).id ? rec(r.config) : r) as Record<string, unknown>;
  },
  async patchConfig(patch: Record<string, unknown>, soulId?: string): Promise<Record<string, unknown>> {
    if (isMockApi()) { Object.assign(mockConfig, patch); return { ...mockConfig }; }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/config${q}`, { method: "PATCH", ...json(patch) }));
    return rec(r.config) as Record<string, unknown>;
  },

  async listProviders(): Promise<ProviderInfo[]> {
    if (isMockApi()) return [...mockProviders];
    const r = await request<Raw | Raw[]>("/api/providers");
    return arr<Raw>(Array.isArray(r) ? r : r.providers).map(normProvider);
  },
  async setProviderSecret(id: string, apiKey: string): Promise<void> {
    if (isMockApi()) { const p = mockProviders.find((x) => x.id === id); if (p) p.configured = true; return; }
    await request(`/api/providers/${encodeURIComponent(id)}/secret`, post({ api_key: apiKey }));
  },
  async testProvider(id: string): Promise<{ ok: boolean; message?: string }> {
    if (isMockApi()) return { ok: true, message: "Connection OK (mock)" };
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}/test`, post({})));
    return { ok: Boolean(r.ok ?? r.success ?? true), message: r.message ? str(r.message) : undefined };
  },
  async listProviderModels(id: string): Promise<ProviderModel[]> {
    if (isMockApi()) return mockProviders.find((p) => p.id === id)?.models ?? [];
    const r = await request<Raw | Raw[]>(`/api/providers/${encodeURIComponent(id)}/models`);
    return arr<Raw>(Array.isArray(r) ? r : r.models).map((m) => ({ id: str(m.id), name: m.name ? str(m.name) : undefined }));
  },

  async listPlugins(): Promise<PluginInfo[]> {
    if (isMockApi()) return [...mockPlugins];
    const r = await request<Raw | Raw[]>("/api/plugins");
    return arr<Raw>(Array.isArray(r) ? r : r.plugins).map(normPlugin);
  },
  async listMarketplace(): Promise<MarketplaceEntry[]> {
    if (isMockApi()) return [...mockMarketplace];
    const r = await request<Raw | Raw[]>("/api/marketplace");
    return arr<Raw>(Array.isArray(r) ? r : r.entries ?? r.marketplace).map((e) => ({
      id: str(e.id), name: str(e.name ?? e.id), description: e.description ? str(e.description) : undefined,
      repo: e.repo ? str(e.repo) : undefined, installed: Boolean(e.installed), version: e.version ? str(e.version) : undefined,
    }));
  },
  async installPlugin(body: { id?: string; repo?: string }): Promise<void> {
    if (isMockApi()) {
      mockPlugins.push({ id: body.id ?? body.repo ?? "plugin-custom", name: body.id ?? body.repo ?? "Custom plugin", status: "stopped", enabled: true });
      return;
    }
    await request("/api/plugins/install", post(body));
  },
  async pluginAction(id: string, action: "start" | "stop" | "restart" | "enable" | "disable"): Promise<void> {
    if (isMockApi()) {
      const p = mockPlugins.find((x) => x.id === id);
      if (p) {
        if (action === "start" || action === "restart") p.status = "running";
        if (action === "stop") p.status = "stopped";
        if (action === "enable") p.enabled = true;
        if (action === "disable") p.enabled = false;
      }
      return;
    }
    await request(`/api/plugins/${encodeURIComponent(id)}/${action}`, post({}));
  },
  async *streamPairing(id: string, signal?: AbortSignal): AsyncGenerator<GlobalEvent> {
    if (isMockApi()) {
      yield { type: "pairing", qr: "mock-qr-payload", message: "Scan this code (mock)" };
      yield { type: "paired" };
      return;
    }
    const headers = new Headers();
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const res = await fetch(`/api/plugins/${encodeURIComponent(id)}/pair`, { method: "POST", headers, credentials: "same-origin", signal });
    if (!res.ok || !res.body) throw new Error(`Pairing failed (${res.status})`);
    // Reuse SSE reader by collecting through a queue.
    const queue: GlobalEvent[] = [];
    let done = false;
    void readSseStream(res, (r) => queue.push(r as GlobalEvent)).then(() => { done = true; }, () => { done = true; });
    for (;;) {
      while (queue.length) yield queue.shift() as GlobalEvent;
      if (done || signal?.aborted) break;
      await new Promise((r) => setTimeout(r, 10));
    }
    while (queue.length) yield queue.shift() as GlobalEvent;
  },

  async listApprovals(): Promise<Approval[]> {
    if (isMockApi()) return [...mockApprovals];
    const r = await request<Raw | Raw[]>("/api/approvals");
    return arr<Raw>(Array.isArray(r) ? r : r.approvals).map(normApproval);
  },
  async resolveApproval(id: string, decision: "approved" | "denied" | "approve" | "deny"): Promise<void> {
    const normalized = decision === "approve" ? "approved" : decision === "deny" ? "denied" : decision;
    if (isMockApi()) {
      const a = mockApprovals.find((x) => x.id === id);
      if (a) a.status = normalized;
      return;
    }
    await request(`/api/approvals/${encodeURIComponent(id)}/resolve`, post({ decision: normalized, status: normalized }));
  },

  async listDelegations(): Promise<Delegation[]> {
    if (isMockApi()) return [...mockDelegations];
    const r = await request<Raw | Raw[]>("/api/delegations");
    return arr<Raw>(Array.isArray(r) ? r : r.delegations).map((d) => ({
      id: str(d.id), from_soul: str(d.from_soul ?? d.from), to_soul: str(d.to_soul ?? d.to),
      status: str(d.status ?? "unknown"), result_summary: d.result_summary ? str(d.result_summary) : undefined,
      created_at: d.created_at ? str(d.created_at) : undefined,
    }));
  },

  subscribeEvents(onEvent: (ev: GlobalEvent) => void): () => void {
    if (isMockApi()) return () => undefined;
    const controller = new AbortController();
    void (async () => {
      try {
        const headers = new Headers();
        const csrf = readCsrf();
        if (csrf) headers.set("X-Mono-CSRF", csrf);
        const res = await fetch("/api/events/stream", { headers, credentials: "same-origin", signal: controller.signal });
        if (!res.ok || !res.body) return;
        await readSseStream(res, (r) => onEvent(r as GlobalEvent));
      } catch { /* stream closed */ }
    })();
    return () => controller.abort();
  },
};
