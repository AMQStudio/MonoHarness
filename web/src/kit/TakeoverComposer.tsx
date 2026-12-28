import { ArrowUp, CornerUpLeft, Smile, WifiOff } from "lucide-react";
import { useEffect, useRef, type Dispatch, type SetStateAction } from "react";
import { flushSync } from "react-dom";
import type { Conversation, TakeoverState } from "../api/types";
import { chatName } from "../lib/chats";
import type { TakeoverCountdown } from "../lib/takeover";
import { PHONE, useMedia } from "../lib/useMedia";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import type { ComposerPopover } from "./Composer";
import { EmojiPicker } from "./EmojiPicker";
import { Button, IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { useT } from "./useT";

const ROUND = "size-10 max-md:size-11 [&_svg]:size-5!";
/** Monochrome ink send button: clearly distinct from an assistant's `--who` colour. */
const OWNER_SEND = cn(ROUND, "bg-accent text-accentfg hover:bg-accent/85 active:bg-accent/75");

export function TakeoverComposer({
  chat,
  takeover,
  countdown,
  popover,
  setPopover,
}: {
  chat: Conversation;
  takeover: TakeoverState;
  countdown: TakeoverCountdown;
  popover: ComposerPopover;
  setPopover: Dispatch<SetStateAction<ComposerPopover>>;
}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const souls = useStore((s) => s.souls);
  const text = useStore((s) => s.drafts[chat.place] ?? "");
  const setDraft = useStore((s) => s.setDraft);
  const sendOwnerReply = useStore((s) => s.sendOwnerReply);
  const returnToAssistant = useStore((s) => s.returnToAssistant);
  const pending = useStore((s) => Boolean(s.takeoverPendingByPlace[chat.place]));
  const inDialog = useStore((s) => s.quickSearchOpen || Boolean(s.assistantForm) || s.channelForm);

  const input = useRef<HTMLTextAreaElement | null>(null);
  const contactName = chatName(chat, souls, t) || chat.title;
  const assistantName = souls.find((x) => x.id === chat.main)?.name ?? "Mono";
  const canReply = takeover.can_reply !== false;
  const canSend = canReply && Boolean(text.trim()) && !pending;

  useEffect(() => {
    if (!canReply || inDialog) return;
    if (window.matchMedia(PHONE).matches || window.matchMedia("(pointer: coarse)").matches) return;
    if (!document.querySelector("[role=dialog]:not([inert])")) {
      input.current?.focus({ preventScroll: true });
    }
  }, [chat.place, canReply, inDialog]);

  const insert = (what: string) => {
    const at = input.current?.selectionStart ?? text.length;
    flushSync(() => setDraft(text.slice(0, at) + what + text.slice(input.current?.selectionEnd ?? at)));
    input.current?.setSelectionRange(at + what.length, at + what.length);
  };

  const send = () => {
    if (!canSend) return;
    void sendOwnerReply(text, chat.place);
  };

  const emojiBtn = (
    <Popover
      open={popover === "emoji"}
      onOpenChange={(open) => setPopover((current) => (open ? "emoji" : current === "emoji" ? null : current))}
      side="top"
      align={phone ? "start" : "end"}
      role="dialog"
      aria-label={t.emoji}
      data-testid="emoji-picker"
      trigger={<IconButton label={t.emoji} aria-haspopup="dialog" className={ROUND}><Smile aria-hidden="true" /></IconButton>}
    >
      <EmojiPicker onPick={(emoji, done) => { insert(emoji); if (done) { setPopover(null); input.current?.focus(); } }} />
    </Popover>
  );

  const sendBtn = (
    <IconButton
      variant="default"
      data-testid="owner-reply-send"
      className={OWNER_SEND}
      label={pending ? t.takeoverSending : t.takeoverSend}
      disabled={!canSend}
      onClick={send}
    >
      <ArrowUp className="mono-swap" aria-hidden="true" />
    </IconButton>
  );

  return (
    <div
      data-testid="composer"
      data-owner-takeover="true"
      className="mono-glass relative overflow-hidden rounded-3xl border-borderstrong/70 transition-colors"
    >
      <div
        data-testid="takeover-bar"
        className="flex items-center justify-between gap-2 border-b border-border bg-surface2/75 px-3.5 py-2"
      >
        <div className="flex min-w-0 flex-col items-start gap-0.5 sm:flex-row sm:items-center sm:gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="size-2 shrink-0 rounded-full bg-warn" aria-hidden="true" />
            <span data-testid="takeover-holder" className="truncate text-xs font-semibold text-fg">
              {t.takeoverYouAnswering}
            </span>
          </div>
          <span
            data-testid="takeover-countdown"
            className="shrink-0 rounded-full border border-border bg-canvas/90 px-2 py-0.5 text-2xs font-medium text-fg2 tabular-nums max-sm:ml-3.5"
          >
            {t.takeoverRemaining.replace("{time}", countdown.formatted)}
          </span>
        </div>
        <Button
          size="xs"
          variant="outline"
          data-testid="takeover-return"
          disabled={pending}
          onClick={() => void returnToAssistant(chat.place)}
          className="shrink-0 max-md:h-9 max-md:px-3"
        >
          <CornerUpLeft aria-hidden="true" />
          <span>{pending ? t.takeoverReturning : t.takeoverReturn.replace("{assistant}", assistantName)}</span>
        </Button>
      </div>

      {canReply ? (
        <>
          <div className="flex items-end gap-0.5 p-1.5">
            {phone ? emojiBtn : null}
            <textarea
              ref={input}
              id="message"
              name="owner-reply"
              autoComplete="off"
              data-testid="chat-composer-input"
              rows={1}
              value={text}
              placeholder={t.takeoverReplyPlaceholder.replace("{name}", contactName)}
              aria-label={t.takeoverReplyLabel.replace("{name}", contactName)}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key !== "Enter" || e.shiftKey || window.matchMedia("(pointer: coarse)").matches) return;
                e.preventDefault();
                send();
              }}
              className="no-scrollbar field-sizing-content block max-h-[180px] min-h-10 min-w-0 flex-1 resize-none bg-transparent px-2.5 py-2 text-base leading-6 text-fg outline-none placeholder:truncate placeholder:text-fg2/70 max-md:min-h-11 max-md:py-2.5 max-md:text-[16px]"
            />
            {phone ? null : emojiBtn}
            {sendBtn}
          </div>
          <p data-testid="takeover-timer-hint" className="px-4 pt-0 pb-2 text-2xs text-mutedfg">
            {t.takeoverTimerHint.replace("{minutes}", String(takeover.duration_minutes))}
          </p>
        </>
      ) : (
        <div data-testid="takeover-cannot-reply" className="flex items-start gap-2.5 px-4 py-3 text-sm text-fg2">
          <WifiOff className="mt-0.5 size-4 shrink-0 text-mutedfg" aria-hidden="true" />
          <p className="min-w-0 text-pretty">{t.takeoverCannotReply.replace("{assistant}", assistantName)}</p>
        </div>
      )}
    </div>
  );
}
