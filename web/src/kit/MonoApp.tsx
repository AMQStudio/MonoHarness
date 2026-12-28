import { Suspense, lazy, useEffect, useRef, useState, type CSSProperties } from "react";
import { DICTS, setBrand } from "../i18n";
import { reducedMotion } from "../lib/motion";
import { syncUrlState } from "../lib/urlState";
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { applyTheme, useStore } from "../store";
import { AuthGate } from "./AuthGate";
import { BottomNav } from "./BottomNav";
import { BrandSymbol } from "./Brand";
import { Chat } from "./ChatCanvas";
import type { MonoApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import type { MonoKitComposition } from "./index";
import { Sidebar } from "./Sidebar";
import { DEFAULT_SIDEBAR_WIDTH, DefaultPanelTabContext, PANE_GAP, SidePanel, panelWidthPx, useSidePanelState } from "./SidePanel";
import { Toasts } from "./Toasts";
import { Guard } from "./ui/guard";
import { Stay } from "./ui/stay";

// Heavy overlays are code-split so the initial entry chunk stays lean.
const Settings = lazy(() => import("./settings/Settings").then((m) => ({ default: m.Settings })));
const ConnectModel = lazy(() => import("./ConnectModel").then((m) => ({ default: m.ConnectModel })));
const QuickSearch = lazy(() => import("./QuickSearch").then((m) => ({ default: m.QuickSearch })));

const ConnectDialog = lazy(() => import("./ConnectModel").then((m) => ({ default: m.ConnectDialog })));

/**
 * The whole app: provider, layout, owner sign-in, first setup, shortcuts and address.
 * MonoHarness runs it as it is; a hosted Mono passes its own client and slots.
 */
export function MonoApp({
  client,
  hideSetup = false,
  hideAuthGate = false,
  visibleSettingsSections,
  deploymentMode = "local",
  brandVariant = "harness",
  settingsLinks,
  onShare,
  sidebarExtra,
  topChatsExtra,
  peerAssistantsExtra,
  sidebarFooterExtra,
  customMainView = null,
  addMenuItems,
  customSidePanelTabs,
  onSelectNativeChat,
}: MonoKitComposition & { client?: MonoApiClient }) {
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
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const phone = useMedia(PHONE);
  const wide = useMedia(WIDE);
  const hasCustomMainView = customMainView != null;
  const activeCustomTabs = hasCustomMainView && customSidePanelTabs && customSidePanelTabs.length > 0 ? customSidePanelTabs : undefined;
  const sidePanel = useSidePanelState(activeCustomTabs);
  const prevCustomTabIdsRef = useRef<Set<string>>(new Set());
  const [shellEl, setShellEl] = useState<HTMLDivElement | null>(null);
  const [stageW, setStageW] = useState(() => (typeof window === "undefined" ? 1430 : window.innerWidth - PANE_GAP));
  const [still, setStill] = useState(true);
  const lastRightW = useRef(348);

  const phoneChatOpen = phone && (hasCustomMainView || Boolean(activePlace)) && !scheduled && !settingsOpen;
  const covered = !phone && settingsOpen;
  const leftOpen = !phone && !sidebarCollapsed;
  const rightOpen = wide && (!hasCustomMainView || Boolean(activeCustomTabs)) && sidePanel.open;
  const leftW = paneWidths.sidebar ?? DEFAULT_SIDEBAR_WIDTH;
  if (sidePanel.open) {
    lastRightW.current = panelWidthPx(sidePanel.panel, stageW, leftOpen ? leftW : PANE_GAP, paneWidths.panel, Boolean(sidePanel.customTab));
  }
  const rightW = lastRightW.current;

  // Keep panel state clean when entering a custom view without tabs or leaving one with a custom tab open.
  useEffect(() => {
    if (hasCustomMainView) {
      prevCustomTabIdsRef.current = new Set(activeCustomTabs?.map((tab) => tab.id) ?? []);
      if (!activeCustomTabs && panel) openPanel(null);
      return;
    }
    const prev = prevCustomTabIdsRef.current;
    if (prev.size > 0) {
      prevCustomTabIdsRef.current = new Set();
      if (panel && prev.has(panel)) openPanel(null);
    }
  }, [hasCustomMainView, activeCustomTabs, panel, openPanel]);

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
      <MonoClientProvider client={client}>
        <AuthGate />
        <Toasts />
      </MonoClientProvider>
    );
  }

  if (needsSetup === true && !hideSetup) {
    return (
      <MonoClientProvider client={client}>
        <Suspense fallback={null}>
          <ConnectModel onConnected={() => void finishSetup()} onSkip={() => void skipSetup()} />
        </Suspense>
        <Toasts />
      </MonoClientProvider>
    );
  }

  return (
    <MonoClientProvider client={client}>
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
        <Sidebar
          canShare={Boolean(onShare)}
          sidebarExtra={sidebarExtra}
          topChatsExtra={topChatsExtra}
          peerAssistantsExtra={peerAssistantsExtra}
          sidebarFooterExtra={sidebarFooterExtra}
          hasCustomMainView={hasCustomMainView}
          addMenuItems={addMenuItems}
          onSelectNativeChat={onSelectNativeChat}
        />
        {hasCustomMainView ? (
          <DefaultPanelTabContext.Provider value={activeCustomTabs?.[0]?.id}>
            <div className="relative h-full min-w-0 flex-1 max-md:pointer-events-none max-md:fixed max-md:inset-0 max-md:z-40">
              <div
                data-chat-stage=""
                data-testid="custom-main-view"
                inert={!wide && Boolean(activeCustomTabs) && sidePanel.open}
                className="mono-chat-stage pointer-events-auto relative h-full w-full overflow-hidden max-md:fixed max-md:inset-0"
              >
                {customMainView}
              </div>
              {activeCustomTabs ? <SidePanel customTabs={activeCustomTabs} /> : null}
            </div>
          </DefaultPanelTabContext.Provider>
        ) : (
          <Guard of={activePlace ?? ""}><Chat onShare={onShare} /></Guard>
        )}
      </div>
      <Suspense fallback={null}>
        <Settings visibleSections={visibleSettingsSections} links={settingsLinks} deploymentMode={deploymentMode} />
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
