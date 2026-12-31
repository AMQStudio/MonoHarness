import { ArrowLeft, FileDiff, FileText, PanelRight, X } from "lucide-react";
import { Suspense, createContext, lazy, memo, useContext, useEffect, useLayoutEffect, useRef, type ReactNode } from "react";
import type { PluginContribution, PluginContributions } from "../api/types";
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { cn } from "../lib/utils";
import { BOARD_TAB, CHANGES_TAB, FILES_TAB, PREVIEW_TAB, PROFILE_TAB, TASKS_TAB, chatAt, useStore } from "../store";
import { BoardPanel } from "./BoardPanel";
import { useBoard } from "./boardStore";
import { ChangesPanel, useOpenChanges } from "./DisplayItems";
import { Files } from "./panel/Files";
import { Profile } from "./panel/Profile";
import { Tasks } from "./panel/Tasks";
import { ResizeHandle } from "./ResizeHandle";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { IconButton } from "./ui/button";
import { Guard } from "./ui/guard";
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

/** Files and plugin views have the panel to themselves, up to its edges. */
const OWN_TABS = [TASKS_TAB, BOARD_TAB, FILES_TAB, PROFILE_TAB];
const MIN_PANEL = 320;
export const DEFAULT_SIDEBAR_WIDTH = 312;
export const PANE_GAP = 10;

/** Host-provided tab rendered inside the shared SidePanel when `customMainView` is active. */
export interface CustomSidePanelTab {
  id: string;
  label: string;
  content: ReactNode;
}

/** Provides the default tab ID for `SidePanelToggleButton` when rendered inside `customMainView`. */
export const DefaultPanelTabContext = createContext<string | undefined>(undefined);

export interface SidePanelToggleButtonProps {
  /** Tab ID to open when the panel is currently closed (defaults to the active custom view's first tab, or `TASKS_TAB`). */
  defaultTab?: string;
  className?: string;
  /** Override phone touch-target sizing (44px vs 40px). */
  phone?: boolean;
}

/** Single floating PanelRight toggle button shared by ChatHeader and host customMainView headers. */
export function SidePanelToggleButton({ defaultTab, className, phone }: SidePanelToggleButtonProps = {}) {
  const t = useT();
  const isPhone = useMedia(PHONE);
  const ctxDefaultTab = useContext(DefaultPanelTabContext);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const compact = phone ?? isPhone;
  return (
    <IconButton
      label={t.sidePanel}
      aria-expanded={panel !== null}
      data-testid="side-panel-button"
      onClick={() => openPanel(panel ? null : (defaultTab ?? ctxDefaultTab ?? TASKS_TAB))}
      className={cn(
        "mono-glass pointer-events-auto text-fg2 hover:text-fg",
        compact ? "size-11" : "size-10",
        className,
      )}
    >
      <PanelRight aria-hidden="true" />
    </IconButton>
  );
}

/** Width of the right pane in exact pixels so the clipped chat card and pane share one value. */
export function panelWidthPx(panel: string | null, stageWidth: number, leftOccupied: number, storedWidth: number | null, narrowTab = false): number {
  const base = storedWidth ?? (narrowTab || (panel && OWN_TABS.includes(panel)) ? 348 : Math.round(Math.min(stageWidth * 0.46, 680)));
  const maxAllowed = Math.max(MIN_PANEL, stageWidth - leftOccupied - CHAT_MIN);
  return Math.round(Math.max(MIN_PANEL, Math.min(maxAllowed, base)));
}

/** Shared source of truth for whether the side panel can be shown right now. */
export function useSidePanelState(customTabs?: readonly CustomSidePanelTab[]) {
  const panel = useStore((s) => s.panel);
  const preview = useStore((s) => s.pluginPreview);
  const contributions = useStore((s) => s.contributions);
  const chat = useStore((s) => chatAt(s, s.activePlace));
  const chatsAreHere = useStore((s) => s.conversations.length > 0);
  const hasChanges = useOpenChanges().length > 0;
  const hasCustomTabs = Boolean(customTabs && customTabs.length > 0);
  const customTab = hasCustomTabs && panel ? customTabs!.find((tab) => tab.id === panel) : undefined;
  const view = !hasCustomTabs && panel && ![PREVIEW_TAB, CHANGES_TAB, ...OWN_TABS].includes(panel) ? findPanel(contributions, panel) : undefined;
  const missing = hasCustomTabs
    ? Boolean(panel && !customTab)
    : panel === PREVIEW_TAB ? !preview : panel === CHANGES_TAB ? !hasChanges : panel && OWN_TABS.includes(panel) ? !chat && chatsAreHere : Boolean(panel && contributions && !view);
  const open = hasCustomTabs
    ? Boolean(customTab)
    : Boolean(panel) && !missing && (Boolean(chat) || !OWN_TABS.includes(panel ?? ""));
  return { panel, preview, contributions, chat, hasChanges, view, customTab, missing, open };
}

