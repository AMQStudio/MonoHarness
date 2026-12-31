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
  /** Why the file with the model accounts could not be read: its path and the mistake. */
  registry_error?: string;
}

/** Whom the harness took a message to be for, and why. `null` on a message while that is being found out. */
export interface Route { to: string[]; in_turn: boolean; sure: boolean; why: string; note?: string }
/** One assistant asked another while it answered. */
export interface Asked { pair_place: string; to: string; message_ids: string[]; reused: boolean; cost_usd: number; state: "running" | "done" | "stopped" | "failed"; /** A task given away: the result comes later. */ handed?: boolean }
/** A change an assistant suggests; only the person applies it. */
export interface Proposal {
  proposal_id: string;
  title: string;
  risk: "light" | "normal" | "risky";
  consequence?: string;
  /** `name_id` and `consequence_id` are the words in Indonesian. */
  rows: { id?: string; name: string; name_id?: string; /** What it changes: an assistant, a channel. */ of?: string; consequence_id?: string; /** Values as the server knows them. */ from?: unknown; /** Missing when the change is about the whole thing, as in a deletion. */ to?: unknown }[];
  secret?: { name: string; hint: string };
  state: "open" | "applied" | "cancelled" | "replaced" | "undone" | "failed";
  /** Whether an applied change can be taken back as a whole. */
  undoable?: boolean;
  /** Why nothing was changed, when it failed. */
  reason?: string;
}

/** The beginning of a message that somebody replies to; `from` is an assistant’s id, or `person`. */
export interface Quoted { id: string; from: string; text: string }

export interface FoundMessage { place: string; message_id: string; soul_id: string; text: string; timestamp_ms: number }

/** What a person writes about an assistant; `null` takes a value away. */
export type SoulBody = Partial<Omit<Soul, "bio" | "avatar_url">> & { bio?: string | null; avatar_url?: string | null; config_patch?: Record<string, unknown> };

export interface Usage { today: number; month: number; limit: number | null; tokens_today?: number; tokens_month?: number; unpriced?: boolean }

export interface Soul {
  id: string;
  name: string;
  instructions: string;
  bio?: string;
  avatar_url?: string;
  /** Icon and colour somebody chose for it. */
  look?: { icon: string; color: string };
  /** Why it cannot answer at the moment. */
  trouble?: { code: string; provider: string } | null;
  /** What it cost, in dollars. */
  /** What it used, in dollars and tokens. `unpriced`: part of it went to a model whose price is not known. */
  usage?: Usage;
  /** Whether it may ask other assistants, and be asked. */
  peers?: boolean;
  daily_limit?: number | null;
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
  /** `false` when this browser did not come through the link printed in the terminal. */
  can_register?: boolean;
}

export interface AuthResult {
  ok: boolean;
  username?: string;
  needs_setup?: boolean;
  message?: string;
  code?: string;
}

/** Work beside the conversation: something handed over to an assistant, or a promise it still has to keep. */
export interface Job {
  id: string;
  title: string;
  state: "running" | "later" | "done" | "failed";
  soul_id?: string;
  place?: string;
  /** What it does now, or what came out. */
  step?: string;
  ended_ms?: number;
}

/** What people with a role may do; the patterns name abilities, `*` stands for any ending. */
export interface RoleRule { base: string; allow: string[]; deny: string[]; label?: string }

/** Who is currently answering a connected-app chat. */
export type TakeoverHolder = "owner" | "assistant";
export type TakeoverSource = "explicit" | "owner_reply" | null;

/** Per-conversation owner takeover state for a connected-app chat. */
export interface TakeoverState {
  place: string;
  active: boolean;
  holder: TakeoverHolder;
  expires_at_ms: number | null;
  remaining_seconds: number;
  duration_minutes: number;
  can_reply: boolean;
  started_at_ms: number | null;
  source: TakeoverSource;
}

export interface TakeoverReturnResponse extends TakeoverState {
  catchup_triggered: boolean;
}

export interface OwnerReplyResponse {
  place: string;
  message_id: string;
  text: string;
  timestamp_ms: number;
  takeover: TakeoverState;
}

/** `app` is a chat of a connected app. */
export type ChatKind = "contact" | "channel" | "pair" | "app" | "other";

/**
 * A conversation: the one with an assistant (`contact`), one with several people of the house in
 * it (`channel`), what two assistants say to each other (`pair`), or an earlier chat (`other`).
 */
