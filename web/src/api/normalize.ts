// Normalisers that turn raw gateway JSON into the typed shapes in ./types.
import { humanizePluginName } from "../kit/PluginIcon";
import { deriveMessageFields, foldTurn } from "../lib/turnParts";
import { dedupeMediaItems, normalizeMediaPresentation } from "../lib/utils";
import { arr, prefixApiUrl, rec, str, type Raw } from "./http";
import type { AppNative, Asked, Proposal, Route,
  AliasModel, Approval, ApprovalRequest, AttachmentInfo, MediaDeliveryItem, ParkReason,
  PluginConfigField, PluginInfo, ProviderInfo, Conversation, Job, Soul, TakeoverHolder, TakeoverSource, TakeoverState,
  TurnEnvelope, TurnPart, TurnQuestionItem, TurnQuestionOption, TurnStatus, UiMessage,
} from "./types";

export function normSoul(r: Raw): Soul {
  const cfg = rec(r.config);
  const cfgSoul = rec(cfg.soul);
  const cfgModel = rec(cfg.model);
  return {
    id: str(r.id ?? r.soul_id),
    name: str(r.name ?? r.display_name ?? r.id ?? "Mono"),
    instructions: str(r.instructions ?? cfgSoul.instructions),
    is_default: Boolean(r.is_default ?? r.isDefault ?? r.default),
    model: r.model ? str(r.model) : cfgModel.alias ? str(cfgModel.alias) : undefined,
    effort: r.effort ? str(r.effort) : cfgModel.reasoning_effort ? str(cfgModel.reasoning_effort) : undefined,
    bio: r.bio ? str(r.bio) : cfgSoul.bio ? str(cfgSoul.bio) : undefined,
    avatar_url: rec(r.look).photo ? prefixApiUrl(str(rec(r.look).photo)) : undefined,
    ...(r.trouble ? { trouble: { code: str(rec(r.trouble).code), provider: str(rec(r.trouble).provider) } } : {}),
    ...(r.usage ? { usage: r.usage as unknown as NonNullable<Soul["usage"]> } : {}),
    ...(typeof r.peers === "boolean" ? { peers: r.peers } : {}),
    ...(r.look ? { look: { icon: str(rec(r.look).icon), color: str(rec(r.look).color) } } : {}),
    timezone: r.timezone ? str(r.timezone) : cfgSoul.timezone ? str(cfgSoul.timezone) : undefined,
    created_at: r.created_at ? str(r.created_at) : undefined,
    epoch: typeof r.epoch === "number" ? r.epoch : undefined,
    memory_events: typeof (r.memory_events ?? r.events_count) === "number" ? Number(r.memory_events ?? r.events_count) : undefined,
    memory_facts: typeof (r.memory_facts ?? r.facts_count) === "number" ? Number(r.memory_facts ?? r.facts_count) : undefined,
    memory_embeddings: typeof (r.memory_embeddings ?? r.embeddings_count) === "number" ? Number(r.memory_embeddings ?? r.embeddings_count) : undefined,
  };
}
function parseTimestampMs(v: unknown): number | undefined {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string" && v.trim()) {
    const ms = Date.parse(v);
    if (Number.isFinite(ms)) return ms;
  }
  return undefined;
}
/** Work handed to an assistant (`GET /api/delegations`) or something it will come back to (`GET /api/promises`). */
export function normJob(r: Raw): Job {
  const state = str(r.state ?? r.status);
  const summary = str(rec(r.result).summary);
  const ended = ["completed", "failed", "cancelled"].includes(state);
  return {
    id: str(r.task_id ?? r.id),
    title: str(r.title || r.message || r.text || summary.split("\n")[0]).slice(0, 120),
    state: state === "completed" ? "done" : ended ? "failed" : "running",
    ...(r.receiver_soul_id ?? r.soul_id ? { soul_id: str(r.receiver_soul_id ?? r.soul_id) } : {}),
    ...(r.place ? { place: str(r.place) } : {}),
    ...(ended && summary ? { step: summary.slice(0, 200) } : {}),
    ...(ended && Number(r.updated_at_ms) ? { ended_ms: Number(r.updated_at_ms) } : {}),
  };
}

