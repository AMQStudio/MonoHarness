import { AnimatePresence, motion } from "motion/react";
import {
  Bookmark, Check, Copy, Download, FileCode2, FileText, FolderOpen,
  GripVertical, Layers, LayoutGrid, List, MessageSquarePlus, Monitor, Pencil, Plus, Save, Search, Trash2, Upload, X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { DICTS } from "../i18n";
import type { Artifact, ArtifactBundleFile } from "../api/types";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { UniversalFilePreview } from "./UniversalFilePreview";
import { WorkspaceFilesPanel } from "./WorkspaceFilesPanel";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Textarea } from "./ui/textarea";
import { cn, focusRing, MAX_ATTACHMENT_BYTES, sortArtifactsPinnedFirst } from "../lib/utils";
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

function normalizeBundleRelPath(raw: string): string {
  return raw.replace(/^\.?\//, "").replace(/^\/+/, "");
}

/**
 * Inlines bundled relative CSS and JS files into a project HTML entry document
 * so multi-file web apps / 3D games execute inside `sandbox="allow-scripts"`.
 */
export function buildProjectSrcDoc(entryHtml: string, files: readonly ArtifactBundleFile[]): string {
  if (!files.length) return entryHtml;
  const byPath = new Map<string, ArtifactBundleFile>();
  for (const f of files) {
    byPath.set(normalizeBundleRelPath(f.path), f);
  }
  let html = entryHtml.replace(
    /<link\b[^>]*rel=["']stylesheet["'][^>]*href=["']([^"']+)["'][^>]*>/gi,
    (full, href: string) => {
      const target = byPath.get(normalizeBundleRelPath(href));
      if (!target || target.encoding === "base64") return full;
      return `<style data-bundle-path="${target.path}">\n${target.content}\n</style>`;
    },
  );
  html = html.replace(
    /<script\b([^>]*)src=["']([^"']+)["']([^>]*)>\s*<\/script>/gi,
    (full, before: string, src: string, after: string) => {
      const target = byPath.get(normalizeBundleRelPath(src));
      if (!target || target.encoding === "base64") return full;
      const attrs = `${before} ${after}`.trim();
      return `<script ${attrs} data-bundle-path="${target.path}">\n${target.content}\n</script>`;
    },
  );
  return html;
}

type SpaceFilter = "all" | "docs" | "slides" | "sheets" | "images" | "html3d" | "media";

function matchesSpaceFilter(a: Pick<Artifact, "kind" | "title" | "bundle_kind">, filter: SpaceFilter): boolean {
  if (filter === "all") return true;
  const k = (a.kind || "").toLowerCase();
  const title = (a.title || "").toLowerCase();
  switch (filter) {
    case "docs":
      return k === "markdown" || k === "doc" || k === "pdf" || title.endsWith(".md") || title.endsWith(".pdf") || title.endsWith(".docx") || title.endsWith(".txt");
    case "slides":
      return k === "slides" || title.endsWith(".pptx") || title.endsWith(".key");
    case "sheets":
      return k === "sheet" || k === "csv" || k === "xlsx" || title.endsWith(".csv") || title.endsWith(".xlsx");
    case "images":
      return k === "image" || k === "svg" || /\.(png|jpe?g|webp|gif|svg)$/i.test(title);
    case "html3d":
      return k === "html" || k === "mermaid" || k === "project" || a.bundle_kind === "project" || /\.(html?|glb|gltf|obj|stl)$/i.test(title);
    case "media":
      return k === "video" || k === "audio" || /\.(mp4|webm|mov|mp3|wav|ogg)$/i.test(title);
  }
}

/**
 * Unified Workspace split pane with Artifacts (single + multi-file project
 * bundles) and interactive Files tabs. Live HTML/SVG preview is sandboxed
 * (opaque origin: allow-scripts only, no-referrer) so artifact code can
 * never reach the parent session/cookies.
 */
export function ArtifactSplitPane() {
  const t = useT();
  const api = useMonoApi();
  const artifact = useStore((s) => s.selectedArtifact);
  const previewWorkspaceFile = useStore((s) => s.previewWorkspaceFile);
  const artifacts = useStore((s) => s.artifacts);
  const plugins = useStore((s) => s.plugins);
  const open = useStore((s) =>
    s.artifactOpen &&
    (s.workspaceArtifactsEnabled !== false || Boolean(s.selectedArtifact?.id.startsWith("ephemeral-"))),
  );
  const isEphemeral = Boolean(artifact?.id.startsWith("ephemeral-"));
  const setOpen = useStore((s) => s.setArtifactOpen);
  const openArtifact = useStore((s) => s.openArtifact);
  const loadArtifacts = useStore((s) => s.loadArtifacts);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const pinArtifact = useStore((s) => s.pinArtifact);
  const renameArtifact = useStore((s) => s.renameArtifact);
  const updateArtifact = useStore((s) => s.updateArtifact);
  const promoteArtifactSaved = useStore((s) => s.promoteArtifactSaved);
  const deleteArtifact = useStore((s) => s.deleteArtifact);
  const toast = useStore((s) => s.toast);
  const { isCopied, copyToClipboard } = useCopyToClipboard();

  const [workspaceTab, setWorkspaceTab] = useState<"artifacts" | "files">("artifacts");
  const [spaceFilter, setSpaceFilter] = useState<SpaceFilter>("all");
  const [spaceQuery, setSpaceQuery] = useState("");
  const [spaceView, setSpaceView] = useState<"list" | "grid">("list");
  const [viewingVersion, setViewingVersion] = useState<number | null>(null);
  const [tab, setTab] = useState<"preview" | "code">("preview");
  const [selectedBundlePath, setSelectedBundlePath] = useState<string | null>(null);
  const [hydratedProjectFiles, setHydratedProjectFiles] = useState<Record<string, ArtifactBundleFile[]>>({});
  const [width, setWidth] = useState<number>(() => {
    try {
      const saved = Number.parseInt(localStorage.getItem("mono_right_panel_width") ?? "", 10);
      if (Number.isFinite(saved) && saved >= 320) return saved;
    } catch { /* noop */ }
    return GOLDEN.artifactPanePx;
  });
  const [isDragging, setIsDragging] = useState(false);
  const [reviseText, setReviseText] = useState("");
  const [editingContent, setEditingContent] = useState(false);
  const [contentDraft, setContentDraft] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const dragRef = useRef<{ startX: number; startW: number } | null>(null);
  const replaceInputRef = useRef<HTMLInputElement | null>(null);

  const [loading, setLoading] = useState(false);
  const [dragActive, setDragActive] = useState(false);

  const workspacePluginId = useMemo(
    () => plugins.find((p) => /^(plugin-|mono-)?workspace$/.test(p.id))?.id ?? "workspace",
    [plugins],
  );
  const computerAvailable = useMemo(
    () => plugins.some((p) => p.enabled && /computer|browser|sim|ros2/i.test(p.id)),
    [plugins],
  );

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
    if (open && workspaceTab === "artifacts" && !artifact) {
      setLoading(true);
      void loadArtifacts().finally(() => setLoading(false));
    }
  }, [open, workspaceTab, artifact, loadArtifacts]);

  const addPendingArtifactRef = useStore((s) => s.addPendingArtifactRef);
  const sortedArtifacts = useMemo(() => sortArtifactsPinnedFirst(artifacts), [artifacts]);
  const filteredArtifacts = useMemo(() => {
    const q = spaceQuery.trim().toLowerCase();
    return sortedArtifacts.filter((a) => {
      if (!matchesSpaceFilter(a, spaceFilter)) return false;
      if (!q) return true;
      return `${a.title} ${a.kind}`.toLowerCase().includes(q);
    });
  }, [sortedArtifacts, spaceFilter, spaceQuery]);
  const savedArtifacts = useMemo(
    () => filteredArtifacts.filter((a) => a.origin === "saved" || a.origin === "manual" || Boolean(a.pinned)),
    [filteredArtifacts],
  );
  const autoArtifacts = useMemo(
    () => filteredArtifacts.filter((a) => a.origin !== "saved" && a.origin !== "manual" && !a.pinned),
    [filteredArtifacts],
  );

  const versions = useMemo(
    () => (artifact?.versions?.length ? artifact.versions : artifact ? [{ version: artifact.current_version, content: artifact.content }] : []),
    [artifact],
  );
  const activeVersion = viewingVersion ?? artifact?.current_version ?? 1;
  const activeVersionObj = versions.find((v) => v.version === activeVersion);

  const bundleFiles = useMemo(() => {
    if (!artifact) return [];
    const fromVersion = activeVersionObj?.files;
    if (fromVersion?.length) return fromVersion;
    if (artifact.files?.length && activeVersion === artifact.current_version) return artifact.files;
    return hydratedProjectFiles[`${artifact.id}:v${activeVersion}`] ?? [];
  }, [artifact, activeVersionObj, activeVersion, hydratedProjectFiles]);

  const isProject = Boolean(
    artifact && (artifact.bundle_kind === "project" || artifact.kind === "project" || bundleFiles.length > 0),
  );
  const entryFilePath =
    activeVersionObj?.entry_file ??
    artifact?.entry_file ??
    artifact?.preview?.entry_file ??
    bundleFiles.find((f) => /index\.html?$/i.test(f.path))?.path ??
    bundleFiles[0]?.path;

  const content = useMemo(() => {
    if (!artifact) return "";
    if (isProject && bundleFiles.length > 0) {
      const targetPath = selectedBundlePath ?? entryFilePath;
      const hit = bundleFiles.find((f) => f.path === targetPath) ?? bundleFiles[0];
      if (hit) return hit.content;
    }
    return activeVersionObj?.content ?? artifact.content ?? "";
  }, [artifact, isProject, bundleFiles, selectedBundlePath, entryFilePath, activeVersionObj]);

  const entryHtmlContent = useMemo(() => {
    if (!artifact) return "";
    if (isProject && bundleFiles.length > 0) {
      const entry = bundleFiles.find((f) => f.path === entryFilePath) ?? bundleFiles.find((f) => /\.html?$/i.test(f.path));
      if (entry) return buildProjectSrcDoc(entry.content, bundleFiles);
    }
    return activeVersionObj?.content ?? artifact.content ?? "";
  }, [artifact, isProject, bundleFiles, entryFilePath, activeVersionObj]);

  const html = artifact
    ? isHtmlKind(artifact.kind, entryHtmlContent) ||
      Boolean(artifact.preview?.preview_kind === "html" || (isProject && entryFilePath && /\.(html?|svg)$/i.test(entryFilePath)))
    : false;
  const isMermaid = artifact?.kind === "mermaid";
  const isMarkdown = artifact?.kind === "markdown" || artifact?.kind === "doc";
  const previewFilename = artifact
    ? (selectedBundlePath ?? `${artifact.title || "artifact"}.${extForKind(artifact.kind)}`)
    : "artifact.txt";
  const previewMime = html
    ? "text/html"
    : isMermaid
      ? "text/vnd.mermaid"
      : isMarkdown
        ? "text/markdown"
        : (artifact?.preview?.entry_mime ?? "text/plain");

  const artifactIdRef = useRef<string | null>(null);
  useEffect(() => {
    if (previewWorkspaceFile) {
      setWorkspaceTab("files");
    }
  }, [previewWorkspaceFile]);
  useEffect(() => {
    if (artifact) {
      setWorkspaceTab("artifacts");
    }
    if (artifact && artifactIdRef.current !== artifact.id) {
      artifactIdRef.current = artifact.id;
      setViewingVersion(artifact.current_version);
      setSelectedBundlePath(artifact.entry_file ?? artifact.files?.[0]?.path ?? null);
      const defaultPreview =
        isHtmlKind(artifact.kind, artifact.content) ||
        artifact.bundle_kind === "project" ||
        artifact.kind === "project" ||
        artifact.kind === "markdown" ||
        artifact.kind === "doc" ||
        artifact.kind === "mermaid";
      setTab(defaultPreview ? "preview" : "code");
      setReviseText("");
      setEditingContent(false);
      setContentDraft(artifact.content);
      setRenamingId(null);
    }
  }, [artifact]);

  useEffect(() => {
    if (!artifact || (artifact.bundle_kind !== "project" && artifact.kind !== "project")) return;
    if (bundleFiles.length > 0) return;
    let alive = true;
    void api
      .getArtifactPreviewInfo(artifact.id, activeVersion, undefined, workspacePluginId)
      .then((info) => {
        if (!alive || !info.files?.length) return;
        setHydratedProjectFiles((prev) => ({
          ...prev,
          [`${artifact.id}:v${activeVersion}`]: info.files!,
        }));
        if (!selectedBundlePath && info.entry_file) {
          setSelectedBundlePath(info.entry_file);
        }
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [artifact, activeVersion, bundleFiles.length, api, workspacePluginId, selectedBundlePath]);

  function download() {
    if (!artifact) return;
    const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    if (isProject && selectedBundlePath) {
      a.download = selectedBundlePath.split("/").pop() || "file.txt";
    } else {
      a.download = `${artifact.title.replace(/[^\w-]+/g, "-") || "artifact"}.${extForKind(artifact.kind)}`;
    }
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

  function clampPaneWidth(w: number): number {
    const maxW = typeof window !== "undefined" ? Math.max(320, Math.floor(window.innerWidth * 0.75)) : 760;
    return Math.min(maxW, Math.max(320, w));
  }
  function commitPaneWidth(w: number) {
    const next = clampPaneWidth(w);
    setWidth(next);
    try { localStorage.setItem("mono_right_panel_width", String(next)); } catch { /* noop */ }
  }
  function onDragStart(e: React.PointerEvent) {
    dragRef.current = { startX: e.clientX, startW: width };
    setIsDragging(true);
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
  }
  function onDragMove(e: React.PointerEvent) {
    if (!dragRef.current) return;
    const delta = dragRef.current.startX - e.clientX;
    setWidth(clampPaneWidth(dragRef.current.startW + delta));
  }
  function onDragEnd() {
    if (!dragRef.current) return;
    dragRef.current = null;
    setIsDragging(false);
    commitPaneWidth(width);
  }

  return (
    <AnimatePresence initial={false}>
      {open ? (
        <motion.section
          aria-label={t.workspaceTitle}
          initial={{ x: 24, opacity: 0 }} animate={{ x: 0, opacity: 1 }} exit={{ x: 24, opacity: 0 }}
          transition={{ duration: 0.36, ease: [0.22, 1, 0.36, 1] }}
          style={{ width }}
          className="fixed inset-y-0 right-0 z-40 flex w-full max-w-[100vw] flex-col border-l border-border bg-surface shadow-xl lg:static lg:max-w-[75vw] lg:shrink-0 lg:shadow-none"
        >
          <div
            role="separator"
            data-testid="artifact-panel-resizer"
            aria-orientation="vertical"
            aria-label="Resize workspace pane"
            aria-valuemin={320}
            aria-valuemax={clampPaneWidth(Number.MAX_SAFE_INTEGER)}
            aria-valuenow={width}
            tabIndex={0}
            onPointerDown={onDragStart}
            onPointerMove={onDragMove}
            onPointerUp={onDragEnd}
            onPointerCancel={onDragEnd}
            onDoubleClick={() => commitPaneWidth(GOLDEN.artifactPanePx)}
            onKeyDown={(e) => {
              if (e.key === "ArrowLeft") commitPaneWidth(width + 24);
              else if (e.key === "ArrowRight") commitPaneWidth(width - 24);
            }}
            className={cn("absolute inset-y-0 -left-1 z-10 hidden w-2 cursor-col-resize touch-none sm:block hover:bg-silver/40", focusRing)}
          />

          <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
            <span className="flex items-center gap-1.5 text-sm font-semibold text-fg">
              <FolderOpen className="size-4 text-fg2" aria-hidden="true" />
              {t.workspaceTitle}
            </span>
            <div className="ml-1 flex rounded-lg border border-border bg-surface2 p-0.5" role="tablist" aria-label={t.workspaceTitle}>
              <button
                type="button"
                role="tab"
                aria-selected={workspaceTab === "artifacts"}
                onClick={() => setWorkspaceTab("artifacts")}
                className={cn(
                  "rounded-md px-2.5 py-0.5 text-xs font-medium transition-colors",
                  focusRing,
                  workspaceTab === "artifacts" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
                )}
              >
                {t.workspaceTabArtifacts}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={workspaceTab === "files"}
                onClick={() => setWorkspaceTab("files")}
                className={cn(
                  "rounded-md px-2.5 py-0.5 text-xs font-medium transition-colors",
                  focusRing,
                  workspaceTab === "files" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
                )}
              >
                {t.workspaceTabFiles}
              </button>
            </div>
            {computerAvailable ? (
              <span className="inline-flex items-center gap-1 rounded-full border border-border bg-surface2 px-2 py-0.5 text-[10px] font-medium text-fg2">
                <Monitor className="size-3" aria-hidden="true" />
                {t.computerUse}
              </span>
            ) : null}
            <Button variant="ghost" size="icon-sm" className="ml-auto" onClick={() => setOpen(false)} aria-label={t.close}>
              <X className="size-4" />
            </Button>
          </div>

          {workspaceTab === "files" ? (
            <div className={cn("flex min-h-0 flex-1 flex-col", isDragging && "pointer-events-none")}>
              <WorkspaceFilesPanel workspacePluginId={workspacePluginId} />
            </div>
          ) : !artifact ? (
            <div className="flex min-h-0 flex-1 flex-col" data-testid="workspace-artifacts-pane">
              <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-2.5">
                <span className="text-xs font-semibold uppercase tracking-wide text-mutedfg">
                  {t.savedArtifacts}
                </span>
                <div className="flex items-center gap-1.5">
                  <Button
                    type="button"
                    size="icon-sm"
                    variant="ghost"
                    data-testid="space-view-toggle"
                    aria-label={spaceView === "grid" ? t.spaceViewList : t.spaceViewGrid}
                    title={spaceView === "grid" ? t.spaceViewList : t.spaceViewGrid}
                    aria-pressed={spaceView === "grid"}
                    onClick={() => setSpaceView((v) => (v === "list" ? "grid" : "list"))}
                  >
                    {spaceView === "grid" ? <List className="size-3.5" /> : <LayoutGrid className="size-3.5" />}
                  </Button>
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
                </div>
              </div>
              <div className="space-y-2 border-b border-border/70 px-3 py-2">
                <div className="relative">
                  <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-mutedfg" aria-hidden="true" />
                  <Input
                    value={spaceQuery}
                    onChange={(e) => setSpaceQuery(e.target.value)}
                    placeholder={t.spaceSearchPlaceholder}
                    aria-label={t.spaceSearchPlaceholder}
                    className="h-7 pl-8 text-xs"
                  />
                </div>
                <div className="no-scrollbar flex gap-1 overflow-x-auto" role="group" aria-label={t.savedArtifacts}>
                  {([
                    { id: "all", label: t.spaceFilterAll },
                    { id: "docs", label: t.spaceFilterDocs },
                    { id: "slides", label: t.spaceFilterSlides },
                    { id: "sheets", label: t.spaceFilterSheets },
                    { id: "images", label: t.spaceFilterImages },
                    { id: "html3d", label: t.spaceFilterHtml3d },
                    { id: "media", label: t.spaceFilterMedia },
                  ] as const).map((pill) => (
                    <button
                      key={pill.id}
                      type="button"
                      aria-pressed={spaceFilter === pill.id}
                      onClick={() => setSpaceFilter(pill.id)}
                      className={cn(
                        "shrink-0 rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors",
                        spaceFilter === pill.id
                          ? "border-accent bg-accent text-accentfg"
                          : "border-border bg-surface2/50 text-fg2 hover:text-fg",
                      )}
                    >
                      {pill.label}
                    </button>
                  ))}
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
                ) : filteredArtifacts.length > 0 ? (
                  <div className="space-y-4">
                    {[
                      ...(savedArtifacts.length > 0
                        ? [{ key: "saved", label: t.savedSection, items: savedArtifacts }]
                        : []),
                      ...(autoArtifacts.length > 0
                        ? [{ key: "auto", label: t.autoSection, items: autoArtifacts }]
                        : []),
                    ].map((group) => (
                      <div key={group.key} data-testid={`artifacts-section-${group.key}`} className="space-y-2">
                        {group.label ? (
                          <p className="px-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">
                            {group.label}
                          </p>
                        ) : null}
                        <ul
                          data-testid="artifact-collection"
                          className={cn(spaceView === "grid" ? "grid grid-cols-1 gap-2.5 sm:grid-cols-2" : "space-y-2")}
                        >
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
                                    "flex cursor-grab gap-1.5 rounded-xl border px-3 py-2.5 transition-colors hover:border-borderstrong hover:bg-surface2 active:cursor-grabbing",
                                    spaceView === "grid" ? "flex-col items-stretch justify-between" : "items-center",
                                    a.pinned ? "border-borderstrong bg-surface2/80" : "border-border bg-surface2/40",
                                  )}
                                >
                                  <div className="flex min-w-0 flex-1 items-center gap-1.5">
                                    <GripVertical className="size-3.5 shrink-0 text-mutedfg/70" aria-hidden="true" />
                                    <button
                                      type="button"
                                      onClick={() => openArtifact(a)}
                                      className={cn("flex min-w-0 flex-1 items-center gap-2.5 text-left", focusRing)}
                                    >
                                      {a.bundle_kind === "project" || a.kind === "project" ? (
                                        <Layers className="size-4 shrink-0 text-fg2" aria-hidden="true" />
                                      ) : (
                                        <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />
                                      )}
                                      <span className="min-w-0 flex-1">
                                        <span className="flex items-center gap-1.5">
                                          <span className="truncate text-sm font-medium text-fg">{a.title}</span>
                                          {a.bundle_kind === "project" || a.kind === "project" ? (
                                            <span className="shrink-0 rounded-full border border-accent/30 bg-accent/10 px-1.5 py-px text-[10px] font-medium text-fg">
                                              {t.projectBundleBadge}
                                            </span>
                                          ) : null}
                                          <span className="shrink-0 rounded-full border border-border bg-surface px-1.5 py-px text-[10px] text-mutedfg">
                                            {a.pinned ? t.pinnedBadge : t.autoArchivedBadge}
                                          </span>
                                        </span>
                                        <span className="block text-[11px] text-mutedfg">
                                          {a.kind} · v{a.current_version}
                                          {a.preview?.file_count ? ` · ${a.preview.file_count} files` : ""}
                                        </span>
                                      </span>
                                    </button>
                                  </div>
                                  <div className={cn("flex shrink-0 items-center gap-0.5", spaceView === "grid" && "justify-end border-t border-border/50 pt-1.5")}>
                                    {group.key === "auto" ? (
                                      <Button
                                        type="button"
                                        variant="ghost"
                                        size="icon-sm"
                                        data-testid="artifact-save-btn"
                                        aria-label={`${t.saveToSaved}: ${a.title}`}
                                        title={t.saveToSaved}
                                        onClick={() => void promoteArtifactSaved(a.id)}
                                      >
                                        <Save className="size-3.5 text-mutedfg hover:text-fg" />
                                      </Button>
                                    ) : null}
                                    <Button
                                      type="button"
                                      variant="ghost"
                                      size="icon-sm"
                                      data-testid="artifact-attach-to-chat"
                                      aria-label={`${t.attachToPrompt}: ${a.title}`}
                                      title={t.attachToPrompt}
                                      onClick={() => {
                                        addPendingArtifactRef({ id: a.id, title: a.title, kind: a.kind });
                                        toast("ok", t.attachToPrompt);
                                      }}
                                    >
                                      <MessageSquarePlus className="size-3.5 text-mutedfg hover:text-fg" />
                                    </Button>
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
                ) : sortedArtifacts.length > 0 ? (
                  <p className="py-8 text-center text-sm text-mutedfg">{t.noResults}</p>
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
            </div>
          ) : (
            <div className="flex min-h-0 flex-1 flex-col" data-testid="workspace-artifacts-pane">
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
                    {isProject ? (
                      <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] font-medium text-fg2">
                        {t.projectBundleBadge}
                      </span>
                    ) : null}
                    {isEphemeral ? (
                      <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] font-medium text-mutedfg">
                        {t.previewOnlyBadge}
                      </span>
                    ) : null}
                  </span>
                )}
                {!isEphemeral ? (
                  <>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  data-testid="artifact-attach-to-chat"
                  aria-label={`${t.attachToPrompt}: ${artifact.title}`}
                  title={t.attachToPrompt}
                  onClick={() => {
                    addPendingArtifactRef({ id: artifact.id, title: artifact.title, kind: artifact.kind });
                    toast("ok", t.attachToPrompt);
                  }}
                >
                  <MessageSquarePlus className="size-3.5 text-mutedfg hover:text-fg" />
                </Button>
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
                  className="h-7 rounded-md border border-border bg-surface px-1.5 text-xs text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {versions.map((v) => (
                    <option key={v.version} value={v.version}>v{v.version}</option>
                  ))}
                </select>
                  </>
                ) : null}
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
                  {!isEphemeral ? (
                    <>
                      <input
                        ref={replaceInputRef}
                        type="file"
                        className="hidden"
                        aria-label={t.replaceFile}
                        onChange={(e) => {
                          const file = e.target.files?.[0];
                          e.target.value = "";
                          if (!file) return;
                          void file.text().then((txt) => {
                            if (txt) return updateArtifact(artifact.id, { content: txt, title: file.name, origin: "saved" });
                            return null;
                          });
                        }}
                      />
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        data-testid="artifact-edit-btn"
                        aria-label={t.editArtifact}
                        onClick={() => {
                          setContentDraft(content);
                          setEditingContent((v) => !v);
                        }}
                      >
                        <Pencil className="size-3.5" />
                        <span className="hidden sm:inline">{t.editArtifact}</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        data-testid="artifact-replace-btn"
                        aria-label={t.replaceFile}
                        onClick={() => replaceInputRef.current?.click()}
                      >
                        <Upload className="size-3.5" />
                        <span className="hidden sm:inline">{t.replaceFile}</span>
                      </Button>
                    </>
                  ) : null}
                  <Button variant="ghost" size="sm" onClick={() => copyToClipboard(content)} aria-label={t.copy}>
                    {isCopied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                    <span className="hidden sm:inline">{isCopied ? t.copied : t.copy}</span>
                  </Button>
                  <Button variant="ghost" size="sm" onClick={download} aria-label={t.download}>
                    <Download className="size-3.5" />
                    <span className="hidden sm:inline">{t.download}</span>
                  </Button>
                </div>
              </div>

              {isProject && bundleFiles.length > 0 ? (
                <div
                  className="flex items-center gap-1.5 overflow-x-auto border-b border-border bg-surface2/40 px-3 py-1.5"
                  data-testid="project-file-tree"
                  aria-label={t.bundleFilesTitle}
                >
                  {bundleFiles.map((f) => {
                    const isActive = (selectedBundlePath ?? entryFilePath) === f.path;
                    const isEntry = f.path === entryFilePath;
                    return (
                      <button
                        key={f.path}
                        type="button"
                        onClick={() => {
                          setSelectedBundlePath(f.path);
                          setTab("code");
                        }}
                        className={cn(
                          "inline-flex shrink-0 items-center gap-1 rounded-md border px-2 py-1 font-mono text-[11px] transition-colors",
                          isActive
                            ? "border-accent bg-surface font-semibold text-fg"
                            : "border-border bg-surface2/60 text-fg2 hover:bg-surface",
                        )}
                      >
                        <FileCode2 className="size-3 text-mutedfg" aria-hidden="true" />
                        <span>{f.path}</span>
                        {isEntry ? (
                          <span className="rounded bg-surface2 px-1 text-[9px] font-sans text-mutedfg">
                            {t.entryFileLabel}
                          </span>
                        ) : null}
                      </button>
                    );
                  })}
                </div>
              ) : null}

              <div data-testid="artifact-preview-container" className={cn("thin-scroll min-h-0 flex-1 overflow-y-auto", isDragging && "pointer-events-none")}>
                {editingContent ? (
                  <div className="space-y-3 p-4" data-testid="artifact-inline-editor">
                    <Textarea
                      value={contentDraft}
                      onChange={(e) => setContentDraft(e.target.value)}
                      rows={16}
                      aria-label={t.editArtifact}
                      className="font-mono text-xs"
                    />
                    <div className="flex justify-end gap-2">
                      <Button type="button" size="sm" variant="outline" onClick={() => setEditingContent(false)}>{t.cancel}</Button>
                      <Button
                        type="button"
                        size="sm"
                        onClick={() => {
                          void updateArtifact(artifact.id, { content: contentDraft, origin: "saved" }).then((ok) => {
                            if (ok) setEditingContent(false);
                          });
                        }}
                      >
                        {t.save}
                      </Button>
                    </div>
                  </div>
                ) : (
                  <UniversalFilePreview
                    name={previewFilename}
                    mime={previewMime}
                    textContent={html ? entryHtmlContent : content}
                    forceCode={tab === "code"}
                    htmlTestId="artifact-html-iframe"
                    onDownload={download}
                  />
                )}
              </div>

              {!isEphemeral ? (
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
              ) : null}
            </div>
          )}
        </motion.section>
      ) : null}
    </AnimatePresence>
  );
}
