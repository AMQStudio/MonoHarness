// Settings sections and the shapes the app store holds: pending attachments, toasts and State.
import type { Quoted,
  AliasModel, Approval, AttachmentInfo, AuthState, ChannelBody, Conversation, LocaleSetting, MarketplaceEntry,
  PluginContext, PluginContextLabel, PluginContributions, PluginInfo, ProviderInfo, Schedule, Soul, SoulBody, StatusResponse,
  TakeoverState, ThemeSetting, UiMessage,
} from "./api/types";

export const SETTINGS_SECTIONS = ["general", "models", "assistants", "permissions", "plugins", "advanced"] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

/** What this browser may show a notification for. */
export type NotificationKind = "answer" | "done" | "scheduled";

export type DeploymentMode = "local" | "managed";

export interface PendingAttachment {
  id: string;
  /** The chat it was added in; it waits there while another one is open. */
  place?: string | null;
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
  /** A file that the page holds itself. Bytes from outside never become an address of the page. */
  bytes?: Uint8Array<ArrayBuffer>;
  text?: string;
}

export const PREVIEW_TAB = "preview";
/** The tabs every conversation has. */
export const BOARD_TAB = "board";
export const TASKS_TAB = "tasks";
export const FILES_TAB = "files";
export const PROFILE_TAB = "profile";
export const CHANGES_TAB = "changes";

/** The file whose changes are open, and the turn that made them. */
export interface OpenChanges { messageId: string; path: string }

/** Widths the person chose, in pixels; `null` is the usual width. */
export interface PaneWidths { sidebar: number | null; panel: number | null }

export interface Toast {
  id: string;
  kind: "ok" | "err" | "info";
  text: string;
}

export interface ScheduledPage { place?: string; name?: string }

export interface State {
  theme: ThemeSetting;
  localeSetting: LocaleSetting;
  resolvedLocale: "en" | "id";
  deploymentMode: DeploymentMode;
  sidebarCollapsed: boolean;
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
  /** Open tab of the side panel: `"<plugin>:<id>"` of a plugin view, `PREVIEW_TAB`, `CHANGES_TAB`, or null when closed. */
  panel: string | null;
  pluginPreview: FilePreview | null;
  changes: OpenChanges | null;
  /** What plugins attached to the open conversation. */
  contexts: PluginContextLabel[];
  paneWidths: PaneWidths;
  souls: Soul[];
  conversations: Conversation[];
  /** The assistant of the open conversation; in a channel its main one. */
  activeSoulId: string | null;
  activePlace: string | null;
  messagesByPlace: Record<string, UiMessage[]>;
  /** Chats that have messages older than those in `messagesByPlace`: what asks for the page before. */
  olderByPlace: Record<string, string>;
  messages: UiMessage[];
  /** Legacy/global mirror of the active place's streaming flag (compat). */
  isStreaming: boolean;
  /** Per-session streaming flags: Chat B stays sendable while Chat A streams. */
  streamingByPlace: Record<string, boolean>;
  processingPlaces: Record<string, boolean>;
  /** Chats whose turn is parked on an approval or a question. */
  waitingPlaces: Record<string, boolean>;
  /** Per-conversation owner takeover state for connected-app chats. */
  takeoverByPlace: Record<string, TakeoverState>;
  /** Places with an in-flight takeover, return, or owner-reply request. */
  takeoverPendingByPlace: Record<string, boolean>;
  /** Polite screen-reader announcement for takeover state transitions (never ticking seconds). */
  takeoverAnnouncement: { place: string; text: string } | null;
  /** The event stream could not be reached at the last attempt. */
  connectionLost: boolean;
  unreadPlaces: Record<string, number>;
  promiseAlertsByPlace: Record<string, boolean>;
  approvals: Approval[];
  schedules: Schedule[];
  /** The Scheduled page is open; `name` and `place` name the schedule to change at once. */
  scheduledPage: ScheduledPage | null;
  providers: ProviderInfo[];
  /** Registry model aliases (`GET /api/models`), retired ones included and flagged. */
  models: AliasModel[];
  plugins: PluginInfo[];
  marketplace: MarketplaceEntry[];
  settingsOpen: boolean;
  settingsMenu: boolean;
  settingsSection: SettingsSection;
  /** The one thing whose page is open in the section: an account, assistant, person or plugin. */
  settingsItem: string | null;
  pinnedPlaces: string[];
  notifications: Record<NotificationKind, boolean>;
  shareTarget: { messageId?: string; place?: string } | null;
  quickSearchOpen: boolean;
  /** Assistant being edited: its id, `"new"`, or null when the form is closed. */
  assistantForm: string | null;
  /** The form for a new channel is open. */
  channelForm: boolean;
  pendingAttachments: PendingAttachment[];
  /** Whom the next message is for, when the person chose; else the harness finds out. */
  aim: string[] | null;
  /** The message that the next one answers. */
  replyTo: Quoted | null;
  /** Text not sent yet, by conversation. */
  drafts: Record<string, string>;
  workspaceMutationSeq: number;
  toasts: Toast[];
  error: string | null;

