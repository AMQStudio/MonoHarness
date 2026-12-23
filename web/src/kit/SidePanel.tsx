import { ArrowLeft, FileDiff, FileText, X } from "lucide-react";
import { Suspense, lazy, memo, useEffect, useLayoutEffect, useRef, type CSSProperties, type ReactNode } from "react";
import type { PluginContribution, PluginContributions } from "../api/types";
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { CHANGES_TAB, EMPTY_TAB, PREVIEW_TAB, useStore } from "../store";
import { ChangesPanel, useOpenChanges } from "./DisplayItems";
import { PluginIcon } from "./PluginIcon";
import { ResizeHandle } from "./ResizeHandle";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { Button, IconButton } from "./ui/button";
import { useStay } from "./ui/stay";
import { Tabs } from "./ui/tabs";
import { useT } from "./useT";

const PluginWebviewHost = lazy(() => import("./PluginWebviewHost").then((m) => ({ default: m.PluginWebviewHost })));

/** Width the chat keeps beside the panel; the same number is in the class of the panel. */
const CHAT_MIN = 400;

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

/** What the button of the side panel opens: the open file, the first plugin panel, the changed files, or a hint. */
export function useFirstPanel(): string {
  const hasChanges = useOpenChanges().length > 0;
  return useStore((s) => {
    const plugin = s.contributions?.chat_panels[0];
    return s.pluginPreview ? PREVIEW_TAB : plugin ? panelKey(plugin) : hasChanges ? CHANGES_TAB : EMPTY_TAB;
  });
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
  const setSettings = useStore((s) => s.setSettings);
  const hasChanges = useOpenChanges().length > 0;
  const width = useStore((s) => s.paneWidths.panel);
  const setPaneWidth = useStore((s) => s.setPaneWidth);
  const covers = !useMedia(WIDE);
  const phone = useMedia(PHONE);
  const ref = useRef<HTMLElement | null>(null);

  const view = panel && ![PREVIEW_TAB, CHANGES_TAB, EMPTY_TAB].includes(panel) ? findPanel(contributions, panel) : undefined;
  const missing = panel === PREVIEW_TAB ? !preview : panel === CHANGES_TAB ? !hasChanges : panel === EMPTY_TAB ? false : Boolean(panel && contributions && !view);
  // A link can name a plugin that is gone, or a file from an earlier visit.
  useEffect(() => { if (missing) openPanel(null); }, [missing, openPanel]);

  const open = Boolean(panel) && !missing;
  // Before the content of the panel can take the focus.
  useLayoutEffect(() => {
    if (!open) return;
    const opener = document.activeElement;
    const pane = ref.current;
    return () => {
      const at = document.activeElement;
      if (opener instanceof HTMLElement && opener.isConnected && (at === document.body || pane?.contains(at))) opener.focus({ preventScroll: true });
    };
  }, [open]);
  useEffect(() => {
    if (open && covers && !ref.current?.contains(document.activeElement)) ref.current?.querySelector<HTMLElement>("button")?.focus({ preventScroll: true });
  }, [open, covers]);
  const { shown, leaving, still } = useStay(open, ref);
  // What the panel showed last, while it leaves.
  const last = useRef<ReactNode>(null);

  if (!shown) return null;
  const frame = (content: ReactNode) => (
    <aside
      ref={ref}
      inert={leaving}
      data-side="right"
      data-leaving={leaving}
      data-still={still}
      aria-label={t.sidePanel}
      data-testid="side-panel"
      onKeyDown={(e) => { if (e.key === "Escape") openPanel(null); }}
      className="mono-pane absolute inset-0 z-20 flex min-w-0 flex-col border-l border-border bg-canvas max-md:fixed max-md:z-40 max-md:border-l-0 min-[1200px]:relative min-[1200px]:inset-auto min-[1200px]:w-[var(--pane-width,min(46%,680px))] min-[1200px]:max-w-[calc(100%-400px)] min-[1200px]:shrink-0"
      style={width ? { "--pane-width": `${width}px` } as CSSProperties : undefined}
    >
      {content}
    </aside>
  );
  if (!open || !panel) return frame(last.current);
  const views = contributions?.chat_panels ?? [];
  const listed = view && !views.some((c) => panelKey(c) === panelKey(view)) ? [...views, view] : views;
  const tabs = [
    ...listed.map((c) => ({ id: panelKey(c), label: c.title, icon: <PluginIcon id={c.plugin_id} name={c.plugin_name} size={16} /> })),
    ...(hasChanges ? [{ id: CHANGES_TAB, label: t.changes, icon: <FileDiff className="size-4 shrink-0" aria-hidden="true" /> }] : []),
    ...(preview ? [{ id: PREVIEW_TAB, label: preview.name ?? t.preview, icon: <FileText className="size-4 shrink-0" aria-hidden="true" /> }] : []),
  ];
  last.current = (
    <>
      {covers ? null : <ResizeHandle edge="left" label={t.resizePanel} min={320} keep={CHAT_MIN} onResize={(w) => setPaneWidth("panel", w)} className="top-[52px] bottom-0" />}
      <div className="flex h-[52px] shrink-0 items-center gap-1 border-b border-border px-2.5 max-md:h-14">
        {phone ? <IconButton label={t.backToChat} onClick={() => openPanel(null)}><ArrowLeft /></IconButton> : null}
        <Tabs className="flex-1" label={t.sidePanel} value={view ? panelKey(view) : panel} onChange={openPanel} items={tabs} />
        {phone ? null : <IconButton label={t.closePanel} onClick={() => openPanel(null)}><X /></IconButton>}
      </div>
      <div role="tabpanel" aria-label={tabs.find((x) => x.id === (view ? panelKey(view) : panel))?.label} className="min-h-0 flex-1 overflow-auto">
        {panel === EMPTY_TAB ? (
          <div className="space-y-3 p-5 text-sm text-fg2">
            <p>{t.sidePanelEmpty}</p>
            <Button size="sm" variant="outline" onClick={() => setSettings(true, "plugins")}>{t.plugins}</Button>
          </div>
        ) : panel === CHANGES_TAB ? <ChangesPanel /> : panel === PREVIEW_TAB && preview ? (
          <div className="p-3">
            <UniversalFilePreview name={preview.name ?? "file"} mime={preview.mime} streamUrl={preview.streamUrl} textContent={preview.text} />
          </div>
        ) : view ? (
          <Suspense fallback={null}><PluginWebviewHost key={panelKey(view)} contribution={view} /></Suspense>
        ) : null}
      </div>
    </>
  );
  return frame(last.current);
});
