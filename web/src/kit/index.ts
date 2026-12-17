/**
 * Mono UI kit barrel — reusable boundary for MonoHarness and App Mono
 * consumers. Kit components talk to the backend only
 * through the injected MonoApiClient (see MonoClientProvider); the app
 * shell (src/App.tsx, src/main.tsx) wires the real client + composition.
 */
export { MonoClientProvider, useMonoApi } from "./MonoClientProvider";
export {
  getMonoApiClient, setMonoApiClient, defaultApiClient,
  type MonoApiClient,
} from "./client";
export { buildWorkspaceFileUrl, getMonoApiBasePrefix, setMonoApiBasePrefix } from "../api/client";

export { Sidebar, NewBotModal, EditBotModal } from "./MultiBotSidebar";
export { DeleteChatModal } from "./DeleteChatModal";
export { InlineDiagram, SandboxedHtmlPreview, stripCodeFences } from "./InlineDiagram";
export { Chat, type ShareRequest, type ShareResult } from "./ChatCanvas";
export { ArtifactSplitPane } from "./ArtifactSplitPane";
export {
  UniversalFilePreview, classifyPreviewKind, parseDelimitedTable,
  type PreviewKind, type UniversalFilePreviewProps,
} from "./UniversalFilePreview";
export { ScopedSettings } from "./ScopedSettings";
export { PluginsDirectoryPage } from "./PluginsDirectoryPage";
export { ApprovalsDrawer, DelegationsDrawer } from "./Drawers";
export { SetupWizard } from "./SetupWizard";
export { QuickSearch } from "./QuickSearch";
export { AuthGate } from "./AuthGate";
export { ThinkingTimeline, MessageToolbar, SourcePills, ContinuumLoader, sourceDomains, relativeTimeLabel, LiveTurnActivity, buildTimelineSteps, isQuestionSettledStuck, useElapsedSeconds } from "./ThinkingTimeline";
export { PluginWebviewHost } from "./PluginWebviewHost";
export { PluginIcon, humanizePluginName, getPluginDisplayName, type PluginIconProps } from "./PluginIcon";
export { BotAvatar, BotIdenticon, resizeAvatar } from "./BotAvatar";
export { LightbulbGuide } from "./settings/Lightbulb";
export { SchemaForm, fuzzyScore } from "./settings/SchemaForm";
export { RbacMatrix } from "./settings/RbacMatrix";
export { RuntimeHub } from "./settings/RuntimeHub";
export { ResetModal } from "./settings/ResetModal";
export { Toasts } from "./Toasts";
export { Modal } from "./Modal";
export { BrandLockup, BrandSymbol, BrandSymbolForTheme, useIsDark } from "./Brand";
export { ProviderLogo, ProviderSelect, ModelSelect, formatProviderName, formatModelName, inferBrandKey } from "./ProviderBrand";
export { TimezonePicker, detectBrowserTimezone, formatTimezoneTime } from "./TimezonePicker";

export { Button, buttonVariants, type ButtonProps } from "./ui/button";
export { Input } from "./ui/input";
export { Textarea } from "./ui/textarea";
export { Separator } from "./ui/separator";
export { Skeleton } from "./ui/skeleton";

export { MarkdownText } from "./assistant-ui/markdown-text";

export { BRAND, BRAND_ASSETS, BRAND_RULES, GOLDEN } from "./tokens";
export { MOTION, springSoft, springSnappy, easeCalm } from "./motion";

export { en, id, DICTS, resolveLocaleSetting, detectLocale, type Dictionary } from "../i18n";
export {
  GREETINGS, bucketForHour, greetingForDate, resolveLocale,
  type GreetingBucket, type UiLocaleResolved,
} from "../lib/greetings";

export type {
  Approval, Artifact, ArtifactBundleFile, ArtifactPreviewInfo, ArtifactPreviewSummary, ArtifactVersion,
  AttachmentInfo, AuthResult, AuthState, ChatEvent, ConfigSchema, Delegation, GlobalEvent, LocaleSetting,
  MarketplaceEntry, ModelPreference, ModelPreferencesMap, PluginConfigField, PluginContribution,
  PluginContributions, PluginInfo, ProviderInfo, ProviderModel, RbacState, ResetMode, ResolvedLocale,
  Session, SettingDescriptor, SetupStatus, Soul, StatusResponse, ThemeSetting, ToolCallInfo, UiMessage,
  WorkspaceFileEntry,
} from "../api/types";
export { GLOBAL_SETTINGS_TABS, BOT_SETTINGS_TABS, type DeploymentMode } from "../store";

import type { DeploymentMode, SettingsTab } from "../store";
import type { ReactNode } from "react";

/** Lightweight composition surface for consumers rendering a subset. */
export interface MonoKitComposition {
  visibleSettingsTabs?: SettingsTab[];
  /** "local" (default developer/daemon controls) or "managed" (consumer-friendly hosted UX). */
  deploymentMode?: DeploymentMode;
  /** Sidebar wordmark lockup variant ("harness" default for MonoHarness, "mono" for consumer apps). */
  brandVariant?: "harness" | "mono";
  sidebarHeaderActionsSlot?: ReactNode;
  sidebarFooterSlot?: ReactNode;
  settingsHeaderSlot?: ReactNode;
  /** Optional SaaS share handler; enables the Share Modal when provided. */
  onShare?: (req: import("./ChatCanvas").ShareRequest) => Promise<import("./ChatCanvas").ShareResult>;
  /** Hide the first-run setup wizard (consumer owns onboarding). */
  hideSetupWizard?: boolean;
  /** Hide the built-in local owner auth gate (consumer owns auth). */
  hideAuthGate?: boolean;
}

export type { SettingsTab };
