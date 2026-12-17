import {
  Check, ChevronRight, Download, Eye, FileText, Folder, FolderOpen, FolderPlus,
  Loader2, MessageSquarePlus, Pencil, RefreshCw, Trash2, Upload, X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { isMockApi } from "../api/client";
import type { WorkspaceFileEntry } from "../api/types";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { UniversalFilePreview, base64ToUint8Array, classifyPreviewKind } from "./UniversalFilePreview";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { cn, focusRing, formatBytes, MAX_ATTACHMENT_BYTES, trimSlashes } from "../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

async function fileToBase64(file: File): Promise<string> {
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

interface PreviewFileState {
  path: string;
  name: string;
  mime: string;
  sizeBytes?: number;
  contentBase64?: string;
  streamUrl?: string;
  downloadUrl?: string;
}

const WORKSPACE_LIST_TIMEOUT_MS = 15_000;

export function WorkspaceFilesPanel({ workspacePluginId }: { workspacePluginId: string }) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const workspaceMutationSeq = useStore((s) => s.workspaceMutationSeq);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const previewWorkspaceFile = useStore((s) => s.previewWorkspaceFile);
  const clearWorkspaceFilePreview = useStore((s) => s.clearWorkspaceFilePreview);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const addPendingArtifactRef = useStore((s) => s.addPendingArtifactRef);
  const setSettings = useStore((s) => s.setSettings);
  const toast = useStore((s) => s.toast);

  const [currentDir, setCurrentDir] = useState("");
  const [entries, setEntries] = useState<WorkspaceFileEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [folderDraft, setFolderDraft] = useState("");
  const [renamingPath, setRenamingPath] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [dragActive, setDragActive] = useState(false);
  const [previewFile, setPreviewFile] = useState<PreviewFileState | null>(null);
  const [previewCodeMode, setPreviewCodeMode] = useState(false);
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const uploadInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);
  const loadSeqRef = useRef(0);
  const previewSeqRef = useRef(0);

  useEffect(() => {
    setCurrentDir("");
    setPreviewFile(null);
    setRenamingPath(null);
    setCreatingFolder(false);
    setFolderDraft("");
  }, [activeSoulId]);

  const loadDir = useCallback(
    async (dirPath: string) => {
      const seq = ++loadSeqRef.current;
      setLoading(true);
      setLoadError(null);
      setUnavailable(false);
      let timeoutId: ReturnType<typeof setTimeout> | undefined;
      try {
        const timeoutPromise = new Promise<never>((_, reject) => {
          timeoutId = setTimeout(() => reject(new Error(t.errorTimedOut)), WORKSPACE_LIST_TIMEOUT_MS);
        });
        const res = await Promise.race([
          api.workspaceListDir(dirPath, activeSoulId ?? undefined, workspacePluginId),
          timeoutPromise,
        ]);
        if (seq !== loadSeqRef.current) return;
        setEntries(res.entries);
        const normPath = trimSlashes(res.path || "");
        if (normPath !== trimSlashes(dirPath)) {
          setCurrentDir(normPath);
        }
      } catch (e) {
        if (seq !== loadSeqRef.current) return;
        const msg = e instanceof Error ? e.message : String(e);
        if (/unavailable|not_found|not_routed|404|503/i.test(msg)) {
          setUnavailable(true);
          setEntries([]);
        } else {
          setLoadError(msg);
          toast("err", msg);
        }
      } finally {
        if (timeoutId !== undefined) clearTimeout(timeoutId);
        if (seq === loadSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [api, activeSoulId, workspacePluginId, toast, t.errorTimedOut],
  );

  useEffect(() => {
    void loadDir(currentDir);
  }, [loadDir, currentDir, workspaceMutationSeq]);

  async function uploadFiles(files: FileList | File[] | null) {
    if (!files) return;
    const list = Array.from(files);
    if (list.length === 0) return;
    let uploadedCount = 0;
    for (const file of list) {
      if (file.size > MAX_ATTACHMENT_BYTES) {
        toast("err", t.fileTooLarge);
        continue;
      }
      try {
        const b64 = await fileToBase64(file);
        const dest = currentDir ? `${currentDir}/${file.name}` : file.name;
        await api.workspaceWriteBinary(dest, b64, activeSoulId ?? undefined, workspacePluginId);
        uploadedCount += 1;
      } catch (e) {
        toast("err", e instanceof Error ? e.message : t.uploadFailed);
      }
    }
    if (uploadedCount > 0) {
      toast("ok", t.saved);
      await loadDir(currentDir);
    }
  }

  async function handleCreateFolder() {
    const clean = trimSlashes(folderDraft.trim());
    if (!clean) return;
    try {
      const dest = currentDir ? `${currentDir}/${clean}` : clean;
      await api.workspaceMkdir(dest, activeSoulId ?? undefined, workspacePluginId);
      setFolderDraft("");
      setCreatingFolder(false);
      await loadDir(currentDir);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  async function handleRename(oldPath: string) {
    const nextName = renameDraft.trim();
    if (!nextName || nextName === "." || nextName === ".." || nextName.includes("/") || nextName.includes("\\")) {
      return;
    }
    const parent = oldPath.includes("/") ? oldPath.slice(0, oldPath.lastIndexOf("/")) : "";
    const toPath = parent ? `${parent}/${nextName}` : nextName;
    if (toPath === oldPath) {
      setRenamingPath(null);
      return;
    }
    setBusyPath(oldPath);
    try {
      await api.workspaceRename(oldPath, toPath, false, activeSoulId ?? undefined, workspacePluginId);
      setRenamingPath(null);
      if (previewFile?.path === oldPath) setPreviewFile(null);
      await loadDir(currentDir);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyPath((cur) => (cur === oldPath ? null : cur));
    }
  }

  async function handleDelete(entry: WorkspaceFileEntry) {
    if (busyPath === entry.path) return;
    setBusyPath(entry.path);
    try {
      await api.workspaceDelete(entry.path, true, activeSoulId ?? undefined, workspacePluginId);
      if (previewFile?.path === entry.path) setPreviewFile(null);
      await loadDir(currentDir);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyPath((cur) => (cur === entry.path ? null : cur));
    }
  }

  async function handleDownload(entry: WorkspaceFileEntry) {
    if (busyPath === entry.path) return;
    if (!isMockApi() && typeof api.workspaceFileUrl === "function") {
      const a = document.createElement("a");
      a.href = api.workspaceFileUrl(entry.path, {
        soulId: activeSoulId ?? undefined,
        pluginId: workspacePluginId,
        download: true,
      });
      a.download = entry.name;
      a.click();
      return;
    }
    setBusyPath(entry.path);
    try {
      const data = await api.workspaceReadBinary(entry.path, activeSoulId ?? undefined, workspacePluginId);
      const bytes = base64ToUint8Array(data.content_base64);
      const blob = new Blob([bytes], { type: data.mime || "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = entry.name;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyPath((cur) => (cur === entry.path ? null : cur));
    }
  }

  const handlePreview = useCallback(async (entry: WorkspaceFileEntry) => {
    if (busyPath === entry.path) return;
    const seq = ++previewSeqRef.current;
    setPreviewCodeMode(false);
    const kind = classifyPreviewKind(entry.name, entry.mime);
    const canStream = !isMockApi() && typeof api.workspaceFileUrl === "function";
    const streamUrl = canStream
      ? api.workspaceFileUrl(entry.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId })
      : undefined;
    const downloadUrl = canStream
      ? api.workspaceFileUrl(entry.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId, download: true })
      : undefined;

    if (canStream && streamUrl && (kind === "video" || kind === "audio" || kind === "pdf")) {
      setPreviewFile({
        path: entry.path,
        name: entry.name,
        mime: entry.mime || "application/octet-stream",
        sizeBytes: entry.size_bytes,
        streamUrl,
        downloadUrl,
      });
      return;
    }

    setBusyPath(entry.path);
    try {
      const data = await api.workspaceReadBinary(entry.path, activeSoulId ?? undefined, workspacePluginId);
      if (seq !== previewSeqRef.current) return;
      setPreviewFile({
        path: entry.path,
        name: entry.name,
        mime: data.mime || entry.mime || "application/octet-stream",
        sizeBytes: data.size_bytes || entry.size_bytes,
        contentBase64: data.content_base64,
        downloadUrl,
      });
    } catch (e) {
      if (seq !== previewSeqRef.current) return;
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyPath((cur) => (cur === entry.path ? null : cur));
    }
  }, [activeSoulId, api, busyPath, t.errorGeneric, toast, workspacePluginId]);

  useEffect(() => {
    if (!previewWorkspaceFile) return;
    const fileName = previewWorkspaceFile.name || previewWorkspaceFile.path.split("/").pop() || previewWorkspaceFile.path;
    void handlePreview({
      name: fileName,
      path: previewWorkspaceFile.path,
      kind: "file",
      mime: previewWorkspaceFile.mime,
    });
  }, [previewWorkspaceFile]);

  if (unavailable) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center p-6 text-center" data-testid="workspace-files-unavailable">
        <Folder className="size-8 text-mutedfg" aria-hidden="true" />
        <p className="mt-3 max-w-xs text-sm text-fg2">
          {isManagedMode ? t.workspaceConnectorDisconnected : t.workspacePluginDisconnected}
        </p>
        <Button size="sm" variant="outline" className="mt-4" onClick={() => setSettings(true, "global", "plugins")}>
          {isManagedMode ? t.openConnectors : t.openPluginSettings}
        </Button>
      </div>
    );
  }

  const breadcrumbs = currentDir ? currentDir.split("/").filter(Boolean) : [];

  if (previewFile) {
    const kind = classifyPreviewKind(previewFile.name, previewFile.mime);
    const hasCodeToggle =
      kind === "html" || kind === "svg" || kind === "mermaid" || kind === "markdown" || kind === "csv" || kind === "json";

    return (
      <div className="flex min-h-0 flex-1 flex-col" data-testid="workspace-file-preview">
        <div className="flex items-center gap-2 border-b border-border px-3 py-2">
          <Button
            variant="ghost"
            size="xs"
            onClick={() => {
              setPreviewFile(null);
              clearWorkspaceFilePreview();
            }}
            aria-label={t.close}
          >
            ←
          </Button>
          <span className="min-w-0 flex-1 truncate font-mono text-xs font-semibold text-fg" title={previewFile.path}>
            {previewFile.path}
          </span>
          {hasCodeToggle ? (
            <Button
              variant="ghost"
              size="xs"
              onClick={() => setPreviewCodeMode((v) => !v)}
            >
              {previewCodeMode ? t.preview : t.code}
            </Button>
          ) : null}
          <Button
            variant="outline"
            size="xs"
            data-testid="workspace-save-artifact-btn"
            onClick={() => {
              const kind = classifyPreviewKind(previewFile.name, previewFile.mime);
              const artifactKind =
                kind === "html" ? "html"
                  : kind === "svg" ? "svg"
                    : kind === "mermaid" ? "mermaid"
                      : kind === "markdown" ? "markdown"
                        : "code";
              let content = `Workspace deliverable: \`${previewFile.path}\``;
              if (previewFile.contentBase64 && (kind === "html" || kind === "svg" || kind === "mermaid" || kind === "markdown" || kind === "code" || kind === "csv" || kind === "json")) {
                try {
                  content = new TextDecoder("utf-8", { fatal: false }).decode(base64ToUint8Array(previewFile.contentBase64));
                } catch { /* fallback to reference */ }
              }
              void createArtifactFromCode(content, artifactKind, previewFile.name, { open: true, origin: "saved" });
            }}
          >
            <FolderOpen className="size-3.5" aria-hidden="true" />
            <span className="hidden sm:inline">{t.saveToArtifacts}</span>
          </Button>
          <Button
            variant="outline"
            size="xs"
            data-testid="artifact-attach-to-chat"
            aria-label={`${t.attachToPrompt}: ${previewFile.name}`}
            onClick={() => {
              addPendingArtifactRef({
                id: previewFile.path,
                title: previewFile.name,
                kind: classifyPreviewKind(previewFile.name, previewFile.mime),
              });
              toast("ok", t.attachToPrompt);
            }}
          >
            <MessageSquarePlus className="size-3.5" aria-hidden="true" />
            <span className="hidden sm:inline">{t.attachToPrompt}</span>
          </Button>
          <Button
            variant="outline"
            size="xs"
            onClick={() =>
              void handleDownload({
                name: previewFile.name,
                path: previewFile.path,
                kind: "file",
                mime: previewFile.mime,
              })
            }
          >
            <Download className="size-3.5" aria-hidden="true" />
            {t.download}
          </Button>
        </div>
        <div className="thin-scroll min-h-0 flex-1 overflow-y-auto">
          <UniversalFilePreview
            name={previewFile.name}
            mime={previewFile.mime}
            sizeBytes={previewFile.sizeBytes}
            contentBase64={previewFile.contentBase64}
            streamUrl={previewFile.streamUrl}
            downloadUrl={previewFile.downloadUrl}
            forceCode={previewCodeMode}
            htmlTestId="workspace-html-iframe"
            onDownload={() =>
              void handleDownload({
                name: previewFile.name,
                path: previewFile.path,
                kind: "file",
                mime: previewFile.mime,
              })
            }
          />
        </div>
      </div>
    );
  }

  return (
    <div
      data-testid="workspace-files-pane"
      className={cn(
        "flex min-h-0 flex-1 flex-col transition-[border-color,opacity] duration-150 ease-out",
        dragActive && "ring-2 ring-inset ring-accent",
      )}
      onDragEnter={(e) => {
        if (!Array.from(e.dataTransfer?.types ?? []).includes("Files")) return;
        dragDepthRef.current += 1;
        setDragActive(true);
      }}
      onDragOver={(e) => {
        if (!Array.from(e.dataTransfer?.types ?? []).includes("Files") && (e.dataTransfer?.files?.length ?? 0) === 0) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
        setDragActive(true);
      }}
      onDragLeave={() => {
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) {
          setDragActive(false);
        }
      }}
      onDrop={(e) => {
        const files = e.dataTransfer?.files;
        dragDepthRef.current = 0;
        setDragActive(false);
        if (files && files.length > 0) {
          e.preventDefault();
          e.stopPropagation();
          void uploadFiles(files);
        }
      }}
    >
      <div className="flex flex-wrap items-center gap-1.5 border-b border-border px-3 py-2">
        <nav aria-label="Breadcrumb" className="flex min-w-0 flex-1 flex-wrap items-center gap-1 text-xs">
          <button
            type="button"
            onClick={() => setCurrentDir("")}
            className={cn(
              "rounded px-1.5 py-0.5 font-medium hover:bg-surface2",
              !currentDir ? "text-fg" : "text-mutedfg",
              focusRing,
            )}
          >
            {t.filesBreadcrumbRoot}
          </button>
          {breadcrumbs.map((part, idx) => {
            const pathUpTo = breadcrumbs.slice(0, idx + 1).join("/");
            const isLast = idx === breadcrumbs.length - 1;
            return (
              <span key={pathUpTo} className="inline-flex items-center gap-1">
                <ChevronRight className="size-3 text-mutedfg" aria-hidden="true" />
                <button
                  type="button"
                  onClick={() => setCurrentDir(pathUpTo)}
                  className={cn(
                    "max-w-28 truncate rounded px-1.5 py-0.5 font-mono text-[11px] hover:bg-surface2",
                    isLast ? "font-semibold text-fg" : "text-mutedfg",
                    focusRing,
                  )}
                >
                  {part}
                </button>
              </span>
            );
          })}
        </nav>

        <input
          ref={uploadInputRef}
          type="file"
          multiple
          className="hidden"
          aria-label={t.uploadFiles}
          data-testid="workspace-upload-input"
          onChange={(e) => {
            void uploadFiles(e.target.files);
            e.target.value = "";
          }}
        />
        <Button size="xs" variant="outline" onClick={() => uploadInputRef.current?.click()}>
          <Upload className="size-3" aria-hidden="true" />
          {t.uploadFiles}
        </Button>
        <Button size="xs" variant="outline" onClick={() => setCreatingFolder((v) => !v)}>
          <FolderPlus className="size-3" aria-hidden="true" />
          {t.newFolder}
        </Button>
        <Button size="icon-sm" variant="ghost" aria-label={t.refresh} title={t.refresh} onClick={() => void loadDir(currentDir)}>
          <RefreshCw className={cn("size-3.5", loading && "animate-spin")} />
        </Button>
      </div>

      {creatingFolder ? (
        <form
          className="flex items-center gap-1.5 border-b border-border bg-surface2/40 px-3 py-2"
          onSubmit={(e) => {
            e.preventDefault();
            void handleCreateFolder();
          }}
        >
          <Input
            autoFocus
            value={folderDraft}
            onChange={(e) => setFolderDraft(e.target.value)}
            placeholder={t.newFolderPlaceholder}
            aria-label={t.newFolder}
            className="h-7 flex-1 font-mono text-xs"
          />
          <Button type="submit" size="xs" disabled={!folderDraft.trim()}>{t.create}</Button>
          <Button type="button" size="xs" variant="ghost" onClick={() => setCreatingFolder(false)}>{t.cancel}</Button>
        </form>
      ) : null}

      <div className="thin-scroll min-h-0 flex-1 overflow-y-auto p-3">
        {loading && entries.length === 0 ? (
          <div className="flex items-center justify-center py-8 text-xs text-mutedfg">
            <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
            {t.loading}
          </div>
        ) : loadError && entries.length === 0 ? (
          <div
            role="alert"
            data-testid="workspace-files-error"
            className="flex flex-col items-center justify-center gap-3 rounded-2xl border border-err/40 bg-err/10 p-6 text-center"
          >
            <p className="text-xs font-medium text-fg">{t.filesLoadError}</p>
            <p className="max-w-xs text-[11px] text-fg2">{loadError}</p>
            <Button type="button" size="xs" variant="outline" onClick={() => void loadDir(currentDir)}>
              <RefreshCw className="size-3" aria-hidden="true" />
              {t.retry}
            </Button>
          </div>
        ) : entries.length === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-borderstrong bg-surface2/40 p-6 text-center">
            <Folder className="size-7 text-mutedfg" aria-hidden="true" />
            <p className="mt-2.5 max-w-xs text-xs leading-relaxed text-fg2">{t.emptyDirectory}</p>
          </div>
        ) : (
          <ul className="space-y-1.5">
            {entries.map((entry) => (
              <li key={entry.path}>
                {renamingPath === entry.path ? (
                  <form
                    className="flex items-center gap-1 rounded-xl border border-border bg-surface2/50 px-2.5 py-1.5"
                    onClick={(e) => e.stopPropagation()}
                    onSubmit={(e) => {
                      e.preventDefault();
                      void handleRename(entry.path);
                    }}
                  >
                    <Input
                      autoFocus
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") {
                          e.stopPropagation();
                          setRenamingPath(null);
                        }
                      }}
                      className="h-7 flex-1 font-mono text-xs"
                      aria-label={t.renameFile}
                    />
                    <Button type="submit" size="icon-sm" variant="ghost" aria-label={t.save} disabled={busyPath === entry.path}><Check className="size-3.5" /></Button>
                    <Button type="button" size="icon-sm" variant="ghost" aria-label={t.cancel} onClick={(e) => { e.stopPropagation(); setRenamingPath(null); }}><X className="size-3.5" /></Button>
                  </form>
                ) : (
                  <div className="flex items-center gap-2 rounded-xl border border-border bg-surface2/35 px-2.5 py-2 transition-colors hover:border-borderstrong hover:bg-surface2">
                    <button
                      type="button"
                      disabled={busyPath === entry.path}
                      onClick={() => {
                        if (entry.kind === "dir") {
                          setPreviewFile(null);
                          setRenamingPath(null);
                          setCurrentDir(trimSlashes(entry.path));
                        } else {
                          void handlePreview(entry);
                        }
                      }}
                      className={cn("flex min-w-0 flex-1 items-center gap-2 text-left", focusRing)}
                    >
                      {entry.kind === "dir" ? (
                        <Folder className="size-4 shrink-0 text-fg2" aria-hidden="true" />
                      ) : (
                        <FileText className="size-4 shrink-0 text-mutedfg" aria-hidden="true" />
                      )}
                      <span className="min-w-0 flex-1">
                        <span className="block truncate font-mono text-xs font-medium text-fg">{entry.name}</span>
                        <span className="block text-[10px] text-mutedfg">
                          {entry.kind === "dir"
                            ? "Folder"
                            : `${entry.size_bytes != null ? formatBytes(entry.size_bytes) : ""}${entry.mime ? ` · ${entry.mime}` : ""}`}
                        </span>
                      </span>
                    </button>
                    <div className="flex shrink-0 items-center gap-0.5">
                      {entry.kind === "file" ? (
                        <>
                          <Button
                            type="button"
                            size="icon-sm"
                            variant="ghost"
                            aria-label={`${t.preview}: ${entry.name}`}
                            title={t.preview}
                            disabled={busyPath === entry.path}
                            onClick={(e) => { e.stopPropagation(); void handlePreview(entry); }}
                          >
                            <Eye className="size-3.5 text-mutedfg" />
                          </Button>
                          <Button
                            type="button"
                            size="icon-sm"
                            variant="ghost"
                            aria-label={`${t.download}: ${entry.name}`}
                            title={t.download}
                            disabled={busyPath === entry.path}
                            onClick={(e) => { e.stopPropagation(); void handleDownload(entry); }}
                          >
                            <Download className="size-3.5 text-mutedfg" />
                          </Button>
                        </>
                      ) : null}
                      <Button
                        type="button"
                        size="icon-sm"
                        variant="ghost"
                        aria-label={`${t.renameFile}: ${entry.name}`}
                        title={t.renameFile}
                        disabled={busyPath === entry.path}
                        onClick={(e) => {
                          e.stopPropagation();
                          setRenamingPath(entry.path);
                          setRenameDraft(entry.name);
                        }}
                      >
                        <Pencil className="size-3.5 text-mutedfg" />
                      </Button>
                      <Button
                        type="button"
                        size="icon-sm"
                        variant="ghost"
                        aria-label={`${t.deleteFile}: ${entry.name}`}
                        title={t.deleteFile}
                        disabled={busyPath === entry.path}
                        onClick={(e) => { e.stopPropagation(); void handleDelete(entry); }}
                      >
                        <Trash2 className="size-3.5 text-mutedfg hover:text-err" />
                      </Button>
                    </div>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
