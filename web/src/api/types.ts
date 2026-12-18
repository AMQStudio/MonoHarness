export interface StatusResponse {
  version: string;
  csrf_token: string;
  default_soul_id: string;
  needs_setup: boolean;
  gateway_online: boolean;
  pending_approvals: number;
}

export interface SetupStatus {
  needs_setup: boolean;
}

export interface Soul {
  id: string;
  name: string;
  instructions: string;
  bio?: string;
  avatar_url?: string;
  is_default: boolean;
  model?: string;
  effort?: string;
  timezone?: string;
  created_at?: string;
  /** Registry optimistic-concurrency epoch (`souls.update` token). */
  epoch?: number;
  memory_events?: number;
  memory_facts?: number;
  memory_embeddings?: number;
}

/** Built-in local owner auth (`GET /api/auth/state`). */
export interface AuthState {
  registered: boolean;
  authenticated: boolean;
  username?: string;
  needs_setup?: boolean;
}

export interface AuthResult {
  ok: boolean;
  username?: string;
  needs_setup?: boolean;
  message?: string;
}

export interface Session {
  place: string;
  soul_id: string;
  title: string;
  created_at?: string;
  updated_at?: string;
  last_activity_ms?: number;
  active_schedule_count?: number;
  has_promise_alert?: boolean;
  unread_count?: number;
  manual_title?: boolean;
  pinned?: boolean;
}

export interface CustomSkill {
  slug: string;
  name: string;
  description?: string;
  enabled: boolean;
  source?: "custom" | "plugin" | (string & {});
  plugin_id?: string;
  scope?: string;
  soul_id?: string;
  tags?: string[];
  content: string;
  updated_at?: string;
}

export interface LearnedSkill {
  id: string;
  title: string;
  summary?: string;
  source?: "learned" | (string & {});
  lifecycle: "Trial" | "Active" | "Stable" | "Retired" | (string & {});
  success_count?: number;
  failure_count?: number;
  success_rate?: number;
  soul_id?: string;
  promoted_slug?: string;
}

export interface SkillsState {
  custom_skills: CustomSkill[];
  plugin_skills?: CustomSkill[];
  learned_skills: LearnedSkill[];
}

export interface ScheduleJob {
  id: string;
  label?: string;
  title?: string;
  prompt?: string;
  place?: string;
  soul_id?: string;
  cron?: string;
  next_due_ms?: number;
  last_run_ms?: number;
  status?: string;
  due_at?: string;
}

export interface CapabilityUiMeta {
  activity_label_i18n?: Record<string, string>;
  completed_label_i18n?: Record<string, string>;
}

export interface ToolCallInfo {
  id: string;
  name: string;
  args?: unknown;
  result?: unknown;
  is_error?: boolean;
  status?: string;
  plugin_id?: string;
  activity_label_i18n?: Record<string, string>;
  completed_label_i18n?: Record<string, string>;
}

export interface AttachmentInfo {
  handle: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  kind: "image" | "file";
  url?: string;
}

export interface MediaDeliveryItem {
  id?: string;
  kind: "image" | "video" | "audio" | "voice" | "document" | "interactive_html" | "mermaid" | "svg" | (string & {});
  path?: string;
  blob_ref?: string;
  handle?: string;
  url?: string;
  content?: string;
  filename?: string;
  mime_type?: string;
  size_bytes?: number;
  caption?: string;
  title?: string;
  /** `inline` = chat-bubble only. `artifact` = durable artifact pane delivery. */
  presentation?: "inline" | "artifact";
}

export interface BgTaskInfo {
  id: string;
  command?: string;
  status: "running" | "exited" | "killed" | "failed" | string;
  exit_code?: number;
  output_preview?: string;
}

export interface TurnTaskInfo {
  id: string;
  title: string;
  status: "pending" | "in_progress" | "completed" | "failed" | string;
  detail?: string;
}

export interface TurnQuestionOption {
  label: string;
  description?: string;
}

export interface TurnQuestionItem {
  id: string;
  header: string;
  question: string;
  options: TurnQuestionOption[];
  multiple?: boolean;
  custom?: boolean;
  answered?: boolean;
  dismissed?: boolean;
  answers?: string[];
}

export type PhaseKind = "reasoning" | "tool_call" | "retry" | "waiting_model" | "waiting_for_question" | (string & {});

/** One chronological step of a turn: thought → its tool calls (Wave 5 #21). */
export interface TurnStepInfo {
  id: string;
  index?: number;
  reasoning?: string;
  text?: string;
  tool_calls?: ToolCallInfo[];
}

export type ApprovalState = "awaiting_approval" | "approved" | "denied" | (string & {});