/** Sets the width of a pane while its edge is dragged; the shell renders it when the drag ends. */
export function dragPane(name: "--left-w" | "--right-w", width: number) {
  document.querySelector<HTMLElement>(".mono-shell")?.style.setProperty(name, `${width}px`);
}

/**
 * What belongs to the conversation, beside it on wide screens and over it on smaller ones: its
 * tasks, files and profile, the plugins' panels, a plugin view opened from elsewhere, and the open file.
 */
export const SidePanel = memo(function SidePanel({ customTabs }: { customTabs?: readonly CustomSidePanelTab[] } = {}) {
  const t = useT();
  const openPanel = useStore((s) => s.openPanel);
  const closeTab = useStore((s) => s.closeTab);
  const sidebarCollapsed = useStore((s) => s.sidebarCollapsed);
  const sidebarWidth = useStore((s) => s.paneWidths.sidebar);
  const setPaneWidth = useStore((s) => s.setPaneWidth);
  const { panel, preview, contributions, chat, hasChanges, view, customTab, missing, open } = useSidePanelState(customTabs);
  const board = useBoard(chat?.main, chat?.place);
  const before = useStore((s) => s.panelBefore);
  const covers = !useMedia(WIDE);
  const phone = useMedia(PHONE);
  const ref = useRef<HTMLElement | null>(null);
  const leftOccupied = phone || sidebarCollapsed ? PANE_GAP : sidebarWidth ?? DEFAULT_SIDEBAR_WIDTH;

  // A link can name a plugin that is gone, or a file from an earlier visit.
  useEffect(() => { if (missing) openPanel(null); }, [missing, openPanel]);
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
      onKeyDown={(e) => { if (e.key === "Escape" && !e.defaultPrevented) openPanel(null); }}
      className="mono-pane pointer-events-auto absolute inset-y-0 right-0 z-30 flex min-w-0 flex-col bg-canvas max-md:fixed max-md:inset-0 max-md:z-[45] max-md:pt-[env(safe-area-inset-top,0px)] max-[1199px]:left-[var(--settled-l,0px)] md:rounded-3xl min-[1200px]:z-20 min-[1200px]:w-[var(--right-w,348px)]"
    >
      {content}
    </aside>
  );
  if (!open || !panel) return frame(last.current);
  if (customTabs && customTabs.length > 0 && customTab) {
    const customTabItems = customTabs.map((tab) => ({ id: tab.id, label: tab.label }));
    last.current = (
      <>
        {covers ? null : <ResizeHandle edge="left" label={t.resizePanel} min={MIN_PANEL} keep={CHAT_MIN + leftOccupied} onDrag={(w) => dragPane("--right-w", w)} onResize={(w) => setPaneWidth("panel", w)} className="inset-y-0" />}
        <div className="flex h-[60px] shrink-0 items-center gap-1.5 px-2.5 max-md:pr-[calc(10px+env(safe-area-inset-right,0px))] max-md:pl-[calc(10px+env(safe-area-inset-left,0px))]">
          {phone ? <IconButton label={t.backToChat} className="mono-glass size-11 text-fg2 hover:text-fg" onClick={() => openPanel(null)}><ArrowLeft /></IconButton> : null}
          <Tabs className="flex-1" label={t.sidePanel} value={customTab.id} onChange={openPanel} items={customTabItems} />
          {phone ? null : <IconButton label={t.closePanel} onClick={() => openPanel(null)}><X /></IconButton>}
        </div>
        <div role="tabpanel" aria-label={customTab.label} className="min-h-0 flex-1 overflow-auto max-md:pb-[env(safe-area-inset-bottom,0px)] md:rounded-b-3xl">
          <Guard of={customTab.id}>
            <div key={customTab.id} className="mono-place h-full">{customTab.content}</div>
          </Guard>
        </div>
      </>
    );
    return frame(last.current);
  }
  const views = (contributions?.chat_panels ?? []).filter((c) => !(chat && c.under === "files"));
  // Such a view is a part of Files, wherever it is opened from.
  const own = chat && view?.under === "files" ? FILES_TAB : OWN_TABS.includes(panel) ? panel : undefined;
  const listed = view && !own && !views.some((c) => panelKey(c) === panelKey(view)) ? [...views, view] : views;
  const tabs = [
    ...(chat ? [{ id: TASKS_TAB, label: t.tasks }, { id: BOARD_TAB, label: t.boardTitle }, { id: FILES_TAB, label: t.files }] : []),
    ...listed.map((c) => ({ id: panelKey(c), label: c.title })),
    ...(chat ? [{ id: PROFILE_TAB, label: t.profile }] : []),
    ...(hasChanges ? [{ id: CHANGES_TAB, label: t.changes, icon: <FileDiff className="size-4 shrink-0" aria-hidden="true" />, close: { label: t.close, run: () => closeTab(CHANGES_TAB) } }] : []),
    ...(preview ? [{ id: PREVIEW_TAB, label: preview.name ?? t.preview, icon: <FileText className="size-4 shrink-0" aria-hidden="true" />, close: { label: t.close, run: () => closeTab(PREVIEW_TAB) } }] : []),
  ];
  const current = own ?? (view ? panelKey(view) : panel);
  // What a file was opened from stays behind it, so closing the file leads back to the same folder.
  const opened = panel === PREVIEW_TAB || panel === CHANGES_TAB;
  const baseView = opened ? before ? findPanel(contributions, before) : undefined : view;
  const base = chat && baseView?.under === "files" ? FILES_TAB : opened ? before && OWN_TABS.includes(before) ? before : undefined : own;
  last.current = (
    <>
      {covers ? null : <ResizeHandle edge="left" label={t.resizePanel} min={MIN_PANEL} keep={CHAT_MIN + leftOccupied} onDrag={(w) => dragPane("--right-w", w)} onResize={(w) => setPaneWidth("panel", w)} className="inset-y-0" />}
      <div className="flex h-[60px] shrink-0 items-center gap-1.5 px-2.5 max-md:pr-[calc(10px+env(safe-area-inset-right,0px))] max-md:pl-[calc(10px+env(safe-area-inset-left,0px))]">
        {phone ? <IconButton label={t.backToChat} className="mono-glass size-11 text-fg2 hover:text-fg" onClick={() => openPanel(null)}><ArrowLeft /></IconButton> : null}
        <Tabs compact className="flex-1" label={t.sidePanel} value={current} onChange={openPanel} items={tabs} />
        {phone ? null : <IconButton label={t.closePanel} onClick={() => openPanel(null)}><X /></IconButton>}
      </div>
      <div role="tabpanel" aria-label={tabs.find((x) => x.id === current)?.label} className="min-h-0 flex-1 overflow-auto max-md:pb-[env(safe-area-inset-bottom,0px)] md:rounded-b-3xl">
        <Guard of={`${chat?.place} ${current}`}>
        {chat && base ? (
          <div key={`${chat.place} ${base}`} hidden={opened} className={base === BOARD_TAB ? "mono-place h-full" : "mono-place px-3 pb-6"}>
            {base === TASKS_TAB ? <Tasks chat={chat} /> : base === BOARD_TAB ? <BoardPanel embedded items={board.items} loading={board.loading} onAdd={board.add} onUpdate={board.update} onDelete={board.remove} /> : base === FILES_TAB ? <Files /> : <Profile chat={chat} />}
          </div>
        ) : baseView ? (
          <div key={panelKey(baseView)} hidden={opened} className="h-full">
            <Suspense fallback={null}><PluginWebviewHost contribution={baseView} /></Suspense>
          </div>
        ) : null}
        {panel === CHANGES_TAB ? <ChangesPanel /> : panel === PREVIEW_TAB && preview ? (
          <div className="p-3">
            <UniversalFilePreview name={preview.name ?? "file"} mime={preview.mime} streamUrl={preview.streamUrl} bytes={preview.bytes} textContent={preview.text} />
          </div>
        ) : null}
        </Guard>
      </div>
    </>
  );
  return frame(last.current);
});
