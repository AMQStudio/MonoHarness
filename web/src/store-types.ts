// Settings tabs and the shapes the app store holds: pending attachments, toasts and State.
import type {
  AliasModel, Approval, Artifact, AttachmentInfo, AuthState, Delegation, LocaleSetting, MarketplaceEntry,
  PluginContribution, PluginContributions, PluginInfo, ProviderInfo, ScheduleJob, Session, Soul, StatusResponse,
  ThemeSetting, UiMessage,
} from "./api/types";

export type SettingsTab =
  | "appearance" | "soul" | "model" | "valve" | "rbac" | "providers" | "plugins" | "runtime";

/** Exact TUI scope tabs (crates/tui/src/settings.rs `tabs_for_scope`). */
export const GLOBAL_SETTINGS_TABS: SettingsTab[] = ["appearance", "model", "providers", "plugins", "runtime"];
export const BOT_SETTINGS_TABS: SettingsTab[] = ["soul", "model", "valve", "rbac", "plugins"];
export type DrawerKind = "approvals" | "delegations" | null;
export type DeploymentMode = "local" | "managed";

export interface PendingAttachment {
  file: File;
  previewUrl?: string;
  handle?: string;
  attachment?: AttachmentInfo;
  uploading?: boolean;
  error?: string;
}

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
  sidebarWidth: number;
  mobileSidebarOpen: boolean;
  status: StatusResponse | null;
  needsSetup: boolean | null;
  bootReady: boolean;
  initialLoading: boolean;
  loadingSessionPlace: string | null;
  loadedSessionPlace: string | null;
  auth: AuthState | null;
  setupWizardOpen: boolean;
  contributions: PluginContributions | null;
  /** All declared contributions incl. hidden ones (for the toggler UI). */
  allContributions: PluginContributions | null;
  /** Hidden plugin-UI contribution keys (`"<plugin>:<surface>:<id>"`). */
  hiddenPluginUi: string[];
  activePluginPanel: PluginContribution | null;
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
  unreadPlaces: Record<string, number>;
  promiseAlertsByPlace: Record<string, boolean>;
  approvals: Approval[];
  delegations: Delegation[];
  jobs: ScheduleJob[];
  providers: ProviderInfo[];
  /** Registry model aliases (`GET /api/models`), retired ones included and flagged. */
  models: AliasModel[];
  plugins: PluginInfo[];
  marketplace: MarketplaceEntry[];
  artifacts: Artifact[];
  artifactRevision?: string;
  workspaceArtifactsEnabled: boolean | null;
  selectedArtifact: Artifact | null;
  artifactOpen: boolean;
  previewWorkspaceFile: { path: string; name?: string; mime?: string } | null;
  settingsOpen: boolean;
  settingsScope: string; // "global" | soul id
  settingsTab: SettingsTab;
  pluginsDirectoryOpen: boolean;
  pinnedPlaces: Record<string, string[]>;
  notificationsEnabled: boolean;
  shareTarget: { messageId?: string; place?: string } | null;
  drawer: DrawerKind;
  quickSearchOpen: boolean;
  newBotOpen: boolean;
  pendingAttachments: PendingAttachment[];
  pendingArtifactRefs: Pick<Artifact, "id" | "title" | "kind">[];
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
  setSidebarWidth: (width: number) => void;
  setMobileSidebarOpen: (open: boolean) => void;
  loadSoulsAndSessions: () => Promise<void>;
  selectSoul: (soulId: string) => Promise<void>;
  selectSession: (place: string, soulId?: string) => Promise<void>;
  createSoul: (body: { name: string; instructions?: string; bio?: string; avatar_url?: string; model?: string; effort?: string; timezone?: string }) => Promise<Soul | null>;
  login: (username: string, password: string) => Promise<boolean>;
  register: (username: string, password: string) => Promise<boolean>;
  logout: () => Promise<void>;
  setSetupWizardOpen: (open: boolean) => void;
  loadContributions: () => Promise<void>;
  loadAllContributions: () => Promise<void>;
  setPluginUiVisibility: (hidden: string[]) => Promise<void>;
  togglePluginUiVisibility: (key: string) => Promise<void>;
  setActivePluginPanel: (c: PluginContribution | null) => void;
  setSettingsQuery: (q: string) => void;
  updateSoul: (id: string, body: Partial<Soul>) => Promise<void>;
  deleteSoul: (id: string) => Promise<void>;
  startDraftSession: (soulId?: string) => void;
  createSession: (soulId?: string) => Promise<Session | null>;
  renameSession: (place: string, title: string, soulId?: string) => Promise<void>;
  forkSession: (place: string, options?: { up_to_message_id?: string; title?: string; soul_id?: string }) => Promise<Session | null>;
  togglePinSession: (place: string, soulId: string) => void;
  deleteSession: (place: string, soulId: string, options?: { deleteFiles?: boolean }) => Promise<void>;
  sendMessage: (text: string, opts?: { attachments?: AttachmentInfo[] }) => Promise<void>;
  cancelStream: () => Promise<void>;
  regenerate: () => Promise<void>;
  addPendingFiles: (files: File[]) => void;
  retryPending: (index: number) => void;
  removePending: (index: number) => void;
  addPendingArtifactRef: (artifact: Pick<Artifact, "id" | "title" | "kind">) => void;
  removePendingArtifactRef: (id: string) => void;
  loadApprovals: () => Promise<void>;
  resolveApproval: (id: string, decision: "approved" | "denied") => Promise<void>;
  replyQuestion: (messageId: string, questionId: string, answers: string[]) => Promise<void>;
  dismissQuestion: (messageId: string, questionId: string) => Promise<void>;
  loadDelegations: () => Promise<void>;
  loadJobs: () => Promise<void>;
  loadProviders: () => Promise<void>;
  loadModels: () => Promise<void>;
  loadPlugins: (soulId?: string) => Promise<void>;
  loadArtifacts: () => Promise<void>;
  openArtifact: (artifact: Artifact) => void;
  openArtifactById: (id: string) => Promise<void>;
  pinArtifact: (id: string, pinned: boolean) => Promise<void>;
  renameArtifact: (id: string, title: string) => Promise<void>;
  updateArtifact: (id: string, patch: { title?: string; content?: string; kind?: string; pinned?: boolean; origin?: "auto" | "manual" | "saved" }) => Promise<Artifact | null>;
  promoteArtifactSaved: (id: string) => Promise<void>;
  deleteArtifact: (id: string) => Promise<void>;
  createArtifactFromCode: (
    content: string,
    kind: string,
    title: string,
    options?: { open?: boolean; origin?: "auto" | "manual" | "saved" },
  ) => Promise<Artifact | null>;
  setArtifactOpen: (open: boolean) => void;
  openWorkspaceFilePreview: (file: { path: string; name?: string; mime?: string }) => void;
  clearWorkspaceFilePreview: () => void;
  setSettings: (open: boolean, scope?: string, tab?: SettingsTab) => void;
  setPluginsDirectoryOpen: (open: boolean) => void;
  setNotificationsEnabled: (enabled: boolean) => void;
  setShareTarget: (target: { messageId?: string; place?: string } | null) => void;
  setDrawer: (d: DrawerKind) => void;
  setQuickSearchOpen: (open: boolean) => void;
  setNewBotOpen: (open: boolean) => void;
  setComposerModel: (m: string) => void;
  setComposerEffort: (e: string) => void;
  syncComposerEffort: (e: string) => void;
  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: string) => void;
  setNeedsSetup: (v: boolean) => void;
}
