import { ArrowDown, ArrowUp, Check, Copy, Eye, FileDiff, FileText, History, Redo2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { ApiRequestError } from "../api/http";
import type { DisplayItem, TaskChanges } from "../api/types";
import { diffRows, fileChanges, terminalLines, type DiffItem, type DiffRow, type FileChange } from "../lib/display";
import { noteName, plural } from "../lib/steps";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { cn, focusRing } from "../lib/utils";
import { useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { pluginBlobUrl } from "./PluginWebviewHost";
import { Button, IconButton } from "./ui/button";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

const BLOCK = 100;

/** Long lists of lines in blocks; the browser lays out only the blocks near the view. */
function Lines<T>({ lines, children }: { lines: readonly T[]; children: (line: T, index: number) => ReactNode }) {
  const blocks = [];
  for (let start = 0; start < lines.length; start += BLOCK) {
    const block = lines.slice(start, start + BLOCK);
    blocks.push(
      <div key={start} style={{ contentVisibility: "auto", containIntrinsicSize: `auto ${block.length * 1.25}rem` }}>
        {block.map((line, i) => children(line, start + i))}
      </div>,
    );
  }
  return <>{blocks}</>;
}

/** The item's text, and the way to load the rest when only a part came with the turn. */
function useWhole(shown: string, item: { truncated?: boolean; full?: string }, partText: string) {
  const t = useT();
  const api = useMonoApi();
  const [whole, setWhole] = useState<string | null>(null);
  const [state, setState] = useState<"idle" | "loading" | "failed">("idle");
  const { full } = item;
  const load = async () => {
    if (!full) return;
    setState("loading");
    try {
      const res = await fetch(api.attachmentUrl(full), { credentials: "same-origin" });
      if (!res.ok) throw new Error(String(res.status));
      setWhole(await res.text());
      setState("idle");
    } catch {
      setState("failed");
    }
  };
  const note = item.truncated && whole === null ? (
    <p className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs text-mutedfg" role={state === "failed" ? "alert" : undefined}>
      {state === "failed" ? t.loadRestFailed : partText}
      {full ? <Button size="sm" variant="outline" disabled={state === "loading"} onClick={() => void load()}>{t.showAll}</Button> : null}
    </p>
  ) : null;
  return { text: whole ?? shown, note };
}

const ROW_STYLE: Record<DiffRow["mark"], string> = { "+": "bg-diffadd text-fg", "-": "bg-diffremove text-fg", " ": "text-fg2", "@": "bg-surface2 text-mutedfg" };

function DiffView({ item }: { item: DiffItem }) {
  const t = useT();
  const { text, note } = useWhole(item.patch, item, t.diffStartOnly);
  const rows = useMemo(() => diffRows(text), [text]);
  const says = { "+": t.lineAdded, "-": t.lineRemoved } as const;
  return (
    <div className="font-mono text-xs leading-5">
      <Lines lines={rows}>
        {(row, i) => (
          <div key={i} className={cn("flex", ROW_STYLE[row.mark])}>
            <span aria-hidden="true" className="w-10 shrink-0 pr-2 text-right text-mutedfg select-none max-md:hidden">{row.old}</span>
            <span aria-hidden="true" className="w-10 shrink-0 pr-2 text-right text-mutedfg select-none">{row.now}</span>
            <span aria-hidden="true" className="w-4 shrink-0 select-none">{row.mark === "-" ? "−" : row.mark === "+" ? "+" : ""}</span>
            {row.mark === "+" || row.mark === "-" ? <span className="sr-only">{says[row.mark]} </span> : null}
            <span className="min-w-0 flex-1 pr-3 break-words whitespace-pre-wrap">{row.text}</span>
          </div>
        )}
      </Lines>
      {note}
    </div>
  );
}

function TerminalView({ item }: { item: Extract<DisplayItem, { type: "terminal" }> }) {
  const t = useT();
  const { text, note } = useWhole(item.output, item, t.outputEndOnly);
  const lines = useMemo(() => terminalLines(text), [text]);
  const command = useMemo(() => terminalLines(item.command).join("\n"), [item.command]);
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  return (
    <div data-testid="terminal-view" className="bg-surface2 text-xs">
      <div className="flex items-start gap-2 px-3 pt-2">
        <pre className="min-w-0 flex-1 py-1 font-mono leading-5 break-words whitespace-pre-wrap text-fg"><span aria-hidden="true" className="text-mutedfg select-none">$ </span>{command}</pre>
        <IconButton size="icon-sm" label={isCopied ? t.copied : t.copyOutput} onClick={() => copyToClipboard(lines.join("\n"))}>
          {isCopied ? <Check className="mono-swap" aria-hidden="true" /> : <Copy aria-hidden="true" />}
        </IconButton>
      </div>
      {note}
      <div
        // Long output scrolls on its own, also with the keyboard.
        tabIndex={0}
        role="group"
        aria-label={t.toolOutput}
        className={cn(focusRing, "thin-scroll max-h-80 overflow-auto rounded-sm px-3 pb-2 font-mono leading-5 break-words whitespace-pre-wrap text-fg2")}
      >
        {lines.length > 0 ? <Lines lines={lines}>{(line, i) => <div key={i}>{line || "\u00a0"}</div>}</Lines> : <p className="font-sans text-mutedfg">{t.noOutput}</p>}
      </div>
      {item.exit_code ? <p className="border-t border-border px-3 py-2 text-err">{t.exitCode.replace("{code}", String(item.exit_code))}</p> : null}
    </div>
  );
}

/** The results of one step. `pluginId` holds the files. */
export function DisplayItems({ items, pluginId }: { items: readonly DisplayItem[]; pluginId?: string }) {
  const t = useT();
  const preview = useStore((s) => s.setPluginPreview);
  const soulId = useStore((s) => s.activeSoulId);
  return (
    <div className="divide-y divide-border">
      {items.map((item, i) => {
        if (item.type === "terminal") return <TerminalView key={i} item={item} />;
        if (item.type === "diff") {
          return (
            <div key={i}>
              <p className="px-3 py-2 font-mono text-xs break-all text-fg2">{item.path}</p>
              {item.patch ? <div className="thin-scroll max-h-80 overflow-auto" tabIndex={0} role="group" aria-label={item.path}><DiffView item={item} /></div> : <p className="px-3 pb-2 text-xs text-mutedfg">{t.diffNoText}</p>}
            </div>
          );
        }
        if (!pluginId) return null;
        return (
          <button
            key={i}
            type="button"
            className={cn(focusRing, "flex w-full items-center gap-2.5 px-3 py-2 text-left text-sm text-fg2 hover:bg-hover hover:text-fg")}
            onClick={() => preview({ name: item.name, mime: item.mime, streamUrl: pluginBlobUrl(pluginId, item.handle, soulId) })}
          >
            <FileText className="size-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 truncate">{item.name}</span>
          </button>
        );
      })}
    </div>
  );
}

function ChangeFacts({ file, plain }: { file: FileChange; plain: boolean }) {
  const t = useT();
  if (!file.change) return null;
  const kind = file.change === "created" ? t.fileNew : file.change === "deleted" ? t.fileDeleted : null;
  // A part of a diff does not say how many lines changed.
  const counted = !plain && file.edits.length > 0 && !file.edits.some((e) => e.truncated);
  return (
    <span className="ml-auto flex shrink-0 items-center gap-2 text-xs text-mutedfg tabular-nums">
      {kind ? <span>{kind}</span> : null}
      {counted ? (
        <>
          <span aria-hidden="true">{file.added ? <span className="text-ok">+{file.added}</span> : null} {file.removed ? <span className="text-err">−{file.removed}</span> : null}</span>
          <span className="sr-only">{t.linesChanged.replace("{added}", String(file.added)).replace("{removed}", String(file.removed))}</span>
        </>
      ) : null}
    </span>
  );
}

const isSame = (f: FileChange, k: { path: string }) => f.path === k.path || f.path.endsWith(`/${k.path}`);

/**
 * Files that changed in ways the steps do not show, such as by a command, are named by the server.
 * What it does not name and the steps say nothing more about ended as it was, like a folder that
 * was made and deleted again. `kept` is undefined while the server has not answered.
 */
function withKept(shown: readonly FileChange[], kept: TaskChanges | null | undefined): readonly FileChange[] {
  if (kept === undefined) return shown;
  const named = kept?.files ?? [];
  const files = shown.filter((f) => f.change || named.some((k) => isSame(f, k)));
  const more = named.filter((k) => !files.some((f) => isSame(f, k)));
  return [...files, ...more.map((k): FileChange => ({ path: k.path, change: k.kind === "created" || k.kind === "deleted" ? k.kind : undefined, edits: [], added: 0, removed: 0 }))];
}

/** The files a finished turn changed, and the way to put them back. One with a diff opens it beside the chat. */
export function ChangesCard({ messageId, turnId, soulId, files: shown }: { messageId: string; turnId?: string; soulId?: string; files: readonly FileChange[] }) {
  const t = useT();
  const api = useMonoApi();
  const openChanges = useStore((s) => s.openChanges);
  const [kept, setKept] = useState<TaskChanges | null>();
  const preview = useStore((s) => s.setPluginPreview);
  const [conflicts, setConflicts] = useState<string[]>([]);
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!turnId) return;
    let here = true;
    // Without an answer the card only lists the files.
    api.getTaskChanges(turnId, soulId).then((c) => { if (here) setKept(c); }, () => undefined);
    return () => { here = false; };
  }, [api, turnId, soulId]);
  const files = useMemo(() => withKept(shown, kept), [shown, kept]);
  if (files.length === 0) return null;
  // Lines and folders say something about code, not about a shopping list.
  const plain = files.every((file) => noteName(file.path));
  const back = kept?.state === "restored";
  const saved = plain && files.every((file) => file.change !== "deleted");
  const title = plural(back ? t.putBackDone : saved ? t.notesSaved : t.changedCount, files.length);
  const change = async (force: string[]) => {
    if (!turnId) return;
    setBusy(true);
    setProblem("");
    setConflicts([]);
    try {
      setKept(await api.setTaskChanges(turnId, back ? "reapply" : "restore", force, soulId));
    } catch (e) {
      const said = e instanceof ApiRequestError ? e : undefined;
      const paths = said?.data?.conflicts;
      if (Array.isArray(paths) && paths.length > 0) setConflicts(paths.map(String));
      else if (said?.data?.state === "partial") setProblem(t.putBackPartly);
      else if (said?.status === 409) setProblem(said.data?.error === "still_running" ? t.putBackRunning : t.putBackBusy);
      else setProblem(said?.message || t.errorGeneric);
    } finally {
      setBusy(false);
    }
  };
  const note = problem || (kept?.running ? t.putBackRunning : kept?.skipped.length ? t.putBackSkipped.replace("{files}", kept.skipped.join(", ")) : "");
  return (
    <div role="group" aria-label={title} data-testid="turn-changes" className="overflow-hidden rounded-lg border border-border bg-surface text-sm">
      <div className="flex min-h-10 items-center gap-2 border-b border-border py-1 pr-1.5 pl-3">
        <p key={String(back)} className="mono-swap min-w-0 flex-1 origin-left font-medium text-fg">{title}</p>
        {kept ? <Button size="sm" variant="ghost" disabled={busy || kept.running} onClick={() => void change([])}>{back ? <Redo2 aria-hidden="true" /> : <History aria-hidden="true" />}{back ? t.putBackAgain : saved ? t.undoChange : t.putBack}</Button> : null}
      </div>
      <Reveal>{conflicts.length > 0 ? (
        <div role="alert" className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2">
          <p className="min-w-0 flex-1 break-words text-fg2">{t.putBackConflict.replace("{files}", conflicts.join(", "))}</p>
          <Button size="sm" variant="destructive" disabled={busy} onClick={() => void change(conflicts)}>{t.putBackOverwrite}</Button>
          <Button size="sm" variant="outline" onClick={() => setConflicts([])}>{t.cancel}</Button>
        </div>
      ) : null}</Reveal>
      <Reveal>{note ? <p role="status" className="border-b border-border px-3 py-2 break-words text-fg2">{note}</p> : null}</Reveal>
      <ul className={cn("thin-scroll max-h-72 divide-y divide-border overflow-auto transition-opacity", back && "opacity-60")}>
        {files.map((file) => {
          const row = (
            <>
              <FileText className="size-4 shrink-0" aria-hidden="true" />
              <span className="min-w-0 truncate" title={file.path}>{plain ? noteName(file.path) : file.path}</span>
              <ChangeFacts file={file} plain={plain} />
            </>
          );
          const look = "flex min-w-0 flex-1 items-center gap-2.5 px-3 py-2 text-left text-fg2 max-md:min-h-11";
          const there = kept?.files.find((k) => k.handle && isSame(file, k));
          const openFile = there?.handle && kept?.plugin_id
            ? () => preview({ name: file.path.split("/").pop() ?? file.path, mime: there.mime, streamUrl: pluginBlobUrl(kept.plugin_id!, there.handle!, soulId) })
            : undefined;
          const seeChange = file.change && shown.includes(file) ? () => openChanges({ messageId, path: file.path }) : undefined;
          // A new file is all new, and a note is there to be read: the file itself says more than its difference.
          const first = file.change === "created" || noteName(file.path) ? openFile ?? seeChange : seeChange ?? openFile;
          const second = first === openFile ? seeChange : openFile;
          return (
            <li key={file.path} className="flex items-center">
              {first ? <button type="button" className={cn(focusRing, look, "hover:bg-hover hover:text-fg")} onClick={first}>{row}</button> : <span className={look}>{row}</span>}
              {second && second !== first ? (
                <IconButton label={second === openFile ? t.openFile : t.seeChange} className="mr-1.5" onClick={second}>{second === openFile ? <Eye /> : <FileDiff />}</IconButton>
              ) : null}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

/** The files of the turn whose changes are open, or none. */
export function useOpenChanges(): FileChange[] {
  const messageId = useStore((s) => s.changes?.messageId);
  const parts = useStore((s) => s.messages.find((m) => m.id === messageId)?.parts);
  return useMemo(() => fileChanges(parts ?? []).filter((f) => f.change), [parts]);
}

/** The Changes tab: one file at a time. Alt with the up or down arrow goes to the previous or next. */
export function ChangesPanel() {
  const t = useT();
  const files = useOpenChanges();
  const changes = useStore((s) => s.changes);
  const openChanges = useStore((s) => s.openChanges);
  const index = Math.max(0, files.findIndex((f) => f.path === changes?.path));
  const file = files[index];
  const text = useRef<HTMLDivElement | null>(null);
  // A file opened from the chat takes the keyboard along; a page that loads with one does not.
  useEffect(() => {
    text.current?.scrollTo?.(0, 0);
    const at = document.activeElement;
    if (at !== document.body && !text.current?.closest("aside")?.contains(at)) text.current?.focus({ preventScroll: true });
  }, [changes?.messageId, file?.path]);
  // What was open stays to be seen while the panel closes.
  const last = useRef<ReactNode>(null);
  if (!changes || !file) return last.current;
  const go = (step: number) => {
    const next = files[index + step];
    if (next) openChanges({ messageId: changes.messageId, path: next.path });
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    go(e.key === "ArrowUp" ? -1 : 1);
  };
  last.current = (
    <div className="flex h-full flex-col" data-testid="changes-panel" onKeyDown={onKeyDown}>
      <div className="flex shrink-0 items-center gap-2 border-b border-border py-1.5 pr-2.5 pl-4 text-sm">
        <h2 aria-live="polite" className="min-w-0 truncate font-medium text-fg" title={file.path}>{file.path}</h2>
        <ChangeFacts file={file} plain={false} />
        {files.length > 1 ? (
          <span className="flex shrink-0 items-center text-xs text-mutedfg tabular-nums">
            {t.fileOf.replace("{n}", String(index + 1)).replace("{total}", String(files.length))}
            <IconButton label={t.previousFile} aria-disabled={index === 0} aria-keyshortcuts="Alt+ArrowUp" onClick={() => go(-1)}><ArrowUp /></IconButton>
            <IconButton label={t.nextFile} aria-disabled={index === files.length - 1} aria-keyshortcuts="Alt+ArrowDown" onClick={() => go(1)}><ArrowDown /></IconButton>
          </span>
        ) : null}
      </div>
      <div ref={text} tabIndex={0} role="group" aria-label={file.path} className={cn(focusRing, "thin-scroll min-h-0 flex-1 overflow-auto")}>
        {file.edits.length > 0 ? file.edits.map((edit, i) => <DiffView key={i} item={edit} />) : <p className="p-4 text-sm text-mutedfg">{t.diffNoText}</p>}
      </div>
    </div>
  );
  return last.current;
}
