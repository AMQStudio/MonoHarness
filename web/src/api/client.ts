import { humanizePluginName } from "../kit/PluginIcon";
import { dedupeMediaItems, normalizeMediaPresentation, trimSlashes } from "../lib/utils";
import {
  mockActivity, mockApprovals, mockArtifacts, mockAuthState, mockConfig, mockConfigSchema,
  mockContributionsGrouped, mockCustomSkills, mockDelegations, mockDoctor, mockHiddenPluginUi, mockJobs, mockLearnedSkills, mockLogin, mockLogout, mockMarketplace, mockPluginSkills,
  mockMessages, mockModelPreferences, mockPeople, mockPlugins, mockPolicy, mockPromises, mockProviders, mockRbac, mockUsage,
  mockSessions, mockSouls, mockStatus, mockStreamChat, mockUpload, mockWorkspaceFiles,
  mockRegister as mockRegisterAuth,
} from "./mock";
import type {
  ActiveTurn, Approval, ApprovalResolution, Artifact, ArtifactBundleFile, ArtifactPreviewInfo, AttachmentInfo, AuthResult, AuthState, CapabilityUiMeta, ChatEvent, ConfigSchema, CustomSkill,
  Delegation, GlobalEvent, LearnedSkill, MarketplaceEntry, MediaDeliveryItem, ModelPreference, ModelPreferencesMap, PluginConfigField, PluginContributions, PluginInfo,
  ProviderInfo, ProviderModel, RbacState, ResetMode, ScheduleJob, Session, SetupStatus, SkillsState,
  Soul, StatusResponse, ToolCallInfo, TurnPart, TurnQuestionItem, TurnQuestionOption, TurnTaskInfo, UiMessage, WorkspaceFileEntry,
} from "./types";
import { expandDottedPatch, flattenContributions } from "./types";
import { committedTurnText, upsertTurnPart } from "../lib/turnParts";

export { expandDottedPatch, flattenContributions };

let monoApiBasePrefix = "";
export function setMonoApiBasePrefix(prefix: string): void {
  let end = prefix.length;
  while (end > 0 && prefix.charCodeAt(end - 1) === 47) end -= 1;
  monoApiBasePrefix = prefix.slice(0, end);
}
export function getMonoApiBasePrefix(): string {
  return monoApiBasePrefix;
}
function prefixApiUrl(url: string): string {
  return url.startsWith("/api/") && monoApiBasePrefix ? `${monoApiBasePrefix}${url}` : url;
}

export function buildWorkspaceFileUrl(
  path: string,
  options?: { soulId?: string; pluginId?: string; download?: boolean },
): string {
  const params = new URLSearchParams();
  params.set("path", path);
  if (options?.soulId) params.set("soul_id", options.soulId);
  if (options?.pluginId) params.set("plugin_id", options.pluginId);
  if (options?.download) params.set("download", "1");
  return prefixApiUrl(`/api/workspace/file?${params.toString()}`);
}

