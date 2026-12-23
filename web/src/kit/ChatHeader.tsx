import { Check, ChevronDown, Menu, MoreHorizontal, PanelLeft, PanelRight, SquarePen } from "lucide-react";
import { useState } from "react";
import { displaySessionTitle } from "../lib/utils";
import { PREVIEW_TAB, useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { RenameChat, useChatMenu } from "./ChatMenu";
import { SchedulesButton } from "./SchedulesMenu";
import { panelKey, usePanelAvailable } from "./SidePanel";
import { Button, IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { useT } from "./useT";

/** Title of the open chat with its menu, plugin status items and the side panel button. */
export function ChatHeader({ canShare }: { canShare: boolean }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const souls = useStore((s) => s.souls);
  const soulId = useStore((s) => s.activeSoulId);
  const chat = useStore((s) => (soulId ? s.sessionsBySoul[soulId]?.find((x) => x.place === place) : undefined));
  const listHidden = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const statusItems = useStore((s) => s.contributions?.status_bar);
  const panel = useStore((s) => s.panel);
  const firstPanel = useStore((s) => (s.pluginPreview ? PREVIEW_TAB : s.contributions?.chat_panels[0] ? panelKey(s.contributions.chat_panels[0]) : null));
  const openPanel = useStore((s) => s.openPanel);
  const panelAvailable = usePanelAvailable();
  const hasAlert = useStore((s) => Boolean(place && s.promiseAlertsByPlace[place]));
  const schedules = useStore((s) => (place
    ? chat?.active_schedule_count ?? s.jobs.filter((j) => j.place === place && j.status !== "completed" && j.status !== "cancelled").length
    : 0));
  const chatMenu = useChatMenu(canShare);
  const soul = souls.find((x) => x.id === soulId);
  const title = place ? displaySessionTitle(chat, t.untitledChat) : "";

  return (
    <header className="flex h-[52px] shrink-0 items-center gap-1 px-3 max-md:h-14 max-md:px-2">
      <IconButton label={t.showChatList} className="md:hidden" onClick={() => setLayerOpen(true)}><Menu /></IconButton>
      {listHidden ? (
        <span className="contents max-md:hidden">
          <IconButton label={t.showChatList} onClick={toggleSidebar}><PanelLeft /></IconButton>
          <IconButton label={t.newChat} onClick={() => startDraftSession()}><SquarePen /></IconButton>
        </span>
      ) : null}
      {!place ? (souls.length > 1 ? <AssistantPicker /> : null)
        : chatMenu.renaming && soulId ? <div className="flex max-w-md flex-1"><RenameChat chat={chatMenu.renaming} onDone={chatMenu.stopRenaming} /></div>
        : (
          <div className="flex min-w-0 items-center gap-2 pl-2">
            {soul && souls.length > 1 ? <span title={soul.name} className="flex shrink-0"><BotAvatar soul={soul} size={20} /></span> : null}
            <h1 className="min-w-0 truncate text-sm font-medium text-fg" title={title}>{title}</h1>
            {soulId ? (
              <IconButton label={t.moreActions} aria-haspopup="menu" aria-expanded={chatMenu.openPlace !== null} onClick={(e) => chatMenu.toggle({ place, soulId, title }, e.currentTarget)}>
                <MoreHorizontal />
              </IconButton>
            ) : null}
          </div>
        )}
      <span className="ml-auto flex min-w-0 shrink-0 items-center gap-1">
        {statusItems?.map((c) => (
          c.entry
            ? <Button key={panelKey(c)} variant="ghost" size="sm" className="max-w-40 max-md:hidden" onClick={() => openPanel(panelKey(c))}><span className="truncate">{c.title}</span></Button>
            : <span key={panelKey(c)} className="max-w-40 truncate px-2 text-xs text-mutedfg max-md:hidden">{c.title}</span>
        ))}
        {hasAlert || schedules > 0 ? <SchedulesButton place={place} soulId={soulId} hasAlert={hasAlert} scheduleCount={schedules} /> : null}
        {panelAvailable ? (
          <IconButton label={t.sidePanel} aria-expanded={panel !== null} data-testid="side-panel-button" onClick={() => openPanel(panel ? null : firstPanel)}><PanelRight /></IconButton>
        ) : null}
        <IconButton label={t.newChat} className="md:hidden" onClick={() => startDraftSession()}><SquarePen /></IconButton>
      </span>
      {chatMenu.menu}
    </header>
  );
}

/** Chooses who answers a new chat. */
function AssistantPicker() {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const soulId = useStore((s) => s.activeSoulId);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const [open, setOpen] = useState(false);
  const current = souls.find((x) => x.id === soulId);
  if (!current) return null;
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      align="start"
      aria-label={t.chatAssistant}
      className="thin-scroll max-h-[60vh] w-60 overflow-y-auto"
      trigger={(
        <Button variant="ghost" size="sm" className="min-w-0 shrink" aria-haspopup="menu" aria-label={`${t.chatAssistant}: ${current.name}`}>
          <BotAvatar soul={current} size={20} /><span className="truncate">{current.name}</span><ChevronDown aria-hidden="true" />
        </Button>
      )}
    >
      {souls.map((soul) => (
        <MenuItem key={soul.id} role="menuitemradio" aria-checked={soul.id === soulId} icon={<BotAvatar soul={soul} size={20} />} trailing={soul.id === soulId ? <Check /> : null} onClick={() => { setOpen(false); startDraftSession(soul.id); }}>
          {soul.name}
        </MenuItem>
      ))}
    </Popover>
  );
}