export function normTakeover(r: Raw, fallbackPlace = ""): TakeoverState {
  const active = Boolean(r.active);
  const holder: TakeoverHolder = r.holder === "owner" || (r.holder !== "assistant" && active) ? "owner" : "assistant";
  const expiresAt = typeof r.expires_at_ms === "number" && Number.isFinite(r.expires_at_ms) ? r.expires_at_ms : null;
  const startedAt = typeof r.started_at_ms === "number" && Number.isFinite(r.started_at_ms) ? r.started_at_ms : null;
  const remaining = typeof r.remaining_seconds === "number" && Number.isFinite(r.remaining_seconds) ? Math.max(0, Math.round(r.remaining_seconds)) : 0;
  const duration = typeof r.duration_minutes === "number" && Number.isFinite(r.duration_minutes) && r.duration_minutes > 0 ? Math.round(r.duration_minutes) : 15;
  const source: TakeoverSource = r.source === "explicit" || r.source === "owner_reply" ? r.source : null;
  return {
    place: str(r.place, fallbackPlace),
    active,
    holder,
    expires_at_ms: expiresAt,
    remaining_seconds: remaining,
    duration_minutes: duration,
    can_reply: r.can_reply === undefined ? true : Boolean(r.can_reply),
    started_at_ms: startedAt,
    source,
  };
}

export function normConversation(r: Raw): Conversation {
  const last = rec(r.last_message);
  const ids = (v: unknown) => arr<unknown>(v).map((id) => str(id));
  const members = ids(r.members);
  const place = str(r.place);
  return {
    place,
    kind: (["contact", "channel", "pair", "app"] as const).find((k) => k === r.kind) ?? "other",
    title: str(r.title),
    members,
    main: str(r.main ?? members[0]),
    last_message: r.last_message ? { text: str(last.text), from: str(last.from), timestamp_ms: Number(last.timestamp_ms) || 0 } : null,
    unread_count: Number(r.unread_count) || 0,
    active_schedule_count: Number(r.active_schedule_count) || 0,
    running: ids(r.running),
    ...(r.level ? { level: str(r.level) as Conversation["level"] } : {}),
    ...(r.director ? { director: str(r.director) } : {}),
    ...(r.folder ? { folder: str(r.folder) } : {}),
    ...(r.trouble ? { trouble: { code: str(rec(r.trouble).code), provider: str(rec(r.trouble).provider) } } : {}),
    ...(r.plugin ? { plugin: str(r.plugin) } : {}),
    ...(r.takeover && typeof r.takeover === "object" ? { takeover: normTakeover(rec(r.takeover), place) } : {}),
  };
}