export interface Conversation {
  place: string;
  kind: ChatKind;
  title: string;
  /** Ids of the assistants in it. */
  members: string[];
  /** The one who answers when nobody else is meant. */
  main: string;
  /** `from` is "person" or the id of an assistant. */
  last_message: { text: string; from: string; timestamp_ms: number } | null;
  unread_count: number;
  active_schedule_count: number;
  /** Assistants at work here now. */
  running: string[];
  /** How readily assistants speak without being called. */
  level?: "called" | "host";
  /** The model that finds out who is meant: "auto", "off" or a model. */
  director?: string;
  folder?: string;
  /** Why this conversation cannot answer at the moment, when scoped to this chat. */
  trouble?: { code: string; provider: string } | null;
  /** The plugin whose app it is in. */
  plugin?: string;
  /** Owner takeover state for a connected-app chat, when known. */
  takeover?: TakeoverState;
}

/** What can be set on a channel. */
/** Without its own director (`null`) a channel follows the settings. */
export type ChannelBody = Partial<Pick<Conversation, "title" | "members" | "main" | "level" | "folder">> & { director?: string | null };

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

/** Something Mono does at a set time, in the chat it was asked for. */
export interface Schedule {
  id: string;
  soul_id: string;
  place: string;
  prompt: string;
  label?: string;
  /** Absent when it runs once. */
  cron?: string;
  /** Runs when people write in this chat, in place of a time: a place, `wa:*`, or a part of its name. */
  watch?: string;
  timezone: string;
  status: "active" | "paused" | "completed";
  next_due_ms: number;
}

export type ScheduleChange = { action: "pause" | "resume" } | { action: "update"; label: string; prompt: string; cron?: string; run_at_ms?: number };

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

export interface TurnQuestionField {
  key: string;
  label: string;
  description?: string;
  options?: string[];
  default_value?: string | null;
}

export interface TurnQuestionItem {
  id: string;
  header: string;
  question: string;
  options: TurnQuestionOption[];
  /** Several questions on one card; `question` stands above them. */
  fields?: TurnQuestionField[];
  multiple?: boolean;
  custom?: boolean;
  /** The answer is a key or password: it is stored as a secret and never comes back. */
  secret?: boolean;
  /** The plugin it connects: a phone or a website answers it, see `Interaction`. */
  connects?: string;
  answered?: boolean;
  dismissed?: boolean;
  answers?: string[];
}

/** What a plugin shows while it is being connected; it changes until `state` says how it ended. */
/** One change of the app. It names what was changed and holds no value. */
export interface Change {
  at_ms: number;
  /** The name of the assistant that did it; missing for the owner. */
  by?: string;
  did: "added" | "changed" | "deleted" | "switched_on" | "switched_off";
  thing: "assistant" | "channel" | "app" | "settings";
  name: string;
  about?: string;
}

export interface Interaction {
  id: string;
  kind: { kind: string; qr_data?: string; code?: string; url?: string; message?: string };
  state: { status: "pending" | "active" | "completed" | "cancelled" | "failed" };
  /** What the person can give instead of scanning, such as a phone number for a code to type. */
  asks?: { key: string; label?: string };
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

/** A typed result. `full` is the attachment with the whole text when only a part came with the turn. */
export type DisplayItem =
  | { type: "diff"; path: string; change: "created" | "modified" | "deleted"; patch: string; truncated?: boolean; full?: string }
  | { type: "terminal"; command: string; exit_code?: number; output: string; truncated?: boolean; full?: string }
  | { type: "file"; name: string; mime: string; handle: string };

type PartBody =
  | { kind: "speech"; role: "opening" | "progress" | "final"; text: string }
  | { kind: "reasoning"; text: string; model_ms?: number }
  | { kind: "summary"; text: string }
  /** What the person wrote while the turn was running. */
  | { kind: "message"; text: string; attachments?: AttachmentInfo[]; /** The schedule that wrote it instead of the person. */ schedule?: string }
  | {
      kind: "tool"; call_id: string; name: string; state: ToolState; args?: unknown; result?: unknown;
      is_error?: boolean; approval_id?: string; action?: ActionText; display?: DisplayItem[]; plugin_id?: string;
    }
  | { kind: "tasks"; tasks: TurnTaskInfo[] }
  | { kind: "job"; job_id: string; state: "running" | "exited" | "lost"; command?: string; exit_code?: number; output_preview?: string; place?: string; activity?: string }
  | { kind: "question"; question: TurnQuestionItem; state: QuestionState }
  | { kind: "approval"; action_id: string; decision: ApprovalDecision; request?: ApprovalRequest; reason?: string }
  | {
      kind: "artifact"; artifact_id: string; title: string; artifact_kind: string; version: number;
      inline?: { mime: string; eligible: boolean; bytes?: number };
    }
  | { kind: "media"; items: MediaDeliveryItem[] }
  /** What the person wrote while the turn ran. */
  | { kind: "message"; text: string; attachments?: AttachmentInfo[]; /** The schedule that wrote it instead of the person. */ schedule?: string }
  | { kind: "plugin_part"; part_type: string; plugin_id: string; part_kind: string; data: unknown }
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
  /** What the model is writing a call for, before the step itself exists. */
  action?: ActionText;
  since_ms: number;
  last_event_ms: number;
}

