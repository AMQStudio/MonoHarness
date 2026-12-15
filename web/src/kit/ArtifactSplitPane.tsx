import { AnimatePresence, motion } from "motion/react";
import { Bookmark, Check, Copy, Download, FileText, FolderOpen, GripVertical, Pencil, Plus, Trash2, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DICTS } from "../i18n";
import type { Artifact } from "../api/types";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { useStore } from "../store";
import { InlineDiagram } from "./InlineDiagram";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Textarea } from "./ui/textarea";
import { cn, focusRing, MAX_ATTACHMENT_BYTES, sortArtifactsPinnedFirst } from "@/lib/utils";
import { GOLDEN } from "./tokens";

const SUPPORTED_ARTIFACT_EXTS = new Set([
  "md", "markdown", "txt", "html", "htm", "svg", "json", "yaml", "yml",
  "toml", "csv", "xml", "js", "jsx", "ts", "tsx", "py", "rs", "sh", "css", "sql", "go",
]);

function isSupportedArtifactFile(file: File): boolean {
  if (file.type.startsWith("text/") || file.type === "application/json" || file.type === "image/svg+xml") {
    return true;
  }
  const ext = file.name.split(".").pop()?.toLowerCase() ?? "";
  return SUPPORTED_ARTIFACT_EXTS.has(ext);
}

function setArtifactDragData(e: React.DragEvent, a: Pick<Artifact, "id" | "title" | "kind">) {
  e.dataTransfer.setData("application/x-mono-artifact", JSON.stringify({ id: a.id, title: a.title, kind: a.kind }));
  e.dataTransfer.setData("text/plain", a.id);
  e.dataTransfer.effectAllowed = "copyMove";
}

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

function extForKind(kind: string): string {
  switch (kind) {
    case "html": return "html";
    case "markdown": case "doc": return "md";
    case "svg": return "svg";
    case "code": return "txt";
    default: return "txt";
  }
}

function isHtmlKind(kind: string, content: string): boolean {
  return kind === "html" || kind === "svg" || /^\s*<!doctype html|^\s*<html[\s>]/i.test(content) || /^\s*<svg[\s>]/i.test(content);
}

/**
 * Claude-style artifact split pane. Live HTML/SVG preview is sandboxed
 * (opaque origin: allow-scripts only, no-referrer) so artifact code can
 * never reach the parent session/cookies. Always opens when `artifactOpen`
 * is true — showing the saved artifacts library or a friendly empty state
 * with "+ New scratch artifact" when none is selected.
 */
