import { humanizePluginName } from "../kit/PluginIcon";
import {
  mockActivity, mockApprovals, mockAuthState, mockConfig, mockConfigSchema,
  mockContributionsGrouped, mockCreateBoardItem, mockCustomSkills, mockDeleteBoardItem, mockDoctor, mockGetTakeover, mockHiddenPluginUi, mockLearnedSkills, mockListBoard, mockLogin, mockLogout, mockMarketplace, mockPluginSkills,
  mockMessages, mockModels, mockPeople, mockPlugins, mockPolicy, mockRoles, mockProviders, mockAbilities, mockUpdateBoardItem, mockUsage,
  mockConversations, mockJobs, mockReturnToAssistant, mockSendOwnerReply, mockTakeoverChat, removeMockChat, mockSouls, mockStatus, mockStreamChat, mockUpload,
  mockRegister as mockRegisterAuth,
} from "./mock";
import type { Change,
  Proposal, TaskChanges,
  ActiveTurn, Approval, ApprovalResolution, AttachmentInfo, AuthResult, AuthState, BoardItem, BoardItemInput, BoardItemPatch, ChatEvent, ConfigSchema, CustomSkill,
  GlobalEvent, LearnedSkill, MarketplaceEntry, McpServerInfo, OwnerReplyResponse, PluginConfigField, PluginContext, PluginContextLabel, PluginContributions, PluginInfo,
  AliasModel, ConnectModelRequest, DetectedAccess, ProviderInfo, ProviderModelInfo, ProviderPreset, PersonAbilities, ResetMode, Schedule, ScheduleChange, ChannelBody, Conversation, Job, SetupStatus, SkillsState,
  MessagePage, ParkReason, FoundMessage, Interaction, RoleRule, Soul, SoulBody, StatusResponse, TakeoverReturnResponse, TakeoverState, TurnActivity, TurnStatus, TurnQuestionItem, UiMessage,
} from "./types";
import { expandDottedPatch, flattenContributions } from "./types";
import {
  arr, isMockApi, json, post, prefixApiUrl, readCsrf, readSseStream, rec, setCsrfToken, str,
  ApiRequestError, type Raw,
} from "./http";
import { onPageSleep, turnToListen } from "../lib/pageSleep";
import {
  normAliasModel, normApproval, normAttachment, normMessage,
  normJob, normPlugin, normPluginConfigSchema, normProvider, normQuestionItem, normConversation, normSoul, normTakeover,
  parseEnvelope, TURN_STATUSES,
  normProposal,
} from "./normalize";
export { parseEnvelope };

export { expandDottedPatch, flattenContributions };
export { ApiRequestError, getMonoApiBasePrefix, isMockApi, readSseStream, setCsrfToken, setMonoApiBasePrefix } from "./http";
export { normProvider } from "./normalize";

const mockChanges: Record<string, TaskChanges> = {};