export type TurnEv =
  | { type: "turn.status"; status: TurnStatus; reason?: ParkReason; error?: TurnError }
  | { type: "part.upsert"; part: TurnPart }
  | { type: "part.delta"; part_id: string; field: "text"; delta: string }
  | { type: "turn.activity"; activity: TurnActivity }
  | { type: "session.title"; place: string; title: string }
  /** The message is kept; who answers it is found out next, and that turn has a stream of its own. */
  | { type: "route_pending"; place: string; message_id: string }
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

/** What a turn changed in the person’s files, and whether that is in place now. */
export interface TaskChanges {
  state: "applied" | "restored" | "partial";
  /** A command of the turn still works in the background. */
  running: boolean;
  /** One with a `handle` is still there and can be opened at the plugin. */
  files: { path: string; kind: string; handle?: string; mime?: string }[];
  plugin_id?: string;
  /** Files that were left as they are. */
  skipped: string[];
}

/** Part of a chat. `older` asks for the page before it; without it the chat begins here. */
export interface MessagePage {
  messages: UiMessage[];
  older?: string;
}

/** A message as a connected app knows it. Its bytes are attachments; without them only this is known. */
export interface AppNative {
  type: "text" | "media" | "sticker" | "location" | "contact" | "poll_create";
  message_id?: string;
  mime_type?: string;
  kind?: "image" | "video" | "gif" | "voice" | "audio" | "document";
  seconds?: number;
  filename?: string;
  is_animated?: boolean;
  emoji?: string;
  latitude?: number;
  longitude?: number;
  name?: string;
  address?: string;
  display_name?: string;
  phone?: string;
  question?: string;
  options?: string[];
  quoted_text?: string;
  /** Who wrote what is quoted; `me` is the account of the plugin itself. */
  quoted_from?: { name: string; me?: boolean };
  /** Whom the text names with `@`; `me` is the account that the assistant answers from. */
  mentions?: { name: string; me?: boolean }[];
  /** Only the app itself may show it, and only once. */
  seen_once?: boolean;
  /** Written before the app was connected. */
  history?: boolean;
}

