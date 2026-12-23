// Settings tabs and the shapes the app store holds: pending attachments, toasts and State.
import type {
  AliasModel, Approval, AttachmentInfo, AuthState, LocaleSetting, MarketplaceEntry,
  PluginContributions, PluginInfo, ProviderInfo, ScheduleJob, Session, Soul, StatusResponse,
  ThemeSetting, UiMessage,
} from "./api/types";

export type SettingsTab =
  | "appearance" | "soul" | "model" | "valve" | "rbac" | "providers" | "plugins" | "runtime";

/** Exact TUI scope tabs (crates/tui/src/settings.rs `tabs_for_scope`). */
export const GLOBAL_SETTINGS_TABS: SettingsTab[] = ["appearance", "model", "providers", "plugins", "runtime"];
export const BOT_SETTINGS_TABS: SettingsTab[] = ["soul", "model", "valve", "rbac", "plugins"];

/** A message written while the assistant works. */
export interface QueuedMessage {
  id: string;
  text: string;
  attachments: AttachmentInfo[];
}

export type DeploymentMode = "local" | "managed";

export interface PendingAttachment {
  file: File;
  previewUrl?: string;
  handle?: string;
  attachment?: AttachmentInfo;
  uploading?: boolean;
  error?: string;
}

/** A file shown in the side panel; `streamUrl` is always built by the host. */
export interface FilePreview {
  name?: string;
  mime?: string;
  streamUrl?: string;
  text?: string;
}

export const PREVIEW_TAB = "preview";

export interface Toast {
  id: string;
  kind: "ok" | "err" | "info";
  text: string;
}

export interface State {
  theme: ThemeSetting;
  localeSetting: LocaleSetting;
  resolvedLocale: "en" | "id";
  deploymentMode: DeploymentMode;
  sidebarCollapsed: boolean;
  mobileSidebarOpen: boolean;
  status: StatusResponse | null;
  needsSetup: boolean | null;
  bootReady: boolean;
  initialLoading: boolean;
  loadingSessionPlace: string | null;
  loadedSessionPlace: string | null;
  auth: AuthState | null;
  authError: string | null;
  /** The connect screen; a provider id opens it with that provider chosen. */
  connectModelOpen: boolean | string;
  contributions: PluginContributions | null;
  /** All declared contributions incl. hidden ones (for the toggler UI). */
  allContributions: PluginContributions | null;
  /** Hidden plugin-UI contribution keys (`"<plugin>:<surface>:<id>"`). */
  hiddenPluginUi: string[];
  /** Open tab of the side panel: `"<plugin>:<id>"` of a plugin view, `PREVIEW_TAB`, or null when closed. */
  panel: string | null;
  pluginPreview: FilePreview | null;
  settingsQuery: string;
  souls: Soul[];
  sessionsBySoul: Record<string, Session[]>;
  activeSoulId: string | null;
  activePlace: string | null;
  messagesByPlace: Record<string, UiMessage[]>;
  messages: UiMessage[];
  /** Legacy/global mirror of the active place's streaming flag (compat). */
  isStreaming: boolean;
  /** Per-session streaming flags: Chat B stays sendable while Chat A streams. */
  streamingByPlace: Record<string, boolean>;
  processingPlaces: Record<string, boolean>;
  /** Chats whose turn is parked on an approval or a question. */
  waitingPlaces: Record<string, boolean>;
  /** The event stream could not be reached at the last attempt. */
  connectionLost: boolean;
  unreadPlaces: Record<string, number>;
  promiseAlertsByPlace: Record<string, boolean>;
  approvals: Approval[];
  jobs: ScheduleJob[];
  providers: ProviderInfo[];
  /** Registry model aliases (`GET /api/models`), retired ones included and flagged. */
  models: AliasModel[];
  plugins: PluginInfo[];
  marketplace: MarketplaceEntry[];
  settingsOpen: boolean;
  settingsScope: string; // "global" | soul id
  settingsTab: SettingsTab;
  pluginsDirectoryOpen: boolean;
  pinnedPlaces: Record<string, string[]>;
  notificationsEnabled: boolean;
  shareTarget: { messageId?: string; place?: string } | null;
  quickSearchOpen: boolean;
  /** Assistant being edited: its id, `"new"`, or null when the form is closed. */
  assistantForm: string | null;
  pendingAttachments: PendingAttachment[];
  /** Text not sent yet, by chat (`draftKey`). */
  drafts: Record<string, string>;
  /** Messages that wait for the turn of their chat to end. */
  queueByPlace: Record<string, QueuedMessage[]>;
  composerModel: string;
  composerEffort: string;
  composerEffortTouched: boolean;
  workspaceMutationSeq: number;
  toasts: Toast[];
  error: string | null;