type TurnPartContent =
  | { kind: "speech"; role: "opening" | "progress" | "final"; text: string }
  | { kind: "summary"; text: string }
  | { kind: "tool"; tool_call: ToolCallInfo }
  | { kind: "tasks"; tasks: TurnTaskInfo[] }
  | { kind: "job"; job: BgTaskInfo }
  | { kind: "question"; question: TurnQuestionItem }
  | { kind: "approval"; action_id: string; status: ApprovalState }
  | { kind: "artifact"; artifact: Pick<Artifact, "id" | "title" | "kind"> }
  | { kind: "media"; items: MediaDeliveryItem[] };

export type TurnPart = { id: string; seq: number } & TurnPartContent;

export interface UiMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  turn_id?: string;
  parts?: TurnPart[];
  preview_text?: string;
  reasoning?: string;
  /** Interleaved chronological steps (preferred over the flat reasoning blob). */
  steps?: TurnStepInfo[];
  phase?: PhaseKind;
  phase_tool?: string;
  phase_attempt?: number;
  phase_detail?: string;
  /** ISO time the turn started waiting (approval/question/background); drives the Waiting timer. */
  waiting_since?: string;
  tool_calls?: ToolCallInfo[];
  bg_tasks?: BgTaskInfo[];
  tasks?: TurnTaskInfo[];
  questions?: TurnQuestionItem[];
  exit_reason?: string;
  approval_state?: ApprovalState;
  attachments?: AttachmentInfo[];
  media?: MediaDeliveryItem[];
  artifact_ids?: string[];
  /** Source domains backing this answer (grounding pills), when known. */
  sources?: string[];
  started_at?: string;
  finished_at?: string;
  duration_ms?: number;
  created_at?: string;
  pending?: boolean;
  error?: string;
  error_code?: string;
  error_upstream_status?: number;
  error_detail?: string;
}

/** One row of `GET /api/config/schema` (mirrors gateway SettingDescriptor). */
export interface SettingDescriptor {
  key: string;
  label: string;
  description: string;
  section: string;
  subsection: string;
  kind:
    | { type: "bool" }
    | { type: "enum"; options: { value: string; label: string; description?: string }[] }
    | { type: "number"; min: number; max: number; is_float: boolean }
    | { type: "text" }
    | { type: "path"; must_exist?: boolean }
    | { type: "list" }
    | { type: "map" }
    | { type: "secret"; env_hint?: string }
    | string;
  tier: "primary" | "advanced" | string;
  apply_mode: "live" | "restart_required" | string;
  default_value?: unknown;
  optional?: boolean;
  managed_by_view?: string;
  security_sensitive?: boolean;
}

export interface ConfigSchema {
  version?: number;
  sections: { id: string; label: string; description?: string }[];
  settings: SettingDescriptor[];
  exclusions?: { key: string; reason: string }[];
}

/** RBAC matrix (`GET/PATCH /api/rbac`). Values: "allow" | "deny" | "fallback". */
export interface RbacState {
  roles: string[];
  domains: string[];
  custom_patterns: string[];
  /** capability -> role -> decision */
  matrix: Record<string, Record<string, string>>;
  actors: { id: string; kind?: string; roles?: string[] }[];
  places: { id: string; roles?: string[] }[];
}

/** VS Code-style plugin UI contributions (`GET /api/plugins/contributions`). */
export interface PluginContribution {
  id: string;
  plugin_id: string;
  plugin_name?: string;
  title: string;
  entry?: string;
  icon?: string;
}

export interface PluginContributions {
  sidebar_views: PluginContribution[];
  right_panels: PluginContribution[];
  status_bar: PluginContribution[];
  settings_sections: PluginContribution[];
  commands: PluginContribution[];
}

export type ContributionSurface = keyof PluginContributions;

/** Visibility-preference key for one contribution (hide/show toggler). */
export function contributionVisibilityKey(pluginId: string, surface: ContributionSurface, contributionId: string): string {
  return `${pluginId}:${surface}:${contributionId}`;
}

type RawRecord = Record<string, unknown>;
const asRec = (v: unknown): RawRecord => (v && typeof v === "object" ? (v as RawRecord) : {});
const asStr = (v: unknown, fallback = ""): string =>
  typeof v === "string" ? v : v == null ? fallback : String(v);
const asArr = <T,>(v: unknown): T[] => (Array.isArray(v) ? (v as T[]) : []);

/**
 * Flattens the server's grouped plugin-contributions payload
 * (`{contributions: [{plugin_id, plugin_name, sidebar_views, ...}]}` —
 * the exact `GET /api/plugins/contributions` shape) into per-surface
 * lists, stamping `plugin_id`/`plugin_name` onto every item. Also accepts
 * the legacy flat top-level shape. This is the one place the grouped →
 * flat contract lives; both the live client and the mock use it.
 */
