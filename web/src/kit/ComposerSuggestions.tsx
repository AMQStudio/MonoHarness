import { Cpu, Paperclip, Plug, Plus, Puzzle, RotateCcw, Settings, Terminal } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { panelKey } from "./SidePanel";
import { useT } from "./useT";

interface Suggestion {
  id: string;
  label: string;
  hint?: string;
  icon: ReactNode;
  /** Text that takes the place of the typed token. */
  insert?: string;
  run?: () => void;
}

interface Token { mark: "/" | "@"; query: string; start: number; end: number }

/** The "/command" or "@name" being typed at the caret. */
function tokenAt(text: string, caret: number): Token | null {
  const end = Math.min(caret, text.length);
  const start = Math.max(text.lastIndexOf(" ", end - 1), text.lastIndexOf("\n", end - 1)) + 1;
  const mark = text[start];
  if (start >= end || (mark !== "/" && mark !== "@")) return null;
  return { mark, query: text.slice(start + 1, end).toLowerCase(), start, end };
}

/** Commands and names offered while typing. The field keeps the focus; the list follows its keys. */
export function useSuggestions({ text, setText, input, chooseFiles, openModels }: {
  text: string;
  setText: (text: string) => void;
  input: RefObject<HTMLTextAreaElement | null>;
  chooseFiles: () => void;
  openModels: () => void;
}) {
  const t = useT();
  const listId = useId();
  const [caret, setCaret] = useState(0);
  const [index, setIndex] = useState(0);
  const [dismissed, setDismissed] = useState<number | null>(null);
  const souls = useStore((s) => s.souls);
  const plugins = useStore((s) => s.plugins);
  const commands = useStore((s) => s.contributions?.commands);
  const managed = useStore((s) => s.deploymentMode) === "managed";

  const token = tokenAt(text, caret);
  const all = useMemo<Record<Token["mark"], Suggestion[]>>(() => {
    const store = useStore.getState;
    const scope = () => store().activeSoulId ?? "global";
    return {
      "/": [
        { id: "model", label: "/model", hint: t.model, icon: <Cpu />, run: openModels },
        { id: "new", label: "/new", hint: t.newChat, icon: <Plus />, run: () => store().startDraftSession(store().activeSoulId ?? undefined) },
        { id: "settings", label: "/settings", hint: t.settings, icon: <Settings />, run: () => store().setSettings(true, scope(), "appearance") },
        { id: "plugins", label: managed ? "/connectors" : "/plugins", hint: managed ? t.connectors : t.plugins, icon: <Puzzle />, run: () => store().setSettings(true, "global", "plugins") },
        { id: "reset", label: "/reset", hint: t.resetSoulButton, icon: <RotateCcw />, run: () => store().setSettings(true, scope(), "soul") },
        ...(managed ? [] : [{ id: "connect", label: "/connect", hint: t.connectTitle, icon: <Plug />, run: () => store().setConnectModelOpen(true) }]),
        ...(commands ?? []).map((c): Suggestion => {
          const slug = (c.entry || c.id).replace(/^\/+/, "");
          const page = c.entry?.endsWith(".html");
          return { id: `plugin-${c.plugin_id}-${c.id}`, label: `/${slug}`, hint: c.title, icon: <Terminal />, ...(page ? { run: () => store().openPanel(panelKey(c)) } : { insert: `/${slug} ` }) };
        }),
      ],
      "@": [
        { id: "upload", label: t.upload, icon: <Paperclip />, run: chooseFiles },
        ...souls.map((s): Suggestion => ({ id: `bot-${s.id}`, label: `@${s.name}`, hint: s.bio, icon: <BotAvatar soul={s} size={16} />, insert: `@${s.name} ` })),
        ...plugins.map((p): Suggestion => {
          const name = getPluginDisplayName(p);
          return { id: `plugin-${p.id}`, label: name, hint: p.status === "error" ? t.needsAttention : p.enabled ? undefined : t.pluginOff, icon: <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />, insert: `@${name} ` };
        }),
      ],
    };
  }, [t, managed, commands, souls, plugins]);

  const items = token && dismissed !== token.start
    ? all[token.mark].filter((s) => [s.label, s.hint ?? ""].some((x) => x.toLowerCase().includes(token.query)))
    : [];
  const at = Math.min(index, items.length - 1);
  useEffect(() => { setIndex(0); }, [token?.mark, token?.query]);
  const start = token?.start;
  useEffect(() => { if (start === undefined) setDismissed(null); }, [start]);

  const choose = (item: Suggestion) => {
    if (!token) return;
    const before = text.slice(0, token.start) + (item.insert ?? "");
    setText(before + text.slice(token.end).trimStart());
    item.run?.();
    if (item.run) return;
    requestAnimationFrame(() => {
      input.current?.focus();
      input.current?.setSelectionRange(before.length, before.length);
      setCaret(before.length);
    });
  };
  const optionId = (i: number) => `${listId}-${i}`;
  return {
    items, at, choose, listId, optionId, label: token?.mark === "@" ? t.suggestNames : t.suggestCommands,
    testId: token?.mark === "@" ? "composer-mention-popover" : "composer-slash-popover",
    hover: setIndex,
    moved: () => setCaret(input.current?.selectionStart ?? 0),
    /** Tells assistive technology which option the keys are on. */
    inputProps: items.length > 0 ? { "aria-controls": listId, "aria-activedescendant": optionId(at), "aria-autocomplete": "list" as const } : {},
    /** Handles a key of the field; true when the list used it. */
    onKeyDown: (e: KeyboardEvent): boolean => {
      if (items.length === 0 || !token) return false;
      const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
      if (step) setIndex((at + step + items.length) % items.length);
      else if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") choose(items[at]);
      else if (e.key === "Escape") setDismissed(token.start);
      else return false;
      e.preventDefault();
      e.stopPropagation();
      return true;
    },
  };
}

export function ComposerSuggestions({ items, at, choose, hover, listId, optionId, label, testId }: Pick<ReturnType<typeof useSuggestions>, "items" | "at" | "choose" | "hover" | "listId" | "optionId" | "label" | "testId">) {
  const current = useRef<HTMLDivElement | null>(null);
  useEffect(() => { current.current?.scrollIntoView?.({ block: "nearest" }); }, [at]);
  if (items.length === 0) return null;
  return (
    <div id={listId} role="listbox" aria-label={label} data-testid={testId} className="mono-pop-in thin-scroll absolute inset-x-0 bottom-full z-40 mb-2 max-h-72 overflow-y-auto rounded-xl border border-border bg-surface p-1.5 shadow-overlay">
      {items.map((item, i) => (
        <div
          key={item.id}
          id={optionId(i)}
          ref={i === at ? current : undefined}
          role="option"
          aria-selected={i === at}
          onMouseDown={(e) => e.preventDefault()}
          onMouseEnter={() => hover(i)}
          onClick={() => choose(item)}
          className={cn("flex min-h-9 cursor-pointer items-center gap-2.5 rounded-md px-2 text-sm text-fg [&_svg:not([class*='size-'])]:size-4 [&_svg]:shrink-0", i === at && "bg-hover")}
        >
          {item.icon}
          <span className="shrink-0">{item.label}</span>
          {item.hint ? <span className="min-w-0 truncate text-mutedfg">{item.hint}</span> : null}
        </div>
      ))}
    </div>
  );
}
