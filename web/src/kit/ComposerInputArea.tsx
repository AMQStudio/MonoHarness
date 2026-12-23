import { ComposerPrimitive, useAui, useAuiState } from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import { ArrowUp, Check, ChevronRight, Cpu, FileText, Gauge, Plug, Mic, Paperclip, Plus, Puzzle, RotateCcw, Settings, ShieldAlert, Square, Terminal } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { cn, modShiftHintCombo } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { PluginWebviewHost, pluginHostCallbacks } from "./PluginWebviewHost";
import { useMonoApi } from "./MonoClientProvider";
import { useConfig } from "./useConfig";
import { useDictation } from "./useDictation";
import { Button } from "./ui/button";
import { Popover } from "./ui/popover";
import { useT } from "./useT";

export type ComposerPopoverKind = null | "add" | "model" | "effort" | "approval";

interface AutocompleteTrigger {
  kind: "slash" | "mention";
  query: string;
  start: number;
  end: number;
}

function detectComposerTrigger(text: string, caret: number): AutocompleteTrigger | null {
  const safeCaret = Math.max(0, Math.min(caret, text.length));
  const before = text.slice(0, safeCaret);
  const slashMatch = before.match(/(?:^|\s)(\/[^\s]*)$/);
  if (slashMatch) {
    const token = slashMatch[1];
    return {
      kind: "slash",
      query: token.slice(1).toLowerCase(),
      start: safeCaret - token.length,
      end: safeCaret,
    };
  }
  const mentionMatch = before.match(/(?:^|[\s([])(@[^\s]*)$/);
  if (mentionMatch) {
    const token = mentionMatch[1];
    return {
      kind: "mention",
      query: token.slice(1).toLowerCase(),
      start: safeCaret - token.length,
      end: safeCaret,
    };
  }
  return null;
}

interface AutocompleteItem {
  id: string;
  label: string;
  description?: string;
  badge?: string;
  shortcut?: string;
  chevron?: boolean;
  testId?: string;
  icon: React.ReactNode;
  onSelect: (replaceToken: (replacement: string) => void) => void;
}

export function ComposerInputArea({
  fileInputRef,
  isStreaming,
  openPopover,
  setOpenPopover,
  pluginsNeedAttention,
  sendBlocked,
}: {
  fileInputRef: React.RefObject<HTMLInputElement | null>;
  isStreaming: boolean;
  openPopover: ComposerPopoverKind;
  setOpenPopover: React.Dispatch<React.SetStateAction<ComposerPopoverKind>>;
  pluginsNeedAttention: boolean;
  sendBlocked: boolean;
}) {
  const plusOpen = openPopover === "add";
  const t = useT();
  const api = useMonoApi();
  const aui = useAui();
  const composerText = useAuiState((s) => s.composer.text);
  const souls = useStore((s) => s.souls);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const contributions = useStore((s) => s.contributions);
  const composerModel = useStore((s) => s.composerModel);
  const composerEffort = useStore((s) => s.composerEffort);
  const setComposerEffort = useStore((s) => s.setComposerEffort);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const setSettings = useStore((s) => s.setSettings);
  const setDrawer = useStore((s) => s.setDrawer);
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const toast = useStore((s) => s.toast);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";

  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const [caret, setCaret] = useState(0);
  const [activeIdx, setActiveIdx] = useState(0);
  const [openActionKey, setOpenActionKey] = useState<string | null>(null);
  const [dismissedKey, setDismissedKey] = useState<string | null>(null);

  const effectiveCaret = inputRef.current && document.activeElement === inputRef.current
    ? (inputRef.current.selectionStart ?? composerText.length)
    : Math.min(caret, composerText.length);
  const trigger = detectComposerTrigger(composerText, effectiveCaret);
  const triggerKey = trigger ? `${trigger.kind}:${trigger.start}` : null;
  const open = trigger !== null && dismissedKey !== triggerKey;

  useEffect(() => {
    if (dismissedKey && dismissedKey !== triggerKey) setDismissedKey(null);
  }, [dismissedKey, triggerKey]);

  useEffect(() => {
    setActiveIdx(0);
  }, [trigger?.kind, trigger?.query]);

  const items = useMemo<AutocompleteItem[]>(() => {
    if (!open || !trigger) return [];
    const q = trigger.query;
    const matches = (label: string, desc?: string) =>
      !q || label.toLowerCase().includes(q) || (desc?.toLowerCase().includes(q) ?? false);

    if (trigger.kind === "slash") {
      const builtIn: AutocompleteItem[] = [
        {
          id: "cmd-model",
          label: "/model",
          description: `${t.model}: ${composerModel || t.auto}`,
          chevron: true,
          icon: <Cpu className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "model"); },
        },
        {
          id: "cmd-effort",
          label: "/effort",
          description: `${t.effort}: ${composerEffort}`,
          chevron: true,
          icon: <Gauge className="size-4" aria-hidden="true" />,
          onSelect: (replace) => {
            replace("");
            const order = ["low", "medium", "high"];
            const next = order[(order.indexOf(composerEffort) + 1) % order.length];
            setComposerEffort(next);
            toast("ok", `${t.effort}: ${next}`);
          },
        },
        {
          id: "cmd-new",
          label: "/new",
          description: t.newChat,
          icon: <Plus className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); startDraftSession(activeSoulId ?? undefined); },
        },
        {
          id: "cmd-settings",
          label: "/settings",
          description: t.settings,
          shortcut: modShiftHintCombo(),
          icon: <Settings className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "appearance"); },
        },
        {
          id: "cmd-plugins",
          label: isManagedMode ? "/connectors" : "/plugins",
          description: isManagedMode ? t.connectors : t.plugins,
          icon: <Puzzle className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, "global", "plugins"); },
        },
        {
          id: "cmd-approvals",
          label: "/approvals",
          description: t.approvals,
          icon: <ShieldAlert className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setDrawer("approvals"); },
        },
        {
          id: "cmd-reset",
          label: "/reset",
          description: t.resetSoulButton,
          icon: <RotateCcw className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "soul"); },
        },
        ...(isManagedMode ? [] : [{
          id: "cmd-connect",
          label: "/connect",
          description: t.connectTitle,
          icon: <Plug className="size-4" aria-hidden="true" />,
          onSelect: (replace: (text: string) => void) => { replace(""); setConnectModelOpen(true); },
        }]),
      ];
      const pluginCmds: AutocompleteItem[] = (contributions?.commands ?? []).map((c) => {
        const slug = (c.entry || c.id).replace(/^\/+/, "");
        return {
          id: `cmd-plugin-${c.id}`,
          label: `/${slug}`,
          description: c.title,
          chevron: true,
          icon: <Terminal className="size-4" aria-hidden="true" />,
          onSelect: (replace) => {
            if (c.entry?.endsWith(".html")) {
              replace("");
              setActivePluginPanel(c);
            } else {
              replace(`/${slug} `);
            }
          },
        };
      });
      return [...builtIn, ...pluginCmds].filter((item) => matches(item.label, item.description));
    }

    const uploadItem: AutocompleteItem = {
      id: "mention-upload",
      label: t.upload,
      description: t.attachNote,
      shortcut: "Ctrl+U",
      icon: <Paperclip className="size-4" aria-hidden="true" />,
      onSelect: (replace) => { replace(""); fileInputRef.current?.click(); },
    };
    const botItems: AutocompleteItem[] = souls.map((s) => ({
      id: `mention-bot-${s.id}`,
      label: `@${s.name}`,
      description: s.bio || (s.is_default ? t.soulDefaultBadge : t.tabSoul),
      icon: <BotAvatar soul={s} size={16} />,
      onSelect: (replace) => replace(`@${s.name} `),
    }));
    const pluginItems: AutocompleteItem[] = plugins.map((p) => {
      const displayName = getPluginDisplayName(p);
      return {
        id: `mention-plugin-${p.id}`,
        label: displayName,
        description: p.status === "running"
          ? (isManagedMode ? t.activeStatus : t.running)
          : (isManagedMode ? t.inactiveStatus : t.stopped),
        icon: <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />,
        onSelect: (replace) => replace(`@${displayName} `),
      };
    });
    const rootItems = [uploadItem, ...botItems, ...pluginItems].filter((item) =>
      matches(item.label, item.description),
    );
    return rootItems;
  }, [
    open, trigger, t, isManagedMode, composerModel, composerEffort, activeSoulId, contributions,
    souls, plugins, fileInputRef, setSettings, setComposerEffort, toast,
    startDraftSession, setDrawer, setConnectModelOpen, setActivePluginPanel,
  ]);

  const visibleItems = items;
  const safeIdx = visibleItems.length > 0 ? Math.min(activeIdx, visibleItems.length - 1) : 0;

  function selectItem(item: AutocompleteItem) {
    if (!trigger) return;
    const before = composerText.slice(0, trigger.start);
    const after = composerText.slice(trigger.end);
    item.onSelect((replacement) => {
      const cleanedAfter = replacement === "" ? after.replace(/^\s+/, "") : after;
      const nextText = `${before}${replacement}${cleanedAfter}`;
      const nextPos = before.length + replacement.length;
      aui.composer.setText(nextText, { origin: "user" });
      setCaret(nextPos);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
        inputRef.current?.setSelectionRange(nextPos, nextPos);
      });
    });
    setDismissedKey(null);
  }

  const locale = useStore((s) => s.resolvedLocale);
  // Admin switch `[web] dictation`; shown while loading or when the value is unknown.
  const { config: webConfig } = useConfig();
  const dictationEnabled = (webConfig.web as { dictation?: unknown } | undefined)?.dictation !== false;
  const dictationBase = useRef("");
  const dictation = useDictation({
    lang: locale,
    onText: (transcript) => {
      const base = dictationBase.current;
      const sep = base && !/\s$/.test(base) ? " " : "";
      aui.composer.setText(transcript ? `${base}${sep}${transcript}` : base, { origin: "user" });
    },
    onError: () => toast("err", t.dictationFailed),
  });

  return (
    <div className="relative flex flex-col">
      <AnimatePresence initial={false}>
        {open && visibleItems.length > 0 ? (
          <motion.div
            key={trigger?.kind}
            role="listbox"
            aria-label={trigger?.kind === "slash" ? "Slash commands" : "Mentions"}
            data-testid={trigger?.kind === "slash" ? "composer-slash-popover" : "composer-mention-popover"}
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 4 }}
            transition={{ duration: 0.14, ease: "easeOut" }}
            className="thin-scroll absolute bottom-full left-0 right-0 z-40 mb-2 max-h-72 w-full overflow-y-auto rounded-2xl border border-border bg-surface p-1.5 shadow-xl"
          >
            {visibleItems.map((item, idx) => {
              const selected = idx === safeIdx;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  data-testid={item.testId}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => setActiveIdx(idx)}
                  onClick={() => selectItem(item)}
                  className={cn(
                    "flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors",
                    selected ? "bg-surface2 text-fg" : "text-fg2 hover:bg-surface2/70 hover:text-fg",
                  )}
                >
                  <span className="flex size-4 shrink-0 items-center justify-center text-mutedfg">{item.icon}</span>
                  <span className="shrink-0 text-[13px] font-medium text-fg">{item.label}</span>
                  {item.description ? (
                    <span className="min-w-0 flex-1 truncate text-xs text-mutedfg">{item.description}</span>
                  ) : (
                    <span className="flex-1" />
                  )}
                  {item.badge !== undefined ? (
                    <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[10px] text-mutedfg">
                      {item.badge}
                    </span>
                  ) : null}
                  {item.shortcut ? (
                    <kbd className="shrink-0 rounded border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[10px] text-mutedfg">{item.shortcut}</kbd>
                  ) : item.chevron ? (
                    <ChevronRight className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
                  ) : null}
                </button>
              );
            })}
          </motion.div>
        ) : null}
      </AnimatePresence>

      <ComposerPrimitive.Input
        ref={inputRef}
        data-testid="chat-composer-input"
        placeholder={t.placeholder}
        aria-label={t.placeholder}
        unstable_insertNewlineOnTouchEnter
        onFocus={() => { if (plusOpen) setOpenPopover(null); }}
        onMouseDown={() => { if (plusOpen) setOpenPopover(null); }}
        onChange={(e) => setCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length)}
        onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length)}
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "u") {
            e.preventDefault();
            fileInputRef.current?.click();
            return;
          }
          if (e.key === "Escape") {
            setOpenPopover(null);
            if (!open || visibleItems.length === 0) return;
            e.preventDefault();
            e.stopPropagation();
            setDismissedKey(triggerKey);
            return;
          }
          if (!open || visibleItems.length === 0) {
            if (e.key === "Enter" && !e.shiftKey && sendBlocked) {
              e.preventDefault();
            }
            return;
          }
          if (e.key === "ArrowDown") {
            e.preventDefault();
            setActiveIdx((i) => (i + 1) % visibleItems.length);
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            setActiveIdx((i) => (i - 1 + visibleItems.length) % visibleItems.length);
          } else if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
            e.preventDefault();
            e.stopPropagation();
            selectItem(visibleItems[safeIdx]);
          }
        }}
        className="no-scrollbar max-h-60 min-h-11 w-full resize-none overflow-y-auto bg-transparent px-1.5 pt-1 pb-2 text-[15px] text-fg placeholder:text-mutedfg outline-none"
      />
      <div className="flex items-center gap-1">
        <div className="relative shrink-0">
          <Popover
            open={plusOpen}
            onOpenChange={(o) => setOpenPopover(o ? "add" : null)}
            side="top"
            align="start"
            sideOffset={8}
            data-testid="composer-plus-menu"
            className="z-30 w-64 rounded-2xl border border-border bg-surface p-1.5 shadow-2xl"
            trigger={
              <Button variant="ghost" size="icon" className="btn-press" aria-label={t.addMenu} title={t.addMenu} aria-haspopup="menu">
                <Plus className={cn("size-4 transition-transform duration-150", plusOpen && "rotate-45")} />
              </Button>
            }
          >
              <button
                type="button"
                role="menuitem"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                onClick={() => { setOpenPopover(null); fileInputRef.current?.click(); }}
              >
                <FileText className="size-4" aria-hidden="true" />
                <span className="flex-1">{t.upload}</span>
                <kbd aria-hidden="true" className="rounded border border-border bg-surface2 px-1 font-mono text-[10px] text-mutedfg">Ctrl+U</kbd>
              </button>
              <div className="mx-2.5 my-1.5 border-t border-border" role="separator" />
              <p className="flex items-center gap-2 px-2.5 pb-1 pt-1.5 text-xs font-semibold uppercase tracking-wide text-mutedfg">
                {isManagedMode ? t.connectors : t.pluginsMenu}
                {pluginsNeedAttention ? (
                  <span className="inline-flex items-center gap-1 rounded-full border border-warn/40 bg-warn/10 px-1.5 py-px text-[10px] font-medium normal-case tracking-normal text-warn" aria-label={t.needsAttention}>
                    <span className="size-1.5 rounded-full bg-warn" aria-hidden="true" />
                    {t.needsAttention}
                  </span>
                ) : null}
              </p>
              {plugins.map((p) => {
                const displayName = getPluginDisplayName(p);
                return (
                  <button
                    key={p.id}
                    type="button"
                    role="menuitemcheckbox"
                    aria-checked={p.enabled}
                    aria-label={displayName}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                    onClick={() => {
                      void api.pluginAction(p.id, p.enabled ? "disable" : "enable").then(() => loadPlugins()).catch((e) => {
                        toast("err", e instanceof Error ? e.message : t.errorGeneric);
                      });
                    }}
                  >
                    <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />
                    <span className="flex-1 truncate">{displayName}</span>
                    {p.enabled ? <Check className="size-4 text-ok" aria-hidden="true" /> : null}
                  </button>
                );
              })}
              <button
                type="button"
                role="menuitem"
                data-testid="composer-manage-plugins"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                onClick={() => { setOpenPopover(null); setSettings(true, activeSoulId ?? "global", "plugins"); }}
              >
                <Settings className="size-4" aria-hidden="true" />
                <span className="flex-1">{isManagedMode ? t.manageConnectors : t.managePlugins}</span>
              </button>
          </Popover>
        </div>
        {(contributions?.composer_actions ?? []).map((action) => {
          const actionKey = `${action.plugin_id}:${action.id}`;
          const isOpen = openActionKey === actionKey;
          return (
            <Popover
              key={actionKey}
              open={isOpen}
              onOpenChange={(o) => setOpenActionKey(o ? actionKey : null)}
              side="top"
              align="start"
              sideOffset={8}
              data-testid={`composer-action-popover-${action.plugin_id}-${action.id}`}
              className="z-30 w-80 rounded-2xl border border-border bg-surface p-2 shadow-2xl"
              trigger={
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="btn-press h-8 gap-1.5 rounded-lg px-2 text-xs text-fg2 hover:text-fg"
                  data-testid={`composer-action-${action.plugin_id}-${action.id}`}
                  aria-label={action.title}
                  title={action.title}
                >
                  <Paperclip className="size-3.5" aria-hidden="true" />
                  <span className="max-w-32 truncate">{action.title}</span>
                </Button>
              }
            >
              {action.entry ? (
                <PluginWebviewHost
                  contribution={action}
                  embedded
                  {...pluginHostCallbacks()}
                  onInsertRef={(ref) => {
                    const token =
                      ref.value?.trim() ||
                      ref.text?.trim() ||
                      ref.label?.trim() ||
                      ref.title?.trim() ||
                      ref.id?.trim() ||
                      "";
                    if (token) {
                      const next = composerText ? `${composerText}${composerText.endsWith(" ") ? "" : " "}${token}` : token;
                      aui.composer().setText(next);
                    }
                    setOpenActionKey(null);
                    inputRef.current?.focus();
                  }}
                />
              ) : (
                <p className="px-2 py-1 text-xs text-mutedfg">{action.title}</p>
              )}
            </Popover>
          );
        })}
        <div className="flex-1" />
        {dictation.supported && dictationEnabled && !isStreaming ? (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={cn("btn-press rounded-full", dictation.listening && "bg-surface2 text-err")}
            aria-label={dictation.listening ? t.stopDictation : t.dictate}
            title={dictation.listening ? t.stopDictation : t.dictate}
            aria-pressed={dictation.listening}
            data-testid="composer-dictate"
            onClick={() => {
              if (dictation.listening) {
                dictation.stop();
                return;
              }
              dictationBase.current = composerText;
              dictation.start();
            }}
          >
            <Mic className="size-4" aria-hidden="true" />
          </Button>
        ) : null}
        {isStreaming ? (
          <ComposerPrimitive.Cancel asChild>
            <Button type="button" variant="secondary" size="icon" className="rounded-full" aria-label={t.stop} title={t.stop}>
              <Square className="size-3.5 fill-current" />
            </Button>
          </ComposerPrimitive.Cancel>
        ) : (
          <ComposerPrimitive.Send asChild>
            <Button type="submit" size="icon" disabled={sendBlocked} aria-label={t.send} title={t.send} className="rounded-full transition-transform active:scale-90">
              <ArrowUp className="size-4" />
            </Button>
          </ComposerPrimitive.Send>
        )}
      </div>
    </div>
  );
}
