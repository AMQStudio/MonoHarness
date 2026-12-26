import { Suspense, lazy, useEffect, useRef, useState, type CSSProperties } from "react";
import {
  AuthGate, BrandSymbol, Chat, MonoClientProvider, Sidebar, Toasts,
  type MonoKitComposition,
} from "./kit";
import { BottomNav } from "./kit/BottomNav";
import { DEFAULT_SIDEBAR_WIDTH, PANE_GAP, panelWidthPx, useSidePanelState } from "./kit/SidePanel";
import { reducedMotion } from "./lib/motion";
import { PHONE, WIDE, useMedia } from "./lib/useMedia";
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
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const t = DICTS[resolvedLocale];
  const skipSetup = useStore((s) => s.skipSetup);

  useEffect(() => {
    document.documentElement.lang = resolvedLocale;
  }, [resolvedLocale]);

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
  // Settings and plugins cover the whole window on desktop; nothing behind them may take focus.
  const settingsOpen = useStore((s) => s.settingsOpen);
  const scheduled = useStore((s) => s.scheduledPage !== null);
  const activePlace = useStore((s) => s.activePlace);
  const conversations = useStore((s) => s.conversations);
  const initialLoading = useStore((s) => s.initialLoading);
  const sidebarCollapsed = useStore((s) => s.sidebarCollapsed);
  const paneWidths = useStore((s) => s.paneWidths);
  const phone = useMedia(PHONE);
  const wide = useMedia(WIDE);
  const sidePanel = useSidePanelState();
  const [shellEl, setShellEl] = useState<HTMLDivElement | null>(null);
  const [stageW, setStageW] = useState(() => (typeof window === "undefined" ? 1430 : window.innerWidth - PANE_GAP));
  const [still, setStill] = useState(true);
  const lastRightW = useRef(348);

  const phoneChatOpen = phone && Boolean(activePlace) && !scheduled && !settingsOpen;
  const covered = !phone && settingsOpen;
  const leftOpen = !phone && !sidebarCollapsed;
  const rightOpen = wide && sidePanel.open;
  const leftW = paneWidths.sidebar ?? DEFAULT_SIDEBAR_WIDTH;
  if (sidePanel.open) {
    lastRightW.current = panelWidthPx(sidePanel.panel, stageW, leftOpen ? leftW : PANE_GAP, paneWidths.panel);
  }
  const rightW = lastRightW.current;

  // Resizing up from the phone list opens the home chat so desktop never shows a blank pane.
  useEffect(() => {
    if (phone || !bootReady || initialLoading || activePlace || conversations.length === 0) return;
    const souls = useStore.getState().souls;
    const home = conversations.find((c) => c.kind === "contact" && souls.some((x) => x.id === c.main && x.is_default)) ?? conversations[0];
    if (home) void useStore.getState().selectSession(home.place, true);
  }, [phone, bootReady, initialLoading, activePlace, conversations]);

  // Keep the composer visible above the virtual keyboard on browsers without interactive-widget support (iOS Safari).
  useEffect(() => {
    if (!phone || typeof window === "undefined" || !window.visualViewport) {
      document.documentElement.style.removeProperty("--kb-h");
      return;
    }
    const vv = window.visualViewport;
    const sync = () => {
      const offset = Math.max(0, window.innerHeight - vv.height - vv.offsetTop);
      document.documentElement.style.setProperty("--kb-h", offset > 40 ? `${Math.round(offset)}px` : "0px");
    };
    sync();
    vv.addEventListener("resize", sync);
    vv.addEventListener("scroll", sync);
    return () => {
      vv.removeEventListener("resize", sync);
      vv.removeEventListener("scroll", sync);
      document.documentElement.style.removeProperty("--kb-h");
    };
  }, [phone]);

  const [vpReady, setVpReady] = useState(rightOpen);
  useEffect(() => {
    if (!rightOpen) { setVpReady(false); return; }
    if (still || reducedMotion()) { setVpReady(true); return; }
    const timer = window.setTimeout(() => setVpReady(true), 560);
    return () => window.clearTimeout(timer);
  }, [rightOpen, still]);

  useEffect(() => {
    if (!shellEl) return;
    const sync = () => { if (shellEl.clientWidth > 0) setStageW(shellEl.clientWidth - (phone ? 0 : PANE_GAP)); };
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(sync);
    observer.observe(shellEl);
    return () => observer.disconnect();
  }, [shellEl, phone]);

  useEffect(() => {
    if (!shellEl || !still) return;
    let inner = 0;
    const outer = requestAnimationFrame(() => { inner = requestAnimationFrame(() => setStill(false)); });
    return () => { cancelAnimationFrame(outer); cancelAnimationFrame(inner); };
  }, [shellEl, still]);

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
      <div
        ref={setShellEl}
        data-left-open={leftOpen || undefined}
        data-right-open={rightOpen || undefined}
        data-still={still || undefined}
        style={{
          "--left-w": `${leftW}px`,
          "--right-w": `${rightW}px`,
          "--stage-w": `${stageW}px`,
          "--vp-r": vpReady && rightOpen ? "calc(var(--right-w) + 10px)" : "0px",
        } as CSSProperties}
        className="mono-page mono-shell relative flex h-dvh w-full overflow-hidden bg-sidebar text-fg max-md:h-[calc(100dvh-var(--kb-h,0px))] md:p-2.5 md:pl-0"
        data-testid="app-shell"
        inert={covered}
      >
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
      {phone ? <div inert={phoneChatOpen} aria-hidden={phoneChatOpen || undefined}><BottomNav /></div> : null}
      <Suspense fallback={null}>
        <Stay>{connectModelOpen ? <ConnectDialog provider={typeof connectModelOpen === "string" ? connectModelOpen : undefined} onClose={() => setConnectModelOpen(false)} /> : null}</Stay>
      </Suspense>
      <Toasts />
    </MonoClientProvider>
  );
}
