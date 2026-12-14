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
  is_default: boolean;
  model?: string;
  effort?: string;
  timezone?: string;
  created_at?: string;
}

export interface Session {
  place: string;
  soul_id: string;
  title: string;
  created_at?: string;
  updated_at?: string;
}

export interface ToolCallInfo {
  id: string;
  name: string;
  args?: unknown;
  result?: unknown;
  is_error?: boolean;
  status?: string;
}

export interface AttachmentInfo {
  handle: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  kind: "image" | "file";
  url?: string;
}

export interface UiMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  reasoning?: string;
  tool_calls?: ToolCallInfo[];
  attachments?: AttachmentInfo[];
  artifact_ids?: string[];
  created_at?: string;
  pending?: boolean;
}

export interface ArtifactVersion {
  version: number;
  content: string;
  created_at?: string;
}

export interface Artifact {
  id: string;
  title: string;
  kind: string; // html | markdown | code | svg | doc
  content: string;
  current_version: number;
  versions?: ArtifactVersion[];
  session_place?: string;
  created_at?: string;
}

export interface ProviderInfo {
  id: string;
  name: string;
  configured: boolean;
  models?: ProviderModel[];
  docs_url?: string;
}

export interface ProviderModel {
  id: string;
  name?: string;
}

export interface PluginInfo {
  id: string;
  name: string;
  version?: string;
  description?: string;
  status: string; // running | stopped | error | ...
  enabled: boolean;
  config_toml?: string;
}

export interface MarketplaceEntry {
  id: string;
  name: string;
  description?: string;
  repo?: string;
  installed?: boolean;
  version?: string;
}

export interface Approval {
  id: string;
  soul_id?: string;
  soul_name?: string;
  action?: string;
  summary?: string;
  human_prompt?: string;
  risk_tier?: string; // R0..R3
  h_act?: string;
  payload?: unknown;
  status: string; // pending | approved | denied
  created_at?: string;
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
  | { type: "delta"; text: string }
  | { type: "reasoning"; text: string }
  | { type: "tool_call"; tool_call: ToolCallInfo }
  | { type: "tool_result"; tool_call: ToolCallInfo }
  | { type: "artifact"; artifact: Artifact }
  | { type: "done" }
  | { type: "error"; message: string };

export interface GlobalEvent {
  type: string;
  [key: string]: unknown;
}

export type ThemeSetting = "light" | "dark" | "system";
export type LocaleSetting = "auto" | "en" | "id";
export type ResolvedLocale = "en" | "id";
