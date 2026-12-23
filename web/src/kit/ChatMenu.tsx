import { Check, GitBranch, Pencil, Pin, PinOff, Share2, Trash2, X } from "lucide-react";
import { useState, type ReactNode } from "react";
import { useStore } from "../store";
import { DeleteChatModal } from "./DeleteChatModal";
import { IconButton } from "./ui/button";
import { Input } from "./ui/field";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { useT } from "./useT";

export interface ChatRef {
  place: string;
  soulId: string;
  title: string;
}

/**
 * The actions of one chat, the same in the list and in the header: pin, rename, fork, share, delete.
 * One menu serves every row; `toggle` opens it at the pressed button.
 */
export function useChatMenu(canShare: boolean): {
  openPlace: string | null;
  renaming: ChatRef | null;
  stopRenaming: () => void;
  toggle: (chat: ChatRef, anchor: HTMLElement) => void;
  menu: ReactNode;
} {
  const t = useT();
  const [open, setOpen] = useState<{ chat: ChatRef; anchor: HTMLElement } | null>(null);
  const [renaming, setRenaming] = useState<ChatRef | null>(null);
  const [deleting, setDeleting] = useState<{ chat: ChatRef; anchor: HTMLElement } | null>(null);
  const pinned = useStore((s) => Boolean(open && s.pinnedPlaces[open.chat.soulId]?.includes(open.chat.place)));
  const togglePinSession = useStore((s) => s.togglePinSession);
  const forkSession = useStore((s) => s.forkSession);
  const setShareTarget = useStore((s) => s.setShareTarget);
  const deleteSession = useStore((s) => s.deleteSession);

  const item = (icon: ReactNode, label: string, run: (chat: ChatRef, anchor: HTMLElement) => void, danger = false) => (
    <MenuItem icon={icon} danger={danger} onClick={() => { if (open) run(open.chat, open.anchor); setOpen(null); }}>{label}</MenuItem>
  );
  return {
    openPlace: open?.chat.place ?? null,
    renaming,
    stopRenaming: () => setRenaming(null),
    toggle: (chat, anchor) => setOpen((was) => (was?.anchor === anchor ? null : { chat, anchor })),
    menu: (
      <>
        <Popover
          open={open !== null}
          onOpenChange={(next) => { if (!next) setOpen(null); }}
          anchor={open?.anchor}
          align="start"
          aria-label={open ? `${t.moreActions}: ${open.chat.title}` : undefined}
          data-testid="chat-menu"
          className="w-52"
          // The rename field takes the focus itself.
          {...(renaming ? { onCloseAutoFocus: (e: Event) => e.preventDefault() } : {})}
        >
          {item(pinned ? <PinOff /> : <Pin />, pinned ? t.unpinChat : t.pinChat, (c) => togglePinSession(c.place, c.soulId))}
          {item(<Pencil />, t.renameSession, (c) => setRenaming(c))}
          {item(<GitBranch />, t.forkChat, (c) => void forkSession(c.place, { soul_id: c.soulId }))}
          {canShare ? item(<Share2 />, t.shareChat, (c) => setShareTarget({ place: c.place })) : null}
          {item(<Trash2 />, t.deleteSession, (chat, anchor) => setDeleting({ chat, anchor }), true)}
        </Popover>
        <DeleteChatModal
          open={deleting !== null}
          sessionTitle={deleting?.chat.title}
          onClose={() => { const back = deleting?.anchor; setDeleting(null); requestAnimationFrame(() => back?.focus()); }}
          onConfirm={async (deleteFiles) => { if (deleting) await deleteSession(deleting.chat.place, deleting.chat.soulId, { deleteFiles }); }}
        />
      </>
    ),
  };
}

/** Title field in place of the title. Enter saves, Escape leaves it as it was. */
export function RenameChat({ chat, onDone }: { chat: ChatRef; onDone: () => void }) {
  const t = useT();
  const renameSession = useStore((s) => s.renameSession);
  const [title, setTitle] = useState(chat.title);
  return (
    <form
      className="flex min-w-0 flex-1 items-center gap-0.5"
      onSubmit={(e) => {
        e.preventDefault();
        const next = title.trim();
        if (next && next !== chat.title) void renameSession(chat.place, next, chat.soulId);
        onDone();
      }}
      onKeyDown={(e) => { if (e.key === "Escape") { e.stopPropagation(); onDone(); } }}
    >
      <Input autoFocus value={title} onFocus={(e) => e.target.select()} onChange={(e) => setTitle(e.target.value)} aria-label={t.renameSession} />
      <IconButton type="submit" label={t.save}><Check /></IconButton>
      <IconButton label={t.cancel} onClick={onDone}><X /></IconButton>
    </form>
  );
}
