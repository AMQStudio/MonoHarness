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

export type ApprovalState = "awaiting_approval" | "approved" | "denied" | (string & {});

export type PartStatus = "running" | "done" | "error" | "incomplete";
export type IncompleteReason = "cancelled" | "turn_failed" | "retried" | "length" | "filtered";
export type ToolState = "pending" | "running" | "awaiting_approval" | "completed" | "error" | "denied" | "cancelled";
export type TurnStatus = "queued" | "running" | "requires_action" | "completed" | "failed" | "interrupted";
export type ParkReason = "approval" | "question" | "background_job";
export type QuestionState = "pending" | "answered" | "dismissed" | "expired" | "cancelled";
export type ApprovalDecision = "pending" | "approved" | "denied" | "expired";

export interface TurnError {
  code: string;
  message: string;
  detail?: string;
  upstream_status?: number;
}

export interface TurnMetrics {
  input_tokens: number;
  cached_input_tokens: number | null;
  output_tokens: number;
  reasoning_tokens: number | null;
  usage_unknown_calls: number;
  model_calls: number;
  retries: number;
  tool_calls_ok: number;
  tool_calls_failed: number;
  wall_ms: number;
  model_ms: number;
  waiting_user_ms: number;
  waiting_background_ms: number;
  cost_usd: number | null;
  cost_source: "provider" | "price_table" | null;
  model_alias: string;
  provider_route: string;
  effort: string | null;
}

interface PartBase {
  id: string;
  seq: number;
  step: number;
  status: PartStatus;
  incomplete_reason?: IncompleteReason;
  t0: number;
  t1?: number;
}

type PartBody =
  | { kind: "speech"; role: "opening" | "progress" | "final"; text: string }
  | { kind: "reasoning"; text: string; model_ms?: number }
  | { kind: "summary"; text: string }
  | {
      kind: "tool"; call_id: string; name: string; state: ToolState; args?: unknown; result?: unknown;
      is_error?: boolean; plugin_id?: string; approval_id?: string;
      label_i18n?: Record<string, string>; completed_label_i18n?: Record<string, string>;
    }
  | { kind: "tasks"; tasks: TurnTaskInfo[] }
  | { kind: "job"; job_id: string; state: "running" | "exited" | "lost"; command?: string; exit_code?: number; output_preview?: string }
  | { kind: "question"; question: TurnQuestionItem; state: QuestionState }
  | { kind: "approval"; action_id: string; decision: ApprovalDecision }
  | {
      kind: "artifact"; artifact_id: string; title: string; artifact_kind: string; version: number;
      inline?: { mime: string; eligible: boolean; bytes?: number };
    }
  | { kind: "media"; items: MediaDeliveryItem[] }
  | { kind: "retry"; attempt: number; max?: number; reason: string; retry_at?: number; state: "waiting" | "resumed" | "exhausted" }
  | { kind: "notice"; level: "info" | "warn" | "error"; code?: string; text: string }
  | { kind: "metrics"; metrics: TurnMetrics };

/** Closed part union shared with `crates/web/src/turn_fold.rs`. */
export type TurnPart = PartBase & PartBody;

export interface TurnActivity {
  kind: "model" | "tool" | "waiting" | "retrying" | "queued";
  label_key: string;
  tool_name?: string;
  part_id?: string;
  since_ms: number;
  last_event_ms: number;
}

export type TurnEv =
  | { type: "turn.status"; status: TurnStatus; reason?: ParkReason; error?: TurnError }
  | { type: "part.upsert"; part: TurnPart }
  | { type: "part.delta"; part_id: string; field: "text"; delta: string }
  | { type: "turn.activity"; activity: TurnActivity }
  | { type: "session.title"; place: string; title: string }
  | { type: "resync"; status: TurnStatus; reason?: ParkReason; error?: TurnError; parts: TurnPart[]; activity?: TurnActivity };

/** SSE frame payload (`data:`): `seq` counts durable events only. */
export interface TurnEnvelope {
  v: 2;
  turn_id: string;
  seq: number;
  ts: number;
  ev: TurnEv;
}

/** Folded turn state: identical for live, reattach, and history. */
export interface TurnView {
  status: TurnStatus;
  reason?: ParkReason;
  error?: TurnError;
  parts: TurnPart[];
  last_seq: number;
}

