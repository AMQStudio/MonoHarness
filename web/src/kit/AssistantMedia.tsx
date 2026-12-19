import { Box, Download, Eye, FileArchive, FileText, Film, FolderOpen, Image as ImageIcon, Music, Table2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { dedupeMediaItems, formatBytes, isArtifactPresentation, mediaFilePath, mediaPreviewPath } from "../lib/utils";
import { useStore } from "../store";
import { isMockApi } from "../api/client";
import { type MediaDeliveryItem } from "../api/types";
import { classifyPreviewKind } from "./UniversalFilePreview";
import { InlineDiagram, SandboxedHtmlPreview } from "./InlineDiagram";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { useT } from "./useT";
import { AttachmentTypeBadge } from "./AttachmentTypeBadge";

export function AssetIcon({ name, mime }: { name: string; mime?: string }) {
  const kind = classifyPreviewKind(name, mime);
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (kind === "video") return <Film className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "audio") return <Music className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "image" || kind === "svg") return <ImageIcon className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "model3d") return <Box className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "csv" || kind === "spreadsheet") return <Table2 className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (ext === "zip" || ext === "tar" || ext === "gz") return <FileArchive className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  return <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
}

export function isHtmlMedia(item: MediaDeliveryItem) {
  const mime = item.mime_type?.toLowerCase();
  return mime === "text/html" || mime === "image/svg+xml" || item.kind === "interactive_html" || item.kind === "svg"
    || /\.(html?|svg)$/i.test(item.filename || item.title || item.path || "");
}

export function DeliveredHtml({ src, title }: { src: string; title: string }) {
  const [code, setCode] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    void fetch(src, { signal: controller.signal, mode: "same-origin", redirect: "error" })
      .then((response) => response.ok ? response.text() : "")
      .then((html) => { if (!controller.signal.aborted) setCode(html); })
      .catch(() => undefined);
    return () => controller.abort();
  }, [src]);
  return code ? <SandboxedHtmlPreview title={title} code={code} autoResize fitContent /> : null;
}

