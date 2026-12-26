import {
  Download, ExternalLink, File as FileIcon, Loader2, Music, RotateCcw, ZoomIn, ZoomOut,
} from "lucide-react";
import { Suspense, lazy, useEffect, useMemo, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { InlineDiagram, SandboxedHtmlPreview } from "./InlineDiagram";
import { Guard } from "./ui/guard";
import { MarkdownErrorBoundary, sharedMarkdownElements } from "./assistant-ui/markdown-text";
import { Button } from "./ui/button";
import { DataTableView } from "./viewers/DataTableView";
import { cn, formatBytes } from "../lib/utils";

const SpreadsheetViewer = lazy(() => import("./viewers/SpreadsheetViewer"));
const DocxViewer = lazy(() => import("./viewers/DocxViewer"));
const PptxViewer = lazy(() => import("./viewers/PptxViewer"));
const ThreeDViewer = lazy(() => import("./viewers/ThreeDViewer"));

export type PreviewKind =
  | "video"
  | "audio"
  | "svg"
  | "image"
  | "pdf"
  | "html"
  | "mermaid"
  | "csv"
  | "spreadsheet"
  | "docx"
  | "pptx"
  | "model3d"
  | "markdown"
  | "json"
  | "code"
  | "binary";

const VIDEO_EXTS = new Set(["mp4", "webm", "mov", "m4v", "ogv"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "oga", "m4a", "flac", "aac", "opus"]);
const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico"]);
const SPREADSHEET_EXTS = new Set(["xlsx", "xls", "ods"]);
const MODEL3D_EXTS = new Set(["obj", "stl", "gltf", "glb"]);
const CODE_EXTS = new Set([
  "txt", "yaml", "yml", "toml", "xml", "css", "scss", "sass", "less",
  "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts",
  "py", "rs", "sh", "bash", "zsh", "sql", "go", "rb", "java",
  "c", "cpp", "h", "hpp", "cs", "php", "swift", "kt", "vue", "svelte", "log", "env", "ini", "conf",
]);

/** A larger file without a known type is not loaded to look at it. */
const MAX_SNIFFED = 2_000_000;

const PDF_SIGNATURE = [0x25, 0x50, 0x44, 0x46]; // "%PDF"

function hasPdfSignature(bytes: Uint8Array): boolean {
  return PDF_SIGNATURE.every((byte, i) => bytes[i] === byte);
}

export function classifyPreviewKind(name: string, mime = ""): PreviewKind {
  const lowerMime = mime.toLowerCase().split(";")[0]?.trim() ?? "";
  const ext = name.split(".").pop()?.toLowerCase() ?? "";

  if (ext === "svg" || lowerMime === "image/svg+xml") return "svg";
  // A PDF is known by its content. Any other name does not make a page something else.
  if (ext !== "pdf" && (lowerMime === "text/html" || lowerMime === "application/xhtml+xml")) return "html";
  if (lowerMime.startsWith("video/") || VIDEO_EXTS.has(ext)) return "video";
  if (lowerMime.startsWith("audio/") || AUDIO_EXTS.has(ext)) return "audio";
  if (lowerMime.startsWith("image/") || IMAGE_EXTS.has(ext)) return "image";
  if (lowerMime === "application/pdf" || ext === "pdf") return "pdf";
  if (ext === "html" || ext === "htm") return "html";
  if (lowerMime === "text/vnd.mermaid" || ext === "mmd" || ext === "mermaid") return "mermaid";
  if (lowerMime === "text/csv" || lowerMime === "text/tab-separated-values" || ext === "csv" || ext === "tsv") return "csv";
  if (
    SPREADSHEET_EXTS.has(ext) ||
    lowerMime.includes("spreadsheetml") ||
    lowerMime === "application/vnd.ms-excel" ||
    lowerMime === "application/vnd.oasis.opendocument.spreadsheet"
  ) {
    return "spreadsheet";
  }
  if (ext === "docx" || lowerMime.includes("wordprocessingml")) return "docx";
  if (ext === "pptx" || lowerMime.includes("presentationml")) return "pptx";
  if (MODEL3D_EXTS.has(ext) || lowerMime.startsWith("model/")) return "model3d";
  if (ext === "md" || ext === "markdown" || ext === "mdx" || lowerMime === "text/markdown") return "markdown";
  if (ext === "json" || ext === "jsonc" || lowerMime === "application/json") return "json";
  if (
    CODE_EXTS.has(ext) ||
    lowerMime.startsWith("text/") ||
    lowerMime === "application/xml" ||
    lowerMime === "application/javascript" ||
    lowerMime === "application/typescript" ||
    lowerMime === "application/x-yaml"
  ) {
    return "code";
  }
  return "binary";
}

/** What a file without a known type is after all: text when all of it reads as text. */
function sniffTextKind(bytes: Uint8Array): PreviewKind {
  let text: string;
  try { text = new TextDecoder("utf-8", { fatal: true }).decode(bytes); } catch { return "binary"; }
  if (!text || text.includes("\0")) return "binary";
  return text.split("\n", 200).some((line) => /^#{1,6} \S/.test(line)) ? "markdown" : "code";
}

export function base64ToUint8Array(b64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(b64);
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function uint8ArrayToUtf8(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
}

/** Linear-time RFC-4180 CSV/TSV parser supporting quoted newlines and escaped quotes (`""`). */
export function parseDelimitedTable(text: string, delimiter = ","): string[][] {
  if (!text) return [];
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let inQuotes = false;

  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (inQuotes) {
      if (ch === "\"") {
        if (text[i + 1] === "\"") {
          cell += "\"";
          i += 1;
        } else {
          inQuotes = false;
        }
      } else {
        cell += ch;
      }
      continue;
    }
    if (ch === "\"" && cell.length === 0) {
      inQuotes = true;
    } else if (ch === delimiter) {
      row.push(cell);
      cell = "";
    } else if (ch === "\r") {
      if (text[i + 1] === "\n") i += 1;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else if (ch === "\n") {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else {
      cell += ch;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows;
}

export interface UniversalFilePreviewProps {
  name: string;
  mime?: string;
  sizeBytes?: number;
  textContent?: string;
  contentBase64?: string;
  bytes?: Uint8Array<ArrayBuffer>;
  streamUrl?: string;
  downloadUrl?: string;
  onDownload?: () => void;
  forceCode?: boolean;
  htmlTestId?: string;
  className?: string;
}

export function UniversalFilePreview({
  name,
  mime = "application/octet-stream",
  sizeBytes,
  textContent,
  contentBase64,
  bytes,
  streamUrl,
  downloadUrl,
  onDownload,
  forceCode = false,
  htmlTestId,
  className,
}: UniversalFilePreviewProps) {
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const t = DICTS[resolvedLocale];
  const dark = useStore((s) => s.theme === "dark" || (s.theme === "system" && typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches));
  const named = useMemo(() => classifyPreviewKind(name, mime), [name, mime]);
  const [zoom, setZoom] = useState(1);
  const [fetchedBytes, setFetchedBytes] = useState<Uint8Array<ArrayBuffer> | null>(null);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [fetching, setFetching] = useState(false);
  const [mediaError, setMediaError] = useState<string | null>(null);
  const [mediaNonce, setMediaNonce] = useState(0);
  const [pdfReady, setPdfReady] = useState(false);

  const inlineBytes = useMemo<Uint8Array<ArrayBuffer> | null>(() => {
    if (bytes) return bytes;
    if (contentBase64 !== undefined) return base64ToUint8Array(contentBase64);
    if (textContent !== undefined) {
      const encoded = new TextEncoder().encode(textContent);
      const copy = new Uint8Array(new ArrayBuffer(encoded.byteLength));
      copy.set(encoded);
      return copy;
    }
    return null;
  }, [bytes, contentBase64, textContent]);

  const loaded = inlineBytes ?? fetchedBytes;
  const mayBeText = named === "binary" && /^($|application\/octet-stream)/.test(mime) && (sizeBytes ?? 0) <= MAX_SNIFFED;
  const kind = useMemo(() => (mayBeText && loaded ? sniffTextKind(loaded) : named), [mayBeText, named, loaded]);
  const needsInMemoryBuffer =
    mayBeText ||
    kind === "spreadsheet" ||
    kind === "docx" ||
    kind === "pptx" ||
    kind === "model3d" ||
    kind === "csv" ||
    kind === "markdown" ||
    kind === "json" ||
    kind === "code" ||
    kind === "html" ||
    kind === "mermaid" ||
    kind === "svg" ||
    forceCode;

  useEffect(() => {
    if (inlineBytes || !streamUrl || !needsInMemoryBuffer) {
      setFetchedBytes(null);
      setFetchError(null);
      setFetching(false);
      return;
    }
    const ctrl = new AbortController();
    setFetching(true);
    setFetchError(null);
    void fetch(streamUrl, { credentials: "same-origin", signal: ctrl.signal })
      .then(async (res) => {
        if (!res.ok) throw new Error(t.fileLoadFailed.replace("{status}", String(res.status)));
        const ab = await res.arrayBuffer();
        if (!ctrl.signal.aborted) {
          setFetchedBytes(new Uint8Array(ab));
          setFetching(false);
        }
      })
      .catch((e) => {
        if (!ctrl.signal.aborted) {
          setFetchError(e instanceof Error ? e.message : t.errorGeneric);
          setFetching(false);
        }
      });
    return () => ctrl.abort();
  }, [inlineBytes, streamUrl, needsInMemoryBuffer, t.errorGeneric]);

  const effectiveBytes = loaded;

  const [blobUrl, setBlobUrl] = useState<string | null>(null);
  useEffect(() => {
    const needsMediaUrl = kind === "video" || kind === "audio" || kind === "image" || kind === "pdf";
    if (!needsMediaUrl || streamUrl || !effectiveBytes) {
      setBlobUrl(null);
      return;
    }
    // A blob URL carries the app's origin, so it must never be of a type that the browser renders as a page.
    if (kind === "pdf" && !hasPdfSignature(effectiveBytes)) {
      setBlobUrl(null);
      return;
    }
    const blobType = kind === "pdf" ? "application/pdf" : /^(image\/(?!svg)|audio\/|video\/)/i.test(mime ?? "") ? mime : "application/octet-stream";
    const blob = new Blob([effectiveBytes], { type: blobType });
    const url = URL.createObjectURL(blob);
    setBlobUrl(url);
    return () => {
      URL.revokeObjectURL(url);
    };
  }, [kind, streamUrl, effectiveBytes, mime]);

  const mediaUrl = streamUrl || blobUrl;

  useEffect(() => {
    setMediaError(null);
  }, [mediaUrl, kind]);

  useEffect(() => {
    if (kind !== "pdf" || !mediaUrl) return;
    setPdfReady(false);
    const timer = window.setTimeout(() => setPdfReady(true), 1500);
    return () => window.clearTimeout(timer);
  }, [kind, mediaUrl]);

  const resolvedText = useMemo(() => {
    if (textContent !== undefined) return textContent;
    if (effectiveBytes) return uint8ArrayToUtf8(effectiveBytes);
    return "";
  }, [textContent, effectiveBytes]);

  const triggerDownload = () => {
    if (onDownload) {
      onDownload();
      return;
    }
    const urlToSave = downloadUrl || streamUrl;
    if (urlToSave) {
      const a = document.createElement("a");
      a.href = urlToSave;
      a.download = name;
      a.click();
      return;
    }
    if (effectiveBytes) {
      const blob = new Blob([effectiveBytes], { type: mime || "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      a.click();
      URL.revokeObjectURL(url);
    }
  };

  const fallbackCard = (
    <div
      data-testid="universal-binary-fallback"
      className={cn("flex flex-col items-center justify-center gap-3 p-6 text-center", className)}
    >
      <div className="flex size-12 items-center justify-center rounded-2xl border border-border bg-surface2">
        <FileIcon className="size-6 text-fg2" aria-hidden="true" />
      </div>
      <div className="space-y-1">
        <p className="font-mono text-xs font-semibold text-fg">{name}</p>
        <p className="text-xs text-mutedfg">
          {mime}
          {sizeBytes != null ? ` · ${formatBytes(sizeBytes)}` : ""}
        </p>
        <p className="max-w-xs text-xs text-fg2">{t.previewNotSupported}</p>
      </div>
      <Button type="button" size="sm" variant="outline" onClick={triggerDownload}>
        <Download className="size-3.5" aria-hidden="true" />
        {t.download}
      </Button>
    </div>
  );

  if (fetching) {
    return (
      <div className="mono-late flex items-center justify-center p-8 text-xs text-mutedfg" data-testid="universal-preview-loading">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        {t.loading}
      </div>
    );
  }

  if (fetchError) {
    return (
      <div className="p-6 text-center text-xs text-err" data-testid="universal-preview-error">
        {fetchError}
      </div>
    );
  }

  if (forceCode) {
    return (
      <pre
        data-testid="universal-code-view"
        className={cn("p-4 font-mono text-xs leading-relaxed text-fg whitespace-pre-wrap break-words", className)}
      >
        {resolvedText}
      </pre>
    );
  }

  const mediaErrorCard = mediaError ? (
    <div
      role="alert"
      data-testid="universal-media-error"
      className="flex w-full max-w-md flex-col items-center gap-2 rounded-xl border border-err/40 bg-err/10 p-4 text-center"
    >
      <p className="text-xs font-medium text-fg">{mediaError}</p>
      <div className="flex flex-wrap items-center justify-center gap-2">
        <Button
          type="button"
          size="xs"
          variant="outline"
          onClick={() => {
            setMediaError(null);
            setMediaNonce((n) => n + 1);
          }}
        >
          <RotateCcw className="size-3" aria-hidden="true" />
          {t.retry}
        </Button>
        <Button type="button" size="xs" variant="outline" onClick={triggerDownload}>
          <Download className="size-3" aria-hidden="true" />
          {t.download}
        </Button>
      </div>
    </div>
  ) : null;

  if (kind === "video") {
    return (
      <div className={cn("flex flex-col items-center gap-3 p-4", className)} data-testid="universal-video-preview">
        {mediaErrorCard ? (
          mediaErrorCard
        ) : mediaUrl ? (
          <video
            key={`${mediaUrl}-${mediaNonce}`}
            controls
            playsInline
            src={mediaUrl}
            onError={() => setMediaError(t.mediaLoadError)}
            onStalled={() => setMediaError(t.mediaLoadError)}
            className="max-h-[65vh] w-full rounded-xl border border-border bg-black"
          />
        ) : (
          fallbackCard
        )}
      </div>
    );
  }

  if (kind === "audio") {
    return (
      <div className={cn("flex flex-col items-center justify-center gap-4 p-6", className)} data-testid="universal-audio-preview">
        <div className="flex w-full max-w-md flex-col items-center gap-3 rounded-2xl border border-border bg-surface2/50 p-5">
          <div className="flex size-12 items-center justify-center rounded-full border border-border bg-surface">
            <Music className="size-5 text-fg2" aria-hidden="true" />
          </div>
          <div className="text-center">
            <p className="font-mono text-xs font-semibold text-fg">{name}</p>
            <p className="text-2xs text-mutedfg">
              {mime}
              {sizeBytes != null ? ` · ${formatBytes(sizeBytes)}` : ""}
            </p>
          </div>
          {mediaErrorCard ? (
            mediaErrorCard
          ) : mediaUrl ? (
            <audio
              key={`${mediaUrl}-${mediaNonce}`}
              controls
              src={mediaUrl}
              onError={() => setMediaError(t.mediaLoadError)}
              onStalled={() => setMediaError(t.mediaLoadError)}
              className="w-full"
            />
          ) : null}
        </div>
      </div>
    );
  }

  if (kind === "image") {
    return (
      <div className={cn("flex flex-col gap-2 p-3", className)} data-testid="universal-image-preview">
        <div className="flex items-center justify-end gap-1">
          <Button type="button" size="xs" variant="outline" onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.25).toFixed(2))))} aria-label={t.zoomOut}>
            <ZoomOut className="size-3.5" aria-hidden="true" />
          </Button>
          <span className="min-w-10 text-center font-mono text-2xs text-mutedfg">{Math.round(zoom * 100)}%</span>
          <Button type="button" size="xs" variant="outline" onClick={() => setZoom((z) => Math.min(3, Number((z + 0.25).toFixed(2))))} aria-label={t.zoomIn}>
            <ZoomIn className="size-3.5" aria-hidden="true" />
          </Button>
        </div>
        <div className="thin-scroll flex min-h-0 flex-1 items-center justify-center overflow-auto p-2">
          {mediaUrl ? (
            <img
              src={mediaUrl}
              alt={name}
              style={{ transform: `scale(${zoom})`, transformOrigin: "center center" }}
              className="max-h-[65vh] max-w-full rounded-lg border border-border object-contain transition-transform"
            />
          ) : (
            fallbackCard
          )}
        </div>
      </div>
    );
  }

  if (kind === "pdf") {
    return (
      <div className={cn("flex min-h-0 flex-1 flex-col", className)} data-testid="universal-pdf-preview">
        <div className="flex items-center justify-end gap-1.5 border-b border-border bg-surface2/40 px-3 py-1.5">
          {mediaUrl ? (
            <a
              href={mediaUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1 rounded-md border border-border bg-surface px-2 py-1 text-xs font-medium text-fg hover:bg-hover"
            >
              <ExternalLink className="size-3" aria-hidden="true" />
              {t.open}
            </a>
          ) : null}
          <Button type="button" size="xs" variant="outline" onClick={triggerDownload}>
            <Download className="size-3" aria-hidden="true" />
            {t.download}
          </Button>
        </div>
        {mediaUrl ? (
          <div className="relative min-h-[65vh] flex-1 bg-canvas">
            {pdfReady ? null : <p role="status" className="mono-late pointer-events-none absolute inset-0 grid place-items-center text-xs text-mutedfg">{t.loading}</p>}
            <iframe
              src={mediaUrl}
              title={name}
              style={{ colorScheme: dark ? "dark" : "light" }}
              onLoad={() => setPdfReady(true)}
              className={cn("h-full min-h-[65vh] w-full border-0 bg-canvas transition-opacity", pdfReady ? "opacity-100" : "opacity-0")}
            />
          </div>
        ) : (
          fallbackCard
        )}
      </div>
    );
  }

  if (kind === "html" || kind === "svg") {
    return (
      <SandboxedHtmlPreview
        title={name}
        code={resolvedText}
        testId={htmlTestId ?? (kind === "svg" ? "universal-svg-iframe" : "universal-html-iframe")}
        className={cn("h-full min-h-[55vh] bg-canvas", className)}
      />
    );
  }

  if (kind === "mermaid") {
    return (
      <div className={cn("p-4", className)} data-testid="universal-mermaid-preview">
        <InlineDiagram kind="mermaid" code={resolvedText} compactHeader />
      </div>
    );
  }

  if (kind === "csv") {
    const delimiter = name.toLowerCase().endsWith(".tsv") || mime.includes("tab-separated") ? "\t" : ",";
    const rows = parseDelimitedTable(resolvedText, delimiter);
    return <DataTableView rows={rows} testId="universal-csv-table" />;
  }

  if (kind === "markdown") {
    return (
      <div className={cn("md artifact-md mx-auto w-full max-w-[720px] px-5 py-4", className)} data-testid="universal-markdown-preview">
        <MarkdownErrorBoundary fallback={resolvedText}>
          <ReactMarkdown remarkPlugins={[remarkGfm]} components={sharedMarkdownElements}>
            {resolvedText}
          </ReactMarkdown>
        </MarkdownErrorBoundary>
      </div>
    );
  }

  if (kind === "json") {
    let formatted = resolvedText;
    try {
      formatted = JSON.stringify(JSON.parse(resolvedText), null, 2);
    } catch { /* show raw text */ }
    return (
      <pre
        data-testid="universal-json-preview"
        className={cn("p-4 font-mono text-xs leading-relaxed text-fg whitespace-pre-wrap break-words", className)}
      >
        {formatted}
      </pre>
    );
  }

  if (kind === "code") {
    return (
      <pre
        data-testid="universal-code-view"
        className={cn("p-4 font-mono text-xs leading-relaxed text-fg whitespace-pre-wrap break-words", className)}
      >
        {resolvedText}
      </pre>
    );
  }

  if (effectiveBytes && (kind === "spreadsheet" || kind === "docx" || kind === "pptx" || kind === "model3d")) {
    const lazyLoader = (
      <div className="mono-late flex items-center justify-center p-8 text-xs text-mutedfg">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        {t.loading}
      </div>
    );
    const ab = effectiveBytes.buffer;
    return (
      <Guard fallback={fallbackCard}>
        <Suspense fallback={lazyLoader}>
          {kind === "spreadsheet" ? <SpreadsheetViewer name={name} buffer={ab} /> : null}
          {kind === "docx" ? <DocxViewer name={name} buffer={ab} /> : null}
          {kind === "pptx" ? <PptxViewer buffer={ab} /> : null}
          {kind === "model3d" ? <ThreeDViewer name={name} buffer={ab} /> : null}
        </Suspense>
      </Guard>
    );
  }

  return fallbackCard;
}