function asTaskChanges(raw: Raw): TaskChanges {
  const state = str(raw.state);
  return {
    state: state === "restored" || state === "partial" ? state : "applied",
    running: raw.running === true,
    files: arr<unknown>(raw.files).map((f) => ({ path: str(rec(f).path), kind: str(rec(f).kind), handle: str(rec(f).handle) || undefined, mime: str(rec(f).mime) || undefined })).filter((f) => f.path),
    plugin_id: str(raw.plugin_id) || undefined,
    skipped: arr<unknown>(raw.skipped).map((f) => str(rec(f).path)).filter(Boolean),
  };
}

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
      let data: Raw | undefined;
      try {
        data = (await res.json()) as Raw;
        msg = str(data.error ?? data.message, msg);
        if (typeof data.code === "string" && data.code) code = data.code;
      } catch { /* keep status message */ }
      throw new ApiRequestError(msg, res.status, code, data);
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
    let data: Raw | undefined;
    if (parsed && typeof parsed === "object") {
      data = parsed as Raw;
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
    throw new ApiRequestError(msg, res.status, code, data);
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

async function* consumeChatSse(res: Response, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
  const queue: ChatEvent[] = [];
  let failure: Error | null = null;
  let finished = false;
  void readSseStream(res, (r) => {
    const ev = r.type === "route_pending"
      ? { v: 2, turn_id: "", seq: 0, ts: Date.now(), ev: { type: "route_pending", place: str(r.place), message_id: str(r.message_id) } } as ChatEvent
      : parseEnvelope(r);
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

/** The settings of an assistant in the shape of the server. The photo goes its own way. */
function soulRequest({ avatar_url: _photo, epoch, instructions, timezone, model, effort, ...rest }: Partial<SoulBody>): Raw {
  const soul = { ...(instructions == null ? {} : { instructions }), ...(timezone?.trim() ? { timezone } : {}) };
  const thinks = { ...(model?.trim() ? { alias: model } : {}), ...(effort?.trim() ? { reasoning_effort: effort } : {}) };
  return {
    ...rest,
    ...(rest.name ? { display_name: rest.name } : {}),
    ...(epoch == null ? {} : { expected_epoch: epoch }),
    config_patch: { ...(Object.keys(soul).length ? { soul } : {}), ...(Object.keys(thinks).length ? { model: thinks } : {}) },
  };
}

/** Saves a new photo (a data URL) of an assistant, or takes it away (`null`). */
async function withPhoto(soul: Soul, photo: string | null | undefined): Promise<Soul> {
  const path = `/api/souls/${encodeURIComponent(soul.id)}/photo`;
  if (photo === null) {
    await request(path, { method: "DELETE" });
    return { ...soul, avatar_url: undefined };
  }
  if (!photo?.startsWith("data:")) return soul;
  const bytes = Uint8Array.from(atob(photo.slice(photo.indexOf(",") + 1)), (c) => c.charCodeAt(0));
  const saved = rec(await request<Raw>(path, { method: "POST", body: bytes }));
  return { ...soul, avatar_url: prefixApiUrl(str(saved.photo)) };
}

function deleteWithFiles(path: string, options?: { deleteFiles?: boolean }): Promise<void> {
  const q = options?.deleteFiles ? "?delete_files=1" : "";
  const init: RequestInit = options?.deleteFiles
    ? { method: "DELETE", ...json({ delete_files: true }) }
    : { method: "DELETE" };
  return request(`${path}${q}`, init).then(() => undefined);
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
      can_register: r.can_register == null ? undefined : Boolean(r.can_register),
    };
  },
  async register(username: string, password: string): Promise<AuthResult> {
    if (isMockApi()) return mockRegisterAuth(username, password);
    const r = rec(await request<Raw>("/api/auth/register", post({ username, password })));
    return { ok: Boolean(r.ok ?? true), username: r.username ? str(r.username) : username, needs_setup: r.needs_setup == null ? undefined : Boolean(r.needs_setup), message: r.message ? str(r.message) : undefined, code: typeof r.code === "string" && r.code ? r.code : undefined };
  },
  async login(username: string, password: string): Promise<AuthResult> {
    if (isMockApi()) return mockLogin(username, password);
    const r = rec(await request<Raw>("/api/auth/login", post({ username, password })));
    return { ok: Boolean(r.ok ?? true), username: r.username ? str(r.username) : username, needs_setup: r.needs_setup == null ? undefined : Boolean(r.needs_setup), message: r.message ? str(r.message) : undefined, code: typeof r.code === "string" && r.code ? r.code : undefined };
  },
  async logout(): Promise<void> {
    if (isMockApi()) { mockLogout(); return; }
    await request("/api/auth/logout", post({})).catch(() => undefined);
  },

  async getSetupStatus(): Promise<SetupStatus> {
    if (isMockApi()) return { needs_setup: mockStatus().needs_setup };
    return request<SetupStatus>("/api/setup/status");
  },

  async detectAccess(): Promise<DetectedAccess[]> {
    if (isMockApi()) return [];
    const r = rec(await request<Raw>("/api/setup/detect"));
    return arr<DetectedAccess>(r.detected);
  },
  /** Tests an account and saves it only when a completion works. Rejects with a typed `code`. */
  async connectModel(body: ConnectModelRequest): Promise<void> {
    if (isMockApi()) { try { localStorage.removeItem("mono_mock_needs_setup"); } catch { /* noop */ } return; }
    await request("/api/setup/connect", post(body));
  },

  async listSouls(): Promise<Soul[]> {
    if (isMockApi()) return [...mockSouls];
    const r = await request<Raw | Raw[]>("/api/souls");
    // The server keeps deleted assistants as tombstones.
    return arr<Raw>(Array.isArray(r) ? r : r.souls).filter((x) => x.state !== "tombstoned").map(normSoul);
  },
  async createSoul(body: SoulBody & { name: string }): Promise<Soul> {
    if (isMockApi()) {
      const s: Soul = { id: body.name.toLowerCase().replace(/[^a-z0-9]+/g, "-") || "soul-x", name: body.name, instructions: body.instructions ?? "", bio: body.bio ?? undefined, avatar_url: body.avatar_url ?? undefined, look: body.look, is_default: false, timezone: body.timezone, epoch: 1 };
      mockSouls.push(s); return s;
    }
    const made = normSoul(rec(await request("/api/souls", post(soulRequest(body)))));
    return withPhoto(made, body.avatar_url);
  },
  async updateSoul(id: string, body: SoulBody): Promise<Soul> {
    if (isMockApi()) {
      const s = mockSouls.find((x) => x.id === id);
      if (s && body.daily_limit !== undefined && s.usage) s.usage = { ...s.usage, limit: body.daily_limit };
      if (s) Object.assign(s, body, { epoch: (s.epoch ?? 1) + 1 });
      return s ?? normSoul({ id, ...body });
    }
    const saved = normSoul(rec(await request(`/api/souls/${encodeURIComponent(id)}`, { method: "PATCH", ...json(soulRequest(body)) })));
    return withPhoto(saved, body.avatar_url);
  },
  async deleteSoul(id: string): Promise<void> {
    if (isMockApi()) {
      const i = mockSouls.findIndex((x) => x.id === id && !x.is_default);
      if (i < 0) return;
      mockSouls.splice(i, 1);
      for (const c of mockConversations.filter((c) => c.kind !== "channel" && c.members.includes(id))) removeMockChat(c.place);
      return;
    }
    await request(`/api/souls/${encodeURIComponent(id)}`, { method: "DELETE" });
  },

  async listConversations(): Promise<Conversation[]> {
    if (isMockApi()) return mockConversations.map((c) => ({ ...c }));
    const r = rec(await request<Raw>("/api/conversations"));
    return [r.contacts, r.channels, r.pairs, r.other].flatMap((list) => arr<Raw>(list).map(normConversation));
  },
  /** Says whom a message was for, or which work it belongs to (`null`: a new request). */
  async routeMessage(id: string, body: { to?: string[]; task?: string | null }): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/messages/${encodeURIComponent(id)}/route`, post(body));
  },
  async decideProposal(id: string, action: "apply" | "cancel" | "undo", secret?: string): Promise<Partial<Proposal>> {
    if (isMockApi()) return { state: action === "apply" ? "applied" : action === "undo" ? "undone" : "cancelled", undoable: action === "apply" };
    return normProposal(rec(rec(await request<Raw>(`/api/proposals/${encodeURIComponent(id)}`, post({ action, ...(secret ? { secret } : {}) }))).proposal));
  },
  async forgetKept(messageId: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/messages/${encodeURIComponent(messageId)}/kept`, { method: "DELETE" });
  },
  async searchMessages(q: string): Promise<FoundMessage[]> {
    if (isMockApi()) {
      const all = Object.entries(mockMessages).flatMap(([place, list]) => list.map((m) => ({ place, message_id: m.id, soul_id: m.role === "user" ? "person" : m.soul_id ?? "soul", text: m.text, timestamp_ms: Date.now() })));
      return all.filter((m) => m.text.toLowerCase().includes(q.toLowerCase()));
    }
    const r = rec(await request<Raw>(`/api/search?limit=20&q=${encodeURIComponent(q)}`));
    return arr<Raw>(r.results).map((m) => ({ place: str(m.place), message_id: str(m.message_id), soul_id: str(m.soul_id), text: str(m.text), timestamp_ms: Number(m.timestamp_ms) }));
  },
  async createChannel(body: ChannelBody): Promise<{ place: string }> {
    if (isMockApi()) {
      const place = `web:ch-${Date.now()}`;
      mockConversations.push({ place, kind: "channel", title: body.title ?? "", members: body.members ?? [], main: body.main ?? body.members?.[0] ?? "", last_message: null, unread_count: 0, active_schedule_count: 0, running: [], level: body.level ?? "called" });
      return { place };
    }
    return { place: str(rec(await request<Raw>("/api/channels", post(body))).place) };
  },
  async updateChannel(id: string, body: ChannelBody): Promise<{ place: string }> {
    if (isMockApi()) {
      const at = mockConversations.find((c) => c.place === `web:ch-${id}`);
      if (at) Object.assign(at, body);
      return { place: `web:ch-${id}` };
    }
    return { place: str(rec(await request<Raw>(`/api/channels/${encodeURIComponent(id)}`, { method: "PATCH", ...json(body) })).place) };
  },
  async deleteChannel(id: string, options?: { deleteFiles?: boolean }): Promise<void> {
    if (isMockApi()) { removeMockChat(`web:ch-${id}`); return; }
    await deleteWithFiles(`/api/channels/${encodeURIComponent(id)}`, options);
  },
  /** A new channel that begins with one message of another conversation. */
  async channelFromMessage(place: string, message_id: string): Promise<{ place: string }> {
    if (isMockApi()) {
      const made = await api.createChannel({ title: (mockMessages[place] ?? []).find((m) => m.id === message_id)?.text.slice(0, 40), members: [mockConversations.find((c) => c.place === place)?.main ?? "soul"] });
      return made;
    }
    return { place: str(rec(rec(await request<Raw>("/api/channels/from-message", post({ place, message_id }))).channel).place) };
  },
  async renameSession(place: string, title: string): Promise<void> {
    if (isMockApi()) {
      const at = mockConversations.find((x) => x.place === place);
      if (at) at.title = title;
      return;
    }
    await request(`/api/sessions/${encodeURIComponent(place)}`, { method: "PATCH", ...json({ title }) });
  },
  async deleteSession(place: string, options?: { deleteFiles?: boolean }): Promise<void> {
    if (isMockApi()) {
      removeMockChat(place);
      return;
    }
    await deleteWithFiles(`/api/sessions/${encodeURIComponent(place)}`, options);
  },
  /** A copy of a conversation, up to a message or whole; it is listed among the other chats. */
  /** The main assistant speaks first in a chat where nothing was said yet. */
  async welcome(place: string, locale: string, timezone: string): Promise<{ welcomed: boolean }> {
    if (isMockApi()) return { welcomed: false };
    return request(`/api/sessions/${encodeURIComponent(place)}/welcome`, { method: "POST", body: JSON.stringify({ locale, timezone }) });
  },

  async forkSession(place: string, options?: { up_to_message_id?: string; soul_id?: string }): Promise<{ place: string }> {
    if (isMockApi()) {
      const from = mockConversations.find((x) => x.place === place);
      const made = `web:fork-${Date.now()}`;
      if (from) mockConversations.push({ ...from, place: made, kind: "other", title: from.last_message?.text ?? from.title });
      const all = mockMessages[place] ?? [];
      const end = all.findIndex((m) => m.id === options?.up_to_message_id);
      mockMessages[made] = (end >= 0 ? all.slice(0, end + 1) : all).map((m) => ({ ...m }));
      return { place: made };
    }
    const r = rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/fork`, post(options ?? {})));
    return { place: str(rec(r.session ?? r).place) };
  },

  /** The last page of a chat, or the page before the one that gave `before` as its `older`. */
  async listMessages(place: string, before?: string): Promise<MessagePage> {
    if (isMockApi()) return { messages: [...(mockMessages[place] ?? [])] };
    const query = before ? `?before=${encodeURIComponent(before)}` : "";
    const r = rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/messages${query}`));
    return { messages: arr<Raw>(r.messages).map(normMessage), older: str(r.older) || undefined };
  },

  /** Every message of a chat. It can be long: only for what a person asks for once. */
  async wholeChat(place: string): Promise<UiMessage[]> {
    let page = await this.listMessages(place);
    let messages = page.messages;
    while (page.older) {
      page = await this.listMessages(place, page.older);
      messages = [...page.messages, ...messages];
    }
    return messages;
  },

  async *streamChat(
    place: string,
    /** `replaces_turn`: the turn whose question this one asks again; the history drops it. */
    body: { text: string; attachments?: string[]; model?: string; effort?: string; to?: string[]; reply_to?: string; replaces_turn?: string },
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

  async getTakeover(place: string): Promise<TakeoverState> {
    if (isMockApi()) return mockGetTakeover(place);
    return normTakeover(rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/takeover`)), place);
  },
  async takeoverChat(place: string, durationMinutes?: number): Promise<TakeoverState> {
    if (isMockApi()) return mockTakeoverChat(place, durationMinutes);
    const body = durationMinutes == null ? {} : { duration_minutes: durationMinutes };
    return normTakeover(rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/takeover`, post(body))), place);
  },
  async returnToAssistant(place: string): Promise<TakeoverReturnResponse> {
    if (isMockApi()) return mockReturnToAssistant(place);
    const r = rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/return`, post({})));
    return { ...normTakeover(r, place), catchup_triggered: Boolean(r.catchup_triggered) };
  },
  async sendOwnerReply(place: string, text: string): Promise<OwnerReplyResponse> {
    if (isMockApi()) return mockSendOwnerReply(place, text);
    const r = rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/owner-reply`, post({ text })));
    const takeover = normTakeover(rec(r.takeover), place);
    return {
      place: str(r.place, place),
      message_id: str(r.message_id, `owner-${Date.now()}`),
      text: str(r.text, text),
      timestamp_ms: typeof r.timestamp_ms === "number" && Number.isFinite(r.timestamp_ms) ? r.timestamp_ms : Date.now(),
      takeover,
    };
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

  async getPersonAbilities(actor: string): Promise<PersonAbilities> {
    if (isMockApi()) return mockAbilities;
    return request<PersonAbilities>(`/api/people/${encodeURIComponent(actor)}/abilities`);
  },
  async setPersonAbility(actor: string, id: string, allowed: boolean): Promise<PersonAbilities> {
    if (isMockApi()) {
      for (const a of mockAbilities.groups.flatMap((g) => g.abilities)) if (a.id === id) a.allowed = allowed;
      return structuredClone(mockAbilities);
    }
    return request<PersonAbilities>(`/api/people/${encodeURIComponent(actor)}/abilities`, { method: "PATCH", ...json({ id, allowed }) });
  },

  async resetSoul(id: string, mode: ResetMode): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/souls/${encodeURIComponent(id)}/reset`, post({ mode, confirm: true }));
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
  async getUsage(soulId?: string): Promise<Record<string, unknown>> {
    if (isMockApi()) return mockUsage;
    const qs = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    return rec(await request<Raw>(`/api/usage${qs}`));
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
  async listSchedules(): Promise<Schedule[]> {
    if (isMockApi()) return [];
    return arr<Schedule>(rec(await request<Raw>("/api/schedules")).schedules).filter((s) => s.status !== "completed");
  },
  async changeSchedule(id: string, change: ScheduleChange): Promise<void> {
    await request(`/api/schedules/${encodeURIComponent(id)}`, { method: "PATCH", ...json(change) });
  },
  async deleteSchedule(id: string): Promise<void> {
    await request(`/api/schedules/${encodeURIComponent(id)}`, { method: "DELETE" });
  },
  /** What these assistants promised and what was handed over to them. Schedules have their own list. */
  async listJobs(soulIds: readonly string[]): Promise<Job[]> {
    if (isMockApi()) return mockJobs.filter((j) => soulIds.includes(j.soul_id ?? ""));
    const [promised, handed] = await Promise.all([request<Raw>("/api/promises"), request<Raw>("/api/delegations")]);
    const promises = arr<Raw>(promised.promises).filter((p) => p.kind !== "schedule").map((p): Job => ({ ...normJob(p), state: "later" }));
    return [...arr<Raw>(handed.delegations).map(normJob), ...promises].filter((j) => !j.soul_id || soulIds.includes(j.soul_id));
  },
  /** What the owner or an assistant changed lately, the newest first. */
  async getChanges(): Promise<Change[]> {
    if (isMockApi()) return [];
    return arr<Change>((await request<Raw>("/api/changes")).changes);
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
  async getRoles(): Promise<Record<string, RoleRule>> {
    if (isMockApi()) return structuredClone(mockRoles);
    const rbac = rec(rec(await request<Raw>("/api/rbac")).rbac);
    const words = (v: unknown) => arr<unknown>(v).map((x) => str(x));
    return Object.fromEntries(Object.entries(rec(rbac.roles)).map(([id, r]) => [id, { ...rec(r), base: str(rec(r).base), allow: words(rec(r).allow), deny: words(rec(r).deny) } as RoleRule]));
  },
  async saveRole(id: string, rule: RoleRule): Promise<void> {
    if (isMockApi()) { mockRoles[id] = rule; return; }
    await request("/api/rbac", { method: "PATCH", ...json({ roles: { [id]: rule } }) });
  },
  /** The file changes of a turn, or `null` when none were kept. */
  async getTaskChanges(turnId: string, soulId?: string): Promise<TaskChanges | null> {
    if (isMockApi()) return mockChanges[turnId] ?? { state: "applied", running: false, files: [], skipped: [] };
    const query = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    let raw: Raw;
    try {
      raw = await request<Raw>(`/api/tasks/${encodeURIComponent(turnId)}/changes${query}`);
    } catch (e) {
      // The plugin that keeps the changes knows of none in this turn.
      if (e instanceof ApiRequestError && e.status === 404 && e.data?.plugin_id) return null;
      throw e;
    }
    const changes = asTaskChanges(raw);
    return changes.files.length || changes.skipped.length ? changes : null;
  },
  /** Puts the files back as they were before the turn, or applies the turn again. `force` names files that may be overwritten although they changed since. */
  async setTaskChanges(turnId: string, to: "restore" | "reapply", force: string[], soulId?: string): Promise<TaskChanges> {
    if (isMockApi()) return (mockChanges[turnId] = { state: to === "restore" ? "restored" : "applied", running: false, files: [], skipped: [] });
    return asTaskChanges(await request<Raw>(`/api/tasks/${encodeURIComponent(turnId)}/${to}`, { method: "POST", ...json({ force, soul_id: soulId }) }));
  },
  async checkUpdates(): Promise<Record<string, unknown>> {
    if (isMockApi()) return { ok: true, updates_available: 0, checked_at: new Date().toISOString() };
    return rec(await request<Raw>("/api/update/check"));
  },

  async listPluginContributions(all = false, locale?: string): Promise<PluginContributions> {
    if (isMockApi()) return flattenContributions(mockContributionsGrouped as unknown as Raw, locale);
    // Server returns grouped per-plugin rows; flattenContributions stamps
    // plugin_id/plugin_name per item (the flat read was the live bug).
    const path = all ? "/api/plugins/contributions?visibility=all" : "/api/plugins/contributions";
    return flattenContributions(rec(await request<Raw>(path)), locale);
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
  async pluginUiInvoke(pluginId: string, capability: string, payload: unknown, soulId?: string, place?: string): Promise<unknown> {
    if (isMockApi()) return { ok: true, capability, payload };
    return request(
      `/api/plugins/${encodeURIComponent(pluginId)}/ui/invoke`,
      post({ capability, payload, ...(soulId ? { soul_id: soulId } : {}), ...(place ? { place } : {}) }),
    );
  },
  async listContexts(place: string): Promise<PluginContextLabel[]> {
    if (isMockApi()) return [];
    return arr<PluginContextLabel>(rec(await request<Raw>(`/api/sessions/${encodeURIComponent(place)}/contexts`)).contexts);
  },
  async getContext(pluginId: string, place: string): Promise<PluginContext | null> {
    if (isMockApi()) return null;
    const r = rec(await request<Raw>(`/api/plugins/${encodeURIComponent(pluginId)}/context?place=${encodeURIComponent(place)}`));
    return (r.context as PluginContext | null) ?? null;
  },
  /** `note` is what the assistant is told about a request that ends with the change. */
  async setContext(pluginId: string, place: string, context: PluginContext | null, note: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/plugins/${encodeURIComponent(pluginId)}/context`, { method: "PUT", ...json({ place, context, note }) });
  },
  async getConfig(soulId?: string): Promise<Record<string, unknown>> {
    if (isMockApi()) return { ...mockConfig };
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    const r = rec(await request<Raw>(`/api/config${q}`));
    return { ...rec(r.values), ...r };
  },
  async patchConfig(patch: Record<string, unknown>, soulId?: string): Promise<void> {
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
      return;
    }
    const q = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
    await request(`/api/config${q}`, { method: "PATCH", ...json(expanded) });
  },

  async listProviders(): Promise<ProviderInfo[]> {
    if (isMockApi()) return [...mockProviders];
    const r = rec(await request<Raw>("/api/providers"));
    return arr<Raw>(r.providers).map((p) => ({ ...normProvider(p), enabled: p.enabled !== false }));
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
      key_url: p.key_url ? str(p.key_url) : undefined,
    }));
  },
  /** Resolves `true` when the current model has no enabled provider left. */
  async setProviderEnabled(id: string, enabled: boolean): Promise<boolean> {
    if (isMockApi()) { const p = mockProviders.find((x) => x.id === id); if (p) p.enabled = enabled; return false; }
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}`, { method: "PATCH", ...json({ enabled }) }));
    return r.current_model_unroutable === true;
  },
  async listProviderModels(id: string): Promise<ProviderModelInfo[]> {
    if (isMockApi()) {
      return mockModels.map((m) => ({
        id: m.alias,
        display_name: m.display_name,
        alias: m.alias,
        enabled: !m.retired,
        efforts: m.efforts,
        supports_reasoning: m.supports_reasoning,
      }));
    }
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}/models`));
    return arr<Raw>(r.models).map((m) => ({
      id: str(m.id),
      display_name: str(m.display_name || m.id),
      alias: typeof m.alias === "string" ? m.alias : null,
      enabled: Boolean(m.enabled),
      efforts: Array.isArray(m.efforts) ? m.efforts.map((v) => str(v)) : undefined,
      supports_reasoning: typeof m.supports_reasoning === "boolean" ? m.supports_reasoning : undefined,
      default_max_output_tokens: typeof m.default_max_output_tokens === "number" ? m.default_max_output_tokens : undefined,
      max_output_tokens: typeof m.max_output_tokens === "number" ? m.max_output_tokens : undefined,
    }));
  },
  async setProviderModelEnabled(
    id: string,
    modelId: string,
    enabled: boolean,
  ): Promise<{ alias: string | null; enabled: boolean; created: boolean }> {
    if (isMockApi()) {
      return { alias: `${id}.${modelId}`, enabled, created: enabled };
    }
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}/models`, {
      method: "PATCH",
      ...json({ model_id: modelId, enabled }),
    }));
    return {
      alias: typeof r.alias === "string" ? r.alias : null,
      enabled: Boolean(r.enabled),
      created: Boolean(r.created),
    };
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
      const rawDisplay = (typeof e.resolved_display_name === "string" && e.resolved_display_name.trim()) || (typeof e.display_name === "string" && e.display_name.trim()) || "";
      const rawName = typeof e.name === "string" && e.name.trim() ? e.name.trim() : "";
      const displayName = humanizePluginName(rawDisplay || rawName || id) || id;
      const scopeRaw = e.assistant_scope ? str(e.assistant_scope) : undefined;
      const description = (typeof e.resolved_summary === "string" && e.resolved_summary.trim()) || (typeof e.description === "string" && e.description.trim()) || undefined;
      return {
        id,
        name: displayName,
        display_name: rawDisplay ? humanizePluginName(rawDisplay) : displayName,
        icon_url: e.icon_url ? prefixApiUrl(str(e.icon_url)) : undefined,
        icon_svg: typeof e.icon_svg === "string" && e.icon_svg.trim() ? e.icon_svg : undefined,
        assistant_scope: scopeRaw === "per_assistant" || scopeRaw === "all_assistants" ? scopeRaw : undefined,
        summary: e.summary && typeof e.summary === "object" ? (e.summary as Record<string, string>) : undefined,
        description,
        repo: e.repo ? str(e.repo) : e.release_repo ? str(e.release_repo) : undefined,
        installed: Boolean(e.installed),
        version: e.version ? str(e.version) : undefined,
      };
    });
  },
  async installPlugin(body: { id?: string; repo?: string }): Promise<void> {
    if (isMockApi()) {
      mockPlugins.push({ id: body.id ?? body.repo ?? "plugin-custom", name: body.id ?? body.repo ?? "Custom plugin", status: "stopped", enabled: true });
      return;
    }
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
  async getPluginConfig(id: string, soulId?: string): Promise<{ config: Record<string, unknown>; config_schema?: PluginConfigField[]; config_toml?: string; inherited?: string[] }> {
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
      ...(r.fields ? { inherited: Object.entries(rec(r.fields)).filter(([, f]) => rec(f).inherited === true).map(([key]) => key) } : {}),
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
      };
    });
  },
  async pairPlugin(id: string, soulId?: string): Promise<Interaction> {
    if (isMockApi()) return { id: "mock", kind: { kind: "qr_or_code", qr_data: "mock-qr-payload" }, state: { status: "active" }, asks: { key: "phone" } };
    const { interaction } = await request<{ interaction: Interaction }>(`/api/plugins/${encodeURIComponent(id)}/pair${soulId ? `?soul_id=${encodeURIComponent(soulId)}` : ""}`, post({}));
    return interaction;
  },

  async listApprovals(): Promise<Approval[]> {
    if (isMockApi()) return [...mockApprovals];
    const r = await request<Raw | Raw[]>("/api/approvals");
    return arr<Raw>(Array.isArray(r) ? r : r.approvals).map(normApproval);
  },
  async resolveApproval(id: string, decision: "approved" | "denied", reason?: string): Promise<ApprovalResolution | void> {
    if (isMockApi()) {
      const a = mockApprovals.find((x) => x.id === id);
      if (a) a.status = decision;
      return;
    }
    const result = rec(await request(
      `/api/approvals/${encodeURIComponent(id)}/resolve`,
      post({ approved: decision === "approved", ...(reason ? { reason } : {}) }),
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
    patch: Partial<Pick<CustomSkill, "name" | "description" | "enabled" | "scope" | "source" | "plugin_id" | "tags" | "content">>,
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
  async deleteSkill(slug: string, scope?: string): Promise<void> {
    if (isMockApi()) {
      const idx = mockCustomSkills.findIndex((x) => x.slug === slug);
      if (idx >= 0) mockCustomSkills.splice(idx, 1);
      return;
    }
    await request(`/api/skills/${encodeURIComponent(slug)}${scope ? `?scope=${encodeURIComponent(scope)}` : ""}`, { method: "DELETE" });
  },
  async promoteLearnedSkill(id: string, soulId?: string): Promise<CustomSkill> {
    if (isMockApi()) {
      const learned = mockLearnedSkills.find((x) => x.id === id);
      if (!learned) throw new Error("Learned skill not found");
      const slug = learned.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || id;
      const sk: CustomSkill = {
        slug,
        name: learned.title,
        description: learned.summary,
        enabled: true,
        scope: soulId ? `soul:${soulId}` : "global",
        content: learned.summary || `# ${learned.title}`,
      };
      mockCustomSkills.push(sk);
      learned.promoted_slug = slug;
      return sk;
    }
    const r = rec(await request<Raw>(`/api/skills/learned/${encodeURIComponent(id)}/promote`, post({ soul_id: soulId, scope: soulId ? `soul:${soulId}` : undefined })));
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
  async interaction(id: string): Promise<Interaction | undefined> {
    if (isMockApi()) return undefined;
    const { interactions } = await request<{ interactions: Interaction[] }>("/api/interactions");
    return interactions.find((i) => i.id === id);
  },
  /** A new code, or one for the value that the person gave. */
  async interactionAgain(id: string, params: Record<string, string>): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/interactions/${encodeURIComponent(id)}/again`, post({ params }));
  },
  async cancelInteraction(id: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/interactions/${encodeURIComponent(id)}/cancel`, post({}));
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

  async listBoard(soulId: string, place: string): Promise<BoardItem[]> {
    if (isMockApi()) return mockListBoard(soulId, place);
    const params = new URLSearchParams({ soul_id: soulId, place });
    const r = rec(await request(`/api/board?${params.toString()}`));
    return arr<BoardItem>(r.items);
  },

  async createBoardItem(soulId: string, place: string, input: BoardItemInput): Promise<BoardItem> {
    if (isMockApi()) return mockCreateBoardItem(soulId, place, input);
    const r = rec(await request("/api/board", post({ soul_id: soulId, place, ...input })));
    return r.item as BoardItem;
  },

  async updateBoardItem(soulId: string, place: string, id: string, patch: BoardItemPatch): Promise<BoardItem> {
    if (isMockApi()) return mockUpdateBoardItem(soulId, place, id, patch);
    const r = rec(await request(`/api/board/${encodeURIComponent(id)}`, { method: "PATCH", ...json({ soul_id: soulId, place, ...patch }) }));
    return r.item as BoardItem;
  },

  async deleteBoardItem(soulId: string, place: string, id: string): Promise<void> {
    if (isMockApi()) {
      mockDeleteBoardItem(soulId, place, id);
      return;
    }
    const params = new URLSearchParams({ soul_id: soulId, place });
    await request(`/api/board/${encodeURIComponent(id)}?${params.toString()}`, { method: "DELETE" });
  },


  /** `onConnection(true)` when an attempt to reach the stream failed, `false` once it is open. */
  subscribeEvents(onEvent: (ev: GlobalEvent) => void, onConnection?: (lost: boolean) => void): () => void {
    if (isMockApi()) return () => undefined;
    const controller = new AbortController();
    void (async () => {
      let attempt = 0;
      while (!controller.signal.aborted) {
        const { leads, free } = await turnToListen(controller.signal);
        if (controller.signal.aborted) { free(); break; }
        const connection = new AbortController();
        const end = () => connection.abort();
        controller.signal.addEventListener("abort", end);
        const awake = onPageSleep((asleep) => { if (asleep && !leads) end(); });
        let sawEvent = false;
        let opened = false;
        try {
          const headers = new Headers();
          const csrf = readCsrf();
          if (csrf) headers.set("X-Mono-CSRF", csrf);
          const res = await fetch(prefixApiUrl("/api/events/stream"), { headers, credentials: "same-origin", signal: connection.signal });
          if (res.ok && res.body) {
            opened = true;
            onConnection?.(false);
            await readSseStream(res, (r) => {
              sawEvent = true;
              attempt = 0;
              onEvent(r as GlobalEvent);
            });
          }
        } catch { /* reconnect below unless aborted */ }
        awake();
        controller.signal.removeEventListener("abort", end);
        free();
        if (controller.signal.aborted) break;
        if (connection.signal.aborted) continue;
        if (!opened) onConnection?.(true);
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
