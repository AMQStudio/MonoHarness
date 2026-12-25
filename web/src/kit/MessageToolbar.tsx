import { Check, Copy, CornerUpLeft, GitBranch, Hash, MoreHorizontal, Pencil, RotateCcw, Share2, ThumbsDown, ThumbsUp } from "lucide-react";
import { useState } from "react";
import type { Dictionary } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { cn } from "../lib/utils";
import { IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { useMonoApi } from "./MonoClientProvider";
import { useT } from "./useT";

export function relativeTimeLabel(iso: string | undefined, t: Dictionary, nowMs = Date.now()): string | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return null;
  const diff = Math.max(0, nowMs - ms);
  if (diff < 45_000) return t.justNow;
  const mins = Math.round(diff / 60_000);
  if (mins < 60) return t.minutesAgo.replace("{n}", String(mins));
  return new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(new Date(ms));
}

/** Actions under a message, the same for both sides: the common ones as icons, the others in one menu. */
export function MessageToolbar({ text, createdAt, onReply, onEdit, onRegenerate, onShare, onFork, onMove, running, feedbackFor, revealOnHover, align = "start" }: {
  text: string;
  createdAt?: string;
  onReply?: () => void;
  onEdit?: () => void;
  onRegenerate?: () => void;
  onShare?: () => void;
  onFork?: () => void;
  /** Goes on with this message in a channel of its own. */
  onMove?: () => void;
  running?: boolean;
  /** Message id a thumbs up or down is recorded for. */
  feedbackFor?: string;
  /** Hidden until the message is hovered or focused, on devices that can hover. */
  revealOnHover?: boolean;
  align?: "start" | "end";
}) {
  const t = useT();
  const api = useMonoApi();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const [vote, setVote] = useState<"a" | "b" | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const when = relativeTimeLabel(createdAt, t);
  const send = (choice: "a" | "b") => {
    const previous = vote;
    setVote(choice);
    void api.submitFeedback({ choice, message_id: feedbackFor }).catch(() => setVote(previous));
  };
  const pick = (run: () => void) => () => { setMenuOpen(false); run(); };
  return (
    <div className={cn("mt-1 flex items-center gap-0.5 text-mutedfg", align === "end" ? "justify-end" : "-ml-1.5", revealOnHover && cn("mono-hover-actions", align === "end" ? "right-0" : "left-0"))} data-testid="message-toolbar">
      {text.trim() ? (
        <IconButton size="icon-sm" label={isCopied ? t.copied : t.copy} onClick={() => copyToClipboard(text)}>
          {isCopied ? <Check className="mono-swap" aria-hidden="true" /> : <Copy aria-hidden="true" />}
        </IconButton>
      ) : null}
      {onReply ? <IconButton size="icon-sm" label={t.reply} onClick={onReply}><CornerUpLeft aria-hidden="true" /></IconButton> : null}
      {onEdit ? <IconButton size="icon-sm" label={t.editMessage} disabled={running} onClick={onEdit}><Pencil aria-hidden="true" /></IconButton> : null}
      {onRegenerate ? <IconButton size="icon-sm" label={t.regenerate} disabled={running} onClick={onRegenerate}><RotateCcw aria-hidden="true" /></IconButton> : null}
      {feedbackFor ? (
        <>
          <IconButton size="icon-sm" label={t.feedbackHelpful} aria-pressed={vote === "a"} className="aria-pressed:bg-hover" onClick={() => send("a")}><ThumbsUp aria-hidden="true" /></IconButton>
          <IconButton size="icon-sm" label={t.feedbackNotHelpful} aria-pressed={vote === "b"} className="aria-pressed:bg-hover" onClick={() => send("b")}><ThumbsDown aria-hidden="true" /></IconButton>
        </>
      ) : null}
      {onShare || onFork || onMove ? (
        <Popover
          open={menuOpen}
          onOpenChange={setMenuOpen}
          side="top"
          align={align}
          aria-label={t.moreActions}
          data-testid="message-menu"
          className="w-52"
          trigger={<IconButton size="icon-sm" label={t.moreActions} aria-haspopup="menu"><MoreHorizontal aria-hidden="true" /></IconButton>}
        >
          {onShare ? <MenuItem icon={<Share2 />} onClick={pick(onShare)}>{t.shareFromHere}</MenuItem> : null}
          {onFork ? <MenuItem icon={<GitBranch />} disabled={running} onClick={pick(onFork)}>{t.forkFromHere}</MenuItem> : null}
          {onMove ? <MenuItem icon={<Hash />} disabled={running} onClick={pick(onMove)}>{t.moveToChannel}</MenuItem> : null}
        </Popover>
      ) : null}
      {when ? <span className="ml-1 text-2xs" title={createdAt}>{when}</span> : null}
    </div>
  );
}