export function parseEnvelope(r: Raw): TurnEnvelope | null {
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

/** A value of a suggested change as words. */

export function normProposal(r: Raw): Proposal {
  return {
    ...(r as unknown as Proposal),
    ...(r.error ? { reason: str(r.error) } : {}),
    rows: arr<Raw>(r.rows).map((row) => ({ id: str(row.id), name: str(row.name), ...(row.name_id ? { name_id: str(row.name_id) } : {}), ...(row.of ? { of: str(row.of) } : {}), ...(row.consequence_id ? { consequence_id: str(row.consequence_id) } : {}), ...(row.from === null || row.from === undefined ? {} : { from: row.from }), ...("to" in row ? { to: row.to } : {}) })),
  };
}

export function normMessage(r: Raw): UiMessage {
  const events = Array.isArray(r.events) ? arr<Raw>(r.events).map(parseEnvelope).filter((e): e is TurnEnvelope => e !== null) : undefined;
  const parts = Array.isArray(r.parts) ? arr<Raw>(r.parts).map(normTurnPart).filter((p): p is TurnPart => p !== null) : undefined;
  const meta = rec(r.meta);
  const metaError = meta.error && typeof meta.error === "object" ? (meta.error as Raw) : undefined;
  const status = TURN_STATUSES.has(str(r.status)) ? (str(r.status) as TurnStatus) : undefined;
  const tsMs = parseTimestampMs(r.timestamp_ms);
  const createdAt = r.created_at ? str(r.created_at) : tsMs !== undefined ? new Date(tsMs).toISOString() : undefined;
  const mediaItems = dedupeMediaItems(arr<Raw>(r.media).map(normMediaItem));
  const folded = events?.length ? foldTurn(events) : parts && status ? { status, ...(r.park_reason ? { reason: str(r.park_reason) as ParkReason } : {}), parts, last_seq: parts.reduce((m, p) => Math.max(m, p.seq), 0) } : undefined;
  const derived = folded ? deriveMessageFields(folded) : undefined;
  return {
    id: str(r.id ?? crypto.randomUUID?.() ?? "msg"),
    role: r.role === "assistant" ? "assistant" : r.role === "system" ? "system" : "user",
    text: str(r.text ?? r.content ?? r.body),
    ...(r.schedule ? { schedule: str(r.schedule) } : {}),
    ...(r.sender != null ? { sender: str(r.sender) } : {}),
    ...(r.app && typeof r.app === "object" ? { app: { type: "text", ...rec(r.app) } as AppNative } : {}),
    ...(Array.isArray(r.reactions) ? { reactions: arr<Raw>(r.reactions).map((x) => ({ from: str(x.from), emoji: str(x.emoji) })) } : {}),
    ...(r.edited ? { edited: true } : {}),
    ...(r.revoked ? { revoked: true } : {}),
    ...(r.route === null ? { route: null } : r.route ? { route: r.route as unknown as Route } : {}),
    ...(r.about ? { about: { task_id: str(rec(r.about).task_id), title: str(rec(r.about).title) } } : {}),
    ...(r.reply_to && typeof r.reply_to === "object" ? { reply_to: { id: str(rec(r.reply_to).id), from: str(rec(r.reply_to).from), text: str(rec(r.reply_to).text) } } : {}),
    ...(r.react && str(rec(r.react).emoji) ? { react: { emoji: str(rec(r.react).emoji), soul_id: str(rec(r.react).soul_id) } } : {}),
    ...(r.asked ? { asked: (Array.isArray(r.asked) ? arr<Raw>(r.asked) : [rec(r.asked)]).map((a) => ({ ...(a as unknown as Asked), message_ids: arr<unknown>(a.message_ids).map((id) => str(id)) })) } : {}),
    ...(r.proposal ? { proposal: normProposal(rec(r.proposal)) } : {}),
    ...(r.kept ? { kept: { id: str(rec(r.kept).id), text: str(rec(r.kept).text) } } : {}),
    ...(r.asked_in ? { asked_in: str(r.asked_in) } : {}),
    ...(r.linked_place ? { linked: { place: str(r.linked_place), title: str(r.linked_title) } } : {}),
    ...(r.soul_id ? { soul_id: str(r.soul_id) } : {}),
    ...(r.turn_id ? { turn_id: str(r.turn_id) } : {}),
    ...(events?.length ? { events } : {}),
    ...derived,
    attachments: arr<Raw>(r.attachments).map((a) => normAttachment(a)),
    ...(mediaItems.length ? { media: mediaItems } : {}),
    created_at: createdAt,
    ...(meta.started_at ? { started_at: str(meta.started_at) } : {}),
    ...(meta.finished_at ? { finished_at: str(meta.finished_at) } : {}),
    ...(typeof meta.duration_ms === "number" && Number.isFinite(meta.duration_ms) ? { duration_ms: meta.duration_ms } : {}),
    ...(metaError
      ? {
          error: str(metaError.message),
          error_code: str(metaError.code),
          ...(typeof metaError.upstream_status === "number" ? { error_upstream_status: metaError.upstream_status } : {}),
          ...(metaError.detail ? { error_detail: str(metaError.detail) } : {}),
        }
      : {}),
  };
}
export const TURN_STATUSES = new Set<string>(["queued", "running", "requires_action", "completed", "failed", "interrupted"]);
function normMediaItem(r: Raw): MediaDeliveryItem {
  const mime = str(r.mime_type || r.mime);
  const pres = normalizeMediaPresentation(r.presentation ? str(r.presentation) : undefined);
  const filename = str(r.filename || r.name);
  const pathStr = str(r.path || r.file_path || r.staged_path || r.output_path);
  const handleStr = str(r.handle || r.id);
  const blobStr = str(r.blob_ref);
  return {
    ...(r.id ? { id: str(r.id) } : {}),
    kind: str(r.kind || "document"),
    ...(pathStr ? { path: pathStr } : {}),
    ...(blobStr ? { blob_ref: blobStr } : {}),
    ...(handleStr ? { handle: handleStr } : {}),
    ...(r.url ? { url: prefixApiUrl(str(r.url)) } : {}),
    ...(typeof r.content === "string" ? { content: r.content } : {}),
    ...(filename ? { filename } : {}),
    ...(mime ? { mime_type: mime } : {}),
    ...(r.size_bytes != null && Number.isFinite(Number(r.size_bytes)) ? { size_bytes: Number(r.size_bytes) } : {}),
    ...(r.caption ? { caption: str(r.caption) } : {}),
    ...(r.title ? { title: str(r.title) } : {}),
    ...(pres ? { presentation: pres } : {}),
  };
}
export function normQuestionItem(r: Raw): TurnQuestionItem | null {
  const q = rec(r.question && typeof r.question === "object" ? r.question : r);
  const id = str(q.id || r.interaction_id || r.question_id || r.id);
  const header = str(q.header || r.header || r.title);
  const questionText = str(q.question || r.question_text || r.prompt || r.message);
  if (!id && !questionText) return null;
  const rawOptions = Array.isArray(q.options) ? q.options : Array.isArray(r.options) ? r.options : [];
  const options: TurnQuestionOption[] = rawOptions
    .map((opt): TurnQuestionOption | null => {
      if (typeof opt === "string") return opt.trim() ? { label: opt.trim() } : null;
      if (!opt || typeof opt !== "object") return null;
      const o = opt as Raw;
      const label = str(o.label || o.title || o.value);
      if (!label) return null;
      const desc = o.description != null && str(o.description) ? str(o.description) : undefined;
      return desc ? { label, description: desc } : { label };
    })
    .filter((opt): opt is TurnQuestionOption => opt !== null);
  return {
    id: id || "question",
    header: header || "Question",
    question: questionText,
    options,
    ...(arr<Raw>(q.fields).length > 0 ? { fields: arr<Raw>(q.fields).map((f) => ({
      key: str(f.key), label: str(f.label) || str(f.key), description: str(f.description), options: arr<unknown>(f.options).map((o) => str(o)).filter(Boolean),
      default_value: f.default_value == null ? null : str(f.default_value), required: f.required === true,
    })) } : {}),
    ...(q.multiple === true || r.multiple === true ? { multiple: true } : {}),
    ...(q.custom === false || r.custom === false ? { custom: false } : {}),
    ...(q.secret === true ? { secret: true } : {}),
    ...(q.connects ? { connects: str(q.connects) } : {}),
    ...(q.answered === true || r.answered === true ? { answered: true } : {}),
    ...(q.dismissed === true || r.dismissed === true ? { dismissed: true } : {}),
    ...(Array.isArray(q.answers) ? { answers: q.answers.map((answer: unknown) => str(answer)).filter(Boolean) } : {}),
  };
}

const PART_KINDS = new Set<string>([
  "speech", "reasoning", "summary", "message", "tool", "tasks", "job", "question", "approval", "artifact", "media", "retry", "notice", "metrics", "plugin_part",
]);

/** Validates the closed wire part shape; deep content is trusted from the typed server. */
export function normTurnPart(r: Raw): TurnPart | null {
  if (!str(r.id) || typeof r.seq !== "number" || !PART_KINDS.has(str(r.kind))) return null;
  if (r.kind === "media") return { ...(r as unknown as TurnPart & { kind: "media" }), items: dedupeMediaItems(arr<Raw>(r.items).map(normMediaItem)) };
  if (r.kind === "message") return { ...(r as unknown as TurnPart & { kind: "message" }), text: str(r.text), attachments: arr<Raw>(r.attachments).map(normAttachment) };
  if (r.kind === "question") {
    const question = normQuestionItem(rec(r.question));
    return question ? { ...(r as unknown as TurnPart & { kind: "question" }), question } : null;
  }
  return r as unknown as TurnPart;
}
export function normAttachment(r: Raw): AttachmentInfo {
  const mime = str(r.mime_type || r.mime);
  const handle = str(r.handle || r.id);
  const filename = str(r.filename || r.original_filename || r.name || handle || "file");
  return {
    handle,
    filename,
    mime_type: mime,
    size_bytes: Number(r.size_bytes ?? r.sizeBytes ?? 0),
    kind: mime.startsWith("image/") || r.kind === "image" ? "image" : "file",
    url: r.url ? prefixApiUrl(str(r.url)) : undefined,
  };
}

export function normAliasModel(m: Raw): AliasModel {
  return {
    alias: str(m.alias),
    display_name: str(m.display_name || m.alias),
    ...(m.provider ? { provider: str(m.provider) } : {}),
    efforts: Array.isArray(m.efforts) ? (m.efforts as unknown[]).filter((v): v is string => typeof v === "string") : undefined,
    supports_reasoning: typeof m.supports_reasoning === "boolean" ? m.supports_reasoning : undefined,
    floating: Boolean(m.floating),
    retired: Boolean(m.retired),
    retired_message: m.retired_message ? str(m.retired_message) : undefined,
    current: Boolean(m.current),
  };
}

export function normProvider(r: Raw): ProviderInfo {
  return {
    id: str(r.id),
    name: str(r.label || r.id),
    dialect: r.dialect ? str(r.dialect) : undefined,
    keyless: Boolean(r.keyless),
    configured: Boolean(r.key_set),
    key_source: r.key_source === "secrets" || r.key_source === "env" ? r.key_source : undefined,
    current: Boolean(r.current),
    address: r.address ? str(r.address) : undefined,
    last_call: r.last_call ? { ok: Boolean(rec(r.last_call).ok), reason: rec(r.last_call).reason ? str(rec(r.last_call).reason) : undefined } : undefined,
  };
}
function normLocalizedMap(v: unknown): Record<string, string> | string | undefined {
  if (typeof v === "string") return v;
  if (!v || typeof v !== "object" || Array.isArray(v)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, val] of Object.entries(v as Raw)) {
    if (typeof val === "string" && val.trim()) out[k] = val;
  }
  return Object.keys(out).length ? out : undefined;
}