export function flattenContributions(r: RawRecord): PluginContributions {
  const surfaces: ContributionSurface[] = ["sidebar_views", "right_panels", "status_bar", "settings_sections", "commands"];
  const out: PluginContributions = { sidebar_views: [], right_panels: [], status_bar: [], settings_sections: [], commands: [] };
  const stamp = (surface: ContributionSurface, items: unknown, pluginId: string, pluginName?: string) => {
    for (const c of asArr<RawRecord>(items)) {
      out[surface].push({
        id: asStr(c.id),
        plugin_id: asStr(c.plugin_id ?? c.pluginId ?? pluginId),
        plugin_name: pluginName ? asStr(pluginName) : c.plugin_name ? asStr(c.plugin_name) : undefined,
        title: asStr(c.title ?? c.id),
        entry: c.entry ? asStr(c.entry) : undefined,
        icon: c.icon ? asStr(c.icon) : undefined,
      });
    }
  };
  const groups = asArr<RawRecord>(r.contributions);
  if (groups.length > 0) {
    for (const g of groups) {
      const pluginId = asStr(g.plugin_id ?? g.pluginId);
      const pluginName = g.plugin_name ? asStr(g.plugin_name) : undefined;
      for (const surface of surfaces) stamp(surface, g[surface], pluginId, pluginName);
    }
  } else {
    for (const surface of surfaces) stamp(surface, r[surface], "");
  }
  return out;
}

/**
 * Expands flat dotted config keys (`"valve.mode"`) into nested sections
 * (`{valve: {mode: ...}}`). The gateway merges nested TOML sections and
 * the soul allowlist only accepts nested shapes; flat dotted keys were
 * the root cause of the approval-preset HTTP 400s. Non-dotted keys and
 * already-nested values pass through unchanged.
 */
export function expandDottedPatch(patch: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(patch)) {
    if (!key.includes(".")) {
      const existing = asRec(out[key]);
      if (value && typeof value === "object" && !Array.isArray(value) && Object.keys(existing).length > 0) {
        out[key] = { ...existing, ...(value as RawRecord) };
      } else if (out[key] === undefined) {
        out[key] = value;
      }
      continue;
    }
    const parts = key.split(".");
    let node: RawRecord = out;
    for (const part of parts.slice(0, -1)) {
      const next = asRec(node[part]);
      node[part] = next;
      node = next;
    }
    node[parts[parts.length - 1]] = value;
  }
  return out;
}

export type ResetMode = "soft" | "hard";

export interface ArtifactBundleFile {
  path: string;
  content: string;
  mime?: string;
  encoding?: "utf-8" | "base64" | string;
}

export interface ArtifactPreviewSummary {
  previewable?: boolean;
  preview_kind?: string;
  entry_file?: string;
  entry_mime?: string;
  file_count?: number;
}

export interface ArtifactPreviewInfo {
  id: string;
  title?: string;
  version?: number;
  bundle_kind?: "single" | "project";
  previewable?: boolean;
  preview_kind?: string;
  entry_file?: string;
  entry_mime?: string;
  entry_content?: string;
  files?: ArtifactBundleFile[];
}

export interface WorkspaceFileEntry {
  name: string;
  path: string;
  kind: "file" | "dir";
  size_bytes?: number;
  modified_ms?: number;
  mime?: string;
}

export interface ArtifactVersion {
  version: number;
  content: string;
  created_at?: string;
  bundle_kind?: "single" | "project";
  entry_file?: string;
  files?: ArtifactBundleFile[];
  workspace_dir?: string;
}

export interface Artifact {
  id: string;
  title: string;
  kind: string; // html | markdown | code | svg | doc | project
  content: string;
  current_version: number;
  versions?: ArtifactVersion[];
  bundle_kind?: "single" | "project";
  entry_file?: string;
  files?: ArtifactBundleFile[];
  workspace_dir?: string;
  preview?: ArtifactPreviewSummary;
  session_place?: string;
  created_at?: string;
  updated_at?: string;
  updated_at_ms?: number;
  pinned?: boolean;
  origin?: "auto" | "manual" | "saved";
}

export interface ProviderInfo {
  id: string;
  name: string;
  display_name?: string;
  configured: boolean;
  enabled?: boolean;
  managed?: boolean;
  custom?: boolean;
  current?: boolean;
  current_model?: string;
  model_count?: number;
  keyless?: boolean;
  default_model?: string;
  models?: ProviderModel[];
  docs_url?: string;
}

