import { humanizePluginName } from "../kit/PluginIcon";
import { trimSlashes } from "../lib/utils";
import {
  mockActivity, mockApprovals, mockArtifacts, mockAuthState, mockConfig, mockConfigSchema,
  mockContributionsGrouped, mockCustomSkills, mockDelegations, mockDoctor, mockHiddenPluginUi, mockJobs, mockLearnedSkills, mockLogin, mockLogout, mockMarketplace, mockPluginSkills,
  mockMessages, mockModels, mockPeople, mockPlugins, mockPolicy, mockPromises, mockProviders, mockRbac, mockUsage,
  mockSessions, mockSouls, mockStatus, mockStreamChat, mockUpload, mockWorkspaceFiles,
  mockRegister as mockRegisterAuth,
} from "./mock";
import type {
  ActiveTurn, Approval, ApprovalResolution, Artifact, ArtifactPreviewInfo, AttachmentInfo, AuthResult, AuthState, ChatEvent, ConfigSchema, CustomSkill,
  Delegation, GlobalEvent, LearnedSkill, MarketplaceEntry, McpServerInfo, PluginConfigField, PluginContributions, PluginInfo,
  AliasModel, CustomProviderSpec, ProviderInfo, ProviderPreset, RbacState, ResetMode, ScheduleJob, Session, SetupStatus, SkillsState,
  ParkReason, Soul, StatusResponse, TurnActivity, TurnEnvelope, TurnPart, TurnStatus, TurnQuestionItem, UiMessage, WorkspaceFileEntry,
} from "./types";
import { expandDottedPatch, flattenContributions } from "./types";
import {
  arr, buildWorkspaceFileUrl, isMockApi, json, post, prefixApiUrl, readCsrf, readSseStream, rec, setCsrfToken, str,
  ApiRequestError, type Raw,
} from "./http";
import {
  isInternalExpectationFragment, normAliasModel, normApproval, normArtifact, normAttachment, normBundleFiles, normMessage,
  normPlugin, normPluginConfigSchema, normProvider, normQuestionItem, normScheduleJob, normSession, normSoul, normTurnPart,
  TURN_STATUSES,
} from "./normalize";

export { expandDottedPatch, flattenContributions };
export { ApiRequestError, buildWorkspaceFileUrl, getMonoApiBasePrefix, isMockApi, readSseStream, setCsrfToken, setMonoApiBasePrefix } from "./http";
export { isInternalExpectationFragment, normArtifact, normProvider } from "./normalize";

async function request<T>(path: string, init: RequestInit = {}, _retriedCsrf = false): Promise<T> {
  const method = (init.method ?? "GET").toUpperCase();
  const headers = new Headers(init.headers);
  if (init.body && typeof init.body === "string") headers.set("Content-Type", "application/json");
  if (method !== "GET" && method !== "HEAD") {
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
  }
  const res = await fetch(prefixApiUrl(path), { ...init, headers, credentials: "same-origin" });
  const contentType = res.headers?.get?.("content-type")?.toLowerCase() ?? "";
  if (res.status === 204) {
    if (!res.ok) throw new ApiRequestError(`Request failed (${res.status})`, res.status);
    return undefined as T;
  }
  if (typeof res.text !== "function") {
    if (!res.ok) {
      let msg = `Request failed (${res.status})`;
      let code: string | undefined;
      try {
        const data = (await res.json()) as Raw;
        msg = str(data.error ?? data.message, msg);
        if (typeof data.code === "string" && data.code) code = data.code;
      } catch { /* keep status message */ }
      throw new ApiRequestError(msg, res.status, code);
    }
    return (await res.json()) as T;
  }
  const rawText = await res.text();
  const trimmed = rawText.trim();
  const parseJsonSafe = (): unknown => {
    if (!trimmed) return undefined;
    try {
      return JSON.parse(trimmed) as unknown;
    } catch {
      return null;
    }
  };
  if (!res.ok) {
    let msg = `Request failed (${res.status})`;
    let code: string | undefined;
    const parsed = parseJsonSafe();
    if (parsed && typeof parsed === "object") {
      const data = parsed as Raw;
      msg = str(data.error ?? data.message, msg);
      if (typeof data.code === "string" && data.code) code = data.code;
    } else if (trimmed && !trimmed.startsWith("<")) {
      msg = `${msg}: ${trimmed.slice(0, 160)}`;
    }
    if (
      res.status === 403 &&
      !_retriedCsrf &&
      method !== "GET" &&
      method !== "HEAD" &&
      path !== "/api/status" &&
      (code === "invalid_csrf" || /csrf/i.test(msg))
    ) {
      await api.getStatus().catch(() => undefined);
      return request<T>(path, init, true);
    }
    throw new ApiRequestError(msg, res.status, code);
  }
  if (!trimmed) return {} as T;
  if (!contentType.includes("json") && trimmed.startsWith("<")) {
    throw new Error(`Unexpected non-JSON response (${res.status})`);
  }
  const parsed = parseJsonSafe();
  if (parsed === null) {
    throw new Error(`Unexpected non-JSON response (${res.status})`);
  }
  return parsed as T;
}

/** Accepts only v2 turn envelopes; anything else on a turn stream is ignored. */
export function parseEnvelope(r: Raw): ChatEvent | null {
  if (r.v !== 2 || typeof r.seq !== "number" || !r.ev || typeof r.ev !== "object") return null;
  const ev = r.ev as Raw;
  if (typeof ev.type !== "string") return null;
  if (ev.type === "part.upsert") {
    const part = normTurnPart(rec(ev.part));
    return part ? ({ ...(r as unknown as TurnEnvelope), ev: { type: "part.upsert", part } }) : null;
  }
  if (ev.type === "resync") {
    const parts = arr<Raw>(ev.parts).map(normTurnPart).filter((p): p is TurnPart => p !== null);
    return { ...(r as unknown as TurnEnvelope), ev: { ...(ev as unknown as Extract<TurnEnvelope["ev"], { type: "resync" }>), parts } };
  }
  return r as unknown as TurnEnvelope;
}