  init: () => Promise<void>;
  setTheme: (t: ThemeSetting) => void;
  setLocale: (l: LocaleSetting) => void;
  setDeploymentMode: (mode: DeploymentMode) => void;
  toggleSidebar: () => void;
  closeChat: () => void;
  /** Assistants and conversations; opens one when none is open. */
  loadAssistants: () => Promise<void>;
  loadConversations: () => Promise<void>;
  /** `keepPage`: the page that takes the place of the chat stays open. */
  selectSession: (place: string, keepPage?: boolean) => Promise<void>;
  /** Puts the page before the oldest message of a chat in front of it; false when there is none. */
  loadOlder: (place: string) => Promise<boolean>;
  createSoul: (body: SoulBody & { name: string }) => Promise<{ soul: Soul | null; error?: string }>;
  login: (username: string, password: string) => Promise<boolean>;
  register: (username: string, password: string) => Promise<boolean>;
  logout: () => Promise<void>;
  setConnectModelOpen: (open: boolean | string) => void;
  loadContributions: () => Promise<void>;
  setPluginUiVisibility: (hidden: string[]) => Promise<void>;
  togglePluginUiVisibility: (key: string) => Promise<void>;
  openPanel: (panel: string | null) => void;
  /** Shows a file in the side panel; null closes it. */
  setPluginPreview: (p: FilePreview | null) => void;
  /** Closes an opened file or change; the panel shows again what it showed before. */
  closeTab: (tab: string) => void;
  panelBefore: string | null;
  openChanges: (changes: OpenChanges) => void;
  loadContexts: () => Promise<void>;
  setContext: (pluginId: string, context: PluginContext | null) => Promise<boolean>;
  setPaneWidth: (pane: keyof PaneWidths, width: number | null) => void;
  /** Whether it was saved; if not, the person was told. */
  updateSoul: (id: string, body: SoulBody) => Promise<boolean>;
  deleteSoul: (id: string) => Promise<void>;
  /** Changes one message of the open conversation, after the server took the change. */
  patchMessage: (id: string, patch: Partial<UiMessage>) => void;
  renameSession: (place: string, title: string) => Promise<void>;
  /** Changes a channel; without a place it makes one and opens it. */
  saveChannel: (place: string | null, body: ChannelBody) => Promise<boolean>;
  /** A new channel that begins with this message. */
  channelFrom: (place: string, messageId: string) => Promise<void>;
  forkSession: (place: string, options?: { up_to_message_id?: string; soul_id?: string }) => Promise<void>;
  togglePin: (place: string) => void;
  deleteSession: (place: string, options?: { deleteFiles?: boolean }) => Promise<void>;
  setDraft: (text: string) => void;
  setAim: (aim: string[] | null) => void;
  setReplyTo: (message: Quoted | null) => void;
  /** Sends what was written: as the answer to an open request, into the open turn, or as a new message. */
  submit: (text: string) => Promise<void>;
  /** `place` sends to that chat without the files waiting at the composer. */
  sendMessage: (text: string, opts?: { attachments?: AttachmentInfo[]; place?: string }) => Promise<void>;
  /** Fetches the current owner takeover state of a connected-app chat. */
  loadTakeover: (place: string) => Promise<void>;
  /** Pauses the assistant in a connected-app chat so the owner can answer directly. */
  takeoverChat: (place: string, durationMinutes?: number) => Promise<boolean>;
  /** Returns a taken-over connected-app chat back to its assistant immediately. */
  returnToAssistant: (place: string) => Promise<boolean>;
  /** Sends a direct reply as the owner to a connected-app chat and resets the takeover timer. */
  sendOwnerReply: (text: string, place?: string) => Promise<boolean>;
  cancelStream: () => Promise<void>;
  regenerate: (targetMessageId?: string) => Promise<void>;
  addPendingFiles: (files: File[]) => void;
  retryPending: (id: string) => void;
  removePending: (id: string) => void;
  loadApprovals: () => Promise<void>;
  resolveApproval: (id: string, decision: "approved" | "denied", reason?: string) => Promise<void>;
  replyQuestion: (messageId: string, questionId: string, answers: string[]) => Promise<string | null>;
  dismissQuestion: (messageId: string, questionId: string) => Promise<void>;
  /** Lets the main assistant speak first to somebody who just arrived. */
  welcome: () => Promise<void>;
  loadSchedules: () => Promise<void>;
  openScheduled: (page: ScheduledPage | null) => void;
  loadProviders: () => Promise<void>;
  loadModels: () => Promise<void>;
  loadPlugins: (soulId?: string) => Promise<void>;
  /** Without a section the last one opens again. */
  setSettings: (open: boolean, section?: SettingsSection, item?: string) => void;
  /** Opens the phone Settings index page of grouped rows. */
  openSettingsMenu: () => void;
  setNotification: (kind: NotificationKind, on: boolean) => void;
  setShareTarget: (target: { messageId?: string; place?: string } | null) => void;
  setQuickSearchOpen: (open: boolean) => void;
  setAssistantForm: (target: string | null) => void;
  setChannelForm: (open: boolean) => void;
  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: string) => void;
  setNeedsSetup: (v: boolean) => void;
  /** A model answered the connection test: leave setup and load the app. */
  finishSetup: () => Promise<void>;
  /** Leave setup without a model; the chat then offers to connect one. */
  skipSetup: () => Promise<void>;
}
