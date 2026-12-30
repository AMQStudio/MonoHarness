import { ArrowUp, AtSign, Check, CornerUpLeft, FileText, Hand, Mic, Plus, Settings, Smile, Square, SquareSlash, UsersRound, WifiOff, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import { flushSync } from "react-dom";
import type { Conversation, PluginContribution, PluginInfo, TakeoverState, UiMessage } from "../api/types";
import { requestsAt, requestsOf } from "../lib/requests";
import { useTakeoverCountdown } from "../lib/takeover";
import { PHONE, useMedia } from "../lib/useMedia";
import { cn } from "../lib/utils";
import { chatName, isOnlyRead } from "../lib/chats";
import { useShallow } from "zustand/react/shallow";
import { chatAt, selectIsPlaceStreaming, takeoverAt, useStore, pendingHere } from "../store";
import { AssistantState } from "./AssistantState";
import { ApprovalCard } from "./ApprovalCard";
import { ComposerSuggestions, useSuggestions } from "./ComposerSuggestions";
import { ConnectCard } from "./ConnectModel";
import { useMonoApi } from "./MonoClientProvider";
import { PendingAttachments } from "./PendingAttachments";
import { EmojiPicker } from "./EmojiPicker";
import { BotAvatar } from "./BotAvatar";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { PluginWebviewHost } from "./PluginWebviewHost";
import { TakeoverComposer } from "./TakeoverComposer";
import { useConfig } from "./useConfig";
import { useDictation } from "./useDictation";
import { QuotedWords } from "./MessageNotes";
import { Reveal } from "./ui/stay";
import { browserNotificationPermission, notificationStatusText, type NotifyStatus } from "../lib/notifications";
import { useT } from "./useT";
import { Button, IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem, Shortcut } from "./ui/row";

/** Whether the open turn only waits for a job in the background. */
function inBackground(messages: readonly UiMessage[]): boolean {
  const last = messages.findLast((m) => m.role === "assistant");
  return last?.status === "requires_action" && last.park_reason === "background_job";
}

export type ComposerPopover = null | "add" | "aim" | "emoji";

/** The message field with everything that belongs to it: plan, request and settings of the next message. */
export function Composer({ popover, setPopover }: { popover: ComposerPopover; setPopover: Dispatch<SetStateAction<ComposerPopover>> }) {
  const t = useT();
  const phone = useMedia(PHONE);
  const locale = useStore((s) => s.resolvedLocale);
  const place = useStore((s) => s.activePlace);
  const text = useStore((s) => s.drafts[s.activePlace ?? ""] ?? "");
  const setDraft = useStore((s) => s.setDraft);
  const submit = useStore((s) => s.submit);
  const background = useStore((s) => inBackground(s.messages));
  const working = useStore((s) => selectIsPlaceStreaming(s, s.activePlace)) || background;
  const cancelStream = useStore((s) => s.cancelStream);
  const approvals = useStore((s) => s.approvals);
  const conversations = useStore((s) => s.conversations);
  const chat = useStore((s) => chatAt(s, s.activePlace));
  const takeover = useStore((s) => (chat?.kind === "app" ? takeoverAt(s, chat.place) : undefined));
  const loadTakeover = useStore((s) => s.loadTakeover);
  const takeoverCountdown = useTakeoverCountdown(takeover, () => {
    if (chat?.kind === "app") void loadTakeover(chat.place);
  });
  const souls = useStore((s) => s.souls);
  const attachments = useStore(useShallow(pendingHere));
  const addPendingFiles = useStore((s) => s.addPendingFiles);
  const connectionLost = useStore((s) => s.connectionLost);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const needsModel = useStore((s) => s.status?.needs_setup === true) && !managed;
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const toast = useStore((s) => s.toast);

  const input = useRef<HTMLTextAreaElement | null>(null);
  const files = useRef<HTMLInputElement | null>(null);
  const chooseFiles = () => files.current?.click();
  const suggestions = useSuggestions({ text, setText: setDraft, input, chooseFiles });

  const requests = requestsAt(approvals, place, conversations);
  // Only a request of this chat takes the text as its answer.
  const answering = requestsOf(approvals, place).length > 0;
  const blocked = needsModel || attachments.some((a) => a.uploading || Boolean(a.error));
  const canSend = Boolean(text.trim()) && !blocked;

  // Typing works at once after a chat opens, also from a dialog that closes with it, and after the
  // buttons of a card are gone; on a touch screen that would open the keyboard.
  const inDialog = useStore((s) => s.quickSearchOpen || Boolean(s.assistantForm) || s.channelForm);
  const entered = useRef<string | null>(null);
  const isAsked = requests.length > 0;
  useEffect(() => {
    const isEntered = !inDialog && entered.current !== place;
    if (isEntered) entered.current = place;
    if (window.matchMedia(PHONE).matches || window.matchMedia("(pointer: coarse)").matches) return;
    const isLost = !isAsked && document.activeElement === document.body;
    if ((isEntered || isLost) && !document.querySelector("[role=dialog]:not([inert])")) input.current?.focus({ preventScroll: true });
  }, [place, inDialog, isAsked]);

  const { config } = useConfig();
  const dictationOn = (config.web as { dictation?: unknown } | undefined)?.dictation !== false;
  const spokenAfter = useRef("");
  const dictation = useDictation({
    lang: locale,
    onText: (spoken) => {
      const before = spokenAfter.current;
      setDraft(spoken ? `${before}${before && !/\s$/.test(before) ? " " : ""}${spoken}` : before);
    },
    onError: () => toast("err", t.dictationFailed),
  });

  // Closing one menu must not close the one that was just opened instead.
  const popoverProps = (name: ComposerPopover) => ({
    open: popover === name,
    onOpenChange: (open: boolean) => setPopover((current) => (open ? name : current === name ? null : current)),
  });
  const dictationShown = dictation.supported && dictationOn;
  /** Puts something where the caret is. */
  const insert = (what: string) => {
    const at = input.current?.selectionStart ?? text.length;
    flushSync(() => setDraft(text.slice(0, at) + what + text.slice(input.current?.selectionEnd ?? at)));
    input.current?.setSelectionRange(at + what.length, at + what.length);
    suggestions.moved();
  };
  const [sentCount, setSentCount] = useState(0);
  const send = () => {
    if (canSend) {
      setSentCount((n) => n + 1);
      void submit(text);
    }
  };
  const main = souls.find((x) => x.id === chat?.main)?.name || "Mono";
  const placeholder = answering ? t.placeholderRequest.replace("{name}", main) : working ? t.placeholderWorking : t.messageTo.replace("{name}", chat?.kind === "channel" ? chatName(chat, souls, t) : main);

  if (chat && isOnlyRead(chat)) {
    const approvalBanner = (
      <Reveal>
        {requests.length > 0 ? (
          <div className="mb-2 rounded-3xl bg-surface2" data-testid={takeoverCountdown.active ? "approval-banner" : "composer"}>
            <ApprovalCard key={requests[0].id} approval={requests[0]} waiting={requests.length} />
          </div>
        ) : null}
      </Reveal>
    );
    if (chat.kind === "app" && takeover && takeoverCountdown.active) {
      return (
        <>
          {approvalBanner}
          <TakeoverComposer chat={chat} takeover={takeover} countdown={takeoverCountdown} popover={popover} setPopover={setPopover} />
        </>
      );
    }
    return (
      <>
        {approvalBanner}
        <ReadOnlyFoot chat={chat} takeover={takeover} />
      </>
    );
  }
  const addBtn = <AddMenu {...popoverProps("add")} chooseFiles={chooseFiles} insert={insert} input={input} />;
  const aimBtn = chat?.kind === "channel" && chat.members.length > 1 ? <Aim chat={chat} {...popoverProps("aim")} /> : null;
  const emojiBtn = (
    <Popover
      open={popover === "emoji"} onOpenChange={popoverProps("emoji").onOpenChange} side="top" align={phone ? "start" : "end"} role="dialog" aria-label={t.emoji} data-testid="emoji-picker"
      trigger={<IconButton label={t.emoji} aria-haspopup="dialog" className={ROUND}><Smile aria-hidden="true" /></IconButton>}
    >
      <EmojiPicker onPick={(emoji, done) => { insert(emoji); if (done) { setPopover(null); input.current?.focus(); } }} />
    </Popover>
  );
  const inputEl = (
    <textarea
      ref={input}
      id="message"
      data-testid="chat-composer-input"
      rows={1}
      value={text}
      placeholder={placeholder}
      aria-label={t.messageField}
      {...suggestions.inputProps}
      onChange={(e) => { setDraft(e.target.value); suggestions.moved(); }}
      onSelect={suggestions.moved}
      onKeyDown={(e) => {
        if (suggestions.onKeyDown(e) || e.nativeEvent.isComposing) return;
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "u") { e.preventDefault(); chooseFiles(); return; }
        // On a touch keyboard Enter is the only way to a new line.
        if (e.key !== "Enter" || e.shiftKey || window.matchMedia("(pointer: coarse)").matches) return;
        e.preventDefault();
        send();
      }}
      className="no-scrollbar field-sizing-content block max-h-[180px] min-h-10 min-w-0 flex-1 resize-none bg-transparent px-1.5 py-2 text-base leading-6 text-fg outline-none placeholder:truncate placeholder:text-fg2/70 max-md:min-h-11 max-md:py-2.5 max-md:text-[16px]"
    />
  );
  const actionBtn = canSend || (working && text.trim()) || !dictationShown || working ? (
    working && !text.trim()
      ? <IconButton variant="default" className={SEND} label={t.stop} onClick={() => void cancelStream()}><Square className="mono-swap size-3.5 fill-current" aria-hidden="true" /></IconButton>
      : <IconButton variant="default" className={SEND} label={answering ? t.sendInstead : t.send} disabled={!canSend} onClick={send}><ArrowUp className="mono-swap" aria-hidden="true" /></IconButton>
  ) : (
    <IconButton
      label={dictation.listening ? t.stopDictation : t.dictate}
      aria-pressed={dictation.listening}
      data-testid="composer-dictate"
      className={cn(ROUND, dictation.listening && "bg-hover text-err")}
      onClick={() => {
        if (dictation.listening) { dictation.stop(); return; }
        spokenAfter.current = text;
        dictation.start();
      }}
    ><Mic className="mono-swap" aria-hidden="true" /></IconButton>
  );

  return (
    <>
      {connectionLost ? (
        <p role="status" data-testid="connection-lost" className="mb-2 flex items-center gap-2 px-2 text-xs text-fg2">
          <WifiOff className="size-4 shrink-0 text-err" aria-hidden="true" /> {t.connectionLost}
        </p>
      ) : null}
      <AssistantState />
      {needsModel ? <ConnectCard onConnect={() => setConnectModelOpen(true)} /> : null}
      <div className="mx-3 divide-y divide-border rounded-t-xl border-border bg-surface2 [&:not(:empty)]:border [&:not(:empty)]:border-b-0" data-testid="composer-attached">
        <NotifyOffer sentCount={sentCount} />
      </div>
      <div className={cn("mono-glass relative rounded-3xl transition-colors")} data-testid="composer">
        <Reveal>{requests.length > 0 ? <div className="rounded-t-3xl border-b border-border"><ApprovalCard key={requests[0].id} approval={requests[0]} waiting={requests.length} /></div> : null}</Reveal>
        <ComposerSuggestions {...suggestions} />
        <Replying />
        <Contexts />
        <PendingAttachments />
        <input ref={files} type="file" multiple hidden aria-label={t.attach} onChange={(e) => { addPendingFiles(Array.from(e.target.files ?? [])); e.target.value = ""; }} />
        <div className="flex items-end gap-0.5 p-1.5">
          {phone ? <>{emojiBtn}{aimBtn}{inputEl}{addBtn}{actionBtn}</> : <>{addBtn}{aimBtn}{inputEl}{emojiBtn}{actionBtn}</>}
        </div>
      </div>
    </>
  );
}

