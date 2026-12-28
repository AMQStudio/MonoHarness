import { Gavel, Link2, Pencil, Plus, StickyNote, Trash2, X } from "lucide-react";
import { useId, useRef, useState, type CSSProperties, type FormEvent, type ReactNode } from "react";
import type { BoardItem, BoardItemInput, BoardItemKind, BoardItemPatch } from "../api/types";
import { DICTS, type Dictionary } from "../i18n";
import { shortWhen } from "../lib/chats";
import { cn } from "../lib/utils";
import { LinkedText } from "./LinkedText";
import { ResizeHandle } from "./ResizeHandle";
import { Button, IconButton } from "./ui/button";
import { Field, Input, Textarea } from "./ui/field";
import { Segmented } from "./ui/tabs";
import { useT } from "./useT";

export type { BoardItem, BoardItemInput, BoardItemKind, BoardItemPatch };

export interface BoardScopeFilter {
  value: "channel" | "all";
  channelLabel: string;
  allLabel: string;
  onChange: (value: "channel" | "all") => void;
}

export interface BoardPanelProps {
  items: BoardItem[];
  loading?: boolean;
  /** Words of the panel; without it the app's language. */
  locale?: "en" | "id";
  /** Optional channel-vs-all filter rendered above the kind filter for shared host boards. */
  scopeFilter?: BoardScopeFilter;
  onAdd: (input: BoardItemInput) => Promise<void> | void;
  onUpdate: (id: string, patch: BoardItemPatch) => Promise<void> | void;
  onDelete: (id: string) => Promise<void> | void;
  /** Shows a close button in the panel's own header. */
  onClose?: () => void;
  /** Width of the standalone panel in pixels. */
  width?: number;
  /** The width the person dragged to; `null` is the usual width. */
  onResize?: (width: number | null) => void;
  /** Width that stays free for the conversation beside the standalone panel. */
  keepFreeWidth?: number;
  /** Only the content, for a host that brings its own pane (such as Mono's side panel). */
  embedded?: boolean;
  className?: string;
}

const KINDS: BoardItemKind[] = ["note", "decision", "reference"];
const ICONS: Record<BoardItemKind, ReactNode> = {
  note: <StickyNote aria-hidden="true" />,
  decision: <Gavel aria-hidden="true" />,
  reference: <Link2 aria-hidden="true" />,
};
const DEFAULT_WIDTH = 360;
const MIN_WIDTH = 300;
const TITLE_MAX = 120;
const BODY_MAX = 2000;

function stripLeading(raw: string, marker: string): string {
  let out = raw.trim();
  while (out.startsWith(marker)) out = out.slice(marker.length);
  return out.trim();
}

function formatAttribution(sourceChannel?: string, authorName?: string): string | null {
  const parts: string[] = [];
  const channel = sourceChannel ? stripLeading(sourceChannel, "#") : "";
  const author = authorName ? stripLeading(authorName, "@") : "";
  if (channel) parts.push(`#${channel}`);
  if (author) parts.push(`@${author}`);
  return parts.length > 0 ? parts.join(" · ") : null;
}

function kindLabel(t: Dictionary, kind: BoardItemKind): string {
  return kind === "note" ? t.boardNote : kind === "decision" ? t.boardDecision : t.boardReference;
}

/**
 * The living Board of a conversation: notes, decisions and references that stay beside it.
 * Not scheduled work; that is in Tasks. Controlled: the host keeps the items and saves changes.
 */
