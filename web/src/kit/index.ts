/**
 * Mono UI kit barrel — reusable boundary for MonoHarness and future
 * consumers (e.g. MonoSaaS). Kit components talk to the backend only
 * through the injected MonoApiClient (see MonoClientProvider); the app
 * shell (src/App.tsx, src/main.tsx) wires the real client + composition.
 */
export { MonoClientProvider, useMonoApi } from "./MonoClientProvider";
export {
  getMonoApiClient, setMonoApiClient, defaultApiClient,
  type MonoApiClient,
} from "./client";

export { Sidebar, NewBotModal } from "./MultiBotSidebar";
export { Chat } from "./ChatCanvas";
export { ArtifactSplitPane } from "./ArtifactSplitPane";
export { ScopedSettings } from "./ScopedSettings";
export { ApprovalsDrawer, DelegationsDrawer } from "./Drawers";
export { SetupWizard } from "./SetupWizard";
export { QuickSearch } from "./QuickSearch";
export { Toasts } from "./Toasts";
export { Modal } from "./Modal";
export { BrandLockup, BrandSymbol, BrandSymbolForTheme, useIsDark } from "./Brand";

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
  Approval, Artifact, ArtifactVersion, AttachmentInfo, ChatEvent, Delegation,
  GlobalEvent, LocaleSetting, MarketplaceEntry, PluginInfo, ProviderInfo,
  ProviderModel, ResolvedLocale, Session, SetupStatus, Soul, StatusResponse,
  ThemeSetting, ToolCallInfo, UiMessage,
} from "../api/types";

import type { SettingsTab } from "../store";
import type { ReactNode } from "react";

/** Lightweight composition surface for consumers rendering a subset. */
export interface MonoKitComposition {
  visibleSettingsTabs?: SettingsTab[];
  sidebarHeaderActionsSlot?: ReactNode;
  sidebarFooterSlot?: ReactNode;
  settingsHeaderSlot?: ReactNode;
  /** Hide the first-run setup wizard (consumer owns onboarding). */
  hideSetupWizard?: boolean;
}

export type { SettingsTab };