  init: () => Promise<void>;
  setTheme: (t: ThemeSetting) => void;
  setLocale: (l: LocaleSetting) => void;
  setDeploymentMode: (mode: DeploymentMode) => void;
  toggleSidebar: () => void;
  setMobileSidebarOpen: (open: boolean) => void;
  loadSoulsAndSessions: () => Promise<void>;
  selectSession: (place: string, soulId?: string) => Promise<void>;
  createSoul: (body: { name: string; instructions?: string; bio?: string; avatar_url?: string; model?: string; effort?: string; timezone?: string }) => Promise<Soul | null>;
  login: (username: string, password: string) => Promise<boolean>;
  register: (username: string, password: string) => Promise<boolean>;
  logout: () => Promise<void>;
  setConnectModelOpen: (open: boolean | string) => void;
  loadContributions: () => Promise<void>;
  loadAllContributions: () => Promise<void>;
  setPluginUiVisibility: (hidden: string[]) => Promise<void>;
  togglePluginUiVisibility: (key: string) => Promise<void>;
  openPanel: (panel: string | null) => void;
  /** Shows a file in the side panel; null closes it. */
  setPluginPreview: (p: FilePreview | null) => void;
  setSettingsQuery: (q: string) => void;
  updateSoul: (id: string, body: Partial<Soul>) => Promise<void>;
  deleteSoul: (id: string) => Promise<void>;
  startDraftSession: (soulId?: string) => void;
  createSession: (soulId?: string) => Promise<Session | null>;
  renameSession: (place: string, title: string, soulId?: string) => Promise<void>;
  forkSession: (place: string, options?: { up_to_message_id?: string; title?: string; soul_id?: string }) => Promise<Session | null>;
  togglePinSession: (place: string, soulId: string) => void;
  deleteSession: (place: string, soulId: string, options?: { deleteFiles?: boolean }) => Promise<void>;
  setDraft: (text: string) => void;
  /** Sends what was written: as the answer to an open request, into the queue while a turn runs, or as a message. */
  submit: (text: string) => Promise<void>;
  /** Stops the running turn, if any, and sends a queued message. */
  sendNow: (place: string, id: string) => Promise<void>;
  unqueue: (place: string, id: string) => void;
  /** `place` sends to that chat without the files waiting at the composer. */
  sendMessage: (text: string, opts?: { attachments?: AttachmentInfo[]; place?: string }) => Promise<void>;
  cancelStream: () => Promise<void>;
  regenerate: () => Promise<void>;
  addPendingFiles: (files: File[]) => void;
  retryPending: (index: number) => void;
  removePending: (index: number) => void;
  loadApprovals: () => Promise<void>;
  resolveApproval: (id: string, decision: "approved" | "denied", reason?: string) => Promise<void>;
  replyQuestion: (messageId: string, questionId: string, answers: string[]) => Promise<void>;
  dismissQuestion: (messageId: string, questionId: string) => Promise<void>;
  loadJobs: () => Promise<void>;
  loadProviders: () => Promise<void>;
  loadModels: () => Promise<void>;
  loadPlugins: (soulId?: string) => Promise<void>;
  setSettings: (open: boolean, scope?: string, tab?: SettingsTab) => void;
  setPluginsDirectoryOpen: (open: boolean) => void;
  setNotificationsEnabled: (enabled: boolean) => void;
  setShareTarget: (target: { messageId?: string; place?: string } | null) => void;
  setQuickSearchOpen: (open: boolean) => void;
  setAssistantForm: (target: string | null) => void;
  setComposerModel: (m: string) => void;
  setComposerEffort: (e: string) => void;
  syncComposerEffort: (e: string) => void;
  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: string) => void;
  setNeedsSetup: (v: boolean) => void;
  /** A model answered the connection test: leave setup and load the app. */
  finishSetup: () => Promise<void>;
  /** Leave setup without a model; the chat then offers to connect one. */
  skipSetup: () => Promise<void>;
}
