import { FileArchive, FileCode, FileText, Film, Music, Table2 } from "lucide-react";
import { cn } from "../lib/utils";

export type AttachmentKindCategory = "pdf" | "code" | "sheet" | "video" | "audio" | "archive" | "doc" | "file";

export const ATTACHMENT_EXT_MAP: Record<string, AttachmentKindCategory> = {
  pdf: "pdf",
  ts: "code", tsx: "code", js: "code", jsx: "code", py: "code", rs: "code", go: "code", java: "code",
  c: "code", cpp: "code", h: "code", sh: "code", json: "code", yaml: "code", yml: "code", toml: "code",
  html: "code", css: "code", sql: "code", xml: "code",
  csv: "sheet", xlsx: "sheet", xls: "sheet", ods: "sheet", tsv: "sheet",
  mp4: "video", webm: "video", mov: "video", mkv: "video",
  mp3: "audio", wav: "audio", ogg: "audio", m4a: "audio", flac: "audio",
  zip: "archive", tar: "archive", gz: "archive", tgz: "archive", "7z": "archive", rar: "archive",
  doc: "doc", docx: "doc", odt: "doc", rtf: "doc", md: "doc", txt: "doc",
};

export const ATTACHMENT_CATEGORY_META: Record<AttachmentKindCategory, { typeLabel: string; badgeClass: string }> = {
  pdf: { typeLabel: "PDF", badgeClass: "bg-red-500/15 text-red-600 dark:text-red-400" },
  code: { typeLabel: "Code", badgeClass: "bg-violet-500/15 text-violet-600 dark:text-violet-400" },
  sheet: { typeLabel: "Spreadsheet", badgeClass: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" },
  video: { typeLabel: "Video", badgeClass: "bg-amber-500/15 text-amber-600 dark:text-amber-400" },
  audio: { typeLabel: "Audio", badgeClass: "bg-sky-500/15 text-sky-600 dark:text-sky-400" },
  archive: { typeLabel: "Archive", badgeClass: "bg-orange-500/15 text-orange-600 dark:text-orange-400" },
  doc: { typeLabel: "Document", badgeClass: "bg-blue-500/15 text-blue-600 dark:text-blue-400" },
  file: { typeLabel: "File", badgeClass: "bg-surface text-fg2" },
};

export function classifyAttachmentMeta(filename: string, mimeType?: string): {
  category: AttachmentKindCategory;
  typeLabel: string;
  badgeClass: string;
} {
  const mime = (mimeType ?? "").toLowerCase();
  const dotIdx = filename.lastIndexOf(".");
  const ext = dotIdx >= 0 ? filename.slice(dotIdx + 1).toLowerCase() : "";
  let category: AttachmentKindCategory | undefined;
  if (mime === "application/pdf") category = "pdf";
  else if (mime.startsWith("video/")) category = "video";
  else if (mime.startsWith("audio/")) category = "audio";
  else if (ext && ATTACHMENT_EXT_MAP[ext]) category = ATTACHMENT_EXT_MAP[ext];
  else if (mime.startsWith("text/")) category = "doc";
  const resolved = category ?? "file";
  return { category: resolved, ...ATTACHMENT_CATEGORY_META[resolved] };
}

export function AttachmentTypeBadge({ filename, mimeType }: { filename: string; mimeType?: string }) {
  const { category, badgeClass } = classifyAttachmentMeta(filename, mimeType);
  const Icon =
    category === "code" ? FileCode
      : category === "sheet" ? Table2
        : category === "video" ? Film
          : category === "audio" ? Music
            : category === "archive" ? FileArchive
              : FileText;
  return (
    <span className={cn("inline-flex size-8 shrink-0 items-center justify-center rounded-lg", badgeClass)} aria-hidden="true">
      <Icon className="size-4" />
    </span>
  );
}