export interface UiMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  turn_id?: string;
  /** Turn lifecycle status; `parts` are the single source of truth for rendering. */
  status?: TurnStatus;
  park_reason?: ParkReason;
  parts?: TurnPart[];
  /** Durable turn event envelopes returned by the server for client-side folding. */
  events?: TurnEnvelope[];
  /** In-flight (uncommitted) speech draft of the running turn; never persisted. */
  preview_text?: string;
  /** Latest `turn.activity` (live only; never persisted). */
  activity?: TurnActivity;
  phase?: PhaseKind;
  phase_tool?: string;
  phase_attempt?: number;
  waiting_since?: string;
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
  chat_panels: PluginContribution[];
  message_parts: PluginContribution[];
  composer_actions: PluginContribution[];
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
  const surfaces: ContributionSurface[] = [
    "sidebar_views",
    "right_panels",
    "chat_panels",
    "message_parts",
    "composer_actions",
    "status_bar",
    "settings_sections",
    "commands",
  ];
  const out: PluginContributions = {
    sidebar_views: [],
    right_panels: [],
    chat_panels: [],
    message_parts: [],
    composer_actions: [],
    status_bar: [],
    settings_sections: [],
    commands: [],
  };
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

/** A provider of the model registry (`GET /api/providers`): key state only, never key material. */
export interface ProviderInfo {
  id: string;
  name: string;
  dialect?: string;
  /** `true` when the provider needs no API key. */
  keyless: boolean;
  /** An API key is present (secrets.toml or the provider's env var). */
  configured: boolean;
  key_source?: "secrets" | "env";
  /** First route of the current alias goes to this provider. */
  current: boolean;
  /** `false` when the provider is switched off (`enabled = false` in the registry). */
  enabled?: boolean;
}

/** A provider preset (`GET /api/providers/presets`): data offered by "Add provider". */
export interface ProviderPreset {
  id: string;
  display_name: string;
  dialect?: string;
  /** Local providers that need no API key. */
  keyless: boolean;
  /** The preset's provider is already in the registry. */
  added: boolean;
}

/** A user-supplied custom provider (`POST /api/providers` `{custom}`). */
export interface CustomProviderSpec {
  id: string;
  display_name?: string;
  dialect: string;
  base_url: string;
  /** Env var name holding the key; omit for a keyless provider. */
  api_key_env?: string;
  api_key?: string;
  nested_reasoning?: boolean;
  response_format?: boolean;
  named_tool_choice?: boolean;
  parallel_tool_calls?: boolean;
  output_limit_param?: string;
  omit_output_limit_for_reasoning?: boolean;
}

/** A model alias of the registry (`GET /api/models`); upstream ids are never exposed. */
export interface AliasModel {
  alias: string;
  display_name: string;
  efforts?: string[];
  supports_reasoning?: boolean;
  floating: boolean;
  retired: boolean;
  retired_message?: string;
  /** The globally configured `[model] alias`. */
  current: boolean;
}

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

export interface McpServerInfo {
  id: string;
  enabled: boolean;
  connected?: boolean;
  error?: string | null;
  tools?: string[];
  transport: "stdio" | "streamable_http";
  command?: string | null;
  args: string[];
  url?: string | null;
  env_keys: string[];
  header_keys: string[];
  assistant_scope?: string | null;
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
  status: TurnStatus;
  reason?: ParkReason;
  activity?: TurnActivity;
  finished_at_ms?: number;
  is_tombstone?: boolean;
}

export interface ApprovalResolution {
  turn_id?: string;
  place?: string;
  stream_url?: string;
}

export interface TaskReport {
  status: "completed" | "incomplete" | "failed" | "cancelled";
  result: string;
  artifacts?: { id: string; kind: string; path?: string }[];
  decisions?: string[];
  remaining_work_or_risks?: string[];
  lessons?: { text: string; source_event_ids: number[] }[];
  event_refs?: number[];
}

export interface Delegation {
  id: string;
  from_soul: string;
  to_soul: string;
  status: string;
  report?: TaskReport;
  created_at?: string;
}

/** Stream frames are turn envelopes; the client folds them with `applyEnvelope`. */
export type ChatEvent = TurnEnvelope;

export interface GlobalEvent {
  type: string;
  [key: string]: unknown;
}

export type ThemeSetting = "light" | "dark" | "system";
export type LocaleSetting = "auto" | "en" | "id";
export type ResolvedLocale = "en" | "id";