export interface ProviderModel {
  id: string;
  name?: string;
  provider?: string;
  supports_reasoning?: boolean;
  supported_efforts?: string[];
  enabled_in_selector?: boolean;
  default_effort?: "low" | "medium" | "high" | string;
}

export interface ModelPreference {
  enabled_in_selector?: boolean;
  default_effort?: "low" | "medium" | "high" | string;
}

export type ModelPreferencesMap = Record<string, ModelPreference>;

export interface PluginConfigField {
  key: string;
  type: "string" | "boolean" | "number" | "select" | "secret" | "string_list" | string;
  label?: Record<string, string> | string;
  description?: Record<string, string> | string;
  default?: unknown;
  required?: boolean;
  secret?: boolean;
  options?: string[];
}

export interface PluginInfo {
  id: string;
  name: string;
  display_name?: string;
  icon_url?: string;
  icon_svg?: string;
  assistant_scope?: "all_assistants" | "per_assistant";
  capabilities?: string[];
  capability_meta?: Record<string, CapabilityUiMeta>;
  config_schema?: PluginConfigField[];
  managed?: boolean;
  runtime_managed_lifecycle?: boolean;
  version?: string;
  description?: string;
  status: string; // running | stopped | error | ...
  enabled: boolean;
  config_toml?: string;
  /** Supervisor readiness needs (e.g. `"pairing"`, `"secret:<NAME>"`). */
  needs?: string[];
  /** True when the plugin declares a pairing need — drives the generic pairing UI. */
  needs_pairing?: boolean;
}

export interface MarketplaceEntry {
  id: string;
  name: string;
  display_name?: string;
  icon_url?: string;
  icon_svg?: string;
  assistant_scope?: "all_assistants" | "per_assistant";
  description?: string;
  repo?: string;
  from_source?: boolean;
  installed?: boolean;
  version?: string;
}

export interface Approval {
  id: string;
  soul_id?: string;
  soul_name?: string;
  places?: string[];
  action?: string;
  summary?: string;
  human_prompt?: string;
  risk_tier?: string; // R0..R3
  h_act?: string;
  payload?: unknown;
  status: string; // pending | approved | denied
  created_at?: string;
}

export interface ActiveTurn {
  turn_id: string;
  soul_id: string;
  place: string;
  started_at_ms: number;
  phase?: {
    phase: PhaseKind;
    tool_name?: string;
    attempt?: number;
    detail?: string;
  } | null;
  thinking_chunks: string[];
  draft_text: string;
  status: "running" | "completed" | "failed" | string;
  finished_at_ms?: number;
  is_tombstone?: boolean;
}

export interface ApprovalResolution {
  turn_id?: string;
  place?: string;
  stream_url?: string;
}

export interface Delegation {
  id: string;
  from_soul: string;
  to_soul: string;
  status: string;
  result_summary?: string;
  created_at?: string;
}

export type ChatEvent =
  | { type: "turn_started"; turn_id: string }
  | { type: "turn_part"; turn_id: string; part: TurnPart }
  | { type: "delta"; text: string }
  | { type: "reasoning"; text: string }
  | { type: "phase"; phase: PhaseKind; tool_name?: string; attempt?: number; detail?: string }
  | { type: "tool_call"; tool_call: ToolCallInfo }
  | { type: "tool_result"; tool_call: ToolCallInfo }
  | { type: "bg_started"; job_id: string; command?: string; status?: string }
  | { type: "bg_update"; job_id: string; status?: string; output_preview?: string }
  | { type: "bg_exited"; job_id: string; status?: string; exit_code?: number; output_preview?: string }
  | { type: "task_update"; task?: TurnTaskInfo; tasks?: TurnTaskInfo[] }
  | { type: "question_asked"; question: TurnQuestionItem }
  | { type: "question_answered"; question_id: string; answers?: string[]; dismissed?: boolean }
  | { type: "media"; items: MediaDeliveryItem[] }
  | { type: "turn_exit"; exit_reason: string; detail?: string }
  | { type: "artifact"; artifact: Artifact }
  | { type: "session_title"; place?: string; title: string }
  | { type: "approval_requested"; action_id?: string; soul_id?: string; place?: string; verdict?: string }
  | { type: "soul_created"; soul_id?: string; place?: string }
  | { type: "schedule_fired"; place?: string; text?: string; label?: string }
  | { type: "promise_alert"; place?: string; text?: string; label?: string }
  | { type: "done" }
  | { type: "error"; message: string; code?: string; upstream_status?: number; detail?: string };

export interface GlobalEvent {
  type: string;
  [key: string]: unknown;
}

export type ThemeSetting = "light" | "dark" | "system";
export type LocaleSetting = "auto" | "en" | "id";
export type ResolvedLocale = "en" | "id";