const ROUND = "size-10 max-md:size-11 [&_svg]:size-5!";
const SEND = cn(ROUND, "mono-who bg-who text-white hover:bg-who/85");

/** Whom the next message is for: found out from what is written, unless the person says so. */
function Aim({ chat, open, onOpenChange }: { chat: Conversation; open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const aim = useStore((s) => s.aim);
  const setAim = useStore((s) => s.setAim);
  const all = aim !== null && aim.length > 1;
  const one = souls.find((x) => aim?.length === 1 && x.id === aim[0]);
  const pick = (next: string[] | null) => () => { setAim(next); onOpenChange(false); };
  const label = one?.name ?? (all ? t.aimAll : t.aimAuto);
  return (
    <Popover
      open={open} onOpenChange={onOpenChange} side="top" align="start" className="w-64" aria-label={t.aimTitle}
      trigger={<IconButton label={`${t.aimTitle}: ${label}`} aria-haspopup="menu" className={ROUND}>{one ? <BotAvatar key={one.id} soul={one} size={24} className="mono-swap [&>svg]:size-[58%]!" /> : all ? <AtSign key="all" className="mono-swap" /> : <UsersRound key="auto" className="mono-swap" />}</IconButton>}
    >
      <p className="px-2 pt-1.5 pb-1 text-xs text-mutedfg">{t.aimTitle}</p>
      <MenuItem role="menuitemradio" aria-checked={aim === null} icon={<UsersRound />} trailing={aim === null ? <Check /> : null} onClick={pick(null)}>{t.aimAuto}<span className="block truncate text-xs text-mutedfg">{t.aimAutoHint}</span></MenuItem>
      {chat.members.map((id) => souls.find((x) => x.id === id)).map((soul) => soul ? <MenuItem key={soul.id} role="menuitemradio" aria-checked={one?.id === soul.id} icon={<BotAvatar soul={soul} size={22} />} trailing={one?.id === soul.id ? <Check /> : null} onClick={pick([soul.id])}>{soul.name}</MenuItem> : null)}
      <MenuItem role="menuitemradio" aria-checked={all} icon={<AtSign />} trailing={all ? <Check /> : null} onClick={pick(chat.members)}>{t.aimAll}</MenuItem>
    </Popover>
  );
}

/** The person reads along where two assistants talk or somebody writes from another app, and can take over an app chat to reply directly. */
function ReadOnlyFoot({ chat, takeover }: { chat: Conversation; takeover?: TakeoverState }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const selectSession = useStore((s) => s.selectSession);
  const takeoverChat = useStore((s) => s.takeoverChat);
  const pending = useStore((s) => Boolean(s.takeoverPendingByPlace[chat.place]));
  const working = useStore((s) => Boolean(s.processingPlaces[chat.place]));
  const cancelStream = useStore((s) => s.cancelStream);
  const two = chat.members.flatMap((id) => souls.find((x) => x.id === id) ?? []);
  const assistant = two[0]?.name ?? "Mono";
  const durationMinutes = takeover?.duration_minutes ?? 15;
  if (chat.kind === "app") {
    return (
      <div data-testid="pair-foot" className="mono-glass flex flex-wrap items-center gap-2.5 rounded-3xl px-4 py-3 text-sm text-fg2">
        <span className="min-w-0 flex-1 basis-52">
          <span data-testid="takeover-holder" className="block font-medium text-fg">
            {t.takeoverAssistantAnswering.replace("{assistant}", assistant)}
          </span>
          <span className="block text-xs text-mutedfg">
            {t.takeoverFootHint.replace("{minutes}", String(durationMinutes))}
          </span>
        </span>
        <div className="flex flex-wrap items-center gap-2">
          {working ? <Button size="sm" variant="outline" onClick={() => void cancelStream()}>{t.stop}</Button> : null}
          {two.map((soul) => (
            <Button key={soul.id} size="sm" variant="outline" onClick={() => void selectSession(`web:${soul.id}`)}>
              <BotAvatar soul={soul} size={18} />
              {t.writeTo.replace("{name}", soul.name)}
            </Button>
          ))}
          <Button
            size="sm"
            variant="default"
            data-testid="takeover-start"
            disabled={pending}
            onClick={() => void takeoverChat(chat.place)}
          >
            <Hand aria-hidden="true" />
            <span>{pending ? t.takeoverStarting : t.takeoverStart}</span>
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div data-testid="pair-foot" className="mono-glass flex flex-wrap items-center gap-2 rounded-3xl px-4 py-3 text-sm text-fg2">
      <span className="min-w-0 flex-1 basis-48">{t.readOnlyPair.replace("{a}", two[0]?.name ?? "").replace("{b}", two[1]?.name ?? "")}</span>
      {working ? <Button size="sm" variant="outline" onClick={() => void cancelStream()}>{t.stop}</Button> : null}
      {two.map((soul) => <Button key={soul.id} size="sm" variant="outline" onClick={() => void selectSession(`web:${soul.id}`)}><BotAvatar soul={soul} size={18} />{t.writeTo.replace("{name}", soul.name)}</Button>)}
    </div>
  );
}

/** What plugins attached to this chat, such as the folder they work in. */
/** The message that the next one answers. */
function Replying() {
  const t = useT();
  const quoted = useStore((s) => s.replyTo);
  const setReplyTo = useStore((s) => s.setReplyTo);
  return (
    <Reveal>{quoted ? (
      <div data-testid="composer-reply" className="flex items-center gap-2 pt-2.5 pr-2 pl-4 text-xs text-fg2">
        <CornerUpLeft className="size-4 shrink-0" aria-hidden="true" />
        <p className="min-w-0 flex-1 truncate"><QuotedWords quoted={quoted} /></p>
        <IconButton size="icon-sm" label={t.replyCancel} onClick={() => setReplyTo(null)}><X aria-hidden="true" /></IconButton>
      </div>
    ) : null}</Reveal>
  );
}

function Contexts() {
  const t = useT();
  const contexts = useStore((s) => s.contexts);
  const setContext = useStore((s) => s.setContext);
  const plugins = useStore((s) => s.plugins);
  if (contexts.length === 0) return null;
  return (
    <ul aria-label={t.contextsLabel} data-testid="composer-contexts" className="flex flex-wrap gap-1.5 px-2.5 pt-2.5">
      {contexts.map((c) => {
        const plugin = plugins.find((p) => p.id === c.plugin_id);
        const name = plugin ? getPluginDisplayName(plugin) : c.plugin_id;
        return (
          <li key={c.plugin_id} className="flex max-w-full min-w-0 items-center gap-1.5 rounded-md border border-border bg-surface2 pl-2 text-xs text-fg2">
            <PluginIcon id={c.plugin_id} name={name} displayName={name} iconUrl={plugin?.icon_url} iconSvg={plugin?.icon_svg} size={14} />
            <span className="min-w-0 truncate" title={c.label}><span className="sr-only">{name}: </span>{c.label}</span>
            <IconButton size="icon-sm" label={t.removeContext.replace("{label}", c.label)} onClick={() => void setContext(c.plugin_id, null)}><X aria-hidden="true" /></IconButton>
          </li>
        );
      })}
    </ul>
  );
}

const OFFERED_KEY = "mono_notifications_offered";
const NOTIFY_GRANTED_DISMISS_MS = 6000;

/** Offers notifications on this device once, when work first goes on in the background or something is scheduled. */
function NotifyOffer({ sentCount }: { sentCount: number }) {
  const t = useT();
  const background = useStore((s) => inBackground(s.messages));
  const scheduled = useStore((s) => s.schedules.length > 0);
  const userCount = useStore((s) => s.messages.reduce((n, m) => n + (m.role === "user" ? 1 : 0), 0));
  const [offered, setOffered] = useState(() => localStorage.getItem(OFFERED_KEY) !== null);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ status: NotifyStatus; sentAt: number; userAt: number } | null>(null);
  const offer = (background || scheduled) && !offered && browserNotificationPermission() === "default";
  const showResult = (status: NotifyStatus) => {
    setResult({ status, sentAt: sentCount, userAt: userCount });
  };

  useEffect(() => {
    if (!result) return;
    if (sentCount > result.sentAt || userCount > result.userAt) {
      setResult(null);
    }
  }, [result, sentCount, userCount]);

  useEffect(() => {
    if (result?.status !== "granted") return;
    const timer = window.setTimeout(() => setResult(null), NOTIFY_GRANTED_DISMISS_MS);
    return () => window.clearTimeout(timer);
  }, [result]);

  const answer = async (accepted: boolean) => {
    if (!accepted) {
      localStorage.setItem(OFFERED_KEY, "1");
      setOffered(true);
      return;
    }
    if (typeof Notification === "undefined" || typeof Notification.requestPermission !== "function") {
      localStorage.setItem(OFFERED_KEY, "1");
      setOffered(true);
      showResult("unsupported");
      return;
    }
    setBusy(true);
    try {
      const reply = await Notification.requestPermission();
      if (reply === "granted" || reply === "denied") {
        localStorage.setItem(OFFERED_KEY, "1");
        setOffered(true);
        showResult(reply);
      }
    } catch {
      // Leave un-offered when the permission request failed without an answer.
    } finally {
      setBusy(false);
    }
  };
  const outcome = result ? notificationStatusText(result.status, t) : undefined;
  const dismissible = result !== null && (result.status === "denied" || result.status === "unsupported");
  return <Reveal>{outcome ? (
    <div role="status" data-testid="notify-offer-result" className="flex items-center gap-2 px-3.5 py-2 text-sm text-fg2">
      <span className="min-w-0 flex-1">{outcome}</span>
      {dismissible ? (
        <IconButton size="icon-sm" label={t.close} data-testid="notify-offer-close" onClick={() => setResult(null)}><X aria-hidden="true" /></IconButton>
      ) : null}
    </div>
  ) : offer ? (
    <div role="group" aria-label={t.notifyOffer} data-testid="notify-offer" className="flex flex-wrap items-center gap-x-2 gap-y-1.5 px-3.5 py-2 text-sm text-fg2">
      <span className="min-w-0 flex-1 basis-60">{background ? t.notifyOffer : t.notifyOfferScheduled}</span>
      <Button size="sm" variant="ghost" disabled={busy} onClick={() => void answer(false)}>{t.notifyDecline}</Button>
      <Button size="sm" variant="outline" disabled={busy} onClick={() => void answer(true)}>{t.notifyAccept}</Button>
    </div>
  ) : null}</Reveal>;
}

function AddMenu({ open, onOpenChange, chooseFiles, insert, input }: { open: boolean; onOpenChange: (open: boolean) => void; chooseFiles: () => void; insert: (what: string) => void; input: RefObject<HTMLTextAreaElement | null> }) {
  const t = useT();
  const phone = useMedia(PHONE);
  const api = useMonoApi();
  const shared = useStore((s) => s.plugins);
  const soulId = useStore((s) => s.activeSoulId) ?? undefined;
  // What is on for the assistant of this chat, which another one need not have.
  const [own, setOwn] = useState<{ soulId?: string; list: PluginInfo[] }>();
  const isKnown = own !== undefined && own.soulId === soulId;
  // What is off for everybody is switched on in the settings; here it would only be refused.
  const plugins = (isKnown ? own.list : shared).filter((p) => p.assistant_scope !== "all_assistants" || shared.find((s) => s.id === p.id)?.enabled !== false);
  const asked = useRef(0);
  const loadOwn = useCallback(async () => {
    const mine = ++asked.current;
    const list = await api.listPlugins(soulId);
    if (mine === asked.current) setOwn({ soulId, list });
  }, [api, soulId]);
  useEffect(() => { if (open) void loadOwn().catch(() => undefined); }, [open, loadOwn]);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const actions = useStore((s) => s.contributions?.composer_actions) ?? [];
  const setSettings = useStore((s) => s.setSettings);
  const toast = useStore((s) => s.toast);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const [action, setAction] = useState<PluginContribution | null>(null);
  const change = (next: boolean) => { onOpenChange(next); if (!next) setAction(null); };
  // A name or a command starts a word.
  const before = () => (/\S$/.test(input.current?.value.slice(0, input.current.selectionStart) ?? "") ? " " : "");
  return (
    <Popover
      open={open}
      onOpenChange={change}
      side="top"
      align={phone ? "end" : "start"}
      aria-label={action?.title ?? t.addMenu}
      role={action ? "dialog" : "menu"}
      data-testid="composer-plus-menu"
      className={cn("thin-scroll max-h-(--radix-popover-content-available-height) overflow-y-auto", action ? "w-80" : "w-64")}
      trigger={<IconButton label={t.addMenu} aria-haspopup="menu" className={ROUND}><Plus aria-hidden="true" /></IconButton>}
    >
      {action ? (
        <PluginWebviewHost
          contribution={action}
          embedded
          tall
          onContextSet={() => { change(false); input.current?.focus(); }}
          onInsertRef={(ref) => {
            const token = [ref.value, ref.text, ref.label, ref.title, ref.id].find((x) => x?.trim())?.trim();
            const { drafts, activePlace, setDraft } = useStore.getState();
            const before = drafts[activePlace ?? ""] ?? "";
            if (token) setDraft(`${before}${before && !before.endsWith(" ") ? " " : ""}${token}`);
            change(false);
            input.current?.focus();
          }}
        />
      ) : (
        <>
          <MenuItem icon={<FileText />} trailing={<Shortcut>Ctrl U</Shortcut>} onClick={() => { change(false); chooseFiles(); }}>{t.upload}</MenuItem>
          <MenuItem icon={<AtSign />} onClick={() => { change(false); input.current?.focus(); insert(before() + "@"); }}>{t.callSomebody}</MenuItem>
          <MenuItem icon={<SquareSlash />} onClick={() => { change(false); input.current?.focus(); insert(before() + "/"); }}>{t.commandsMenu}</MenuItem>
          {actions.filter((a) => a.entry).map((a) => (
            <MenuItem key={`${a.plugin_id}:${a.id}`} icon={<Plus />} data-testid={`composer-action-${a.plugin_id}-${a.id}`} onClick={() => setAction(a)}>{a.title}</MenuItem>
          ))}
          <p className="mt-1 border-t border-border px-2 pt-2.5 pb-1 text-xs text-mutedfg">{managed ? t.connectors : t.pluginsMenu}</p>
          {plugins.map((p) => (
            <MenuItem
              key={p.id}
              role="menuitemcheckbox"
              aria-checked={isKnown ? p.enabled : undefined}
              disabled={!isKnown}
              icon={<PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />}
              trailing={<span aria-hidden={p.status !== "error"} className="text-xs text-mutedfg">{!isKnown ? "" : p.status === "error" ? t.needsAttention : p.enabled ? t.pluginOn : t.pluginOff}</span>}
              onClick={() => {
                void api.pluginAction(p.id, p.enabled ? "disable" : "enable", soulId).then(() => Promise.all([loadOwn(), loadPlugins()])).catch((e: unknown) => {
                  toast("err", e instanceof Error ? e.message : t.errorGeneric);
                });
              }}
            >{getPluginDisplayName(p)}</MenuItem>
          ))}
          <MenuItem icon={<Settings />} data-testid="composer-manage-plugins" onClick={() => { change(false); setSettings(true, "plugins"); }}>{managed ? t.manageConnectors : t.managePlugins}</MenuItem>
        </>
      )}
    </Popover>
  );
}
