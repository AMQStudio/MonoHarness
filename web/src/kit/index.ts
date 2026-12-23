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
export { getMonoApiBasePrefix, setMonoApiBasePrefix } from "../api/client";

export { Sidebar } from "./Sidebar";
export { AssistantForm } from "./AssistantForm";
export { DeleteChatModal } from "./DeleteChatModal";
export { InlineDiagram, SandboxedHtmlPreview, stripCodeFences } from "./InlineDiagram";
export { Chat, type ShareRequest, type ShareResult } from "./ChatCanvas";
export {
  UniversalFilePreview, classifyPreviewKind, parseDelimitedTable,
  type PreviewKind, type UniversalFilePreviewProps,
} from "./UniversalFilePreview";
export { ScopedSettings } from "./ScopedSettings";
export { PluginsDirectoryPage } from "./PluginsDirectoryPage";
export { ApprovalsDrawer } from "./Drawers";
export { ConnectModel } from "./ConnectModel";
export { QuickSearch } from "./QuickSearch";
export { AuthGate } from "./AuthGate";
export { MessageToolbar, SourcePills, ContinuumLoader, sourceDomains, relativeTimeLabel, useElapsedSeconds } from "./ThinkingTimeline";
export { PluginWebviewHost } from "./PluginWebviewHost";
export { PluginIcon, humanizePluginName, getPluginDisplayName, type PluginIconProps } from "./PluginIcon";
export { BotAvatar, resizeAvatar } from "./BotAvatar";
export { LightbulbGuide } from "./settings/Lightbulb";
export { SchemaForm, fuzzyScore } from "./settings/SchemaForm";
export { RbacMatrix } from "./settings/RbacMatrix";
export { RuntimeHub } from "./settings/RuntimeHub";
export { ResetModal } from "./settings/ResetModal";
export { Toasts } from "./Toasts";
export { Dialog } from "./ui/dialog";
export { BrandLockup, BrandSymbol, useIsDark } from "./Brand";
export { ProviderLogo, ProviderSelect, ModelSelect, formatProviderName, formatModelName, inferBrandKey } from "./ProviderBrand";
export { TimezonePicker, detectBrowserTimezone, formatTimezoneTime } from "./TimezonePicker";

export { Button, IconButton, buttonVariants, type ButtonProps } from "./ui/button";
export { Field, Input, Select, Textarea } from "./ui/field";
export { Popover } from "./ui/popover";
export { MenuItem, Row, Shortcut } from "./ui/row";
export { Segmented, Tabs } from "./ui/tabs";
export { Switch } from "./ui/switch";
export { Separator } from "./ui/separator";
export { Skeleton } from "./ui/skeleton";

export { MarkdownText } from "./assistant-ui/markdown-text";

export { THEME } from "./tokens";

export { en, id, DICTS, resolveLocaleSetting, detectLocale, type Dictionary } from "../i18n";
export {
  GREETINGS, bucketForHour, greetingForDate, resolveLocale,
  type GreetingBucket, type UiLocaleResolved,
} from "../lib/greetings";

export type {
  Approval,
  AttachmentInfo, AuthResult, AuthState, ChatEvent, ConfigSchema, Delegation, GlobalEvent, LocaleSetting,
  AliasModel, MarketplaceEntry, PluginConfigField, PluginContribution,
  PluginContributions, PluginInfo, ProviderInfo, RbacState, ResetMode, ResolvedLocale,
  Session, SettingDescriptor, SetupStatus, Soul, StatusResponse, ThemeSetting, ToolCallInfo, UiMessage,
} from "../api/types";
export { syncUrlState } from "../lib/urlState";
export { GLOBAL_SETTINGS_TABS, BOT_SETTINGS_TABS, type DeploymentMode } from "../store";

import type { DeploymentMode, SettingsTab } from "../store";
import type { ReactNode } from "react";

/** Lightweight composition surface for consumers rendering a subset. */
export interface MonoKitComposition {
  visibleSettingsTabs?: SettingsTab[];
  /** "local" (default developer/daemon controls) or "managed" (consumer-friendly hosted UX). */
  deploymentMode?: DeploymentMode;
  /** Sidebar wordmark lockup variant ("mono" by default). */
  brandVariant?: "harness" | "mono";
  sidebarHeaderActionsSlot?: ReactNode;
  sidebarFooterSlot?: ReactNode;
  settingsHeaderSlot?: ReactNode;
  /** Optional SaaS share handler; enables the Share Modal when provided. */
  onShare?: (req: import("./ChatCanvas").ShareRequest) => Promise<import("./ChatCanvas").ShareResult>;
  /** Hide the first-run setup wizard (consumer owns onboarding). */
  hideSetup?: boolean;
  /** Hide the built-in local owner auth gate (consumer owns auth). */
  hideAuthGate?: boolean;
}

export type { SettingsTab };
