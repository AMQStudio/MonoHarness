import { Suspense, lazy, useEffect } from "react";
import {
  AuthGate, BrandSymbol, Chat, MonoClientProvider, Sidebar, Toasts,
  type MonoKitComposition,
} from "./kit";
import { syncUrlState } from "./lib/urlState";
import { DICTS, setBrand } from "./i18n";
import { Guard } from "./kit/ui/guard";
import { Stay } from "./kit/ui/stay";
import { applyTheme, useStore } from "./store";

// Heavy overlays are code-split so the initial entry chunk stays lean.
const Settings = lazy(() => import("./kit/settings/Settings").then((m) => ({ default: m.Settings })));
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
  visibleSettingsSections,
  deploymentMode = "local",
  brandVariant = "harness",
  sidebarHeaderActionsSlot,
  sidebarFooterSlot,
  settingsHeaderSlot,
  onShare,
}: MonoKitComposition = {}) {
  setBrand(brandVariant);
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
        s.setSettings(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setQuickSearchOpen]);

  useEffect(() => syncUrlState(), []);
  // Settings and plugins cover the whole window; nothing behind them may take focus.
  const covered = useStore((s) => s.settingsOpen);
  const activePlace = useStore((s) => s.activePlace);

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
      <div className="mono-page relative flex h-dvh w-full overflow-hidden bg-sidebar text-fg md:p-2.5 md:pl-0" data-testid="app-shell" inert={covered}>
        <button
          type="button"
          className="sr-only focus-visible:not-sr-only focus-visible:absolute focus-visible:top-2 focus-visible:left-2 focus-visible:z-50 focus-visible:rounded-md focus-visible:bg-accent focus-visible:px-3 focus-visible:py-2 focus-visible:text-sm focus-visible:font-medium focus-visible:text-accentfg"
          onClick={() => document.getElementById("message")?.focus()}
        >
          {t.skipToMessage}
        </button>
        <Sidebar headerActionsSlot={sidebarHeaderActionsSlot} footerSlot={sidebarFooterSlot} canShare={Boolean(onShare)} />
        <Guard of={activePlace ?? ""}><Chat onShare={onShare} /></Guard>
      </div>
      <Suspense fallback={null}>
        <Settings visibleSections={visibleSettingsSections} headerSlot={settingsHeaderSlot} deploymentMode={deploymentMode} />
        <QuickSearch />
      </Suspense>
      <Suspense fallback={null}>
        <Stay>{connectModelOpen ? <ConnectDialog provider={typeof connectModelOpen === "string" ? connectModelOpen : undefined} onClose={() => setConnectModelOpen(false)} /> : null}</Stay>
      </Suspense>
      <Toasts />
    </MonoClientProvider>
  );
}
