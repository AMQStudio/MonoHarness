import { useEffect } from "react";
import {
  ApprovalsDrawer, ArtifactSplitPane, Chat, DelegationsDrawer, MonoClientProvider,
  QuickSearch, ScopedSettings, SetupWizard, Sidebar, Toasts,
  type MonoKitComposition,
} from "./kit";
import { applyTheme, useStore } from "./store";

/**
 * MonoHarness local app shell. All reusable UI lives in src/kit; this file
 * only wires composition (provider, layout, setup gate, global shortcuts).
 */
export default function App({
  hideSetupWizard = false,
  visibleSettingsTabs,
  sidebarHeaderActionsSlot,
  sidebarFooterSlot,
  settingsHeaderSlot,
}: MonoKitComposition = {}) {
  const needsSetup = useStore((s) => s.needsSetup);
  const theme = useStore((s) => s.theme);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);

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
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setQuickSearchOpen]);

  if (needsSetup === true && !hideSetupWizard) {
    return (
      <MonoClientProvider>
        <SetupWizard
          onComplete={() => {
            void useStore.getState().init();
          }}
        />
        <Toasts />
      </MonoClientProvider>
    );
  }

  return (
    <MonoClientProvider>
      <div className="flex h-dvh w-full overflow-hidden bg-canvas text-fg" data-testid="app-shell">
        <Sidebar headerActionsSlot={sidebarHeaderActionsSlot} footerSlot={sidebarFooterSlot} />
        <Chat />
        <ArtifactSplitPane />
      </div>
      <ScopedSettings visibleTabs={visibleSettingsTabs} headerSlot={settingsHeaderSlot} />
      <ApprovalsDrawer />
      <DelegationsDrawer />
      <QuickSearch />
      <Toasts />
    </MonoClientProvider>
  );
}