export function isMockApi(): boolean {
  // Consumer-neutral mock switch: localStorage only, so the same source runs
  // under Vite and other bundlers/consumers without build-tool env leaks.
  // Set localStorage mono_mock_api=1 to preview.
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
  const cfg = rec(r.config);
  const cfgSoul = rec(cfg.soul);
  const cfgModel = rec(cfg.model);
  return {
    id: str(r.id ?? r.soul_id),
    name: str(r.name ?? r.display_name ?? r.id ?? "Mono"),
    instructions: str(r.instructions ?? cfgSoul.instructions),
    is_default: Boolean(r.is_default ?? r.isDefault ?? r.default),
    model: r.model ? str(r.model) : cfgModel.model ? str(cfgModel.model) : undefined,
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
function normSession(r: Raw): Session {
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

function normScheduleJob(r: Raw): ScheduleJob {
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
function normToolCallInfo(t: Raw): ToolCallInfo {
  const activity = normI18nMap(t.activity_label_i18n);
  const completed = normI18nMap(t.completed_label_i18n);
  const pluginId = t.plugin_id ? str(t.plugin_id) : undefined;
  return {
    id: str(t.id ?? t.toolCallId ?? t.call_id ?? "tool"),
    name: str(t.name ?? t.toolName ?? t.tool_name ?? "tool"),
    args: t.args,
    result: t.result,
    is_error: Boolean(t.is_error ?? t.isError),
    status: t.status ? str(t.status) : undefined,
    ...(pluginId ? { plugin_id: pluginId } : {}),
    ...(activity ? { activity_label_i18n: activity } : {}),
    ...(completed ? { completed_label_i18n: completed } : {}),
  };
}

function dedupeToolCallsChronological(calls: ToolCallInfo[]): ToolCallInfo[] {
  const out: ToolCallInfo[] = [];
  const idxById = new Map<string, number>();
  for (const tc of calls) {
    const at = tc.id ? idxById.get(tc.id) : undefined;
    if (at !== undefined) out[at] = { ...out[at], ...tc };
    else {
      if (tc.id) idxById.set(tc.id, out.length);
      out.push(tc);
    }
  }
  return out;
}

function normMessage(r: Raw): UiMessage {
  const parts = Array.isArray(r.parts)
    ? arr<Raw>(r.parts).reduce<TurnPart[]>((ordered, raw) => {
        const part = normTurnPart(raw);
        return part ? upsertTurnPart(ordered, part) : ordered;
      }, [])
    : undefined;
  const toolCalls = dedupeToolCallsChronological(arr<Raw>(r.tool_calls ?? r.toolCalls).map(normToolCallInfo));
  const rawSteps = arr<Raw>(r.steps);
  const steps = rawSteps.length > 0
    ? rawSteps.map((st, i) => ({
        id: str(st.id ?? `step-${i + 1}`),
        index: typeof st.index === "number" ? st.index : i + 1,
        reasoning: st.reasoning ? str(st.reasoning) : undefined,
        text: st.text ? str(st.text) : undefined,
        tool_calls: dedupeToolCallsChronological(arr<Raw>(st.tool_calls ?? st.toolCalls).map(normToolCallInfo)),
      })).filter((st) => st.reasoning || st.tool_calls.length > 0 || st.text)
    : undefined;
  const stepToolCalls = steps?.flatMap((st) => st.tool_calls) ?? [];
  const mergedToolCalls = dedupeToolCallsChronological([...toolCalls, ...stepToolCalls]);
  const bgTasks = arr<Raw>(r.bg_tasks ?? r.bgTasks).map((b) => ({
    id: str(b.id ?? b.job_id ?? "bg"),
    command: b.command ? str(b.command) : undefined,
    status: str(b.status || "exited"),
    ...(b.exit_code != null && Number.isFinite(Number(b.exit_code)) ? { exit_code: Number(b.exit_code) } : {}),
    ...(b.output_preview != null ? { output_preview: str(b.output_preview) } : {}),
  }));
  const tasks = arr<Raw>(r.tasks).map((t) => ({
    id: str(t.id ?? t.task_id ?? t.title ?? "task"),
    title: str(t.title ?? t.label ?? t.id ?? "task"),
    status: str(t.status || "pending"),
    ...(t.detail ? { detail: str(t.detail) } : {}),
  }));
  const questions = arr<Raw>(r.questions).map((q) => normQuestionItem(q)).filter((q): q is TurnQuestionItem => q !== null);
  const tsMs = parseTimestampMs(r.timestamp_ms);
  const createdAt = r.created_at
    ? str(r.created_at)
    : tsMs !== undefined
      ? new Date(tsMs).toISOString()
      : undefined;
  const mediaItems = dedupeMediaItems(arr<Raw>(r.media).map(normMediaItem));
  const exitReason = r.exit_reason ? str(r.exit_reason) : undefined;
  const approvalState = r.approval_state ? str(r.approval_state) : exitReason === "awaiting_approval" ? "awaiting_approval" : undefined;
  const thinkingChunksText = arr<unknown>(r.thinking_chunks).map((c) => str(c).trim()).filter(Boolean).join("\n\n");
  const reasoningText =
    (r.reasoning ? str(r.reasoning) : "") ||
    steps?.map((s) => s.reasoning ?? "").filter(Boolean).join("\n\n") ||
    thinkingChunksText ||
    undefined;
  return {
    id: str(r.id ?? crypto.randomUUID?.() ?? "msg"),
    role: r.role === "assistant" ? "assistant" : "user",
    text: parts ? committedTurnText(parts) : str(r.text ?? r.content ?? r.body),
    ...(r.turn_id ? { turn_id: str(r.turn_id) } : {}),
    ...(parts ? { parts } : {}),
    ...(r.pending === true || r.status === "running" || str(r.status).startsWith("waiting_") ? { pending: true } : {}),
    reasoning: reasoningText,
    ...(steps && steps.length > 0 ? { steps } : {}),
    ...(mergedToolCalls.length ? { tool_calls: mergedToolCalls } : {}),
    ...(bgTasks.length ? { bg_tasks: bgTasks } : {}),
    ...(tasks.length ? { tasks } : {}),
    ...(questions.length ? { questions } : {}),
    ...(exitReason ? { exit_reason: exitReason } : {}),
    ...(approvalState ? { approval_state: approvalState } : {}),
    ...(r.phase ? { phase: str(r.phase) } : {}),
    ...(r.phase_tool ? { phase_tool: str(r.phase_tool) } : {}),
    ...(typeof r.phase_attempt === "number" ? { phase_attempt: r.phase_attempt } : {}),
    attachments: arr<Raw>(r.attachments).map((a) => normAttachment(a)),
    ...(mediaItems.length ? { media: mediaItems } : {}),
    created_at: createdAt,
    ...(r.started_at ? { started_at: str(r.started_at) } : {}),
    ...(r.finished_at ? { finished_at: str(r.finished_at) } : {}),
    ...(typeof r.duration_ms === "number" && Number.isFinite(r.duration_ms) ? { duration_ms: r.duration_ms } : {}),
    ...(r.error ? { error: str(r.error) } : {}),
    ...(r.error_code ? { error_code: str(r.error_code) } : {}),
    ...(typeof r.error_upstream_status === "number" && Number.isFinite(r.error_upstream_status)
      ? { error_upstream_status: r.error_upstream_status }
      : {}),
    ...(r.error_detail ? { error_detail: str(r.error_detail) } : {}),
  };
}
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
function normQuestionItem(r: Raw): TurnQuestionItem | null {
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

function normTurnTask(raw: unknown): TurnTaskInfo | null {
  const r = rec(raw);
  const id = str(r.id ?? r.task_id);
  const title = str(r.title ?? r.label ?? id);
  if (!id && !title) return null;
  return {
    id: id || title,
    title: title || id,
    status: str(r.status || "pending"),
    ...(r.detail ? { detail: str(r.detail) } : {}),
  };
}

function normTurnPart(r: Raw): TurnPart | null {
  const id = str(r.id);
  if (!id || typeof r.seq !== "number" || !Number.isSafeInteger(r.seq)) return null;
  const identity = { id, seq: r.seq };
  switch (r.kind) {
    case "speech": {
      const role = r.role;
      return (role === "opening" || role === "progress" || role === "final") && typeof r.text === "string"
        ? { ...identity, kind: "speech", role, text: r.text }
        : null;
    }
    case "summary":
      return typeof r.text === "string" && r.text.trim() ? { ...identity, kind: "summary", text: r.text } : null;
    case "tool":
      return { ...identity, kind: "tool", tool_call: normToolCallInfo(rec(r.tool_call)) };
    case "tasks":
      return {
        ...identity, kind: "tasks",
        tasks: arr<Raw>(r.tasks).map(normTurnTask).filter((task): task is TurnTaskInfo => task !== null),
      };
    case "job": {
      const job = rec(r.job);
      return {
        ...identity, kind: "job",
        job: {
          id: str(job.job_id ?? job.id ?? id),
          status: str(job.status || "running"),
          ...(job.command ? { command: str(job.command) } : {}),
          ...(typeof job.exit_code === "number" ? { exit_code: job.exit_code } : {}),
          ...(job.output_preview ? { output_preview: str(job.output_preview) } : {}),
        },
      };
    }
    case "question": {
      const question = normQuestionItem(rec(r.question));
      return question ? { ...identity, kind: "question", question } : null;
    }
    case "approval":
      return r.action_id ? { ...identity, kind: "approval", action_id: str(r.action_id), status: str(r.status, "awaiting_approval") } : null;
    case "artifact": {
      const artifact = rec(r.artifact);
      return artifact.id ? {
        ...identity, kind: "artifact",
        artifact: { id: str(artifact.id), title: str(artifact.title), kind: str(artifact.kind) },
      } : null;
    }
    case "media":
      return { ...identity, kind: "media", items: dedupeMediaItems(arr<Raw>(r.items).map(normMediaItem)) };
    default:
      return null;
  }
}
function normAttachment(r: Raw): AttachmentInfo {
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

function normBundleFiles(raw: unknown): ArtifactBundleFile[] | undefined {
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
function normModel(m: Raw): ProviderModel {
  return {
    id: str(m.id),
    name: m.name ? str(m.name) : undefined,
    provider: m.provider ? str(m.provider) : undefined,
    supports_reasoning: typeof m.supports_reasoning === "boolean" ? m.supports_reasoning : undefined,
    supported_efforts: Array.isArray(m.supported_efforts)
      ? (m.supported_efforts as unknown[]).filter((v): v is string => typeof v === "string")
      : undefined,
    enabled_in_selector: typeof m.enabled_in_selector === "boolean" ? m.enabled_in_selector : undefined,
    default_effort: m.default_effort ? str(m.default_effort) : undefined,
  };
}

export function normProvider(r: Raw): ProviderInfo {
  const configured = Boolean(r.configured ?? r.key_set ?? r.logged_in ?? r.has_secret ?? r.hasSecret);
  const displayName = r.display_name ? str(r.display_name).trim() : undefined;
  return {
    id: str(r.id),
    name: str(displayName || r.name || r.label || r.id),
    display_name: displayName || undefined,
    configured,
    enabled: r.enabled == null ? configured : Boolean(r.enabled),
    managed: r.managed == null ? undefined : Boolean(r.managed),
    custom: r.custom == null ? undefined : Boolean(r.custom),
    current: Boolean(r.current),
    model_count: Number(r.model_count ?? (Array.isArray(r.models) ? (r.models as unknown[]).length : 0)),
    keyless: r.keyless == null ? undefined : Boolean(r.keyless),
    default_model: r.default_model ? str(r.default_model) : undefined,
    models: arr<Raw>(r.models).map(normModel),
    docs_url: r.docs_url ? str(r.docs_url) : undefined,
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

function normPluginConfigSchema(raw: unknown): PluginConfigField[] | undefined {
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

function normPlugin(r: Raw): PluginInfo {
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
function normApproval(r: Raw): Approval {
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

export class ApiRequestError extends Error {
  readonly status: number;
  readonly code?: string;
  constructor(message: string, status: number, code?: string) {
    super(message);
    this.name = "ApiRequestError";
    this.status = status;
    this.code = code;
  }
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
      let eventType = "";
      for (const line of chunk.split("\n")) {
        if (line.startsWith("event:")) {
          eventType = line.slice(6).trim();
          continue;
        }
        if (!line.startsWith("data:")) continue;
        const payload = line.slice(5).trim();
        if (!payload || payload === "[DONE]") continue;
        try {
          const parsed = JSON.parse(payload) as Raw;
          if (eventType && !parsed.type) parsed.type = eventType;
          onEvent(parsed);
        } catch { /* skip partial */ }
      }
    }
  }
}

export function toChatEvent(r: Raw): ChatEvent | null {
  const type = str(r.type);
  if (type === "turn_started" && r.turn_id) {
    return { type, turn_id: str(r.turn_id) };
  }
  if (type === "turn_part" && r.turn_id) {
    const part = normTurnPart(rec(r.part));
    return part ? { type, turn_id: str(r.turn_id), part } : null;
  }
  if (type === "delta" || type === "text_delta" || type === "draft") {
    const deltaObj = r.delta && typeof r.delta === "object" ? (r.delta as Raw) : null;
    return { type: "delta", text: str(r.text ?? deltaObj?.text ?? r.delta) };
  }
  if (type === "reasoning" || type === "reasoning_delta") {
    const deltaObj = r.delta && typeof r.delta === "object" ? (r.delta as Raw) : null;
    return { type: "reasoning", text: str(r.text ?? deltaObj?.text ?? r.delta) };
  }
  if (type === "phase") {
    const phase = str(r.phase ?? r.stage ?? "reasoning");
    const toolName = r.tool_name ?? r.toolName ?? r.tool;
    const attempt = r.attempt != null && Number.isFinite(Number(r.attempt)) ? Number(r.attempt) : undefined;
    const detail = r.detail != null && str(r.detail) ? str(r.detail) : undefined;
    return {
      type: "phase",
      phase,
      ...(toolName ? { tool_name: str(toolName) } : {}),
      ...(attempt !== undefined ? { attempt } : {}),
      ...(detail ? { detail } : {}),
    };
  }
  if (type === "session_title" && r.title) {
    return { type: "session_title", place: r.place ? str(r.place) : undefined, title: str(r.title) };
  }
  if (type === "approval_requested") {
    return {
      type: "approval_requested",
      action_id: r.action_id ? str(r.action_id) : undefined,
      soul_id: r.soul_id ? str(r.soul_id) : undefined,
      place: r.place ? str(r.place) : undefined,
      verdict: r.verdict ? str(r.verdict) : undefined,
    };
  }
  if (type === "soul_created" || type === "agent_created") {
    return {
      type: "soul_created",
      ...(r.soul_id ? { soul_id: str(r.soul_id) } : r.id ? { soul_id: str(r.id) } : {}),
      ...(r.place ? { place: str(r.place) } : {}),
    };
  }
  if (type === "schedule_fired" || type === "promise_alert" || type === "schedule_due") {
    return {
      type: type === "promise_alert" ? "promise_alert" : "schedule_fired",
      ...(r.place ? { place: str(r.place) } : {}),
      ...(r.text || r.label || r.title ? { text: str(r.text || r.label || r.title), label: str(r.label || r.title) } : {}),
    };
  }
  if (type === "tool_call" || type === "tool_start" || type === "tool_started") {
    const t = rec(r.tool_call ?? r.toolCall ?? r);
    const activity = normI18nMap(t.activity_label_i18n ?? r.activity_label_i18n);
    const completed = normI18nMap(t.completed_label_i18n ?? r.completed_label_i18n);
    const pluginId = t.plugin_id ?? r.plugin_id;
    const toolCall: ToolCallInfo = {
      id: str(t.id ?? "tool"),
      name: str(t.name ?? t.tool_name ?? "tool"),
      args: t.args,
      result: t.result,
      ...(pluginId ? { plugin_id: str(pluginId) } : {}),
      ...(activity ? { activity_label_i18n: activity } : {}),
      ...(completed ? { completed_label_i18n: completed } : {}),
    };
    return { type: "tool_call", tool_call: toolCall };
  }
  if (type === "tool_result") {
    const t = rec(r.tool_call ?? r.toolCall ?? r);
    const activity = normI18nMap(t.activity_label_i18n ?? r.activity_label_i18n);
    const completed = normI18nMap(t.completed_label_i18n ?? r.completed_label_i18n);
    const pluginId = t.plugin_id ?? r.plugin_id;
    const toolCall: ToolCallInfo = {
      id: str(t.id ?? "tool"),
      name: str(t.name ?? t.tool_name ?? "tool"),
      args: t.args,
      result: t.result,
      status: t.status ? str(t.status) : "ok",
      is_error: Boolean(t.is_error),
      ...(pluginId ? { plugin_id: str(pluginId) } : {}),
      ...(activity ? { activity_label_i18n: activity } : {}),
      ...(completed ? { completed_label_i18n: completed } : {}),
    };
    return { type: "tool_result", tool_call: toolCall };
  }
  if (type === "bg_started") {
    return {
      type: "bg_started",
      job_id: str(r.job_id ?? r.id ?? "bg"),
      command: r.command ? str(r.command) : undefined,
      status: r.status ? str(r.status) : "running",
    };
  }
  if (type === "bg_wait" || type === "bg_running") {
    return {
      type: "bg_update",
      job_id: str(r.job_id ?? r.id ?? "bg"),
      status: r.status ? str(r.status) : "running",
      output_preview: r.output_preview != null ? str(r.output_preview) : undefined,
    };
  }
  if (type === "bg_update") {
    return {
      type: "bg_update",
      job_id: str(r.job_id ?? r.id ?? "bg"),
      status: r.status ? str(r.status) : undefined,
      output_preview: r.output_preview != null ? str(r.output_preview) : undefined,
    };
  }
  if (type === "bg_exited") {
    const exitCode = r.exit_code != null && Number.isFinite(Number(r.exit_code)) ? Number(r.exit_code) : undefined;
    return {
      type: "bg_exited",
      job_id: str(r.job_id ?? r.id ?? "bg"),
      status: r.status ? str(r.status) : "exited",
      ...(exitCode !== undefined ? { exit_code: exitCode } : {}),
      output_preview: r.output_preview != null ? str(r.output_preview) : undefined,
    };
  }
  if (type === "task_update") {
    const normTask = (raw: unknown): TurnTaskInfo | null => {
      if (!raw || typeof raw !== "object") return null;
      const obj = raw as Raw;
      const id = str(obj.id ?? obj.task_id);
      const title = str(obj.title ?? obj.label ?? id);
      if (!id && !title) return null;
      const detail = obj.detail != null && str(obj.detail) ? str(obj.detail) : undefined;
      return {
        id: id || title,
        title: title || id,
        status: str(obj.status || "pending"),
        ...(detail ? { detail } : {}),
      };
    };
    const tasks = Array.isArray(r.tasks)
      ? r.tasks.map(normTask).filter((t): t is TurnTaskInfo => t !== null)
      : undefined;
    const task = normTask(r.task ?? (r.id || r.title ? r : null));
    if (!task && !tasks) return null;
    return {
      type: "task_update",
      ...(task ? { task } : {}),
      ...(tasks ? { tasks } : {}),
    };
  }
  if (type === "question_asked" || type === "interaction_request") {
    const item = normQuestionItem(r);
    if (!item) return null;
    return { type: "question_asked", question: item };
  }
  if (type === "question_answered" || type === "interaction_resolved") {
    const questionId = str(r.question_id || r.interaction_id || r.id);
    if (!questionId) return null;
    const answers = Array.isArray(r.answers) ? r.answers.map((a) => str(a)).filter(Boolean) : undefined;
    return {
      type: "question_answered",
      question_id: questionId,
      ...(answers ? { answers } : {}),
      ...(r.dismissed ? { dismissed: true } : {}),
    };
  }
  if (type === "media") {
    const rawList = Array.isArray(r.items)
      ? r.items
      : Array.isArray(r.attachments)
        ? r.attachments
        : r.kind || r.path || r.url || r.content || r.blob_ref || r.handle
          ? [r]
          : [];
    const items = arr<Raw>(rawList).map(normMediaItem);
    if (items.length === 0) return null;
    return { type: "media", items };
  }
  if (type === "turn_exit") {
    return {
      type: "turn_exit",
      exit_reason: str(r.exit_reason ?? r.reason ?? "stop"),
      detail: r.detail != null && str(r.detail) ? str(r.detail) : undefined,
    };
  }
  if (type === "artifact") return { type: "artifact", artifact: normArtifact(rec(r.artifact ?? r)) };
  if (type === "error") {
    const code = r.code != null && str(r.code) ? str(r.code) : undefined;
    const upstream = r.upstream_status != null && Number.isFinite(Number(r.upstream_status)) ? Number(r.upstream_status) : undefined;
    const rawDetail = r.technical_detail ?? r.detail;
    const detail = rawDetail != null && str(rawDetail) ? str(rawDetail) : undefined;
    return {
      type: "error",
      message: str(r.user_message ?? r.message ?? (typeof r.error === "string" ? r.error : undefined) ?? "Stream error"),
      ...(code ? { code } : {}),
      ...(upstream !== undefined ? { upstream_status: upstream } : {}),
      ...(detail ? { detail } : {}),
    };
  }
  if (type === "done") return { type: "done" };
  return null;
}

async function* consumeChatSse(res: Response, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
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
    if (body.model?.trim()) modelPatch.model = body.model;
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
    if (body.model?.trim()) modelPatch.model = body.model;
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
    return arr<Raw>(r.turns).map((t) => {
      const ph = t.phase && typeof t.phase === "object" ? (t.phase as Raw) : null;
      return {
        turn_id: str(t.turn_id),
        soul_id: str(t.soul_id),
        place: str(t.place),
        started_at_ms: Number(t.started_at_ms ?? 0),
        phase: ph
          ? {
              phase: str(ph.phase, "waiting_model"),
              ...(ph.tool_name ? { tool_name: str(ph.tool_name) } : {}),
              ...(ph.attempt != null ? { attempt: Number(ph.attempt) } : {}),
              ...(ph.detail ? { detail: str(ph.detail) } : {}),
            }
          : null,
        thinking_chunks: arr<unknown>(t.thinking_chunks).map((c) => str(c)),
        draft_text: str(t.draft_text),
        status: str(t.status, "running"),
        finished_at_ms: typeof t.finished_at_ms === "number" ? t.finished_at_ms : undefined,
        is_tombstone: Boolean(t.is_tombstone),
      };
    });
  },

  async *streamTurn(turnId: string, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
    if (isMockApi()) return;
    const headers = new Headers();
    const csrf = readCsrf();
    if (csrf) headers.set("X-Mono-CSRF", csrf);
    const res = await fetch(prefixApiUrl(`/api/turns/${encodeURIComponent(turnId)}/stream`), {
      headers, credentials: "same-origin", signal,
    });
    if (!res.ok) throw new Error(`Turn stream failed (${res.status})`);
    yield* consumeChatSse(res, signal);
  },

  async cancelChat(place: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/sessions/${encodeURIComponent(place)}/cancel`, post({})).catch(() => undefined);
  },
  async regenerate(place: string): Promise<void> {
    if (isMockApi()) return;
    await request(`/api/sessions/${encodeURIComponent(place)}/regenerate`, post({})).catch(() => undefined);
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

  async createCustomProvider(body: { id?: string; name: string; base_url?: string; api_key?: string }): Promise<ProviderInfo> {
    if (isMockApi()) {
      const p: ProviderInfo = { id: (body.id ?? body.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")) || "custom", name: body.name, configured: Boolean(body.api_key), models: [] };
      mockProviders.push(p);
      return p;
    }
    return normProvider(rec(await request<Raw>("/api/providers/custom", post(body))));
  },
  async discoverProviderModels(id: string): Promise<ProviderModel[]> {
    return this.listProviderModels(id, true);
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
    const r = await this.workspaceInvoke("workspace.list_dir", { path }, soulId, pluginId);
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
    await this.workspaceInvoke("workspace.mkdir", { path }, soulId, pluginId);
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
    await this.workspaceInvoke("workspace.rename", { from, to, overwrite }, soulId, pluginId);
  },
  async workspaceDelete(path: string, recursive = true, soulId?: string, pluginId = "workspace"): Promise<void> {
    if (isMockApi()) {
      for (let i = mockWorkspaceFiles.length - 1; i >= 0; i -= 1) {
        const p = mockWorkspaceFiles[i].entry.path;
        if (p === path || p.startsWith(`${path}/`)) mockWorkspaceFiles.splice(i, 1);
      }
      return;
    }
    await this.workspaceInvoke("workspace.delete", { path, recursive }, soulId, pluginId);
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
    const r = await this.workspaceInvoke("workspace.read_binary", { path }, soulId, pluginId);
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
    await this.workspaceInvoke("workspace.write_binary", { path, content_base64: contentBase64 }, soulId, pluginId);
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
      "artifact.preview_info",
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
    const r = await request<Raw | Raw[]>("/api/providers");
    const current = Array.isArray(r) ? {} : rec(r.current);
    return arr<Raw>(Array.isArray(r) ? r : r.providers).map((row) => {
      const provider = normProvider(row);
      if (provider.id === current.provider && typeof current.model === "string") {
        provider.current_model = current.model;
      }
      return provider;
    });
  },
  async setProviderSecret(id: string, apiKey: string): Promise<void> {
    if (isMockApi()) { const p = mockProviders.find((x) => x.id === id); if (p) { p.configured = true; p.enabled = true; } return; }
    await request(`/api/providers/${encodeURIComponent(id)}/secret`, post({ api_key: apiKey }));
  },
  async toggleProvider(id: string, enabled?: boolean): Promise<void> {
    if (isMockApi()) {
      const p = mockProviders.find((x) => x.id === id);
      if (p && !p.managed) p.enabled = enabled ?? !p.enabled;
      return;
    }
    await request(`/api/providers/${encodeURIComponent(id)}/toggle`, post(enabled === undefined ? {} : { enabled }));
  },
  async deleteProvider(id: string): Promise<void> {
    if (isMockApi()) {
      const idx = mockProviders.findIndex((x) => x.id === id && !x.managed);
      if (idx >= 0) mockProviders.splice(idx, 1);
      return;
    }
    await request(`/api/providers/${encodeURIComponent(id)}`, { method: "DELETE" });
  },
  async testProvider(id: string): Promise<{ ok: boolean; message?: string; model_count?: number }> {
    if (isMockApi()) return { ok: true, message: "Connection OK (mock)", model_count: mockProviders.find((p) => p.id === id)?.models?.length ?? 0 };
    const r = rec(await request<Raw>(`/api/providers/${encodeURIComponent(id)}/test`, post({})));
    return { ok: Boolean(r.ok ?? r.success ?? true), message: r.message ? str(r.message) : typeof r.error === "string" ? r.error : undefined, model_count: r.model_count != null ? Number(r.model_count) : undefined };
  },
  async listProviderModels(id: string, refresh = false): Promise<ProviderModel[]> {
    if (isMockApi()) return mockProviders.find((p) => p.id === id)?.models ?? [];
    const path = `/api/providers/${encodeURIComponent(id)}/models`;
    const r = await request<Raw | Raw[]>(refresh ? `${path}?refresh=1` : path);
    return arr<Raw>(Array.isArray(r) ? r : r.models).map(normModel);
  },
  async getModelPreferences(): Promise<ModelPreferencesMap> {
    if (isMockApi()) return { ...mockModelPreferences };
    const r = rec(await request<Raw>("/api/models/preferences"));
    const rawPrefs = rec(r.preferences ?? r);
    const out: ModelPreferencesMap = {};
    for (const [key, val] of Object.entries(rawPrefs)) {
      const entry = rec(val);
      const pref: ModelPreference = {};
      if (typeof entry.enabled_in_selector === "boolean") pref.enabled_in_selector = entry.enabled_in_selector;
      if (typeof entry.default_effort === "string" && entry.default_effort.trim()) pref.default_effort = entry.default_effort;
      out[key] = pref;
    }
    return out;
  },
  async saveModelPreferences(preferences: ModelPreferencesMap): Promise<ModelPreferencesMap> {
    if (isMockApi()) {
      for (const [k, v] of Object.entries(preferences)) {
        mockModelPreferences[k] = { ...(mockModelPreferences[k] ?? {}), ...v };
      }
      return { ...mockModelPreferences };
    }
    const r = rec(await request<Raw>("/api/models/preferences", { method: "PUT", ...json({ preferences }) }));
    return rec(r.preferences) as ModelPreferencesMap;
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
    try {
      await request("/api/plugins/install", post(body));
    } catch (e) {
      const status = (e as { status?: number } | null)?.status;
      const msg = e instanceof Error ? e.message : "";
      if (
        body.from_source === undefined &&
        Boolean(body.repo || body.id) &&
        (status === 404 || /404|not found|no release|asset/i.test(msg))
      ) {
        await request("/api/plugins/install", post({ ...body, from_source: true }));
        return;
      }
      throw e;
    }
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
