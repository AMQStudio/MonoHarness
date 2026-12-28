/**
 * Mono UI kit barrel — reusable boundary for MonoHarness and App Mono
 * consumers. Kit components talk to the backend only
 * through the injected MonoApiClient (see MonoClientProvider). `MonoApp` is
 * the whole app; the other exports are its parts.
 */
export { MonoClientProvider, useMonoApi } from "./MonoClientProvider";
export {
  getMonoApiClient, setMonoApiClient, defaultApiClient,
  type MonoApiClient,
} from "./client";
export { getMonoApiBasePrefix, setMonoApiBasePrefix } from "../api/client";

export { MonoApp } from "./MonoApp";
export { Sidebar, type AddMenuItem } from "./Sidebar";
export { SidePanelToggleButton, type SidePanelToggleButtonProps, type CustomSidePanelTab } from "./SidePanel";
export { BoardPanel, type BoardPanelProps, type BoardScopeFilter } from "./BoardPanel";
export { AssistantForm } from "./AssistantForm";
export { DeleteChatModal } from "./DeleteChatModal";
export { InlineDiagram, SandboxedHtmlPreview, stripCodeFences } from "./InlineDiagram";
export { Chat, type ShareRequest, type ShareResult } from "./ChatCanvas";
export {
  UniversalFilePreview, classifyPreviewKind, parseDelimitedTable,
  type PreviewKind, type UniversalFilePreviewProps,
} from "./UniversalFilePreview";
export { Settings } from "./settings/Settings";
export { ConnectModel } from "./ConnectModel";
export { QuickSearch } from "./QuickSearch";
export { AuthGate } from "./AuthGate";
export { MessageToolbar, relativeTimeLabel } from "./MessageToolbar";
export { PluginWebviewHost } from "./PluginWebviewHost";
export { PluginIcon, humanizePluginName, getPluginDisplayName, type PluginIconProps } from "./PluginIcon";
export { BotAvatar, resizeAvatar } from "./BotAvatar";
export { SchemaForm, matchScore } from "./settings/SchemaForm";
export { Toasts } from "./Toasts";
export { Dialog } from "./ui/dialog";
export { Stay } from "./ui/stay";
export { BrandLockup, BrandSymbol, useIsDark } from "./Brand";
export { ProviderLogo, ProviderSelect, formatProviderName, formatModelName, inferBrandKey } from "./ProviderBrand";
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

import type { Brand } from "../i18n";
export { en, id, DICTS, setBrand, type Brand, resolveLocaleSetting, detectLocale, type Dictionary } from "../i18n";
export {
  GREETINGS, bucketForHour, greetingForDate, resolveLocale,
  type GreetingBucket, type UiLocaleResolved,
} from "../lib/greetings";

export type {
  PersonAbilities, Approval,
  AttachmentInfo, AuthResult, AuthState, BoardItem, BoardItemInput, BoardItemKind, BoardItemPatch,
  ChatEvent, ConfigSchema, GlobalEvent, LocaleSetting,
  AliasModel, MarketplaceEntry, PluginConfigField, PluginContribution,
  PluginContributions, PluginInfo, ProviderInfo, ResetMode, ResolvedLocale,
  Conversation, SettingDescriptor, SetupStatus, Soul, StatusResponse, ThemeSetting, UiMessage,
} from "../api/types";
export { syncUrlState } from "../lib/urlState";
export { BOARD_TAB, SETTINGS_SECTIONS, type DeploymentMode } from "../store";

import type { DeploymentMode, SettingsSection } from "../store";
import type { AddMenuItem } from "./Sidebar";
import type { CustomSidePanelTab } from "./SidePanel";
import type { ReactNode } from "react";

export interface SettingsLink {
  label: string;
  icon: ReactNode;
  onOpen: () => void;
}

/** Lightweight composition surface for consumers rendering a subset. */
export interface MonoKitComposition {
  visibleSettingsSections?: SettingsSection[];
  /** "local" (default developer/daemon controls) or "managed" (consumer-friendly hosted UX). */
  deploymentMode?: DeploymentMode;
  /** Name and wordmark of the product: MonoHarness ("harness", the default) or Mono. */
  brandVariant?: Brand;
  /** Pages of the host, such as usage, below the sections of the settings. */
  settingsLinks?: SettingsLink[];
  /** Optional SaaS share handler; enables the Share Modal when provided. */
  onShare?: (req: import("./ChatCanvas").ShareRequest) => Promise<import("./ChatCanvas").ShareResult>;
  /** Hide the first-run setup wizard (consumer owns onboarding). */
  hideSetup?: boolean;
  /** Hide the built-in local owner auth gate (consumer owns auth). */
  hideAuthGate?: boolean;
  /** Extra section rendered inside the Left Sidebar right below the native assistants/chats list. */
  sidebarExtra?: ReactNode;
  /** Extra 1-on-1 rows rendered directly inside the top Assistants/Chats group (`contact`). */
  topChatsExtra?: ReactNode;
  /** Extra assistant-to-assistant rows rendered directly inside the `pair` group. */
  peerAssistantsExtra?: ReactNode;
  /** Quiet footer slot rendered inside the Left Sidebar right above the bottom nav / Settings area. */
  sidebarFooterExtra?: ReactNode;
  /** When non-null, rendered inside the Center Canvas shell instead of `<Chat />`. */
  customMainView?: ReactNode | null;
  /** Optional extra items rendered inside the Left Sidebar's single `+` Popover menu (desktop & phone FAB) below newBot and newChannel. */
  addMenuItems?: AddMenuItem[];
  /** Optional tabs rendered inside the existing resizable SidePanel when `customMainView != null`. */
  customSidePanelTabs?: CustomSidePanelTab[];
  /** Fired whenever the user clicks an assistant or chat row in the native Left Sidebar. */
  onSelectNativeChat?: () => void;
}

export type { SettingsSection };
