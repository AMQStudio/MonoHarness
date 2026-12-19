import { mediaItemKeys, mediaPreviewPath } from "../lib/utils";
import { type AttachmentInfo, type MediaDeliveryItem, type ToolCallInfo } from "../api/types";

export interface WorkspaceAssetRef {
  path: string;
  name: string;
  ext: string;
  mime?: string;
  sizeBytes?: number;
  inlineContent?: string;
}

export const DELIVERABLE_ASSET_EXTS = new Set([
  "mp4", "webm", "mov", "m4v", "mp3", "wav", "ogg", "m4a", "flac", "aac",
  "png", "jpg", "jpeg", "gif", "webp", "avif", "svg",
  "pdf", "docx", "pptx", "xlsx", "xls", "ods", "csv", "tsv",
  "html", "htm", "mmd", "mermaid", "obj", "stl", "gltf", "glb", "zip",
]);

export const INLINE_PREVIEWABLE_ASSET_EXTS = new Set(["HTML", "HTM", "SVG", "MMD", "MERMAID"]);

export function normalizeWorkspaceAssetPath(rawPath: string): string | null {
  let cleaned = rawPath.trim();
  if (!cleaned || cleaned.length > 320) return null;
  if (cleaned.startsWith("./")) cleaned = cleaned.slice(2);
  while (cleaned.startsWith("/")) cleaned = cleaned.slice(1);
  if (!cleaned || cleaned.includes("..") || cleaned.includes("://") || cleaned.startsWith("data:") || cleaned.startsWith("mailto:")) {
    return null;
  }
  if (/[\r\n<>]/.test(cleaned)) return null;
  const name = cleaned.includes("/") ? cleaned.slice(cleaned.lastIndexOf("/") + 1) : cleaned;
  const dotIdx = name.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === name.length - 1) return null;
  const ext = name.slice(dotIdx + 1).toLowerCase();
  if (!DELIVERABLE_ASSET_EXTS.has(ext)) return null;
  return cleaned;
}

export function extractReferencedWorkspaceAssets(
  _text: string,
  toolCalls?: readonly ToolCallInfo[],
  attachments?: readonly AttachmentInfo[],
  media?: readonly MediaDeliveryItem[],
): WorkspaceAssetRef[] {
  // Files already delivered via `chat.send_media` render once, in the media
  // list — never again as inline asset cards (#18).
  const mediaKeys = new Set<string>();
  for (const item of media ?? []) {
    for (const k of mediaItemKeys(item)) {
      mediaKeys.add(k);
      const norm = normalizeWorkspaceAssetPath(k);
      if (norm) mediaKeys.add(norm);
    }
    const preview = mediaPreviewPath(item);
    if (preview) {
      mediaKeys.add(preview);
      const norm = normalizeWorkspaceAssetPath(preview);
      if (norm) mediaKeys.add(norm);
    }
  }
  const byPath = new Map<string, WorkspaceAssetRef>();
  const add = (rawPath: unknown, mime?: unknown, sizeBytes?: unknown, inlineContent?: unknown) => {
    if (typeof rawPath !== "string") return;
    const norm = normalizeWorkspaceAssetPath(rawPath);
    if (!norm) return;
    if (mediaKeys.has(norm) || mediaKeys.has(rawPath)) return;
    const baseName = norm.includes("/") ? norm.slice(norm.lastIndexOf("/") + 1) : norm;
    if (mediaKeys.has(baseName)) return;
    if ([...mediaKeys].some((k) => (k.includes("/") ? k.slice(k.lastIndexOf("/") + 1) : k) === baseName)) return;
    const name = norm.includes("/") ? norm.slice(norm.lastIndexOf("/") + 1) : norm;
    const ext = name.slice(name.lastIndexOf(".") + 1).toUpperCase();
    const existing = byPath.get(norm);
    const nextMime = typeof mime === "string" && mime ? mime : existing?.mime;
    const nextSize = typeof sizeBytes === "number" && Number.isFinite(sizeBytes) ? sizeBytes : existing?.sizeBytes;
    const nextContent =
      INLINE_PREVIEWABLE_ASSET_EXTS.has(ext) && typeof inlineContent === "string" && inlineContent.trim()
        ? inlineContent
        : existing?.inlineContent;
    byPath.set(norm, {
      path: norm,
      name,
      ext,
      mime: nextMime,
      sizeBytes: nextSize,
      ...(nextContent !== undefined ? { inlineContent: nextContent } : {}),
    });
  };

  const inspectObject = (val: unknown) => {
    if (typeof val === "string") {
      const trimmed = val.trim();
      if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
        try {
          inspectObject(JSON.parse(trimmed));
          return;
        } catch { /* fallback below */ }
      }
      return;
    }
    if (Array.isArray(val)) {
      for (const item of val) inspectObject(item);
      return;
    }
    if (!val || typeof val !== "object") return;
    const obj = val as Record<string, unknown>;
    if (obj.ok === false || obj.exists === false || obj.created === false || Boolean(obj.error)) return;
    const candidatePath = obj.staged_path ?? obj.output_path ?? obj.file_path ?? obj.path ?? obj.dest;
    add(candidatePath, obj.mime ?? obj.mime_type, obj.size_bytes, obj.content ?? obj.html ?? obj.code);
    if (Array.isArray(obj.files)) inspectObject(obj.files);
  };

  // Only emit inline asset cards for files backed by verified successful tool
  // calls or explicit message attachments (never unverified prose mentions).
  for (const tc of toolCalls ?? []) {
    if (tc.is_error) continue;
    const lowerName = tc.name.toLowerCase();
    if (
      lowerName === "chat.send_media" ||
      lowerName.includes("send_media") ||
      lowerName.includes("delete") ||
      lowerName.includes("remove") ||
      lowerName.includes("rmdir") ||
      lowerName.includes("mkdir")
    ) {
      continue;
    }
    inspectObject(tc.result);
    if (
      lowerName.includes("write") ||
      lowerName.includes("create") ||
      lowerName.includes("save") ||
      lowerName.includes("stage") ||
      lowerName.includes("render") ||
      lowerName.includes("export")
    ) {
      inspectObject(tc.args);
    }
  }

  for (const att of attachments ?? []) {
    add(att.filename || att.handle, att.mime_type, att.size_bytes);
  }

  return Array.from(byPath.values()).slice(0, 8);
}