export function ArtifactSplitPane() {
  const t = useT();
  const api = useMonoApi();
  const artifact = useStore((s) => s.selectedArtifact);
  const artifacts = useStore((s) => s.artifacts);
  const open = useStore((s) => s.artifactOpen && s.workspaceArtifactsEnabled !== false);
  const setOpen = useStore((s) => s.setArtifactOpen);
  const openArtifact = useStore((s) => s.openArtifact);
  const loadArtifacts = useStore((s) => s.loadArtifacts);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const pinArtifact = useStore((s) => s.pinArtifact);
  const renameArtifact = useStore((s) => s.renameArtifact);
  const deleteArtifact = useStore((s) => s.deleteArtifact);
  const toast = useStore((s) => s.toast);
  const { isCopied, copyToClipboard } = useCopyToClipboard();

  const [viewingVersion, setViewingVersion] = useState<number | null>(null);
  const [tab, setTab] = useState<"preview" | "code">("preview");
  const [width, setWidth] = useState<number>(GOLDEN.artifactPanePx);
  const [reviseText, setReviseText] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const dragRef = useRef<{ startX: number; startW: number } | null>(null);

  const [loading, setLoading] = useState(false);
  const [dragActive, setDragActive] = useState(false);

  function onLibraryDragOver(e: React.DragEvent) {
    const types = Array.from(e.dataTransfer?.types ?? []);
    if (types.includes("application/x-mono-artifact")) return;
    if (!types.includes("Files") && (e.dataTransfer?.files?.length ?? 0) === 0) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    setDragActive(true);
  }

  function onLibraryDragLeave(e: React.DragEvent) {
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    setDragActive(false);
  }

  async function onLibraryDrop(e: React.DragEvent) {
    const types = Array.from(e.dataTransfer?.types ?? []);
    if (types.includes("application/x-mono-artifact")) {
      setDragActive(false);
      return;
    }
    const droppedFiles = Array.from(e.dataTransfer?.files ?? []);
    e.preventDefault();
    e.stopPropagation();
    setDragActive(false);
    for (const file of droppedFiles) {
      if (file.size > MAX_ATTACHMENT_BYTES) {
        toast("err", t.fileTooLarge);
        continue;
      }
      if (!isSupportedArtifactFile(file)) {
        toast("err", t.unsupportedArtifactFile);
        continue;
      }
      const text = await file.text().catch(() => "");
      if (!text.trim()) {
        toast("err", t.unsupportedArtifactFile);
        continue;
      }
      const ext = file.name.split(".").pop()?.toLowerCase() ?? "";
      const kind =
        ext === "html" || ext === "htm" ? "html"
        : ext === "md" || ext === "markdown" ? "markdown"
        : ext === "svg" ? "svg"
        : ext === "txt" ? "doc"
        : "code";
      await createArtifactFromCode(text, kind, file.name, { open: true, origin: "manual" });
    }
  }
  useEffect(() => {
    if (open) {
      setLoading(true);
      void loadArtifacts().finally(() => setLoading(false));
    }
  }, [open, loadArtifacts]);

  const sortedArtifacts = useMemo(() => sortArtifactsPinnedFirst(artifacts), [artifacts]);
  const pinnedArtifacts = useMemo(() => sortedArtifacts.filter((a) => a.pinned), [sortedArtifacts]);
  const autoArtifacts = useMemo(() => sortedArtifacts.filter((a) => !a.pinned), [sortedArtifacts]);

  const versions = useMemo(
    () => artifact?.versions?.length ? artifact.versions : artifact ? [{ version: artifact.current_version, content: artifact.content }] : [],
    [artifact],
  );
  const activeVersion = viewingVersion ?? artifact?.current_version ?? 1;
  const content =
    versions.find((v) => v.version === activeVersion)?.content ?? artifact?.content ?? "";
  const html = artifact ? isHtmlKind(artifact.kind, content) : false;
  const isMermaid = artifact?.kind === "mermaid";
  const isMarkdown = artifact?.kind === "markdown" || artifact?.kind === "doc";

  const artifactIdRef = useRef<string | null>(null);
  useEffect(() => {
    if (artifact && artifactIdRef.current !== artifact.id) {
      artifactIdRef.current = artifact.id;
      setViewingVersion(artifact.current_version);
      setTab(isHtmlKind(artifact.kind, artifact.content) || artifact.kind === "markdown" || artifact.kind === "doc" || artifact.kind === "mermaid" ? "preview" : "code");
      setReviseText("");
      setRenamingId(null);
    }
  }, [artifact]);

  function download() {
    if (!artifact) return;
    const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${artifact.title.replace(/[^\w-]+/g, "-") || "artifact"}.${extForKind(artifact.kind)}`;
    a.click();
    URL.revokeObjectURL(url);
  }

  async function saveRevision() {
    if (!artifact || !reviseText.trim()) return;
    try {
      const updated = await api.addArtifactVersion(artifact.id, reviseText);
      useStore.setState((s) => ({
        selectedArtifact: updated,
        artifacts: s.artifacts.map((a) => (a.id === updated.id ? updated : a)),
      }));
      setViewingVersion(updated.current_version);
      setReviseText("");
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  function onDragStart(e: React.PointerEvent) {
    dragRef.current = { startX: e.clientX, startW: width };
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
  }
  function onDragMove(e: React.PointerEvent) {
    if (!dragRef.current) return;
    const delta = dragRef.current.startX - e.clientX;
    setWidth(Math.min(720, Math.max(300, dragRef.current.startW + delta)));
  }
  function onDragEnd() {
    dragRef.current = null;
  }

  return (
    <AnimatePresence initial={false}>
      {open ? (
        <motion.section
          aria-label={t.artifactTitle}
          initial={{ x: 24, opacity: 0 }} animate={{ x: 0, opacity: 1 }} exit={{ x: 24, opacity: 0 }}
          transition={{ duration: 0.36, ease: [0.22, 1, 0.36, 1] }}
          style={{ width }}
          className="fixed inset-y-0 right-0 z-40 flex w-full max-w-[100vw] flex-col border-l border-border bg-surface shadow-xl sm:static sm:max-w-none sm:shadow-none"
        >
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize artifact pane"
            onPointerDown={onDragStart}
            onPointerMove={onDragMove}
            onPointerUp={onDragEnd}
            className="absolute inset-y-0 -left-1 z-10 hidden w-2 cursor-col-resize touch-none sm:block hover:bg-silver/40"
          />

          {!artifact ? (
            <>
              <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3">
                <span className="flex items-center gap-2 text-sm font-semibold text-fg">
                  <FolderOpen className="size-4 text-fg2" aria-hidden="true" />
                  {t.savedArtifacts}
                </span>
                <div className="flex items-center gap-1">
                  {artifacts.length > 0 ? (
                    <Button
                      size="xs"
                      variant="outline"
                      onClick={() => void createArtifactFromCode(t.scratchArtifactContent, "markdown", t.scratchArtifactTitle)}
                    >
                      <Plus className="size-3" aria-hidden="true" />
                      {t.newScratchArtifact.replace(/^\+\s*/, "")}
                    </Button>
                  ) : null}
                  <Button variant="ghost" size="icon-sm" onClick={() => setOpen(false)} aria-label={t.close}>
                    <X className="size-4" />
                  </Button>
                </div>
              </div>
              <div
                data-testid="artifact-library-dropzone"
                className={cn(
                  "thin-scroll relative flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4 transition-colors",
                  dragActive && "bg-accent/5 ring-2 ring-inset ring-accent",
                )}
                onDragOver={onLibraryDragOver}
                onDragLeave={onLibraryDragLeave}
                onDrop={(e) => void onLibraryDrop(e)}
              >
                {dragActive ? (
                  <div className="rounded-xl border border-dashed border-accent bg-surface px-3 py-2 text-center text-xs font-medium text-fg">
                    {t.dropFileToArtifactHint}
                  </div>
                ) : null}
                {loading && artifacts.length === 0 ? (
                  <div className="space-y-2" aria-hidden="true">
                    {[0, 1, 2, 3].map((i) => (
                      <div key={i} className="mono-skeleton h-[52px] rounded-xl" />
                    ))}
                  </div>
                ) : sortedArtifacts.length > 0 ? (
                  <div className="space-y-4">
                    {[
                      ...(pinnedArtifacts.length > 0
                        ? [{ key: "pinned", label: t.pinnedSection, items: pinnedArtifacts }]
                        : []),
                      ...(autoArtifacts.length > 0
                        ? [{ key: "auto", label: pinnedArtifacts.length > 0 ? t.autoSavedSection : null, items: autoArtifacts }]
                        : []),
                    ].map((group) => (
                      <div key={group.key} className="space-y-2">
                        {group.label ? (
                          <p className="px-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">
                            {group.label}
                          </p>
                        ) : null}
                        <ul className="space-y-2">
                          {group.items.map((a) => (
                            <li key={a.id} className="group/art">
                              {renamingId === a.id ? (
                                <form
                                  className="flex items-center gap-1 rounded-xl border border-border bg-surface2/50 px-2.5 py-2"
                                  onSubmit={(e) => {
                                    e.preventDefault();
                                    void renameArtifact(a.id, renameDraft);
                                    setRenamingId(null);
                                  }}
                                >
                                  <Input
                                    autoFocus
                                    value={renameDraft}
                                    onChange={(e) => setRenameDraft(e.target.value)}
                                    className="h-7 flex-1 text-xs"
                                    aria-label={t.renameArtifact}
                                  />
                                  <Button type="submit" size="icon-sm" variant="ghost" aria-label={t.save}><Check className="size-3.5" /></Button>
                                  <Button type="button" size="icon-sm" variant="ghost" aria-label={t.cancel} onClick={() => setRenamingId(null)}><X className="size-3.5" /></Button>
                                </form>
                              ) : (
                                <div
                                  draggable
                                  onDragStart={(e) => setArtifactDragData(e, a)}
                                  data-testid={`artifact-row-${a.id}`}
                                  className={cn(
                                    "flex cursor-grab items-center gap-1.5 rounded-xl border px-3 py-2.5 transition-colors hover:border-borderstrong hover:bg-surface2 active:cursor-grabbing",
                                    a.pinned ? "border-borderstrong bg-surface2/80" : "border-border bg-surface2/40",
                                  )}
                                >
                                  <GripVertical className="size-3.5 shrink-0 text-mutedfg/70" aria-hidden="true" />
                                  <button
                                    type="button"
                                    onClick={() => openArtifact(a)}
                                    className={cn("flex min-w-0 flex-1 items-center gap-2.5 text-left", focusRing)}
                                  >
                                    <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />
                                    <span className="min-w-0 flex-1">
                                      <span className="flex items-center gap-1.5">
                                        <span className="truncate text-sm font-medium text-fg">{a.title}</span>
                                        <span className="shrink-0 rounded-full border border-border bg-surface px-1.5 py-px text-[10px] text-mutedfg">
                                          {a.pinned ? t.pinnedBadge : t.autoArchivedBadge}
                                        </span>
                                      </span>
                                      <span className="block text-[11px] text-mutedfg">{a.kind} · v{a.current_version}</span>
                                    </span>
                                  </button>
                                  <div className="flex shrink-0 items-center gap-0.5">
                                    <Button
                                      type="button"
                                      variant="ghost"
                                      size="icon-sm"
                                      aria-label={a.pinned ? t.unpinArtifact : t.pinArtifact}
                                      title={a.pinned ? t.unpinArtifact : t.pinArtifact}
                                      onClick={() => void pinArtifact(a.id, !a.pinned)}
                                    >
                                      <Bookmark className={cn("size-3.5", a.pinned ? "fill-current text-fg" : "text-mutedfg")} />
                                    </Button>
                                    <Button
                                      type="button"
                                      variant="ghost"
                                      size="icon-sm"
                                      aria-label={`${t.renameArtifact}: ${a.title}`}
                                      title={t.renameArtifact}
                                      onClick={() => { setRenamingId(a.id); setRenameDraft(a.title); }}
                                    >
                                      <Pencil className="size-3.5 text-mutedfg" />
                                    </Button>
                                    <Button
                                      type="button"
                                      variant="ghost"
                                      size="icon-sm"
                                      aria-label={`${t.deleteArtifact}: ${a.title}`}
                                      title={t.deleteArtifact}
                                      onClick={() => void deleteArtifact(a.id)}
                                    >
                                      <Trash2 className="size-3.5 text-mutedfg hover:text-err" />
                                    </Button>
                                  </div>
                                </div>
                              )}
                            </li>
                          ))}
                        </ul>
                      </div>
                    ))}
                  </div>
                ) : (
                  <div className="flex flex-1 flex-col items-center justify-center rounded-2xl border border-dashed border-borderstrong bg-surface2/40 p-6 text-center">
                    <FolderOpen className="size-7 text-mutedfg" aria-hidden="true" />
                    <p className="mt-3 max-w-xs text-sm leading-relaxed text-fg2">{t.artifactEmpty}</p>
                    <Button
                      size="sm"
                      className="mt-4"
                      onClick={() => void createArtifactFromCode(t.scratchArtifactContent, "markdown", t.scratchArtifactTitle)}
                    >
                      <Plus className="size-3.5" aria-hidden="true" />
                      {t.newScratchArtifact.replace(/^\+\s*/, "")}
                    </Button>
                  </div>
                )}
              </div>
            </>
          ) : (
            <>
              <div className="flex items-center gap-2 border-b border-border px-3 py-2">
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => useStore.setState({ selectedArtifact: null })}
                  aria-label={t.savedArtifacts}
                >
                  ←
                </Button>
                {renamingId === artifact.id ? (
                  <form
                    className="flex min-w-0 flex-1 items-center gap-1"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void renameArtifact(artifact.id, renameDraft);
                      setRenamingId(null);
                    }}
                  >
                    <Input
                      autoFocus
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      className="h-7 min-w-0 flex-1 text-xs"
                      aria-label={t.renameArtifact}
                    />
                    <Button type="submit" size="icon-sm" variant="ghost" aria-label={t.save}><Check className="size-3.5" /></Button>
                    <Button type="button" size="icon-sm" variant="ghost" aria-label={t.cancel} onClick={() => setRenamingId(null)}><X className="size-3.5" /></Button>
                  </form>
                ) : (
                  <span
                    draggable
                    onDragStart={(e) => setArtifactDragData(e, artifact)}
                    className="inline-flex min-w-0 flex-1 cursor-grab items-center gap-1.5 truncate text-sm font-semibold text-fg active:cursor-grabbing"
                    title={artifact.title}
                  >
                    <GripVertical className="size-3.5 shrink-0 text-mutedfg/70" aria-hidden="true" />
                    <span className="truncate">{artifact.title}</span>
                  </span>
                )}
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={artifact.pinned ? t.unpinArtifact : t.pinArtifact}
                  title={artifact.pinned ? t.unpinArtifact : t.pinArtifact}
                  onClick={() => void pinArtifact(artifact.id, !artifact.pinned)}
                >
                  <Bookmark className={cn("size-3.5", artifact.pinned ? "fill-current text-fg" : "text-mutedfg")} />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`${t.renameArtifact}: ${artifact.title}`}
                  title={t.renameArtifact}
                  onClick={() => { setRenamingId(artifact.id); setRenameDraft(artifact.title); }}
                >
                  <Pencil className="size-3.5 text-mutedfg" />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`${t.deleteArtifact}: ${artifact.title}`}
                  title={t.deleteArtifact}
                  onClick={() => void deleteArtifact(artifact.id)}
                >
                  <Trash2 className="size-3.5 text-mutedfg hover:text-err" />
                </Button>
                <select
                  aria-label={t.version}
                  value={activeVersion}
                  onChange={(e) => setViewingVersion(Number(e.target.value))}
                  className="h-7 rounded-md border border-border bg-surface px-1.5 text-xs text-fg outline-none"
                >
                  {versions.map((v) => (
                    <option key={v.version} value={v.version}>v{v.version}</option>
                  ))}
                </select>
              </div>

              <div className="flex items-center gap-1.5 border-b border-border px-3 py-2">
                <div className="flex rounded-lg border border-border bg-surface2 p-0.5" role="tablist" aria-label={t.preview}>
                  {(["preview", "code"] as const).map((mode) => (
                    <button
                      key={mode}
                      type="button"
                      role="tab"
                      aria-selected={tab === mode}
                      onClick={() => setTab(mode)}
                      className={cn(
                        "rounded-md px-2.5 py-1 text-xs font-medium transition-colors",
                        focusRing,
                        tab === mode ? "bg-surface text-fg shadow-sm" : "text-mutedfg hover:text-fg",
                      )}
                    >
                      {mode === "preview" ? t.preview : t.code}
                    </button>
                  ))}
                </div>
                <div className="ml-auto flex items-center gap-1">
                  <Button variant="ghost" size="sm" onClick={() => copyToClipboard(content)} aria-label={t.copy}>
                    {isCopied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                    <span className="hidden sm:inline">{isCopied ? t.copied : t.copy}</span>
                  </Button>
                  <Button variant="ghost" size="sm" onClick={download} aria-label={t.download}>
                    <Download className="size-3.5" />
                    <span className="hidden sm:inline">{t.download}</span>
                  </Button>
                  <Button variant="ghost" size="icon-sm" onClick={() => setOpen(false)} aria-label={t.close}>
                    <X className="size-4" />
                  </Button>
                </div>
              </div>

              <div className="thin-scroll min-h-0 flex-1 overflow-y-auto">
                {tab === "code" ? (
                  <pre className="p-4 font-mono text-[13px] leading-relaxed text-fg whitespace-pre-wrap break-words">{content}</pre>
                ) : html ? (
                  <iframe
                    title={artifact.title}
                    sandbox="allow-scripts"
                    referrerPolicy="no-referrer"
                    srcDoc={content}
                    className="h-full min-h-[50vh] w-full bg-white"
                  />
                ) : isMermaid ? (
                  <div className="p-4">
                    <InlineDiagram kind="mermaid" code={content} compactHeader />
                  </div>
                ) : isMarkdown ? (
                  <div className="md artifact-md mx-auto w-full max-w-[720px] px-5 py-4">
                    <ReactMarkdown remarkPlugins={[remarkGfm]}>{content}</ReactMarkdown>
                  </div>
                ) : (
                  <pre className="p-4 font-mono text-[13px] leading-relaxed text-fg whitespace-pre-wrap break-words">{content}</pre>
                )}
              </div>

              <div className="border-t border-border p-3">
                <Textarea
                  value={reviseText}
                  onChange={(e) => setReviseText(e.target.value)}
                  rows={2}
                  placeholder={t.revise}
                  aria-label={t.revise}
                  className="mb-2 min-h-0"
                />
                <div className="flex justify-end">
                  <Button size="sm" disabled={!reviseText.trim()} onClick={() => void saveRevision()}>{t.revise}</Button>
                </div>
              </div>
            </>
          )}
        </motion.section>
      ) : null}
    </AnimatePresence>
  );
}
