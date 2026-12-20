import { Suspense, lazy, useEffect } from "react";
import {
  AuthGate, BrandSymbol, Chat, MonoClientProvider, Sidebar, Toasts,
  UniversalFilePreview,
  type MonoKitComposition,
} from "./kit";
import { openPluginPanelById } from "./kit/PluginWebviewHost";
import { applyTheme, useStore } from "./store";

// Heavy overlays are code-split so the initial entry chunk stays lean.
const ScopedSettings = lazy(() => import("./kit/ScopedSettings").then((m) => ({ default: m.ScopedSettings })));
const PluginsDirectoryPage = lazy(() => import("./kit/PluginsDirectoryPage").then((m) => ({ default: m.PluginsDirectoryPage })));
const ApprovalsDrawer = lazy(() => import("./kit/Drawers").then((m) => ({ default: m.ApprovalsDrawer })));
const DelegationsDrawer = lazy(() => import("./kit/Drawers").then((m) => ({ default: m.DelegationsDrawer })));
const SetupWizard = lazy(() => import("./kit/SetupWizard").then((m) => ({ default: m.SetupWizard })));
const QuickSearch = lazy(() => import("./kit/QuickSearch").then((m) => ({ default: m.QuickSearch })));
const PluginWebviewHost = lazy(() => import("./kit/PluginWebviewHost").then((m) => ({ default: m.PluginWebviewHost })));

/**
 * MonoHarness local app shell. All reusable UI lives in src/kit; this file
 * only wires composition (provider, layout, auth gate, setup gate,
 * global shortcuts, plugin panel host).
 */
export default function App({
  hideSetupWizard = false,
  hideAuthGate = false,
  visibleSettingsTabs,
  deploymentMode = "local",
  sidebarHeaderActionsSlot,
  sidebarFooterSlot,
  settingsHeaderSlot,
  onShare,
}: MonoKitComposition = {}) {
  const needsSetup = useStore((s) => s.needsSetup);
  const bootReady = useStore((s) => s.bootReady);
  const setupWizardOpen = useStore((s) => s.setupWizardOpen);
  const setSetupWizardOpen = useStore((s) => s.setSetupWizardOpen);
  const theme = useStore((s) => s.theme);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
  const auth = useStore((s) => s.auth);
  const activePluginPanel = useStore((s) => s.activePluginPanel);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const pluginPreview = useStore((s) => s.pluginPreview);
  const setPluginPreview = useStore((s) => s.setPluginPreview);
  const setDeploymentMode = useStore((s) => s.setDeploymentMode);

  useEffect(() => {
    setDeploymentMode(deploymentMode);
  }, [deploymentMode, setDeploymentMode]);

  useEffect(() => {
    if (!pluginPreview) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPluginPreview(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pluginPreview, setPluginPreview]);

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

  if (needsSetup === true && !hideSetupWizard) {
    return (
      <MonoClientProvider>
        <Suspense fallback={null}>
          <SetupWizard
            onComplete={() => {
              void useStore.getState().init();
            }}
          />
        </Suspense>
        <Toasts />
      </MonoClientProvider>
    );
  }

  return (
    <MonoClientProvider>
      <div className="flex h-dvh w-full overflow-hidden bg-canvas text-fg" data-testid="app-shell">
        <Sidebar headerActionsSlot={sidebarHeaderActionsSlot} footerSlot={sidebarFooterSlot} canShare={Boolean(onShare)} />
        <Chat onShare={onShare} />
        <Suspense fallback={null}>
        </Suspense>
      </div>
      <Suspense fallback={null}>
        <ScopedSettings visibleTabs={visibleSettingsTabs} headerSlot={settingsHeaderSlot} deploymentMode={deploymentMode} />
        <PluginsDirectoryPage deploymentMode={deploymentMode} />
        <ApprovalsDrawer />
        <DelegationsDrawer />
        <QuickSearch />
      </Suspense>
      {setupWizardOpen ? (
        <Suspense fallback={null}>
          <SetupWizard onClose={() => setSetupWizardOpen(false)} />
        </Suspense>
      ) : null}
      {activePluginPanel ? (
        <Suspense fallback={null}>
          <PluginWebviewHost
            contribution={activePluginPanel}
            open
            onClose={() => setActivePluginPanel(null)}
            onOpenPanel={openPluginPanelById}
            onPreview={setPluginPreview}
          />
        </Suspense>
      ) : null}
      {pluginPreview ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
          role="dialog"
          aria-modal="true"
          aria-label={pluginPreview.name ?? "Preview"}
          data-testid="plugin-preview-modal"
          onClick={() => setPluginPreview(null)}
        >
          <div
            className="flex max-h-[85dvh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border border-border bg-surface shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
              <span className="truncate text-sm font-semibold text-fg">{pluginPreview.name ?? "Preview"}</span>
              <button
                type="button"
                className="rounded-lg px-2 py-1 text-xs text-mutedfg hover:bg-surface2 hover:text-fg"
                onClick={() => setPluginPreview(null)}
              >
                Close
              </button>
            </div>
            <div className="min-h-0 flex-1 overflow-auto p-3">
              <UniversalFilePreview
                name={pluginPreview.name ?? "file"}
                mime={pluginPreview.mime}
                streamUrl={pluginPreview.streamUrl}
                textContent={pluginPreview.text}
              />
            </div>
          </div>
        </div>
      ) : null}
      <Toasts />
    </MonoClientProvider>
  );
}