async function* consumeChatSse(res: Response, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
  const queue: ChatEvent[] = [];
  let failure: Error | null = null;
  let finished = false;
  void readSseStream(res, (r) => {
    const ev = parseEnvelope(r);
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

  async getAuthState(): Promise<AuthState> {
    if (isMockApi()) return mockAuthState();
    const r = rec(await request<Raw>("/api/auth/state"));
    return {
      registered: Boolean(r.registered),
      authenticated: Boolean(r.authenticated),
      username: r.username ? str(r.username) : undefined,
      needs_setup: r.needs_setup == null ? undefined : Boolean(r.needs_setup),
    };
  },
  async register(username: string, password: string): Promise<AuthResult> {
    if (isMockApi()) return mockRegisterAuth(username, password);
    const r = rec(await request<Raw>("/api/auth/register", post({ username, password })));
    return { ok: Boolean(r.ok ?? true), username: r.username ? str(r.username) : username, needs_setup: r.needs_setup == null ? undefined : Boolean(r.needs_setup), message: r.message ? str(r.message) : undefined };
  },
  async login(username: string, password: string): Promise<AuthResult> {
    if (isMockApi()) return mockLogin(username, password);
    const r = rec(await request<Raw>("/api/auth/login", post({ username, password })));
    return { ok: Boolean(r.ok ?? true), username: r.username ? str(r.username) : username, needs_setup: r.needs_setup == null ? undefined : Boolean(r.needs_setup), message: r.message ? str(r.message) : undefined };
  },
  async logout(): Promise<void> {
    if (isMockApi()) { mockLogout(); return; }
    await request("/api/auth/logout", post({})).catch(() => undefined);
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
  async createSoul(body: { name: string; instructions?: string; bio?: string; avatar_url?: string; model?: string; effort?: string; timezone?: string }): Promise<Soul> {
    if (isMockApi()) {
      const s: Soul = { id: body.name.toLowerCase().replace(/[^a-z0-9]+/g, "-") || "soul-x", name: body.name, instructions: body.instructions ?? "", bio: body.bio, avatar_url: body.avatar_url, is_default: false, model: body.model, effort: body.effort, timezone: body.timezone, epoch: 1 };
      mockSouls.push(s); return s;
    }
    // Canonical gateway shape: display_name at top level, profile fields in
    // the allowlisted config_patch sections (the server also normalizes
    // flat aliases defensively for other clients).
    const soulPatch: Record<string, unknown> = {};
    if (body.instructions != null) soulPatch.instructions = body.instructions;
    if (body.timezone?.trim()) soulPatch.timezone = body.timezone;
    const modelPatch: Record<string, unknown> = {};
    if (body.model?.trim()) modelPatch.alias = body.model;
    if (body.effort?.trim()) modelPatch.reasoning_effort = body.effort;
    const patchBody: Record<string, unknown> = { name: body.name, display_name: body.name };
    if (body.bio != null) patchBody.bio = body.bio;
    if (body.avatar_url != null) patchBody.avatar_url = body.avatar_url;
    if (Object.keys(soulPatch).length) patchBody.config_patch = { soul: soulPatch };
    if (Object.keys(modelPatch).length) patchBody.config_patch = { ...(rec(patchBody.config_patch)), model: modelPatch };
    return normSoul(rec(await request("/api/souls", post(patchBody))));
  },
  async updateSoul(id: string, body: Partial<Soul>): Promise<Soul> {
    if (isMockApi()) {
      const s = mockSouls.find((x) => x.id === id);
      if (s) Object.assign(s, body, { epoch: (s.epoch ?? 1) + 1 });
      return s ?? normSoul({ id, ...body });
    }
    // Canonical shape + optimistic-concurrency token when known. The server
    // injects/refreshes the epoch defensively, so a stale or missing token
    // still edits successfully instead of erroring.
    const patchBody: Record<string, unknown> = { ...body };
    if (body.name) patchBody.display_name = body.name;
    const soulPatch: Record<string, unknown> = {};
    if (body.instructions != null) soulPatch.instructions = body.instructions;
    if (body.timezone?.trim()) soulPatch.timezone = body.timezone;
    const modelPatch: Record<string, unknown> = {};
    if (body.model?.trim()) modelPatch.alias = body.model;
    if (body.effort?.trim()) modelPatch.reasoning_effort = body.effort;
    if (Object.keys(soulPatch).length) patchBody.config_patch = { soul: soulPatch };
    if (Object.keys(modelPatch).length) patchBody.config_patch = { ...(rec(patchBody.config_patch)), model: modelPatch };
    if (body.epoch != null) patchBody.expected_epoch = body.epoch;
    return normSoul(rec(await request(`/api/souls/${encodeURIComponent(id)}`, { method: "PATCH", ...json(patchBody) })));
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
  async renameSession(place: string, title: string, soulId?: string): Promise<void> {
    if (isMockApi()) {
      const s = mockSessions.find((x) => x.place === place && (!soulId || x.soul_id === soulId));
      if (s) s.title = title;
      return;
    }
    await request(`/api/sessions/${encodeURIComponent(place)}`, {
      method: "PATCH",
      ...json(soulId ? { title, soul_id: soulId } : { title }),
    });
  },
  async deleteSession(place: string, options?: { deleteFiles?: boolean }): Promise<void> {
    if (isMockApi()) {
      const i = mockSessions.findIndex((x) => x.place === place);
      if (i >= 0) mockSessions.splice(i, 1);
      delete mockMessages[place];
      return;
    }
    const q = options?.deleteFiles ? "?delete_files=1" : "";
    const init: RequestInit = options?.deleteFiles
      ? { method: "DELETE", ...json({ delete_files: true }) }
      : { method: "DELETE" };
    await request(`/api/sessions/${encodeURIComponent(place)}${q}`, init);
  },
  async forkSession(
    place: string,
    options?: { up_to_message_id?: string; title?: string; soul_id?: string },
  ): Promise<Session> {
    if (isMockApi()) {
      const src = mockSessions.find((x) => x.place === place);
      const soulId = options?.soul_id || src?.soul_id || "soul";
      const forkedPlace = `web:${soulId}-fork-${Date.now()}`;
      const forkedTitle = options?.title || `${src?.title || "Chat"} (fork)`;
      const forked: Session = {
        place: forkedPlace,
        soul_id: soulId,
        title: forkedTitle,
        last_activity_ms: Date.now(),
      };
      mockSessions.push(forked);
      const srcMsgs = mockMessages[place] ?? [];
      const idx = options?.up_to_message_id
        ? srcMsgs.findIndex((m) => m.id === options.up_to_message_id)
        : -1;
      mockMessages[forkedPlace] = (idx >= 0 ? srcMsgs.slice(0, idx + 1) : srcMsgs).map((m) => ({ ...m }));
      return forked;
    }
    const r = rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/fork`, post(options ?? {})));
    return normSession(rec(r.session ?? r));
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
    const sendChatFetch = async () => {
      const headers = new Headers({ "Content-Type": "application/json" });
      const csrf = readCsrf();
      if (csrf) headers.set("X-Mono-CSRF", csrf);
      return fetch(prefixApiUrl(`/api/sessions/${encodeURIComponent(place)}/chat`), {
        method: "POST", headers, credentials: "same-origin",
        body: JSON.stringify(body), signal,
      });
    };
    let res = await sendChatFetch();
    if (!res.ok && res.status === 403) {
      const errPeek = await res.clone().text().catch(() => "");
      if (/csrf/i.test(errPeek)) {
        await api.getStatus().catch(() => undefined);
        res = await sendChatFetch();
      }
    }
    if (!res.ok) {
      const bodyText = await res.text().catch(() => "");
      const detail = bodyText.trim() ? ` ${bodyText.trim().slice(0, 600)}` : "";
      throw new Error(`Chat request failed (${res.status})${detail}`);
    }
    yield* consumeChatSse(res, signal);
  },

  async getActiveTurns(): Promise<ActiveTurn[]> {
    if (isMockApi()) return [];
    const r = rec(await request<Raw>("/api/turns/active"));
    return arr<Raw>(r.turns).map((t) => ({
      turn_id: str(t.turn_id),
      soul_id: str(t.soul_id),
      place: str(t.place),
      started_at_ms: Number(t.started_at_ms ?? 0),
      status: TURN_STATUSES.has(str(t.status)) ? (str(t.status) as TurnStatus) : "running",
      ...(t.reason ? { reason: str(t.reason) as ParkReason } : {}),
      ...(t.activity && typeof t.activity === "object" ? { activity: t.activity as TurnActivity } : {}),
      ...(typeof t.finished_at_ms === "number" ? { finished_at_ms: t.finished_at_ms } : {}),
      is_tombstone: Boolean(t.is_tombstone),
    }));
  },

  /** Attaches to a turn; `after` is the last durable `seq` the client holds (cursor resume). */
  async *streamTurn(turnId: string, signal?: AbortSignal, after?: number): AsyncGenerator<ChatEvent> {
    if (isMockApi()) return;
    const headers = new Headers();
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const cursor = after && after > 0 ? `?after=${after}` : "";
    const res = await fetch(prefixApiUrl(`/api/turns/${encodeURIComponent(turnId)}/stream${cursor}`), {
      headers, credentials: "same-origin", signal,
    });
    if (!res.ok) throw new Error(`Turn stream failed (${res.status})`);
    yield* consumeChatSse(res, signal);
  },

  async cancelChat(place: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/sessions/${encodeURIComponent(place)}/cancel`, post({})).catch(() => undefined);
  },
  /** Records the user's A/B answer preference (learning signal shared
   * with the control plane's telemetry). Throws on persistence failure
   * so the UI can revert its optimistic mark. */
  async submitFeedback(body: {
    choice: "a" | "b";
    turn_id?: string;
    message_id?: string;
    soul_id?: string;
    model?: string;
    provider?: string;
    comment?: string;
  }): Promise<{ ok: boolean; choice: string }> {
    if (isMockApi()) return { ok: true, choice: body.choice };
    return request("/api/turns/feedback", post(body));
  },

  async uploadAttachment(file: File): Promise<AttachmentInfo> {
    if (isMockApi()) return mockUpload(file);
    const form = new FormData();
    form.append("file", file);
    const headers = new Headers();
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const res = await fetch(prefixApiUrl("/api/attachments"), { method: "POST", body: form, headers, credentials: "same-origin" });
    if (!res.ok) throw new Error(`Upload failed (${res.status})`);
    const r = rec(await res.json());
    return normAttachment(rec(r.attachment ?? r));
  },
  attachmentUrl(handle: string): string {
    return prefixApiUrl(`/api/attachments/${encodeURIComponent(handle)}`);
  },

  async listArtifactsState(): Promise<{ artifacts: Artifact[]; workspacePluginEnabled: boolean }> {
    if (isMockApi()) return { artifacts: [...mockArtifacts], workspacePluginEnabled: true };
    const r = await request<Raw | Raw[]>("/api/artifacts");
    const artifacts = arr<Raw>(Array.isArray(r) ? r : r.artifacts).map(normArtifact);
    const workspacePluginEnabled = Array.isArray(r)
      ? true
      : r.workspace_plugin_enabled === undefined
        ? true
        : Boolean(r.workspace_plugin_enabled);
    return { artifacts, workspacePluginEnabled };
  },
  async listArtifacts(): Promise<Artifact[]> {
    return (await this.listArtifactsState()).artifacts;
  },
  async createArtifact(body: { title: string; kind: string; content: string; session_place?: string; pinned?: boolean; origin?: "auto" | "manual" | "saved" }): Promise<Artifact> {
    if (isMockApi()) {
      const now = Date.now();
      const a: Artifact = {
        id: `art-${now}`,
        title: body.title,
        kind: body.kind,
        content: body.content,
        current_version: 1,
        versions: [{ version: 1, content: body.content }],
        pinned: Boolean(body.pinned),
        origin: body.origin ?? "manual",
        updated_at: new Date(now).toISOString(),
        updated_at_ms: now,
      };
      mockArtifacts.push(a);
      return a;
    }
    return normArtifact(rec(await request("/api/artifacts", post(body))));
  },
  async patchArtifact(id: string, patch: { title?: string; pinned?: boolean; origin?: "auto" | "manual" | "saved" }): Promise<Artifact> {
    if (isMockApi()) {
      const a = mockArtifacts.find((x) => x.id === id);
      if (!a) throw new Error("Artifact not found");
      if (patch.title !== undefined) a.title = patch.title;
      if (patch.pinned !== undefined) a.pinned = patch.pinned;
      if (patch.origin !== undefined) a.origin = patch.origin;
      const now = Date.now();
      a.updated_at_ms = now;
      a.updated_at = new Date(now).toISOString();
      return { ...a };
    }
    const r = rec(await request<Raw>(`/api/artifacts/${encodeURIComponent(id)}`, { method: "PATCH", ...json(patch) }));
    return normArtifact(rec(r.artifact ?? r));
  },
  async updateArtifact(
    id: string,
    patch: { title?: string; content?: string; kind?: string; pinned?: boolean; origin?: "auto" | "manual" | "saved" },
  ): Promise<Artifact> {
    if (isMockApi()) {
      const a = mockArtifacts.find((x) => x.id === id);
      if (!a) throw new Error("Artifact not found");
      if (patch.title !== undefined) a.title = patch.title;
      if (patch.kind !== undefined) a.kind = patch.kind;
      if (patch.pinned !== undefined) a.pinned = patch.pinned;
      if (patch.origin !== undefined) a.origin = patch.origin;
      if (patch.content !== undefined) {
        const v = a.current_version + 1;
        a.versions = [...(a.versions ?? []), { version: v, content: patch.content }];
        a.content = patch.content;
        a.current_version = v;
      }
      const now = Date.now();
      a.updated_at_ms = now;
      a.updated_at = new Date(now).toISOString();
      return { ...a };
    }
    const r = rec(await request<Raw>(`/api/artifacts/${encodeURIComponent(id)}`, { method: "PUT", ...json(patch) }));
    return normArtifact(rec(r.artifact ?? r));
  },
  async deleteArtifact(id: string): Promise<void> {
    if (isMockApi()) {
      const i = mockArtifacts.findIndex((x) => x.id === id);
      if (i >= 0) mockArtifacts.splice(i, 1);
      return;
    }
    await request(`/api/artifacts/${encodeURIComponent(id)}`, { method: "DELETE" });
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

  async getConfigSchema(): Promise<ConfigSchema> {
    if (isMockApi()) return mockConfigSchema;
    const r = rec(await request<Raw>("/api/config/schema"));
    const settings = arr<Raw>(r.settings).map((s) => ({
      key: str(s.key), label: str(s.label ?? s.key), description: str(s.description ?? ""),
      section: str(s.section, "runtime"), subsection: str(s.subsection, "General"),
      kind: (s.kind ?? "text") as ConfigSchema["settings"][number]["kind"],
      tier: str(s.tier, "advanced"), apply_mode: str(s.apply_mode, "restart_required"),
      default_value: s.default_value, optional: Boolean(s.optional),
      managed_by_view: s.managed_by_view ? str(s.managed_by_view) : undefined,
      security_sensitive: Boolean(s.security_sensitive),
    }));
    return {
      version: r.version ? Number(r.version) : undefined,
      sections: arr<Raw>(r.sections).map((s) => ({ id: str(s.id), label: str(s.label ?? s.id), description: s.description ? str(s.description) : undefined })),
      settings,
      exclusions: arr<Raw>(r.exclusions).map((s) => ({ key: str(s.key), reason: str(s.reason) })),
    };
  },

  async getRbac(): Promise<RbacState> {
    if (isMockApi()) return mockRbac;
    const r = rec(await request<Raw>("/api/rbac"));
    const rb = rec(r.rbac ?? r);
    return {
      roles: arr<string>(rb.roles).length ? arr<string>(rb.roles) : ["owner", "member", "guest"],
      domains: arr<string>(rb.domains),
      custom_patterns: arr<string>(rb.custom_patterns),
      matrix: rec(rb.matrix) as RbacState["matrix"],
      actors: arr<Raw>(rb.actors).map((a) => ({ id: str(a.id), kind: a.kind ? str(a.kind) : undefined, roles: arr<string>(a.roles) })),
      places: arr<Raw>(rb.places).map((p) => ({ id: str(p.id), roles: arr<string>(p.roles) })),
    };
  },
  async patchRbac(patch: Partial<RbacState>): Promise<RbacState> {
    if (isMockApi()) {
      if (patch.matrix) mockRbac.matrix = { ...mockRbac.matrix, ...patch.matrix };
      if (patch.custom_patterns) mockRbac.custom_patterns = patch.custom_patterns;
      if (patch.actors) mockRbac.actors = patch.actors;
      if (patch.places) mockRbac.places = patch.places;
      return mockRbac;
    }
    const r = rec(await request<Raw>("/api/rbac", { method: "PATCH", ...json(patch) }));
    return rec(r.rbac ?? r) as unknown as RbacState;
  },

  async resetSoul(id: string, mode: ResetMode): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/souls/${encodeURIComponent(id)}/reset`, post({ mode }));
  },

  async removePlugin(id: string): Promise<void> {
    if (isMockApi()) {
      const i = mockPlugins.findIndex((p) => p.id === id);
      if (i >= 0) mockPlugins.splice(i, 1);
      return;
    }
    await request(`/api/plugins/${encodeURIComponent(id)}`, { method: "DELETE" });
  },

  async getDoctor(): Promise<Record<string, unknown>> {
    if (isMockApi()) return mockDoctor;
    return rec(await request<Raw>("/api/doctor"));
  },
  async getUsage(): Promise<Record<string, unknown>> {
    if (isMockApi()) return mockUsage;
    return rec(await request<Raw>("/api/usage"));
  },
  async getPeople(): Promise<Record<string, unknown>[]> {
    if (isMockApi()) return mockPeople;
    const r = await request<Raw | Raw[]>("/api/people");
    if (Array.isArray(r)) return r as Record<string, unknown>[];
    if (Array.isArray(r.people)) return r.people as Record<string, unknown>[];
    const activeLinks = arr<Raw>(r.active_links);
    return arr<Raw>(r.configured_persons).map((p) => {
      const actorId = str(p.actor_id ?? p.id);
      const accounts = arr<Raw>(p.accounts);
      const linkedFromActive = activeLinks.filter(
        (l) => str(l.from_actor) === actorId || str(l.to_actor) === actorId,
      );
      const places = [
        ...accounts.map((a) => `${str(a.body_id)}:${str(a.account_id)}`.replace(/^:|:$/g, "")).filter(Boolean),
        ...linkedFromActive.map((l) => `${str(l.body_id)}:${str(l.account_id)}`.replace(/^:|:$/g, "")).filter(Boolean),
      ];
      return {
        ...p,
        id: actorId,
        name: str(p.name, actorId),
        places: Array.from(new Set(places)),
        linked: accounts.length > 0 || linkedFromActive.length > 0,
      };
    });
  },
  async getPromises(): Promise<Record<string, unknown>[]> {
    if (isMockApi()) return mockPromises.filter((p) => !isInternalExpectationFragment(p));
    const r = await request<Raw | Raw[]>("/api/promises");
    const items = arr<Raw>(Array.isArray(r) ? r : r.promises) as Record<string, unknown>[];
    return items.filter((p) => !isInternalExpectationFragment(p));
  },
  async listJobs(soulId?: string): Promise<ScheduleJob[]> {
    if (isMockApi()) {
      return soulId ? mockJobs.filter((j) => !j.soul_id || j.soul_id === soulId) : [...mockJobs];
    }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    try {
      const r = await request<Raw | Raw[]>(`/api/jobs${q}`);
      return arr<Raw>(Array.isArray(r) ? r : r.jobs ?? r.schedules ?? r.items).map(normScheduleJob);
    } catch {
      const r = await request<Raw | Raw[]>(`/api/schedules${q}`).catch(() => []);
      return arr<Raw>(Array.isArray(r) ? r : r.schedules ?? r.jobs ?? r.items).map(normScheduleJob);
    }
  },
  async getActivity(): Promise<Record<string, unknown>[]> {
    if (isMockApi()) return mockActivity;
    const r = await request<Raw | Raw[]>("/api/activity");
    return arr<Raw>(Array.isArray(r) ? r : r.activity ?? r.items) as Record<string, unknown>[];
  },
  async queryEvents(q?: { trace?: string; limit?: number }): Promise<Record<string, unknown>[]> {
    if (isMockApi()) return mockActivity;
    const params = new URLSearchParams();
    if (q?.trace) params.set("trace", q.trace);
    if (q?.limit) params.set("limit", String(q.limit));
    const r = await request<Raw | Raw[]>(`/api/events/query${params.size ? `?${params.toString()}` : ""}`);
    return arr<Raw>(Array.isArray(r) ? r : r.events ?? r.items) as Record<string, unknown>[];
  },
  async explainEvent(id: string): Promise<Record<string, unknown>> {
    if (isMockApi()) return { id, summary: "Mock trace explanation.", events: mockActivity };
    return rec(await request<Raw>(`/api/events/${encodeURIComponent(id)}/explain`));
  },
  async getPolicy(): Promise<Record<string, unknown>> {
    if (isMockApi()) return mockPolicy;
    return rec(await request<Raw>("/api/policy"));
  },
  async checkUpdates(): Promise<Record<string, unknown>> {
    if (isMockApi()) return { ok: true, updates_available: 0, checked_at: new Date().toISOString() };
    return rec(await request<Raw>("/api/update/check"));
  },

  async listPluginContributions(all = false): Promise<PluginContributions> {
    if (isMockApi()) return flattenContributions(mockContributionsGrouped as unknown as Raw);
    // Server returns grouped per-plugin rows; flattenContributions stamps
    // plugin_id/plugin_name per item (the flat read was the live bug).
    const path = all ? "/api/plugins/contributions?visibility=all" : "/api/plugins/contributions";
    return flattenContributions(rec(await request<Raw>(path)));
  },
  async getPluginUiVisibility(): Promise<string[]> {
    if (isMockApi()) return [...mockHiddenPluginUi];
    const r = rec(await request<Raw>("/api/plugins/ui-visibility"));
    return arr<string>(r.hidden);
  },
  async setPluginUiVisibility(hidden: string[]): Promise<string[]> {
    if (isMockApi()) {
      mockHiddenPluginUi.length = 0;
      mockHiddenPluginUi.push(...hidden);
      return [...mockHiddenPluginUi];
    }
    const r = rec(await request<Raw>("/api/plugins/ui-visibility", { method: "PUT", ...json({ hidden }) }));
    return arr<string>(r.hidden);
  },
  async pluginUiInvoke(pluginId: string, capability: string, payload: unknown, soulId?: string): Promise<unknown> {
    if (isMockApi()) return { ok: true, capability, payload };
    return request(
      `/api/plugins/${encodeURIComponent(pluginId)}/ui/invoke`,
      post({ capability, payload, ...(soulId ? { soul_id: soulId } : {}) }),
    );
  },
  async workspaceInvoke(capability: string, payload: unknown, soulId?: string, pluginId = "workspace"): Promise<Raw> {
    const candidates = pluginId === "workspace" ? ["workspace", "plugin-workspace"] : [pluginId, "workspace"];
    let lastErr: Error | null = null;
    for (const pid of candidates) {
      try {
        const res = rec(await this.pluginUiInvoke(pid, capability, payload, soulId));
        if (res.ok === false) {
          throw new Error(str(res.detail ?? res.error ?? "Workspace operation failed"));
        }
        return rec(res.result ?? res);
      } catch (e) {
        lastErr = e instanceof Error ? e : new Error(String(e));
        if (!lastErr.message.includes("plugin_not_found") && !lastErr.message.includes("404")) {
          throw lastErr;
        }
      }
    }
    throw lastErr ?? new Error("Workspace plugin unavailable");
  },
  async workspaceListDir(path = "", soulId?: string, pluginId = "workspace"): Promise<{ path: string; entries: WorkspaceFileEntry[] }> {
    if (isMockApi()) {
      const norm = trimSlashes(path);
      const entries = mockWorkspaceFiles
        .filter(({ entry }) => {
          const parent = entry.path.includes("/") ? entry.path.slice(0, entry.path.lastIndexOf("/")) : "";
          return parent === norm;
        })
        .map(({ entry }) => ({ ...entry }))
        .sort((a, b) => (a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === "dir" ? -1 : 1));
      return { path: norm, entries };
    }
    const r = await this.workspaceInvoke(`${pluginId}.list_dir`, { path }, soulId, pluginId);
    const entries = arr<Raw>(r.entries).map((e): WorkspaceFileEntry => ({
      name: str(e.name),
      path: str(e.path),
      kind: e.kind === "dir" ? "dir" : "file",
      size_bytes: e.size_bytes != null ? Number(e.size_bytes) : undefined,
      modified_ms: e.modified_ms != null ? Number(e.modified_ms) : undefined,
      mime: e.mime ? str(e.mime) : undefined,
    }));
    return { path: str(r.path ?? path), entries };
  },
  async workspaceMkdir(path: string, soulId?: string, pluginId = "workspace"): Promise<void> {
    if (isMockApi()) {
      const clean = trimSlashes(path);
      if (!clean) return;
      if (!mockWorkspaceFiles.some((f) => f.entry.path === clean)) {
        const name = clean.includes("/") ? clean.slice(clean.lastIndexOf("/") + 1) : clean;
        mockWorkspaceFiles.push({ entry: { name, path: clean, kind: "dir", modified_ms: Date.now() } });
      }
      return;
    }
    await this.workspaceInvoke(`${pluginId}.mkdir`, { path }, soulId, pluginId);
  },
  async workspaceRename(from: string, to: string, overwrite = false, soulId?: string, pluginId = "workspace"): Promise<void> {
    if (isMockApi()) {
      const cleanTo = trimSlashes(to);
      for (const item of mockWorkspaceFiles) {
        if (item.entry.path === from) {
          item.entry.path = cleanTo;
          item.entry.name = cleanTo.includes("/") ? cleanTo.slice(cleanTo.lastIndexOf("/") + 1) : cleanTo;
        } else if (item.entry.path.startsWith(`${from}/`)) {
          item.entry.path = `${cleanTo}${item.entry.path.slice(from.length)}`;
        }
      }
      return;
    }
    await this.workspaceInvoke(`${pluginId}.rename`, { from, to, overwrite }, soulId, pluginId);
  },
  async workspaceDelete(path: string, recursive = true, soulId?: string, pluginId = "workspace"): Promise<void> {
    if (isMockApi()) {
      for (let i = mockWorkspaceFiles.length - 1; i >= 0; i -= 1) {
        const p = mockWorkspaceFiles[i].entry.path;
        if (p === path || p.startsWith(`${path}/`)) mockWorkspaceFiles.splice(i, 1);
      }
      return;
    }
    await this.workspaceInvoke(`${pluginId}.delete`, { path, recursive }, soulId, pluginId);
  },
  async workspaceReadBinary(path: string, soulId?: string, pluginId = "workspace"): Promise<{ path: string; size_bytes: number; mime: string; content_base64: string }> {
    if (isMockApi()) {
      const hit = mockWorkspaceFiles.find((f) => f.entry.path === path);
      if (!hit || hit.entry.kind === "dir") throw new Error("File not found");
      return {
        path: hit.entry.path,
        size_bytes: hit.entry.size_bytes ?? 0,
        mime: hit.entry.mime ?? "application/octet-stream",
        content_base64: hit.contentBase64 ?? "",
      };
    }
    const r = await this.workspaceInvoke(`${pluginId}.read_binary`, { path }, soulId, pluginId);
    return {
      path: str(r.path ?? path),
      size_bytes: Number(r.size_bytes ?? 0),
      mime: str(r.mime ?? "application/octet-stream"),
      content_base64: str(r.content_base64),
    };
  },
  workspaceFileUrl(
    path: string,
    options?: { soulId?: string; pluginId?: string; download?: boolean },
  ): string {
    return buildWorkspaceFileUrl(path, options);
  },
  async workspaceWriteBinary(path: string, contentBase64: string, soulId?: string, pluginId = "workspace"): Promise<void> {
    if (isMockApi()) {
      const clean = trimSlashes(path);
      const name = clean.includes("/") ? clean.slice(clean.lastIndexOf("/") + 1) : clean;
      const idx = mockWorkspaceFiles.findIndex((f) => f.entry.path === clean);
      const entry: WorkspaceFileEntry = {
        name,
        path: clean,
        kind: "file",
        size_bytes: Math.floor((contentBase64.length * 3) / 4),
        modified_ms: Date.now(),
        mime: "application/octet-stream",
      };
      if (idx >= 0) mockWorkspaceFiles[idx] = { entry, contentBase64 };
      else mockWorkspaceFiles.push({ entry, contentBase64 });
      return;
    }
    await this.workspaceInvoke(`${pluginId}.write_binary`, { path, content_base64: contentBase64 }, soulId, pluginId);
  },
  async getArtifactPreviewInfo(id: string, version?: number, soulId?: string, pluginId = "workspace"): Promise<ArtifactPreviewInfo> {
    if (isMockApi()) {
      const a = mockArtifacts.find((x) => x.id === id);
      if (!a) throw new Error("Artifact not found");
      return {
        id: a.id,
        title: a.title,
        version: version ?? a.current_version,
        bundle_kind: a.bundle_kind ?? "single",
        previewable: a.kind === "html" || a.kind === "svg" || a.kind === "markdown",
        preview_kind: a.kind,
        entry_file: a.entry_file,
        entry_content: a.content,
        files: a.files,
      };
    }
    const r = await this.workspaceInvoke(
      `${pluginId}.preview_info`,
      { id, ...(version != null ? { version } : {}) },
      soulId,
      pluginId,
    );
    return {
      id: str(r.id ?? id),
      title: r.title ? str(r.title) : undefined,
      version: r.version != null ? Number(r.version) : undefined,
      bundle_kind: r.bundle_kind === "project" || r.bundle_kind === "single" ? (r.bundle_kind as "project" | "single") : undefined,
      previewable: typeof r.previewable === "boolean" ? r.previewable : undefined,
      preview_kind: r.preview_kind ? str(r.preview_kind) : undefined,
      entry_file: r.entry_file ? str(r.entry_file) : undefined,
      entry_mime: r.entry_mime ? str(r.entry_mime) : undefined,
      entry_content: typeof r.entry_content === "string" ? r.entry_content : undefined,
      files: normBundleFiles(r.files),
    };
  },
  async getConfig(soulId?: string): Promise<Record<string, unknown>> {
    if (isMockApi()) return { ...mockConfig };
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/config${q}`));
    return (rec(r.config).id ? rec(r.config) : r) as Record<string, unknown>;
  },
  async patchConfig(patch: Record<string, unknown>, soulId?: string): Promise<Record<string, unknown>> {
    // Expand flat dotted keys ("valve.mode") to nested sections — the only
    // shape both the global TOML merge and the soul allowlist accept.
    const expanded = expandDottedPatch(patch);
    if (isMockApi()) {
      for (const [k, v] of Object.entries(expanded)) {
        const cur = rec(mockConfig[k]);
        mockConfig[k] = v && typeof v === "object" && !Array.isArray(v) && Object.keys(cur).length > 0
          ? { ...cur, ...(v as Raw) }
          : v;
      }
      return { ...mockConfig };
    }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/config${q}`, { method: "PATCH", ...json(expanded) }));
    return rec(r.config) as Record<string, unknown>;
  },

  async listProviders(): Promise<ProviderInfo[]> {
    if (isMockApi()) return [...mockProviders];
    const r = rec(await request<Raw>("/api/providers"));
    return arr<Raw>(r.providers).map((p) => ({ ...normProvider(p), enabled: p.enabled !== false }));
  },
  async setProviderSecret(id: string, apiKey: string): Promise<void> {
    if (isMockApi()) { const p = mockProviders.find((x) => x.id === id); if (p) p.configured = true; return; }
    await request(`/api/providers/${encodeURIComponent(id)}/secret`, post({ api_key: apiKey }));
  },
  async listProviderPresets(): Promise<ProviderPreset[]> {
    if (isMockApi()) {
      const added = new Set(mockProviders.map((p) => p.id));
      return [
        { id: "openai", display_name: "OpenAI", dialect: "openai_chat", keyless: false, added: added.has("openai") },
        { id: "anthropic", display_name: "Anthropic", dialect: "messages_api", keyless: false, added: added.has("anthropic") },
        { id: "gemini", display_name: "Google Gemini", dialect: "generate_content_api", keyless: false, added: added.has("gemini") },
        { id: "palepale", display_name: "Palepale", dialect: "openai_chat", keyless: false, added: added.has("palepale") },
        { id: "ollama", display_name: "Ollama", dialect: "openai_chat", keyless: true, added: added.has("ollama") },
      ];
    }
    const r = rec(await request<Raw>("/api/providers/presets"));
    return arr<Raw>(r.presets).map((p) => ({
      id: str(p.id),
      display_name: str(p.display_name || p.id),
      dialect: p.dialect ? str(p.dialect) : undefined,
      keyless: Boolean(p.keyless),
      added: Boolean(p.added),
    }));
  },
  async addProviderFromPreset(presetId: string, apiKey?: string): Promise<void> {
    if (isMockApi()) {
      if (!mockProviders.some((p) => p.id === presetId)) {
        mockProviders.push({ id: presetId, name: presetId, dialect: "openai_chat", keyless: false, configured: Boolean(apiKey), current: false, enabled: true });
      }
      return;
    }
    await request("/api/providers", post(apiKey ? { preset_id: presetId, api_key: apiKey } : { preset_id: presetId }));
  },
  async addProviderCustom(spec: CustomProviderSpec): Promise<void> {
    if (isMockApi()) {
      if (!mockProviders.some((p) => p.id === spec.id)) {
        mockProviders.push({ id: spec.id, name: spec.display_name || spec.id, dialect: spec.dialect, keyless: !spec.api_key_env, configured: Boolean(spec.api_key), current: false, enabled: true });
      }
      return;
    }
    await request("/api/providers", post({ custom: spec }));
  },
  /** Resolves `true` when the current model has no enabled provider left. */
  async setProviderEnabled(id: string, enabled: boolean): Promise<boolean> {
    if (isMockApi()) { const p = mockProviders.find((x) => x.id === id); if (p) p.enabled = enabled; return false; }
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}`, { method: "PATCH", ...json({ enabled }) }));
    return r.current_model_unroutable === true;
  },
  async listModels(): Promise<AliasModel[]> {
    if (isMockApi()) return [...mockModels];
    const r = rec(await request<Raw>("/api/models"));
    return arr<Raw>(r.models).map(normAliasModel);
  },

  async listPlugins(soulId?: string): Promise<PluginInfo[]> {
    if (isMockApi()) return [...mockPlugins];
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = await request<Raw | Raw[]>(`/api/plugins${q}`);
    return arr<Raw>(Array.isArray(r) ? r : r.plugins).map(normPlugin);
  },
  async listMarketplace(): Promise<MarketplaceEntry[]> {
    if (isMockApi()) return [...mockMarketplace];
    const r = await request<Raw | Raw[]>("/api/marketplace");
    return arr<Raw>(Array.isArray(r) ? r : r.entries ?? r.marketplace).map((e) => {
      const id = str(e.id);
      const rawDisplay = e.display_name ? str(e.display_name).trim() : "";
      const rawName = e.name ? str(e.name).trim() : "";
      const displayName = humanizePluginName(rawDisplay || rawName || id) || id;
      const scopeRaw = e.assistant_scope ? str(e.assistant_scope) : undefined;
      return {
        id,
        name: displayName,
        display_name: rawDisplay ? humanizePluginName(rawDisplay) : displayName,
        icon_url: e.icon_url ? prefixApiUrl(str(e.icon_url)) : undefined,
        icon_svg: typeof e.icon_svg === "string" && e.icon_svg.trim() ? e.icon_svg : undefined,
        assistant_scope: scopeRaw === "per_assistant" || scopeRaw === "all_assistants" ? scopeRaw : undefined,
        description: e.description ? str(e.description) : undefined,
        repo: e.repo ? str(e.repo) : e.release_repo ? str(e.release_repo) : undefined,
        from_source: e.from_source === true ? true : undefined,
        installed: Boolean(e.installed),
        version: e.version ? str(e.version) : undefined,
      };
    });
  },
  async installPlugin(body: { id?: string; repo?: string; from_source?: boolean }): Promise<void> {
    if (isMockApi()) {
      mockPlugins.push({ id: body.id ?? body.repo ?? "plugin-custom", name: body.id ?? body.repo ?? "Custom plugin", status: "stopped", enabled: true });
      return;
    }
    // Building from source runs the plugin's own build scripts, so it is never a silent retry:
    // a missing prebuilt release surfaces as an error and the owner opts in with from_source.
    await request("/api/plugins/install", post(body));
  },
  async pluginAction(id: string, action: "start" | "stop" | "restart" | "enable" | "disable", soulId?: string): Promise<void> {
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
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    await request(`/api/plugins/${encodeURIComponent(id)}/${action}${q}`, post({}));
  },
  async getPluginConfig(id: string, soulId?: string): Promise<{ config: Record<string, unknown>; config_schema?: PluginConfigField[]; config_toml?: string }> {
    if (isMockApi()) {
      const p = mockPlugins.find((x) => x.id === id);
      return { config: {}, config_schema: p?.config_schema, config_toml: p?.config_toml };
    }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/plugins/${encodeURIComponent(id)}/config${q}`));
    return {
      config: rec(r.config),
      config_schema: normPluginConfigSchema(r.config_schema),
      config_toml: typeof r.config_toml === "string" ? r.config_toml : undefined,
    };
  },
  async savePluginConfig(id: string, config: Record<string, unknown>, soulId?: string): Promise<void> {
    if (isMockApi()) {
      const p = mockPlugins.find((x) => x.id === id);
      if (p) p.config_toml = Object.entries(config).map(([k, v]) => `${k} = ${JSON.stringify(v)}`).join("\n");
      return;
    }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    await request(`/api/plugins/${encodeURIComponent(id)}/config${q}`, { method: "PUT", ...json({ config }) });
  },
  async listMcpServers(): Promise<McpServerInfo[]> {
    if (isMockApi()) return [];
    const r = rec(await request<Raw>("/api/mcp-servers"));
    return arr(r.mcp_servers).map((item) => {
      const o = rec(item);
      return {
        id: str(o.id),
        enabled: Boolean(o.enabled ?? true),
        connected: Boolean(o.connected ?? false),
        error: typeof o.error === "string" ? o.error : null,
        tools: arr(o.tools).map((x) => str(x)),
        transport: str(o.transport) === "streamable_http" ? "streamable_http" : "stdio",
        command: typeof o.command === "string" ? o.command : null,
        args: arr(o.args).map((a) => str(a)),
        url: typeof o.url === "string" ? o.url : null,
        env_keys: arr(o.env_keys).map((k) => str(k)),
        header_keys: arr(o.header_keys).map((k) => str(k)),
        assistant_scope: typeof o.assistant_scope === "string" ? o.assistant_scope : null,
      };
    });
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
    const res = await fetch(prefixApiUrl(`/api/plugins/${encodeURIComponent(id)}/pair`), { method: "POST", headers, credentials: "same-origin", signal });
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
  async resolveApproval(id: string, decision: "approved" | "denied" | "approve" | "deny"): Promise<ApprovalResolution | void> {
    const isApprove = decision === "approve" || decision === "approved";
    const wireDecision = isApprove ? "approve" : "deny";
    const normalized = isApprove ? "approved" : "denied";
    if (isMockApi()) {
      const a = mockApprovals.find((x) => x.id === id);
      if (a) a.status = normalized;
      return;
    }
    const result = rec(await request(
      `/api/approvals/${encodeURIComponent(id)}/resolve`,
      post({ approved: isApprove, decision: wireDecision, status: normalized }),
    ));
    return {
      ...(result.turn_id ? { turn_id: str(result.turn_id) } : {}),
      ...(result.place ? { place: str(result.place) } : {}),
      ...(result.stream_url ? { stream_url: str(result.stream_url) } : {}),
    };
  },
  async listSkills(soulId?: string): Promise<SkillsState> {
    if (isMockApi()) {
      return {
        custom_skills: [...mockCustomSkills],
        plugin_skills: [...mockPluginSkills],
        learned_skills: [...mockLearnedSkills],
      };
    }
    const qs = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const normSkill = (s: Raw, defaultSource: "custom" | "plugin"): CustomSkill => {
      const src = s.source ? str(s.source) : defaultSource;
      return {
        slug: str(s.slug || s.id || s.name),
        name: str(s.name || s.slug),
        ...(s.description ? { description: str(s.description) } : {}),
        enabled: s.enabled !== false,
        source: src === "plugin" ? "plugin" : "custom",
        ...(s.plugin_id ? { plugin_id: str(s.plugin_id) } : {}),
        ...(s.scope ? { scope: str(s.scope) } : {}),
        ...(s.soul_id ? { soul_id: str(s.soul_id) } : {}),
        ...(Array.isArray(s.tags) ? { tags: s.tags.map((t) => str(t)).filter(Boolean) } : {}),
        content: str(s.content || s.body),
        ...(s.updated_at ? { updated_at: str(s.updated_at) } : {}),
      };
    };
    try {
      const r = rec(await request<Raw>(`/api/skills${qs}`));
      const rawCustomOrMixed = arr<Raw>(r.custom_skills).map((s) => normSkill(s, "custom"));
      const explicitPlugin = arr<Raw>(r.plugin_skills ?? r.bundled_skills).map((s) => normSkill({ ...s, source: "plugin" }, "plugin"));
      const custom_skills = rawCustomOrMixed.filter((s) => s.source !== "plugin");
      const mixedPlugin = rawCustomOrMixed.filter((s) => s.source === "plugin");
      const seenPluginSlugs = new Set(explicitPlugin.map((s) => s.slug));
      const plugin_skills = [...explicitPlugin, ...mixedPlugin.filter((s) => !seenPluginSlugs.has(s.slug))];
      const learned_skills: LearnedSkill[] = arr<Raw>(r.learned_skills).map((s) => ({
        id: str(s.id),
        title: str(s.title || s.name || s.id),
        ...(s.summary || s.description ? { summary: str(s.summary || s.description) } : {}),
        source: "learned",
        lifecycle: str(s.lifecycle || "Trial"),
        ...(typeof s.success_count === "number" ? { success_count: s.success_count } : {}),
        ...(typeof s.failure_count === "number" ? { failure_count: s.failure_count } : {}),
        ...(typeof s.success_rate === "number" ? { success_rate: s.success_rate } : {}),
        ...(s.soul_id ? { soul_id: str(s.soul_id) } : {}),
        ...(s.promoted_slug ? { promoted_slug: str(s.promoted_slug) } : {}),
      }));
      return { custom_skills, plugin_skills, learned_skills };
    } catch {
      return { custom_skills: [], plugin_skills: [], learned_skills: [] };
    }
  },
  async createSkill(body: {
    name: string;
    slug?: string;
    description?: string;
    scope?: string;
    soul_id?: string;
    tags?: string[];
    content: string;
    enabled?: boolean;
  }): Promise<CustomSkill> {
    if (isMockApi()) {
      const slug = body.slug || body.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || `skill-${Date.now()}`;
      const sk: CustomSkill = {
        slug,
        name: body.name,
        description: body.description,
        scope: body.scope ?? "global",
        soul_id: body.soul_id,
        tags: body.tags ?? [],
        content: body.content,
        enabled: body.enabled !== false,
      };
      mockCustomSkills.push(sk);
      return sk;
    }
    const r = rec(await request<Raw>("/api/skills", post(body)));
    return (r.skill ?? r) as unknown as CustomSkill;
  },
  async updateSkill(
    slug: string,
    patch: Partial<Pick<CustomSkill, "name" | "description" | "enabled" | "scope" | "tags" | "content">>,
  ): Promise<CustomSkill> {
    if (isMockApi()) {
      const sk = mockCustomSkills.find((x) => x.slug === slug) ?? mockPluginSkills.find((x) => x.slug === slug);
      if (!sk) throw new Error("Skill not found");
      Object.assign(sk, patch);
      return { ...sk };
    }
    const r = rec(await request<Raw>(`/api/skills/${encodeURIComponent(slug)}`, { method: "PUT", ...json(patch) }));
    return (r.skill ?? r) as unknown as CustomSkill;
  },
  async deleteSkill(slug: string): Promise<void> {
    if (isMockApi()) {
      const idx = mockCustomSkills.findIndex((x) => x.slug === slug);
      if (idx >= 0) mockCustomSkills.splice(idx, 1);
      return;
    }
    await request(`/api/skills/${encodeURIComponent(slug)}`, { method: "DELETE" });
  },
  async promoteLearnedSkill(id: string): Promise<CustomSkill> {
    if (isMockApi()) {
      const learned = mockLearnedSkills.find((x) => x.id === id);
      if (!learned) throw new Error("Learned skill not found");
      const slug = learned.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || id;
      const sk: CustomSkill = {
        slug,
        name: learned.title,
        description: learned.summary,
        enabled: true,
        scope: "global",
        content: learned.summary || `# ${learned.title}`,
      };
      mockCustomSkills.push(sk);
      learned.promoted_slug = slug;
      return sk;
    }
    const r = rec(await request<Raw>(`/api/skills/learned/${encodeURIComponent(id)}/promote`, post({})));
    return (r.skill ?? r) as unknown as CustomSkill;
  },

  async listQuestions(place?: string): Promise<TurnQuestionItem[]> {
    if (isMockApi()) return [];
    const qs = place ? `?place=${encodeURIComponent(place)}` : "";
    try {
      const r = await request<Raw | Raw[]>(`/api/questions${qs}`);
      return arr<Raw>(Array.isArray(r) ? r : r.questions)
        .map(normQuestionItem)
        .filter((q): q is TurnQuestionItem => q !== null);
    } catch {
      return [];
    }
  },
  async replyQuestion(id: string, answers: string[]): Promise<ApprovalResolution | void> {
    if (isMockApi()) return;
    const result = rec(await request(
      `/api/questions/${encodeURIComponent(id)}/reply`,
      post({ answers }),
    ));
    return {
      ...(result.turn_id ? { turn_id: str(result.turn_id) } : {}),
      ...(result.place ? { place: str(result.place) } : {}),
      ...(result.stream_url ? { stream_url: str(result.stream_url) } : {}),
    };
  },
  async dismissQuestion(id: string): Promise<ApprovalResolution | void> {
    if (isMockApi()) return;
    const result = rec(await request(`/api/questions/${encodeURIComponent(id)}/dismiss`, post({})));
    return {
      ...(result.turn_id ? { turn_id: str(result.turn_id) } : {}),
      ...(result.place ? { place: str(result.place) } : {}),
      ...(result.stream_url ? { stream_url: str(result.stream_url) } : {}),
    };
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
      let attempt = 0;
      while (!controller.signal.aborted) {
        let sawEvent = false;
        try {
          const headers = new Headers();
          const csrf = readCsrf();
          if (csrf) headers.set("X-Mono-CSRF", csrf);
          const res = await fetch(prefixApiUrl("/api/events/stream"), { headers, credentials: "same-origin", signal: controller.signal });
          if (res.ok && res.body) {
            await readSseStream(res, (r) => {
              sawEvent = true;
              attempt = 0;
              onEvent(r as GlobalEvent);
            });
          }
        } catch { /* reconnect below unless aborted */ }
        if (controller.signal.aborted) break;
        const delayMs = Math.min(30_000, 1_000 * 2 ** Math.min(attempt, 5));
        if (!sawEvent) attempt += 1;
        else attempt = 0;
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, delayMs);
          controller.signal.addEventListener("abort", () => {
            clearTimeout(timer);
            resolve();
          }, { once: true });
        });
      }
    })();
    return () => controller.abort();
  },
};