export function normPluginConfigSchema(raw: unknown): PluginConfigField[] | undefined {
  const items = arr<Raw>(raw);
  if (!items.length) return undefined;
  return items
    .map((f): PluginConfigField | null => {
      const key = str(f.key).trim();
      if (!key) return null;
      return {
        key,
        type: str(f.type ?? f.field_type ?? "string"),
        label: normLocalizedMap(f.label),
        description: normLocalizedMap(f.description),
        default: f.default,
        required: Boolean(f.required),
        secret: Boolean(f.secret) || str(f.type ?? f.field_type) === "secret",
        options: Array.isArray(f.options) ? (f.options as unknown[]).map((o) => str(o)).filter(Boolean) : undefined,
      };
    })
    .filter((f): f is PluginConfigField => f !== null);
}

export function normPlugin(r: Raw): PluginInfo {
  const id = str(r.id);
  const rawDisplay = r.display_name ? str(r.display_name).trim() : "";
  const rawName = r.name ? str(r.name).trim() : "";
  const displayName = humanizePluginName(rawDisplay || rawName || id) || id;
  const scopeRaw = r.assistant_scope ? str(r.assistant_scope) : undefined;
  const assistantScope =
    scopeRaw === "per_assistant" || scopeRaw === "all_assistants" ? scopeRaw : undefined;
  const capabilities = arr<unknown>(r.capabilities).map((c) => str(c)).filter(Boolean);
  return {
    id,
    name: displayName,
    display_name: rawDisplay ? humanizePluginName(rawDisplay) : displayName,
    icon_url: r.icon_url ? prefixApiUrl(str(r.icon_url)) : undefined,
    icon_svg: typeof r.icon_svg === "string" && r.icon_svg.trim() ? r.icon_svg : undefined,
    ...(r.kind === "tool" || r.kind === "link" ? { kind: r.kind } : {}),
    assistant_scope: assistantScope,
    summary: r.summary && typeof r.summary === "object" ? (r.summary as Record<string, string>) : undefined,
    ...(capabilities.length > 0 ? { capabilities } : {}),
    config_schema: normPluginConfigSchema(r.config_schema),
    managed: r.managed == null ? undefined : Boolean(r.managed),
    runtime_managed_lifecycle: r.runtime_managed_lifecycle == null ? undefined : Boolean(r.runtime_managed_lifecycle),
    version: r.version ? str(r.version) : undefined,
    description: r.description ? str(r.description) : undefined,
    status: str(r.status ?? r.state ?? "stopped"),
    enabled: r.enabled == null ? true : Boolean(r.enabled),
    config_toml: r.config_toml ? str(r.config_toml) : undefined,
    assistants: arr<string>(r.assistants),
    needs: arr<string>(r.needs),
    needs_pairing: r.needs_pairing == null ? arr<string>(r.needs).includes("pairing") : Boolean(r.needs_pairing),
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
export function normApproval(r: Raw): Approval {
  const payload = r.payload ?? (r.canonical_payload_utf8 ? normPayloadText(str(r.canonical_payload_utf8)) : undefined);
  const humanPrompt = typeof r.human_prompt === "string" && r.human_prompt.trim() ? r.human_prompt.trim() : undefined;
  const soulName = typeof r.soul_name === "string" && r.soul_name.trim() ? r.soul_name.trim() : undefined;
  const places = arr<unknown>(r.places).map((p) => str(p)).filter(Boolean);
  return {
    id: str(r.id ?? r.action_id),
    soul_id: r.soul_id ? str(r.soul_id) : undefined,
    soul_name: soulName,
    ...(typeof r.chat === "string" ? { chat: r.chat } : {}),
    ...(places.length ? { places } : {}),
    action: r.action ? str(r.action) : r.capability_id ? str(r.capability_id) : undefined,
    summary: r.summary ? str(r.summary) : typeof r.payload === "string" ? r.payload : undefined,
    human_prompt: humanPrompt,
    ...(typeof r.warning === "string" && r.warning.trim() ? { warning: r.warning.trim() } : {}),
    ...(typeof r.label === "string" && r.arguments !== undefined
      ? {
          request: {
            label: r.label,
            arguments: r.arguments,
            ...(typeof r.subject === "string" ? { subject: r.subject } : {}),
            ...(r.context ? { context: r.context as ApprovalRequest["context"] } : {}),
            ...(typeof r.kind === "string" ? { kind: r.kind as ApprovalRequest["kind"] } : {}),
            ...(r.activity && typeof r.activity === "object" ? { activity: r.activity as ApprovalRequest["activity"] } : {}),
          },
        }
      : {}),
    risk_tier: r.risk_tier ? str(r.risk_tier) : undefined,
    h_act: r.h_act ?? r.H_act ? str(r.h_act ?? r.H_act) : undefined,
    payload,
    status: str(r.status ?? "pending"),
    created_at: r.created_at ? str(r.created_at) : typeof r.timestamp_ms === "number" ? new Date(r.timestamp_ms).toISOString() : undefined,
  };
}