export function AssistantMediaList({
  messageId,
  items,
  isInlineHtmlActive,
}: {
  messageId: string;
  items: readonly MediaDeliveryItem[];
  isInlineHtmlActive: (key: string) => boolean;
}) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const openWorkspaceFilePreview = useStore((s) => s.openWorkspaceFilePreview);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const [lightboxItem, setLightboxItem] = useState<{ src: string; label: string } | null>(null);
  const workspacePluginId = useMemo(
    () => plugins.find((p) => /^(plugin-|mono-)?workspace$/.test(p.id))?.id ?? "workspace",
    [plugins],
  );

  const dedupedItems = dedupeMediaItems(items);
  if (dedupedItems.length === 0) return null;

  return (
    <div className="mt-2.5 space-y-2.5" data-testid="assistant-media-list">
      {dedupedItems.map((item, idx) => {
        const previewPath = mediaPreviewPath(item);
        const rawLabel = item.filename || item.title || item.path || "";
        const label = (rawLabel.includes("/") ? rawLabel.split("/").pop() : rawLabel) || `media-${idx + 1}`;
        const lowerLabel = label.toLowerCase();
        const mime = (item.mime_type ?? "").toLowerCase();
        const resolvedHandle = item.handle || item.id;
        const src =
          item.url ??
          (resolvedHandle
            ? api.attachmentUrl(resolvedHandle)
            : item.path && typeof api.workspaceFileUrl === "function"
              ? api.workspaceFileUrl(item.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId })
              : undefined);
        const downloadHref =
          item.path && !isMockApi() && typeof api.workspaceFileUrl === "function"
            ? api.workspaceFileUrl(item.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId, download: true })
            : item.content && !item.handle ? `data:text/plain;charset=utf-8,${encodeURIComponent(item.content)}` : src;
        const key = item.id || item.path || resolvedHandle || item.blob_ref || `${idx}-${label}`;

        const mermaid = item.kind === "mermaid" || lowerLabel.endsWith(".mmd") || lowerLabel.endsWith(".mermaid");
        const isHtml = isHtmlMedia(item);
        if ((isHtml || mermaid) && !isArtifactPresentation(item) && item.content && !mediaFilePath(item)) {
          const svg = item.kind === "svg" && !/^\s*(?:<!doctype|<html)/i.test(item.content);
          return (
            <div key={key} className="space-y-1.5" data-testid="media-inline-interactive">
              <InlineDiagram
                kind={mermaid ? "mermaid" : "html"}
                code={svg ? `<div style="display:flex;justify-content:center">${item.content}</div>` : item.content}
                deferred={!mermaid && !isInlineHtmlActive(`${messageId}:media:${key}`)}
              />
              {downloadHref && <a href={downloadHref} download={label} className="inline-flex items-center gap-1 text-xs text-fg2 hover:text-fg">
                <Download className="size-3" aria-hidden="true" />{t.download}
              </a>}
              {item.caption && <p className="text-xs text-mutedfg">{item.caption}</p>}
            </div>
          );
        }

        const isAudio =
          item.kind === "audio" ||
          item.kind === "voice" ||
          mime.startsWith("audio/") ||
          /\.(mp3|wav|ogg|m4a|flac|aac)$/i.test(lowerLabel);
        if (isAudio && src) {
          return (
            <div key={key} data-testid="media-audio-card" className="max-w-md space-y-2 rounded-xl border border-border bg-surface2/60 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="flex min-w-0 items-center gap-1.5 text-xs font-semibold text-fg">
                  <Music className="size-3.5 shrink-0 text-fg2" aria-hidden="true" />
                  <span className="truncate">{label}</span>
                </span>
                {downloadHref ? (
                  <a href={downloadHref} download={label} className="inline-flex items-center gap-1 text-xs text-fg2 hover:text-fg">
                    <Download className="size-3" aria-hidden="true" />
                    {t.download}
                  </a>
                ) : null}
              </div>
              <audio controls preload="metadata" src={src} className="w-full" />
              {item.caption ? <p className="text-xs text-mutedfg">{item.caption}</p> : null}
            </div>
          );
        }

        const isVideo =
          item.kind === "video" ||
          mime.startsWith("video/") ||
          /\.(mp4|webm|mov|m4v)$/i.test(lowerLabel);
        if (isVideo && src) {
          return (
            <div key={key} data-testid="media-video-card" className="max-w-lg space-y-2 rounded-xl border border-border bg-surface2/60 p-3">
              <video controls preload="metadata" src={src} className="max-h-80 w-full rounded-lg bg-black" />
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="truncate font-medium text-fg">{item.caption || label}</span>
                <div className="flex items-center gap-1.5">
                  {previewPath ? (
                    <Button
                      type="button"
                      size="xs"
                      variant="outline"
                      onClick={() => openWorkspaceFilePreview({ path: previewPath, name: label, mime: item.mime_type })}
                    >
                      <Eye className="size-3" aria-hidden="true" />
                      {t.expandPreview}
                    </Button>
                  ) : null}
                  {downloadHref ? (
                    <a
                      href={downloadHref}
                      download={label}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface px-2 text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                    >
                      <Download className="size-3" aria-hidden="true" />
                      {t.download}
                    </a>
                  ) : null}
                </div>
              </div>
            </div>
          );
        }

        const isImage =
          (item.kind === "image" || mime.startsWith("image/") || /\.(png|jpe?g|webp|gif|avif)$/i.test(lowerLabel)) &&
          Boolean(src);
        if (isImage && src) {
          return (
            <div key={key} data-testid="media-image-card" className="inline-block max-w-sm space-y-1.5">
              <button
                type="button"
                onClick={() => setLightboxItem({ src, label })}
                aria-label={label}
                className="block overflow-hidden rounded-xl border border-border bg-surface p-0"
              >
                <img src={src} alt={label} className="max-h-72 w-auto max-w-full cursor-zoom-in object-contain" />
              </button>
              <div className="flex items-center justify-between gap-2 text-xs text-mutedfg">
                <span className="truncate">{item.caption || label}</span>
                {downloadHref ? (
                  <a href={downloadHref} download={label} className="inline-flex shrink-0 items-center gap-1 hover:text-fg">
                    <Download className="size-3" aria-hidden="true" />
                    {t.download}
                  </a>
                ) : null}
              </div>
            </div>
          );
        }

        // Artifact presentation routes to the artifact pane; a workspace
        // path always wins (full path, N4) over inline content previews.
        const saveToArtifactsAction = () => {
          if (!item.content) return;
          const kind = item.kind === "mermaid" ? "mermaid" : item.kind === "svg" ? "svg" : isHtml ? "html" : "markdown";
          void createArtifactFromCode(item.content, kind, label, { open: true, origin: "manual" });
        };
        const filePath = mediaFilePath(item);
        const previewSrc = item.handle ? api.attachmentUrl(item.handle) : filePath
          ? api.workspaceFileUrl(filePath, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId }) : undefined;
        const saveArtifact = filePath
          ? () => openWorkspaceFilePreview({ path: filePath, name: label, mime: item.mime_type })
          : saveToArtifactsAction;

        return (
          <div key={key} className="overflow-hidden rounded-xl border border-border">
          {mermaid && item.content && <div className="px-3"><InlineDiagram kind="mermaid" code={item.content} compactHeader /></div>}
          {isHtml && (item.content
            ? <SandboxedHtmlPreview autoResize fitContent title={label} code={item.content} />
            : previewSrc && <DeliveredHtml key={previewSrc} src={previewSrc} title={label} />)}
          <div
            data-testid="media-artifact-card"
            data-presentation="artifact"
            className="flex flex-wrap items-center gap-2.5 border-t border-border bg-surface2/60 px-3 py-2.5 first:border-t-0"
          >
            <AttachmentTypeBadge filename={label} mimeType={item.mime_type} />
            <div className="min-w-0 flex-1">
              <p className="truncate text-xs font-semibold text-fg">{item.title || label}</p>
              <p className="truncate text-[11px] text-mutedfg">
                {item.caption || previewPath || label}
                {item.size_bytes != null ? ` · ${formatBytes(item.size_bytes)}` : ""}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {filePath || item.content ? (
                <Button type="button" size="xs" variant="outline" onClick={saveArtifact}>
                  <Eye className="size-3" aria-hidden="true" />
                  {t.preview}
                </Button>
              ) : null}
              {item.content ? (
                <Button type="button" size="xs" variant="outline" onClick={saveToArtifactsAction}>
                  <FolderOpen className="size-3" aria-hidden="true" />
                  {t.saveToArtifacts}
                </Button>
              ) : null}
              {downloadHref ? (
                <a
                  href={downloadHref}
                  download={label}
                  aria-label={`${t.download}: ${label}`}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface px-2 text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                >
                  <Download className="size-3" aria-hidden="true" />
                  {t.download}
                </a>
              ) : null}
            </div>
          </div>
          </div>
        );
      })}
      {lightboxItem ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={lightboxItem.label}
          className="fixed inset-0 z-[100] flex items-center justify-center p-4"
        >
          <button type="button" aria-label={t.close} onClick={() => setLightboxItem(null)} className="fixed inset-0 cursor-default bg-black/70" />
          <div className="relative z-10 flex max-h-full max-w-full flex-col items-center gap-3">
            <img src={lightboxItem.src} alt={lightboxItem.label} className="max-h-[80vh] max-w-full rounded-xl object-contain" />
            <Button type="button" size="sm" variant="secondary" onClick={() => setLightboxItem(null)}>{t.close}</Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
