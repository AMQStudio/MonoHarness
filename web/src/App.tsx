import { Suspense, lazy, useEffect } from "react";
import {
  AuthGate, BrandSymbol, Chat, MonoClientProvider, Sidebar, Toasts,
  type MonoKitComposition,
} from "./kit";
import { syncUrlState } from "./lib/urlState";
import { DICTS } from "./i18n";
import { applyTheme, useStore } from "./store";

// Heavy overlays are code-split so the initial entry chunk stays lean.
const ScopedSettings = lazy(() => import("./kit/ScopedSettings").then((m) => ({ default: m.ScopedSettings })));
const PluginsDirectoryPage = lazy(() => import("./kit/PluginsDirectoryPage").then((m) => ({ default: m.PluginsDirectoryPage })));
const ApprovalsDrawer = lazy(() => import("./kit/Drawers").then((m) => ({ default: m.ApprovalsDrawer })));
const DelegationsDrawer = lazy(() => import("./kit/Drawers").then((m) => ({ default: m.DelegationsDrawer })));
const ConnectModel = lazy(() => import("./kit/ConnectModel").then((m) => ({ default: m.ConnectModel })));
const QuickSearch = lazy(() => import("./kit/QuickSearch").then((m) => ({ default: m.QuickSearch })));

const ConnectDialog = lazy(() => import("./kit/ConnectModel").then((m) => ({ default: m.ConnectDialog })));

/**
 * MonoHarness local app shell. All reusable UI lives in src/kit; this file
 * only wires composition (provider, layout, auth gate, setup gate,
 * global shortcuts, address).
 */
export default function App({
  hideSetup = false,
  hideAuthGate = false,
  visibleSettingsTabs,
  deploymentMode = "local",
  brandVariant,
  sidebarHeaderActionsSlot,
  sidebarFooterSlot,
  settingsHeaderSlot,
  onShare,
}: MonoKitComposition = {}) {
  const needsSetup = useStore((s) => s.needsSetup);
  const bootReady = useStore((s) => s.bootReady);
  const connectModelOpen = useStore((s) => s.connectModelOpen);
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const theme = useStore((s) => s.theme);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
  const auth = useStore((s) => s.auth);
  const setDeploymentMode = useStore((s) => s.setDeploymentMode);
  const finishSetup = useStore((s) => s.finishSetup);
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const skipSetup = useStore((s) => s.skipSetup);

  useEffect(() => {
    setDeploymentMode(deploymentMode);
  }, [deploymentMode, setDeploymentMode]);

  useEffect(() => {
    void useStore.getState().init();
  }, []);

  useEffect(() => {
    applyTheme(theme);
    if (theme !== "system" || typeof window === "undefined") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => applyTheme("system");
    mq.addEventListener?.("change", onChange);
    return () => mq.removeEventListener?.("change", onChange);
  }, [theme]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setQuickSearchOpen(true);
      } else if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.code === "Comma" || e.key === "," || e.key === "<")) {
        e.preventDefault();
        const s = useStore.getState();
        s.setSettings(true, s.settingsScope === "global" ? "global" : s.settingsScope, s.settingsTab);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setQuickSearchOpen]);

  useEffect(() => syncUrlState(), []);
  // Settings and plugins cover the whole window; nothing behind them may take focus.
  const covered = useStore((s) => s.settingsOpen || s.pluginsDirectoryOpen);

  if (!bootReady) {
    return (
      <div className="flex h-dvh w-full items-center justify-center bg-canvas text-fg" data-testid="boot-splash">
        <BrandSymbol size={36} className="opacity-50" />
      </div>
    );
  }

  if (!hideAuthGate && auth && (!auth.registered || !auth.authenticated)) {
    return (
      <MonoClientProvider>
        <AuthGate />
        <Toasts />
      </MonoClientProvider>
    );
  }

  if (needsSetup === true && !hideSetup) {
    return (
      <MonoClientProvider>
        <Suspense fallback={null}>
          <ConnectModel onConnected={() => void finishSetup()} onSkip={() => void skipSetup()} />
        </Suspense>
        <Toasts />
      </MonoClientProvider>
    );
  }

  return (
    <MonoClientProvider>
      <div className="flex h-dvh w-full overflow-hidden bg-canvas text-fg" data-testid="app-shell" inert={covered}>
        <button
          type="button"
          className="sr-only focus-visible:not-sr-only focus-visible:absolute focus-visible:top-2 focus-visible:left-2 focus-visible:z-50 focus-visible:rounded-md focus-visible:bg-accent focus-visible:px-3 focus-visible:py-2 focus-visible:text-sm focus-visible:font-medium focus-visible:text-accentfg"
          onClick={() => document.querySelector<HTMLElement>("main textarea")?.focus()}
        >
          {t.skipToMessage}
        </button>
        <Sidebar brandVariant={brandVariant} headerActionsSlot={sidebarHeaderActionsSlot} footerSlot={sidebarFooterSlot} canShare={Boolean(onShare)} />
        <Chat onShare={onShare} />
      </div>
      <Suspense fallback={null}>
        <ScopedSettings visibleTabs={visibleSettingsTabs} headerSlot={settingsHeaderSlot} deploymentMode={deploymentMode} />
        <PluginsDirectoryPage deploymentMode={deploymentMode} />
        <ApprovalsDrawer />
        <DelegationsDrawer />
        <QuickSearch />
      </Suspense>
      {connectModelOpen ? (
        <Suspense fallback={null}>
          <ConnectDialog onClose={() => setConnectModelOpen(false)} />
        </Suspense>
      ) : null}
      <Toasts />
    </MonoClientProvider>
  );
}