export function BoardPanel({
  items, loading = false, locale, scopeFilter, onAdd, onUpdate, onDelete, onClose,
  width, onResize, keepFreeWidth = 400, embedded = false, className,
}: BoardPanelProps) {
  const appT = useT();
  const t = locale ? DICTS[locale] : appT;
  const [filter, setFilter] = useState<BoardItemKind | "all">("all");
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const headingId = useId();
  const asideRef = useRef<HTMLElement | null>(null);
  const shown = filter === "all" ? items : items.filter((x) => x.kind === filter);
  const count = (kind: BoardItemKind) => items.filter((x) => x.kind === kind).length;

  const body = (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-start gap-2 px-4 pt-4 pb-3">
        <div className="min-w-0 flex-1">
          <h2 id={headingId} className="text-base font-semibold text-fg">{t.boardTitle}</h2>
          <p className="text-xs text-mutedfg">{t.boardSubtitle}</p>
        </div>
        <IconButton label={t.boardAdd} aria-expanded={adding} onClick={() => { setEditing(null); setAdding((x) => !x); }} className="text-fg2 hover:text-fg">
          <Plus />
        </IconButton>
        {onClose ? <IconButton label={t.boardClose} onClick={onClose} className="text-fg2 hover:text-fg"><X /></IconButton> : null}
      </div>
      <div className="space-y-2 px-4 pb-3">
        {scopeFilter ? (
          <Segmented
            label={t.boardScopeLabel}
            value={scopeFilter.value}
            onChange={scopeFilter.onChange}
            className="w-full dark:bg-black/35"
            items={[
              { id: "channel", label: scopeFilter.channelLabel },
              { id: "all", label: scopeFilter.allLabel },
            ]}
          />
        ) : null}
        <Segmented
          label={t.boardFilterLabel}
          value={filter}
          onChange={setFilter}
          className="no-scrollbar w-full flex-nowrap overflow-x-auto dark:bg-black/35 [&>button]:px-2 [&>button]:text-[13px]"
          items={[
            { id: "all", label: t.boardAll },
            ...KINDS.map((kind) => ({ id: kind, label: count(kind) ? `${kindLabel(t, kind)} ${count(kind)}` : kindLabel(t, kind) })),
          ]}
        />
      </div>
      <div className="thin-scroll min-h-0 flex-1 overflow-y-auto px-4 pb-6">
        {adding ? (
          <ItemForm
            t={t}
            initial={{ kind: filter === "all" ? "note" : filter, title: "", body: "" }}
            onCancel={() => setAdding(false)}
            onSave={async (input) => { await onAdd(input); setAdding(false); }}
          />
        ) : null}
        {loading ? (
          <div role="status" aria-label={t.boardLoading} className="space-y-2 pt-1">
            {["w-4/5", "w-3/5"].map((w) => <div key={w} className={cn("mono-late h-14 rounded-xl bg-surface2", w)} />)}
          </div>
        ) : shown.length === 0 && !adding ? (
          <div className="flex flex-col items-start gap-3 rounded-xl bg-surface2 px-4 py-4 text-sm text-mutedfg">
            <p>{items.length === 0 ? t.boardEmpty : t.boardFilteredEmpty}</p>
            {items.length === 0 ? <Button variant="outline" size="sm" onClick={() => setAdding(true)}><Plus aria-hidden="true" />{t.boardAddFirst}</Button> : null}
          </div>
        ) : (
          <ul className="space-y-2" aria-labelledby={headingId}>
            {shown.map((item) => (
              <li key={item.id}>
                {editing === item.id ? (
                  <ItemForm
                    t={t}
                    initial={item}
                    onCancel={() => setEditing(null)}
                    onSave={async (input) => { await onUpdate(item.id, input); setEditing(null); }}
                  />
                ) : (
                  <ItemCard t={t} item={item} onEdit={() => { setAdding(false); setEditing(item.id); }} onDelete={() => onDelete(item.id)} />
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );

  if (embedded) return <section aria-labelledby={headingId} data-testid="board-panel" className={cn("flex h-full min-h-0 flex-col", className)}>{body}</section>;
  const paneWidth = width ?? DEFAULT_WIDTH;
  return (
    <aside
      ref={asideRef}
      aria-labelledby={headingId}
      data-testid="board-panel"
      onKeyDown={(e) => { if (e.key === "Escape" && onClose && !e.defaultPrevented) onClose(); }}
      style={{ "--board-w": `${paneWidth}px` } as CSSProperties}
      className={cn(
        "mono-rise pointer-events-auto absolute inset-y-0 right-0 z-30 flex min-w-0 flex-col bg-canvas md:w-[var(--board-w)] md:rounded-3xl md:border md:border-border",
        "max-md:fixed max-md:inset-0 max-md:z-[45] max-md:pt-[env(safe-area-inset-top,0px)] max-md:pb-[env(safe-area-inset-bottom,0px)]",
        className,
      )}
    >
      {onResize ? (
        <ResizeHandle
          edge="left"
          label={t.boardResize}
          min={MIN_WIDTH}
          keep={keepFreeWidth}
          onDrag={(w) => asideRef.current?.style.setProperty("--board-w", `${w}px`)}
          onResize={(w) => onResize(w)}
          className="inset-y-0 max-md:hidden"
        />
      ) : null}
      {body}
    </aside>
  );
}

function ItemCard({ t, item, onEdit, onDelete }: { t: Dictionary; item: BoardItem; onEdit: () => void; onDelete: () => Promise<void> | void }) {
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const locale = t === DICTS.id ? "id" : "en";
  const attribution = formatAttribution(item.source_channel, item.author_name);
  const remove = async () => {
    setBusy(true);
    try { await onDelete(); } finally { setBusy(false); setConfirming(false); }
  };
  return (
    <article className="group/item rounded-xl bg-surface2 px-3.5 py-3" data-testid="board-item" data-kind={item.kind}>
      <div className="flex items-center gap-2 text-xs text-mutedfg [&_svg]:size-3.5">
        {ICONS[item.kind]}
        <span className="font-medium">{kindLabel(t, item.kind)}</span>
        <span aria-hidden="true">·</span>
        <time dateTime={new Date(item.updated_at_ms).toISOString()}>{shortWhen(item.updated_at_ms, locale)}</time>
        <span className="ml-auto flex items-center gap-0.5 opacity-100 md:opacity-0 md:group-focus-within/item:opacity-100 md:group-hover/item:opacity-100">
          <IconButton size="icon-sm" label={t.boardEdit} onClick={onEdit}><Pencil /></IconButton>
          <IconButton size="icon-sm" label={t.boardDelete} aria-expanded={confirming} onClick={() => setConfirming((x) => !x)}><Trash2 /></IconButton>
        </span>
      </div>
      {attribution ? (
        <p data-testid="board-item-attribution" className="mt-1 inline-flex max-w-full items-center truncate rounded-full border border-border bg-canvas px-2 py-0.5 text-xs font-medium text-mutedfg">
          {attribution}
        </p>
      ) : null}
      <h3 className="mt-1.5 text-sm font-semibold break-words text-fg">{item.title}</h3>
      {item.body ? <p className="mt-1 text-sm break-words whitespace-pre-wrap text-fg2"><LinkedText text={item.body} /></p> : null}
      {confirming ? (
        <div className="mt-2.5 flex justify-end gap-1.5">
          <Button variant="ghost" size="xs" onClick={() => setConfirming(false)}>{t.boardCancel}</Button>
          <Button variant="destructive" size="xs" disabled={busy} onClick={() => void remove()}>{t.boardConfirmDelete}</Button>
        </div>
      ) : null}
    </article>
  );
}

function ItemForm({ t, initial, onSave, onCancel }: {
  t: Dictionary;
  initial: BoardItemInput;
  onSave: (input: BoardItemInput) => Promise<void>;
  onCancel: () => void;
}) {
  const [kind, setKind] = useState<BoardItemKind>(initial.kind);
  const [title, setTitle] = useState(initial.title);
  const [text, setText] = useState(initial.body);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const titleRef = useRef<HTMLInputElement | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!title.trim()) { setError(t.boardTitleRequired); titleRef.current?.focus(); return; }
    setBusy(true);
    setError(null);
    try {
      await onSave({ kind, title: title.trim(), body: text.trim() });
    } catch {
      setError(t.boardSaveError);
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      onSubmit={(e) => void submit(e)}
      onKeyDown={(e) => { if (e.key === "Escape") { e.preventDefault(); onCancel(); } }}
      className="mb-3 space-y-3 rounded-xl border border-border bg-canvas p-3"
      data-testid="board-form"
    >
      <Segmented label={t.boardKindLabel} value={kind} onChange={setKind} className="w-full dark:bg-black/35" items={KINDS.map((k) => ({ id: k, label: kindLabel(t, k) }))} />
      <Field label={t.boardTitleLabel} error={error}>
        <Input ref={titleRef} autoFocus value={title} maxLength={TITLE_MAX} placeholder={t.boardTitlePlaceholder} aria-invalid={error === t.boardTitleRequired || undefined} onChange={(e) => setTitle(e.target.value)} />
      </Field>
      <Field label={t.boardBodyLabel}>
        <Textarea value={text} maxLength={BODY_MAX} rows={3} placeholder={t.boardBodyPlaceholder} onChange={(e) => setText(e.target.value)} className="max-h-60" />
      </Field>
      <div className="flex justify-end gap-1.5">
        <Button variant="ghost" size="sm" onClick={onCancel}>{t.boardCancel}</Button>
        <Button type="submit" size="sm" disabled={busy}>{t.boardSave}</Button>
      </div>
    </form>
  );
}
