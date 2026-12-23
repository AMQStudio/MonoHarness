import { ArrowLeft, FileText, X } from "lucide-react";
import { Suspense, lazy, memo, useEffect, useRef } from "react";
import type { PluginContribution, PluginContributions } from "../api/types";
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { PREVIEW_TAB, useStore } from "../store";
import { PluginIcon } from "./PluginIcon";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { IconButton } from "./ui/button";
import { Tabs } from "./ui/tabs";
import { useT } from "./useT";

const PluginWebviewHost = lazy(() => import("./PluginWebviewHost").then((m) => ({ default: m.PluginWebviewHost })));

/** The `panel` value that shows this plugin view. */
export function panelKey(c: Pick<PluginContribution, "plugin_id" | "id">): string {
  return `${c.plugin_id}:${c.id}`;
}

/** The plugin view named by a panel key, or by a bare id as plugins send it. */
export function findPanel(contributions: PluginContributions | null, key: string): PluginContribution | undefined {
  if (!contributions) return undefined;
  const { chat_panels, sidebar_views, status_bar, commands } = contributions;
  return [...chat_panels, ...sidebar_views, ...status_bar, ...commands].find((c) => c.entry && (panelKey(c) === key || c.id === key));
}

/** Whether the side panel has something to show in this chat. */
export function usePanelAvailable(): boolean {
  return useStore((s) => Boolean(s.panel || s.pluginPreview || s.contributions?.chat_panels.length));
}

/**
 * Files and plugin views next to the chat: beside it on wide screens, over it on smaller ones.
 * Tabs are the plugins' chat panels, a plugin view opened from elsewhere, and the open file.
 */
export const SidePanel = memo(function SidePanel() {
  const t = useT();
  const panel = useStore((s) => s.panel);
  const preview = useStore((s) => s.pluginPreview);
  const contributions = useStore((s) => s.contributions);
  const openPanel = useStore((s) => s.openPanel);
  const covers = !useMedia(WIDE);
  const phone = useMedia(PHONE);
  const ref = useRef<HTMLElement | null>(null);

  const view = panel && panel !== PREVIEW_TAB ? findPanel(contributions, panel) : undefined;
  const missing = panel === PREVIEW_TAB ? !preview : Boolean(panel && contributions && !view);
  // A link can name a plugin that is gone, or a file from an earlier visit.
  useEffect(() => { if (missing) openPanel(null); }, [missing, openPanel]);

  const open = Boolean(panel) && !missing;
  useEffect(() => {
    if (!open || !covers) return;
    const opener = document.activeElement;
    ref.current?.querySelector<HTMLElement>("button")?.focus();
    return () => { if (opener instanceof HTMLElement) requestAnimationFrame(() => opener.focus()); };
  }, [open, covers]);

  if (!open || !panel) return null;
  const views = contributions?.chat_panels ?? [];
  const listed = view && !views.some((c) => panelKey(c) === panelKey(view)) ? [...views, view] : views;
  const tabs = [
    ...listed.map((c) => ({ id: panelKey(c), label: c.title, icon: <PluginIcon id={c.plugin_id} name={c.plugin_name} size={16} /> })),
    ...(preview ? [{ id: PREVIEW_TAB, label: preview.name ?? t.preview, icon: <FileText className="size-4 shrink-0" aria-hidden="true" /> }] : []),
  ];
  return (
    <aside
      ref={ref}
      aria-label={t.sidePanel}
      data-testid="side-panel"
      onKeyDown={(e) => { if (e.key === "Escape") openPanel(null); }}
      className="mono-slide-in absolute inset-0 z-20 flex min-w-0 flex-col border-l border-border bg-canvas max-md:fixed max-md:z-40 max-md:border-l-0 min-[1200px]:static min-[1200px]:w-[46%] min-[1200px]:max-w-[680px] min-[1200px]:shrink-0"
    >
      <div className="flex h-[52px] shrink-0 items-center gap-1 border-b border-border px-2.5 max-md:h-14">
        {phone ? <IconButton label={t.backToChat} onClick={() => openPanel(null)}><ArrowLeft /></IconButton> : null}
        <Tabs className="flex-1" label={t.sidePanel} value={view ? panelKey(view) : panel} onChange={openPanel} items={tabs} />
        {phone ? null : <IconButton label={t.closePanel} onClick={() => openPanel(null)}><X /></IconButton>}
      </div>
      <div role="tabpanel" aria-label={tabs.find((x) => x.id === (view ? panelKey(view) : panel))?.label} className="min-h-0 flex-1 overflow-auto">
        {panel === PREVIEW_TAB && preview ? (
          <div className="p-3">
            <UniversalFilePreview name={preview.name ?? "file"} mime={preview.mime} streamUrl={preview.streamUrl} textContent={preview.text} />
          </div>
        ) : view ? (
          <Suspense fallback={null}><PluginWebviewHost key={panelKey(view)} contribution={view} /></Suspense>
        ) : null}
      </div>
    </aside>
  );
});
