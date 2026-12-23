import { ArrowUp, FileText, Mic, Plus, Settings, Square, WifiOff, X } from "lucide-react";
import { useEffect, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";
import type { PluginContribution, UiMessage } from "../api/types";
import { requestsAt, requestsOf } from "../lib/requests";
import { activeTurnTasks } from "../lib/turnParts";
import { PHONE } from "../lib/useMedia";
import { cn } from "../lib/utils";
import { draftKey, selectIsPlaceStreaming, useStore } from "../store";
import { ApprovalCard } from "./ApprovalCard";
import { ComposerSuggestions, useSuggestions } from "./ComposerSuggestions";
import { ConnectCard } from "./ConnectModel";
import { ModelPopover } from "./ModelPopover";
import { useMonoApi } from "./MonoClientProvider";
import { PendingAttachments } from "./PendingAttachments";
import { PermissionPopover } from "./PermissionPopover";
import { Plan } from "./Plan";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { PluginWebviewHost } from "./PluginWebviewHost";
import { useConfig } from "./useConfig";
import { useDictation } from "./useDictation";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";
import { Button, IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem, Shortcut } from "./ui/row";

/** Whether the open turn only waits for a job in the background. */
function inBackground(messages: readonly UiMessage[]): boolean {
  const last = messages.findLast((m) => m.role === "assistant");
  return last?.status === "requires_action" && last.park_reason === "background_job";
}

export type ComposerPopover = null | "add" | "model" | "permission";

/** The message field with everything that belongs to it: plan, request and settings of the next message. */
export function Composer({ popover, setPopover }: { popover: ComposerPopover; setPopover: Dispatch<SetStateAction<ComposerPopover>> }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const place = useStore((s) => s.activePlace);
  const text = useStore((s) => s.drafts[draftKey(s.activePlace)] ?? "");
  const setDraft = useStore((s) => s.setDraft);
  const submit = useStore((s) => s.submit);
  const background = useStore((s) => inBackground(s.messages));
  const working = useStore((s) => selectIsPlaceStreaming(s, s.activePlace)) || background;
  const cancelStream = useStore((s) => s.cancelStream);
  const messages = useStore((s) => s.messages);
  const approvals = useStore((s) => s.approvals);
  const sessions = useStore((s) => s.sessionsBySoul);
  const attachments = useStore((s) => s.pendingAttachments);
  const addPendingFiles = useStore((s) => s.addPendingFiles);
  const connectionLost = useStore((s) => s.connectionLost);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const needsModel = useStore((s) => s.status?.needs_setup === true) && !managed;
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const toast = useStore((s) => s.toast);

  const input = useRef<HTMLTextAreaElement | null>(null);
  const files = useRef<HTMLInputElement | null>(null);
  const chooseFiles = () => files.current?.click();
  const suggestions = useSuggestions({ text, setText: setDraft, input, chooseFiles, openModels: () => setPopover("model") });

  const requests = requestsAt(approvals, place, sessions);
  // Only a request of this chat takes the text as its answer.
  const answering = requestsOf(approvals, place).length > 0;
  const tasks = activeTurnTasks(messages);
  const blocked = needsModel || attachments.some((a) => a.uploading || Boolean(a.error));
  const canSend = Boolean(text.trim()) && !blocked;

  // Typing works at once after a chat opens; on a touch screen that would open the keyboard.
  useEffect(() => {
    if (window.matchMedia(PHONE).matches || window.matchMedia("(pointer: coarse)").matches) return;
    if (!document.querySelector("[role=dialog]")) input.current?.focus({ preventScroll: true });
  }, [place]);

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
  const send = () => { if (canSend) void submit(text); };
  const placeholder = answering ? t.placeholderRequest : working ? t.placeholderWorking : t.placeholder;

  return (
    <>
      {connectionLost ? (
        <p role="status" data-testid="connection-lost" className="mb-2 flex items-center gap-2 px-2 text-xs text-fg2">
          <WifiOff className="size-4 shrink-0 text-err" aria-hidden="true" /> {t.connectionLost}
        </p>
      ) : null}
      {needsModel ? <ConnectCard onConnect={() => setConnectModelOpen(true)} /> : null}
      <div className="mx-3 divide-y divide-border rounded-t-xl border-border bg-surface2 [&:not(:empty)]:border [&:not(:empty)]:border-b-0" data-testid="composer-attached">
        <Reveal>{tasks ? <Plan tasks={tasks} attached /> : null}</Reveal>
        <NotifyOffer />
      </div>
      <div className={cn("relative rounded-xl border border-control transition-colors focus-within:border-fg", requests.length > 0 ? "bg-surface2" : "bg-surface")} data-testid="composer">
        <Reveal>{requests.length > 0 ? <div className="rounded-t-[11px] border-b border-control bg-surface"><ApprovalCard key={requests[0].id} approval={requests[0]} waiting={requests.length} /></div> : null}</Reveal>
        <ComposerSuggestions {...suggestions} />
        <Contexts />
        <PendingAttachments />
        <input ref={files} type="file" multiple hidden aria-label={t.attach} onChange={(e) => { addPendingFiles(Array.from(e.target.files ?? [])); e.target.value = ""; }} />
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
          className="no-scrollbar field-sizing-content block max-h-[250px] min-h-11 w-full resize-none bg-transparent px-3.5 pt-3 pb-1 text-base text-fg outline-none placeholder:text-mutedfg max-md:text-[16px]"
        />
        <div className="flex items-center gap-1 p-2 pt-1">
          <AddMenu {...popoverProps("add")} chooseFiles={chooseFiles} input={input} />
          <PermissionPopover {...popoverProps("permission")} />
          <div className="flex-1" />
          <ModelPopover {...popoverProps("model")} />
          {dictation.supported && dictationOn ? (
            <IconButton
              label={dictation.listening ? t.stopDictation : t.dictate}
              aria-pressed={dictation.listening}
              data-testid="composer-dictate"
              className={dictation.listening ? "bg-hover text-err" : undefined}
              onClick={() => {
                if (dictation.listening) { dictation.stop(); return; }
                spokenAfter.current = text;
                dictation.start();
              }}
            ><Mic aria-hidden="true" /></IconButton>
          ) : null}
          {working && !text.trim()
            ? <IconButton variant="default" label={t.stop} onClick={() => void cancelStream()}><Square className="mono-swap size-3.5 fill-current" aria-hidden="true" /></IconButton>
            : <IconButton variant="default" label={answering ? t.sendInstead : t.send} disabled={!canSend} onClick={send}><ArrowUp className="mono-swap" aria-hidden="true" /></IconButton>}
        </div>
      </div>
    </>
  );
}

/** What plugins attached to this chat, such as the folder they work in. */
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

/** Offers browser notifications once, when work first goes on in the background or something is scheduled. */
function NotifyOffer() {
  const t = useT();
  const background = useStore((s) => inBackground(s.messages));
  const scheduled = useStore((s) => s.schedules.length > 0);
  const [offered, setOffered] = useState(() => localStorage.getItem(OFFERED_KEY) !== null);
  const offer = (background || scheduled) && !offered && typeof Notification !== "undefined" && Notification.permission === "default";
  const answer = (accepted: boolean) => {
    localStorage.setItem(OFFERED_KEY, "1");
    setOffered(true);
    if (accepted) void Notification.requestPermission();
  };
  return <Reveal>{offer ? (
    <div role="group" aria-label={t.notifyOffer} data-testid="notify-offer" className="flex flex-wrap items-center gap-x-2 gap-y-1.5 px-3.5 py-2 text-sm text-fg2">
      <span className="min-w-0 flex-1 basis-60">{background ? t.notifyOffer : t.notifyOfferScheduled}</span>
      <Button size="sm" variant="ghost" onClick={() => answer(false)}>{t.notifyDecline}</Button>
      <Button size="sm" variant="outline" onClick={() => answer(true)}>{t.notifyAccept}</Button>
    </div>
  ) : null}</Reveal>;
}

function AddMenu({ open, onOpenChange, chooseFiles, input }: { open: boolean; onOpenChange: (open: boolean) => void; chooseFiles: () => void; input: RefObject<HTMLTextAreaElement | null> }) {
  const t = useT();
  const api = useMonoApi();
  const plugins = useStore((s) => s.plugins);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const actions = useStore((s) => s.contributions?.composer_actions) ?? [];
  const setSettings = useStore((s) => s.setSettings);
  const toast = useStore((s) => s.toast);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const [action, setAction] = useState<PluginContribution | null>(null);
  const change = (next: boolean) => { onOpenChange(next); if (!next) setAction(null); };
  return (
    <Popover
      open={open}
      onOpenChange={change}
      side="top"
      align="start"
      aria-label={action?.title ?? t.addMenu}
      role={action ? "dialog" : "menu"}
      data-testid="composer-plus-menu"
      className={cn("thin-scroll max-h-(--radix-popover-content-available-height) overflow-y-auto", action ? "w-80" : "w-64")}
      trigger={<IconButton label={t.addMenu} aria-haspopup="menu"><Plus aria-hidden="true" /></IconButton>}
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
            const before = drafts[draftKey(activePlace)] ?? "";
            if (token) setDraft(`${before}${before && !before.endsWith(" ") ? " " : ""}${token}`);
            change(false);
            input.current?.focus();
          }}
        />
      ) : (
        <>
          <MenuItem icon={<FileText />} trailing={<Shortcut>Ctrl U</Shortcut>} onClick={() => { change(false); chooseFiles(); }}>{t.upload}</MenuItem>
          {actions.filter((a) => a.entry).map((a) => (
            <MenuItem key={`${a.plugin_id}:${a.id}`} icon={<Plus />} data-testid={`composer-action-${a.plugin_id}-${a.id}`} onClick={() => setAction(a)}>{a.title}</MenuItem>
          ))}
          <p className="mt-1 border-t border-border px-2 pt-2.5 pb-1 text-xs text-mutedfg">{managed ? t.connectors : t.pluginsMenu}</p>
          {plugins.map((p) => (
            <MenuItem
              key={p.id}
              role="menuitemcheckbox"
              aria-checked={p.enabled}
              icon={<PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />}
              trailing={<span aria-hidden={p.status !== "error"} className="text-xs text-mutedfg">{p.status === "error" ? t.needsAttention : p.enabled ? t.pluginOn : t.pluginOff}</span>}
              onClick={() => {
                void api.pluginAction(p.id, p.enabled ? "disable" : "enable").then(() => loadPlugins()).catch((e: unknown) => {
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