export interface UiMessage {
  /** Sent while a turn was open; the turn may take it in. */
  joining?: boolean;
  /** When this page sent it (ms); absent on a message that was loaded. */
  sent_at?: number;
  /** Name of the schedule that started this message instead of the person. */
  schedule?: string;
  /** Who wrote it in a connected app, when it was not the person who uses this one. */
  sender?: string;
  /** What it is in that app; set on every message that came from one. */
  app?: AppNative;
  reactions?: { from: string; emoji: string }[];
  edited?: boolean;
  revoked?: boolean;
  route?: Route | null;
  /** The running work a message in an assistant’s own chat was taken for. */
  about?: { task_id: string; title: string } | null;
  /** The earlier message this one answers. */
  reply_to?: Quoted;
  /** An assistant’s emoji in place of an answer that would only say “ok”. */
  react?: { emoji: string; soul_id: string };
  asked?: Asked[];
  proposal?: Proposal;
  /** What was remembered because of this message. */
  kept?: { id: string; text: string };
  /** The chat in which somebody asked what the assistant passes on here. */
  asked_in?: string;
  /** The other conversation, when this line says that a message went on there. */
  linked?: { place: string; title: string };
  /** The assistant that said it. */
  soul_id?: string;
  id: string;
  role: "user" | "assistant" | "system";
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
/** What one person may use, by the names of the abilities. */
export interface PersonAbilities {
  /** The owner may use everything. */
  owner: boolean;
  groups: { id: string; label: string; abilities: { id: string; label: string; allowed: boolean; /** Decided by an exact rule; a switch cannot change it. */ fixed: boolean }[] }[];
}

/** VS Code-style plugin UI contributions (`GET /api/plugins/contributions`). */
export interface PluginContribution {
  id: string;
  plugin_id: string;
  plugin_name?: string;
  title: string;
  entry?: string;
  /** Shown inside a tab the panel already has, instead of a tab of its own. */
  under?: "files";
  icon?: string;
}

export interface PluginContributions {
  sidebar_views: PluginContribution[];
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
export function flattenContributions(r: RawRecord, locale = "en"): PluginContributions {
  const surfaces: ContributionSurface[] = [
    "sidebar_views",
    "chat_panels",
    "message_parts",
    "composer_actions",
    "status_bar",
    "settings_sections",
    "commands",
  ];
  const out: PluginContributions = {
    sidebar_views: [],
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
        title: asStr((c.titles as RawRecord | undefined)?.[locale] ?? c.title ?? c.id),
        entry: c.entry ? asStr(c.entry) : undefined,
        icon: c.icon ? asStr(c.icon) : undefined,
        under: c.under === "files" ? "files" : undefined,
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
  /** The address its calls go to, as written by the owner. */
  address?: string;
  /** How the last real call ended; absent before the first one. */
  last_call?: { ok: boolean; reason?: string };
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
  /** Page where a person creates a key for this provider. */
  key_url?: string;
}

/** Access that already exists on the server's computer (`GET /api/setup/detect`). */
export interface DetectedAccess {
  id: string;
  display_name: string;
  source: "saved" | "env" | "local";
}

/** `POST /api/setup/connect`: a provider by id, or an endpoint by address. */
export interface ConnectModelRequest {
  provider_id?: string;
  base_url?: string;
  api_key?: string;
  model_id?: string;
}

/** A model alias of the registry (`GET /api/models`); upstream ids are never exposed. */
export interface AliasModel {
  alias: string;
  display_name: string;
  /** Provider of the first route. */
  provider?: string;
  efforts?: string[];
  supports_reasoning?: boolean;
  floating: boolean;
  retired: boolean;
  retired_message?: string;
  /** The globally configured `[model] alias`. */
  current: boolean;
}

/** A discovered or registered model inside a provider folder (`GET /api/providers/{id}/models`). */
export interface ProviderModelInfo {
  id: string;
  display_name: string;
  alias: string | null;
  enabled: boolean;
  efforts?: string[];
  supports_reasoning?: boolean;
  default_max_output_tokens?: number;
  max_output_tokens?: number;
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
}

export interface PluginInfo {
  id: string;
  name: string;
  display_name?: string;
  icon_url?: string;
  icon_svg?: string;
  /** A tool gives abilities, a link connects one account to one assistant. */
  kind?: "tool" | "link";
  assistant_scope?: "all_assistants" | "per_assistant";
  capabilities?: string[];
  config_schema?: PluginConfigField[];
  /** What the plugin is for, by language. */
  summary?: Record<string, string>;
  managed?: boolean;
  runtime_managed_lifecycle?: boolean;
  version?: string;
  description?: string;
  status: string; // running | stopped | error | ...
  enabled: boolean;
  config_toml?: string;
  /** The assistants it is on for. */
  assistants?: string[];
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
  /** What it does, by language. */
  summary?: Record<string, string>;
  description?: string;
  repo?: string;
  installed?: boolean;
  version?: string;
}

/** What an approval asks for, read by the host from the held action itself. */
/** What a person reads about an action. */
export interface ActionText {
  kind?: "read" | "write" | "exec" | "network";
  label: string;
  /** What the action works on, such as the command. */
  subject?: string;
  /** Step sentences of the plugin, by language. */
  activity?: Record<string, { running: string; done: string }>;
}

/** What a held action would run; `arguments` always has everything. */
export interface ApprovalRequest extends ActionText {
  arguments: unknown;
  /** Where the plugin works: what the person chose, or the plugin's own words by language. */
  context?: string | Record<string, string>;
}

/** What a plugin attached to a conversation, such as the folder it works in. */
export interface PluginContextLabel { plugin_id: string; id: string; label: string }

/** The whole context; `value` is only for the plugin itself. */
export interface PluginContext { id: string; label: string; value?: unknown }

export interface Approval {
  id: string;
  soul_id?: string;
  soul_name?: string;
  /** The chat whose turn waits for the answer, when it is a chat of this app. */
  chat?: string;
  /** Where the action goes; not always the chat that asked. */
  places?: string[];
  action?: string;
  summary?: string;
  human_prompt?: string;
  request?: ApprovalRequest;
  risk_tier?: string; // R0..R3
  h_act?: string;
  payload?: unknown;
  /** What the person should know first, such as that the change cannot be taken back. */
  warning?: string;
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

/** Stream frames are turn envelopes; the client folds them with `applyEnvelope`. */
export type ChatEvent = TurnEnvelope;

export interface GlobalEvent {
  type: string;
  [key: string]: unknown;
}

export type ThemeSetting = "light" | "dark" | "system";
export type LocaleSetting = "auto" | "en" | "id";
export type ResolvedLocale = "en" | "id";

export type BoardItemKind = "note" | "decision" | "reference";

export interface BoardItem {
  id: string;
  kind: BoardItemKind;
  title: string;
  body: string;
  created_at_ms: number;
  updated_at_ms: number;
  /** Optional channel origin when a host shares boards across channels. */
  source_channel?: string;
  /** Optional author handle or display name when a host attributes entries. */
  author_name?: string;
}

export interface BoardItemInput {
  kind: BoardItemKind;
  title: string;
  body: string;
}

export interface BoardItemPatch {
  kind?: BoardItemKind;
  title?: string;
  body?: string;
}
