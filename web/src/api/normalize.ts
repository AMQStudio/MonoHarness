// Normalisers that turn raw gateway JSON into the typed shapes in ./types.
import { humanizePluginName } from "../kit/PluginIcon";
import { deriveMessageFields, foldTurn } from "../lib/turnParts";
import { dedupeMediaItems, normalizeMediaPresentation } from "../lib/utils";
import { arr, prefixApiUrl, rec, str, type Raw } from "./http";
import type {
  AliasModel, Approval, Artifact, ArtifactBundleFile, AttachmentInfo, CapabilityUiMeta, MediaDeliveryItem, ParkReason,
  PluginConfigField, PluginInfo, ProviderInfo, ScheduleJob, Session, Soul, TurnEnvelope, TurnPart, TurnQuestionItem, TurnQuestionOption,
  TurnStatus, UiMessage,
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
    avatar_url: (r.avatar_url ?? r.avatarUrl) ? str(r.avatar_url ?? r.avatarUrl) : cfgSoul.avatar_url ? str(cfgSoul.avatar_url) : undefined,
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
export function normSession(r: Raw): Session {
  const lastActivity = parseTimestampMs(r.last_activity_ms) ?? parseTimestampMs(r.updated_at) ?? parseTimestampMs(r.created_at);
  return {
    place: str(r.place ?? r.id),
    soul_id: str(r.soul_id ?? r.soulId ?? r.bot_id),
    title: str(r.title ?? r.place ?? "New chat"),
    created_at: r.created_at ? str(r.created_at) : undefined,
    updated_at: r.updated_at ? str(r.updated_at) : undefined,
    ...(lastActivity !== undefined ? { last_activity_ms: lastActivity } : {}),
    ...(typeof r.active_schedule_count === "number" && Number.isFinite(r.active_schedule_count)
      ? { active_schedule_count: r.active_schedule_count }
      : {}),
    ...(typeof r.has_promise_alert === "boolean" ? { has_promise_alert: r.has_promise_alert } : {}),
    ...(typeof r.unread_count === "number" && Number.isFinite(r.unread_count)
      ? { unread_count: r.unread_count }
      : {}),
    ...(typeof r.manual_title === "boolean" ? { manual_title: r.manual_title } : {}),
    ...(typeof r.pinned === "boolean" ? { pinned: r.pinned } : {}),
  };
}

export function isInternalExpectationFragment(item: Record<string, unknown>): boolean {
  const rawText = str(item.text ?? item.summary ?? item.title ?? item.label).trim().toLowerCase();
  const hasRealSchedule = Boolean(
    str(item.prompt).trim() ||
    str(item.label).trim() ||
    str(item.cron).trim() ||
    item.next_due_ms != null ||
    item.due_ms != null ||
    item.due_at != null,
  );
  if (hasRealSchedule) return false;
  return rawText === "effect" || rawText === "response" || rawText === "";
}

export function normScheduleJob(r: Raw): ScheduleJob {
  const nextDue = parseTimestampMs(r.next_due_ms ?? r.due_ms ?? r.due_at);
  const lastRun = parseTimestampMs(r.last_run_ms ?? r.last_run_at);
  return {
    id: str(r.id ?? r.job_id ?? r.schedule_id ?? "job"),
    ...(r.label ? { label: str(r.label) } : {}),
    ...(r.title ? { title: str(r.title) } : {}),
    ...(r.prompt || r.text || r.message ? { prompt: str(r.prompt ?? r.text ?? r.message) } : {}),
    ...(r.place ? { place: str(r.place) } : {}),
    ...(r.soul_id ? { soul_id: str(r.soul_id) } : {}),
    ...(r.cron ? { cron: str(r.cron) } : {}),
    ...(nextDue !== undefined ? { next_due_ms: nextDue } : {}),
    ...(lastRun !== undefined ? { last_run_ms: lastRun } : {}),
    ...(r.status ? { status: str(r.status) } : {}),
    ...(r.due_at ? { due_at: str(r.due_at) } : {}),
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
    role: r.role === "assistant" ? "assistant" : "user",
    text: str(r.text ?? r.content ?? r.body),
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
    ...(q.multiple === true || r.multiple === true ? { multiple: true } : {}),
    ...(q.custom === false || r.custom === false ? { custom: false } : {}),
    ...(q.answered === true || r.answered === true ? { answered: true } : {}),
    ...(q.dismissed === true || r.dismissed === true ? { dismissed: true } : {}),
    ...(Array.isArray(q.answers) ? { answers: q.answers.map((answer: unknown) => str(answer)).filter(Boolean) } : {}),
  };
}

const PART_KINDS = new Set<string>([
  "speech", "reasoning", "summary", "tool", "tasks", "job", "question", "approval", "artifact", "media", "retry", "notice", "metrics",
]);

/** Validates the closed wire part shape; deep content is trusted from the typed server. */
export function normTurnPart(r: Raw): TurnPart | null {
  if (!str(r.id) || typeof r.seq !== "number" || !PART_KINDS.has(str(r.kind))) return null;
  if (r.kind === "media") return { ...(r as unknown as TurnPart & { kind: "media" }), items: dedupeMediaItems(arr<Raw>(r.items).map(normMediaItem)) };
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
function kindFromMime(mime: unknown): string | undefined {
  const m = typeof mime === "string" ? mime.toLowerCase() : "";
  if (m.includes("html")) return "html";
  if (m.includes("svg")) return "svg";
  if (m.includes("markdown")) return "markdown";
  if (m.includes("json")) return "json";
  return m ? "code" : undefined;
}

export function normBundleFiles(raw: unknown): ArtifactBundleFile[] | undefined {
  const items = arr<Raw>(raw);
  if (!items.length) return undefined;
  return items.map((f) => ({
    path: str(f.path),
    content: str(f.content),
    mime: f.mime ? str(f.mime) : undefined,
    encoding: f.encoding ? str(f.encoding) : undefined,
  }));
}

export function normArtifact(r: Raw): Artifact {
  let nextVersion = 0;
  const versions = arr<Raw>(r.versions).map((v) => ({
    version: (nextVersion += 1, Number(v.version ?? nextVersion)),
    content: str(v.content),
    created_at: v.created_at ? str(v.created_at) : v.created_at_ms != null ? new Date(Number(v.created_at_ms)).toISOString() : undefined,
    bundle_kind: v.bundle_kind === "project" || v.bundle_kind === "single" ? (v.bundle_kind as "project" | "single") : undefined,
    entry_file: v.entry_file ? str(v.entry_file) : undefined,
    files: normBundleFiles(v.files),
    workspace_dir: v.workspace_dir ? str(v.workspace_dir) : undefined,
  }));
  const updatedAtMs = parseTimestampMs(r.updated_at_ms) ?? parseTimestampMs(r.updated_at) ?? parseTimestampMs(r.created_at_ms) ?? parseTimestampMs(r.created_at);
  const files = normBundleFiles(r.files);
  const previewRaw = r.preview && typeof r.preview === "object" ? (r.preview as Raw) : null;
  const bundleKind =
    r.bundle_kind === "project" || r.bundle_kind === "single"
      ? (r.bundle_kind as "project" | "single")
      : files?.length || r.kind === "project"
        ? "project"
        : undefined;
  return {
    id: str(r.id),
    title: str(r.title ?? "Artifact"),
    kind: str(r.kind ?? r.type ?? kindFromMime(r.mime_type) ?? "markdown"),
    content: str(r.content),
    current_version: Number(r.current_version ?? versions.length ?? 1) || 1,
    versions: versions.length ? versions : undefined,
    bundle_kind: bundleKind,
    entry_file: r.entry_file ? str(r.entry_file) : undefined,
    files,
    workspace_dir: r.workspace_dir ? str(r.workspace_dir) : undefined,
    preview: previewRaw
      ? {
          previewable: typeof previewRaw.previewable === "boolean" ? previewRaw.previewable : undefined,
          preview_kind: previewRaw.preview_kind ? str(previewRaw.preview_kind) : undefined,
          entry_file: previewRaw.entry_file ? str(previewRaw.entry_file) : undefined,
          entry_mime: previewRaw.entry_mime ? str(previewRaw.entry_mime) : undefined,
          file_count: previewRaw.file_count != null ? Number(previewRaw.file_count) : undefined,
        }
      : undefined,
    session_place: (r.session_place ?? r.place) ? str(r.session_place ?? r.place) : undefined,
    created_at: r.created_at ? str(r.created_at) : r.created_at_ms != null ? new Date(Number(r.created_at_ms)).toISOString() : undefined,
    updated_at: r.updated_at ? str(r.updated_at) : updatedAtMs !== undefined ? new Date(updatedAtMs).toISOString() : undefined,
    ...(updatedAtMs !== undefined ? { updated_at_ms: updatedAtMs } : {}),
    pinned: Boolean(r.pinned),
    origin: r.origin === "saved" || r.origin === "manual" || r.origin === "auto" ? r.origin : undefined,
  };
}
export function normAliasModel(m: Raw): AliasModel {
  return {
    alias: str(m.alias),
    display_name: str(m.display_name || m.alias),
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

function normI18nMap(raw: unknown): Record<string, string> | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof v === "string" && v.trim()) out[k] = v;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function normCapabilityMeta(raw: unknown): Record<string, CapabilityUiMeta> | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const out: Record<string, CapabilityUiMeta> = {};
  for (const [capId, val] of Object.entries(raw as Record<string, unknown>)) {
    if (!val || typeof val !== "object") continue;
    const recVal = val as Record<string, unknown>;
    const activity = normI18nMap(recVal.activity_label_i18n);
    const completed = normI18nMap(recVal.completed_label_i18n);
    if (activity || completed) {
      out[capId] = {
        ...(activity ? { activity_label_i18n: activity } : {}),
        ...(completed ? { completed_label_i18n: completed } : {}),
      };
    }
  }
  return Object.keys(out).length > 0 ? out : undefined;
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
    assistant_scope: assistantScope,
    ...(capabilities.length > 0 ? { capabilities } : {}),
    capability_meta: normCapabilityMeta(r.capability_meta),
    config_schema: normPluginConfigSchema(r.config_schema),
    managed: r.managed == null ? undefined : Boolean(r.managed),
    runtime_managed_lifecycle: r.runtime_managed_lifecycle == null ? undefined : Boolean(r.runtime_managed_lifecycle),
    version: r.version ? str(r.version) : undefined,
    description: r.description ? str(r.description) : undefined,
    status: str(r.status ?? r.state ?? "stopped"),
    enabled: r.enabled == null ? true : Boolean(r.enabled),
    config_toml: r.config_toml ? str(r.config_toml) : undefined,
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
    ...(places.length ? { places } : {}),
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
