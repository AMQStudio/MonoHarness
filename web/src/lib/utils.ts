import { DICTS } from "../i18n";

export function cn(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(" ");
}

/** Shared keyboard-focus ring for raw interactive elements (ui/button carries its own). */
export const focusRing =
  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-fg/50";

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** Platform shortcut hint for the mod key (`⌘` on Apple platforms, `Ctrl` elsewhere). */
export function modHintCombo(platform?: string): string {
  const p =
    platform ??
    (typeof navigator !== "undefined" ? (navigator.platform ?? "") : "");
  return /Mac|iPhone|iPad/.test(p) ? "⌘K" : "Ctrl+K";
}

/** Platform shortcut hint for mod+shift+comma (`⌘⇧,` on Apple platforms). */
export function modShiftHintCombo(platform?: string): string {
  const p =
    platform ??
    (typeof navigator !== "undefined" ? (navigator.platform ?? "") : "");
  return /Mac|iPhone|iPad/.test(p) ? "⌘⇧," : "Ctrl+Shift+,";
}

const FULL_EFFORT_SCALE = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const LEGACY_EFFORT_SCALE = ["low", "medium", "high"];

/** True for a canonical effort value on the full ladder (preserved even when a model omits it). */
export function isKnownEffort(value: string | undefined | null): boolean {
  return Boolean(value && FULL_EFFORT_SCALE.includes(value.trim().toLowerCase()));
}

/** Canonical wire value for a provider-reported reasoning effort label. */
function canonicalEffort(raw: string): string {
  const v = raw.trim().toLowerCase().replace(/[\s-]+/g, "_");
  if (v === "extra_high" || v === "extrahigh" || v === "x_high") return "xhigh";
  if (v === "none" || v === "no" || v === "disabled") return "off";
  return v;
}

/**
 * Picks `target` (canonicalized) when present in `supported`, otherwise the nearest
 * supported level on `FULL_EFFORT_SCALE` (breaking equal-distance ties upward so e.g.
 * `medium` maps to `high` on an `off/low/high/max` ladder).
 */
export function nearestSupportedEffort(
  target: string | undefined | null,
  supported: readonly string[],
): string {
  if (supported.length === 0) return target?.trim() ?? "";
  const normalizedSupported = supported.map(canonicalEffort).filter((v) => v.length > 0);
  if (normalizedSupported.length === 0) return target?.trim() ?? "";
  const want = target ? canonicalEffort(target) : "";
  if (want && normalizedSupported.includes(want)) return want;
  const wantIdx = FULL_EFFORT_SCALE.indexOf(want);
  if (wantIdx >= 0) {
    let best: string | null = null;
    let bestDist = Number.POSITIVE_INFINITY;
    let bestIdx = -1;
    for (const s of normalizedSupported) {
      const idx = FULL_EFFORT_SCALE.indexOf(s);
      if (idx < 0) continue;
      const dist = Math.abs(idx - wantIdx);
      if (dist < bestDist || (dist === bestDist && idx > bestIdx)) {
        best = s;
        bestDist = dist;
        bestIdx = idx;
      }
    }
    if (best) return best;
  }
  return normalizedSupported.find((v) => v !== "off") ?? normalizedSupported[0];
}

/**
 * Reasoning-effort options for the selected model:
 * - `[]` when the model reports `supports_reasoning === false`
 * - ONLY the model's canonicalized `efforts` when provided (never adding unsupported levels)
 * - `["low", "medium", "high"]` when `supports_reasoning === true` without `efforts`
 * - full scale otherwise when model metadata is unknown.
 * When `efforts` is absent on a reasoning-capable/unknown model, an unlisted stored `current`
 * value is preserved first.
 */
export function effortOptionsForModel(
  model: { supports_reasoning?: boolean; efforts?: string[] } | null | undefined,
  current: string,
): string[] {
  if (model?.supports_reasoning === false) {
    return [];
  }
  const advertised = (model?.efforts ?? [])
    .map(canonicalEffort)
    .filter((v) => v.length > 0);
  if (advertised.length > 0) {
    return [...new Set(advertised)];
  }
  let options: string[];
  if (model?.supports_reasoning === true) {
    options = [...LEGACY_EFFORT_SCALE];
  } else {
    options = [...FULL_EFFORT_SCALE];
  }
  if (current && !options.includes(current)) {
    options = [current, ...options];
  }
  return options;
}

export function displaySessionTitle(
  session: { title?: string | null; place?: string | null } | null | undefined,
  fallback: string,
): string {
  if (!session) return fallback;
  const raw = session.title?.trim() ?? "";
  // Server-side placeholder titles ("New chat" in any UI locale) are not real titles.
  const placeholder = Object.values(DICTS).some((d) => d.newChat === raw);
  if (!raw || placeholder || (session.place && raw === session.place) || /^(web|cli|tui):/i.test(raw)) {
    return fallback;
  }
  return raw;
}

export const MAX_ATTACHMENT_BYTES = 50 * 1024 * 1024;

export function sortSessionsRecentFirst<T extends { last_activity_ms?: number; updated_at?: string; created_at?: string }>(
  sessions: readonly T[],
): T[] {
  const ts = (s: T) => {
    if (typeof s.last_activity_ms === "number" && Number.isFinite(s.last_activity_ms)) return s.last_activity_ms;
    const u = s.updated_at ? Date.parse(s.updated_at) : Number.NaN;
    if (Number.isFinite(u)) return u;
    const c = s.created_at ? Date.parse(s.created_at) : Number.NaN;
    return Number.isFinite(c) ? c : 0;
  };
  return [...sessions].sort((a, b) => ts(b) - ts(a));
}

export function sortArtifactsPinnedFirst<
  T extends { pinned?: boolean; updated_at_ms?: number; updated_at?: string; created_at?: string },
>(artifacts: readonly T[]): T[] {
  const ts = (a: T) => {
    if (typeof a.updated_at_ms === "number" && Number.isFinite(a.updated_at_ms)) return a.updated_at_ms;
    const u = a.updated_at ? Date.parse(a.updated_at) : Number.NaN;
    if (Number.isFinite(u)) return u;
    const c = a.created_at ? Date.parse(a.created_at) : Number.NaN;
    return Number.isFinite(c) ? c : 0;
  };
  return [...artifacts].sort((a, b) => {
    const pinDiff = Number(Boolean(b.pinned)) - Number(Boolean(a.pinned));
    if (pinDiff !== 0) return pinDiff;
    return ts(b) - ts(a);
  });
}

export function trimSlashes(value: string): string {
  let start = 0;
  let end = value.length;
  while (start < end && value.charCodeAt(start) === 47) start += 1;
  while (end > start && value.charCodeAt(end - 1) === 47) end -= 1;
  return start === 0 && end === value.length ? value : value.slice(start, end);
}

function extractMermaidTitle(trimmed: string): string | null {
  const lines = trimmed.split("\n");
  for (const line of lines) {
    const lower = line.toLowerCase();
    const accIdx = lower.indexOf("acctitle");
    if (accIdx >= 0) {
      const after = line.slice(accIdx + 8).trimStart();
      if (after.startsWith(":")) {
        const val = after.slice(1).trim();
        if (val) return val.slice(0, 72);
      }
    }
  }
  for (const line of lines) {
    const stripped = line.trimStart();
    if (stripped.length > 5 && stripped.slice(0, 5).toLowerCase() === "title") {
      const rest = stripped.slice(5);
      if (rest.length > 0 && (rest[0] === " " || rest[0] === "\t")) {
        const val = rest.trim();
        if (val) return val.slice(0, 72);
      }
    }
  }
  return null;
}

export function extractDiagramTitle(code: string, kind: string, fallback: string): string {
  const trimmed = code.trim();
  if (!trimmed) return fallback;
  if (kind === "html" || /^\s*<!doctype|^\s*<html/i.test(trimmed)) {
    const titleMatch = trimmed.match(/<title[^>]*>([^<]+)<\/title>/i) ?? trimmed.match(/<h[1-3][^>]*>([^<]+)<\/h[1-3]>/i);
    if (titleMatch?.[1]?.trim()) return titleMatch[1].trim().slice(0, 72);
    return fallback;
  }
  if (kind === "mermaid") {
    const mermaidTitle = extractMermaidTitle(trimmed);
    if (mermaidTitle) return mermaidTitle;
    const firstLine = trimmed.split("\n")[0]?.trim() ?? "";
    if (firstLine) return `Diagram — ${firstLine.slice(0, 48)}`;
  }
  const mdHeading = trimmed.match(/^#{1,3}\s+(.+)/m);
  if (mdHeading?.[1]?.trim()) return mdHeading[1].trim().slice(0, 72);
  return fallback;
}

const KNOWN_DOT_EXTENSIONS_OR_TLDS = new Set([
  "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts",
  "rs", "py", "go", "rb", "java", "c", "cpp", "h", "hpp", "cs", "php", "swift", "kt",
  "md", "mdx", "txt", "json", "jsonc", "toml", "yaml", "yml", "xml", "csv", "tsv", "sql", "sh", "bash", "zsh",
  "html", "htm", "css", "scss", "sass", "less", "svg", "vue", "svelte", "astro",
  "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico",
  "mp4", "webm", "mov", "m4v", "mp3", "wav", "ogg", "m4a", "flac", "aac",
  "pdf", "doc", "docx", "xls", "xlsx", "ods", "ppt", "pptx",
  "obj", "stl", "gltf", "glb", "zip", "tar", "gz", "wasm", "lock", "log", "env", "ini", "conf",
  "com", "net", "org", "io", "dev", "ai", "app", "edu", "gov", "co", "uk", "de", "id", "xyz",
]);

function isWhitespaceChar(ch: string): boolean {
  return ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f" || ch === "\v";
}

function isAsciiAlnum(ch: string): boolean {
  const code = ch.charCodeAt(0);
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

function isAlphabeticChar(ch: string): boolean {
  return /^\p{L}$/u.test(ch);
}

function isLowercaseAlpha(ch: string): boolean {
  return isAlphabeticChar(ch) && ch === ch.toLowerCase() && ch !== ch.toUpperCase();
}

function trailingNonWsToken(text: string): string {
  for (let i = text.length - 1; i >= 0; i -= 1) {
    if (isWhitespaceChar(text[i])) return text.slice(i + 1);
  }
  return text;
}

function leadingNonWsToken(text: string): string {
  for (let i = 0; i < text.length; i += 1) {
    if (isWhitespaceChar(text[i])) return text.slice(0, i);
  }
  return text;
}

function isKnownDotSuffix(next: string): boolean {
  let end = 0;
  while (end < next.length && isAsciiAlnum(next[end])) end += 1;
  if (end === 0) return false;
  return KNOWN_DOT_EXTENSIONS_OR_TLDS.has(next.slice(0, end).toLowerCase());
}

/**
 * Appends a reasoning chunk to `prev`, inserting a single space at sentence
 * boundaries (`.`, `!`, or `?` followed by an alphabetic char without leading
 * whitespace) while preserving decimals, filenames, and URLs.
 */
export function appendReasoningChunk(prev: string, next: string): string {
  if (!prev || !next) return prev + next;
  // Guard against duplicate adjacent reasoning tokens/phrases emitted by dual
  // upstream delta streams (e.g. "Need" + "Need" -> "Need", " web" + " web").
  if (next.trim().length >= 2 && /\p{L}/u.test(next) && prev.endsWith(next)) {
    return prev;
  }
  if (prev.length >= 4 && next.length > prev.length && next.startsWith(prev)) {
    return next;
  }
  const last = prev[prev.length - 1];
  if (last !== "." && last !== "!" && last !== "?") return prev + next;
  const first = next[0];
  if (!isAlphabeticChar(first)) return prev + next;
  if (last === "!") return `${prev} ${next}`;
  const prevToken = trailingNonWsToken(prev);
  if (last === "?") {
    if (prevToken.includes("://") || prevToken.startsWith("/")) return prev + next;
    return `${prev} ${next}`;
  }
  if (isLowercaseAlpha(first)) {
    if (
      prevToken.includes("://") ||
      prevToken.toLowerCase().startsWith("www.") ||
      prevToken.includes("/") ||
      prevToken.includes("\\")
    ) {
      return prev + next;
    }
    if (leadingNonWsToken(next).includes(".") || isKnownDotSuffix(next)) {
      return prev + next;
    }
    if (prevToken.slice(0, -1).includes(".")) {
      return prev + next;
    }
  }
  return `${prev} ${next}`;
}

/**
 * Linear-time display pass for reasoning text that may contain pre-concatenated
 * sentence boundaries such as `thought.Next` without mangling URLs, filenames, or decimals.
 */
export function normalizeReasoningSpacing(text: string): string {
  if (text.length < 3) return text;
  let out = "";
  let lastSlice = 0;
  for (let i = 1; i < text.length - 1; i += 1) {
    const ch = text[i];
    if (ch !== "." && ch !== "!" && ch !== "?") continue;
    const prevCh = text[i - 1];
    const nextCh = text[i + 1];
    const nextCode = nextCh.charCodeAt(0);
    if (nextCode < 65 || nextCode > 90) continue; // ASCII A-Z
    const afterNext = i + 2 < text.length ? text[i + 2] : "";
    const afterCode = afterNext ? afterNext.charCodeAt(0) : 0;
    const startsTitleWord = afterCode >= 97 && afterCode <= 122;
    const startsPronounI = nextCh === "I" && (afterNext === " " || afterNext === "'");
    if (!startsTitleWord && !startsPronounI) continue;
    const prevCode = prevCh.charCodeAt(0);
    const prevIsLowerOrDigitOrClose =
      (prevCode >= 97 && prevCode <= 122) ||
      (prevCode >= 48 && prevCode <= 57) ||
      prevCh === ")" ||
      prevCh === "\"" ||
      prevCh === "'";
    if (!prevIsLowerOrDigitOrClose) continue;
    out += `${text.slice(lastSlice, i + 1)} `;
    lastSlice = i + 1;
  }
  return lastSlice === 0 ? text : out + text.slice(lastSlice);
}

/** True when an error payload means the rolling usage window is exhausted (N8). */
export function isUsageWindowExceeded(parts: readonly (string | number | undefined | null)[]): boolean {
  const joined = parts.filter((p) => p !== undefined && p !== null && String(p).length > 0).join(" ").toLowerCase();
  return (
    joined.includes("usage_window_exceeded") ||
    joined.includes("usage window") ||
    joined.includes("window_exceeded") ||
    joined.includes("blockedwindow") ||
    joined.includes("blocked_window")
  );
}

/**
 * Extracts a human reset label from an error detail string (N8): an ISO
 * timestamp / clock time after a reset keyword, or a `retry_after` duration.
 * Returns null when nothing recognisable is present. Linear regexes only.
 */
export function extractUsageResetLabel(raw: string | undefined | null): string | null {
  if (!raw) return null;
  const iso = raw.match(/\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?/);
  const clock = raw.match(/\b\d{1,2}:\d{2}(?::\d{2})?\b/);
  const hasResetKw = /reset|retry[_\s-]*after|window/i.test(raw);
  if (iso && (hasResetKw || /resets?/i.test(raw.slice(Math.max(0, raw.indexOf(iso[0]) - 24))))) {
    const ms = Date.parse(iso[0].replace(" ", "T"));
    if (Number.isFinite(ms)) {
      return new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" }).format(new Date(ms));
    }
    return iso[0];
  }
  const retryAfter = raw.match(/retry[_\s-]*after[^0-9]{0,12}(\d{1,6})/i);
  if (retryAfter) {
    const secs = Number(retryAfter[1]);
    if (Number.isFinite(secs) && secs > 0) {
      if (secs < 90) return `in ${secs}s`;
      if (secs < 5400) return `in ${Math.round(secs / 60)}m`;
      return `in ${Math.max(1, Math.round(secs / 3600))}h`;
    }
  }
  if (clock && hasResetKw) return clock[0];
  return null;
}

/**
 * Media presentation mechanisms:
 * - `inline`: rendered live inside the chat bubble only; never enters the
 *   Artifacts Auto list.
 * - `artifact`: durable artifact delivered for the artifact pane.
 */
type MediaPresentation = "inline" | "artifact";

export function normalizeMediaPresentation(raw: string | undefined | null): MediaPresentation | undefined {
  if (raw === "inline") return "inline";
  if (raw === "artifact") return "artifact";
  return undefined;
}

export function isArtifactPresentation(item: { presentation?: string | null }): boolean {
  return normalizeMediaPresentation(item.presentation) === "artifact";
}

/** Minimal structural shape of a media delivery item for path/dedup helpers. */
interface MediaPathLike {
  path?: string;
  filename?: string;
  title?: string;
  handle?: string;
  id?: string;
  blob_ref?: string;
  url?: string;
}

/**
 * Full workspace path for a media item's Preview action (N4): prefers the
 * slash-containing candidate (`docs-audit3/anggaran.xlsx`) over a basename,
 * never resolves at the workspace root when a folder is known.
 */
export function mediaPreviewPath(item: MediaPathLike): string | undefined {
  const candidates = [item.path, item.filename, item.title]
    .map((v) => (typeof v === "string" ? v.trim() : ""))
    .filter(Boolean);
  const withDir = candidates.find((v) => v.includes("/"));
  if (withDir) return withDir;
  return candidates[0] || undefined;
}

/**
 * Actual workspace file path of a media item (vs a bare display filename):
 * an explicit `path`, or a slash-containing filename/title (N4). Content-only
 * items return undefined so artifact-content routing applies instead.
 */
export function mediaFilePath(item: MediaPathLike): string | undefined {
  if (item.path) return mediaPreviewPath(item);
  if (item.filename?.includes("/")) return item.filename;
  if (item.title?.includes("/")) return item.title;
  return undefined;
}

/** Every path/filename identity of a media item (for dedup against inline cards). */
export function mediaItemKeys(item: MediaPathLike): string[] {
  const keys: string[] = [];
  const push = (v: string | undefined) => {
    const t = v?.trim();
    if (t && !keys.includes(t)) keys.push(t);
  };
  push(item.path);
  push(item.handle);
  push(item.blob_ref);
  if (item.path && !item.path.includes("/")) push(item.filename);
  const base = mediaPreviewPath(item);
  if (base) push(base);
  return keys;
}

/** Deduplicates media items per path/handle/blob/id, keeping the first occurrence. */
export function dedupeMediaItems<T extends MediaPathLike>(items: readonly T[] | undefined): T[] {
  const out: T[] = [];
  const seen = new Set<string>();
  for (const item of items ?? []) {
    const keys = [...mediaItemKeys(item), ...(item.id ? [item.id] : [])];
    if (keys.some((k) => seen.has(k))) continue;
    for (const k of keys) seen.add(k);
    out.push(item);
  }
  return out;
}

/** Compact elapsed label: `45s`, `1m 12s`, `1h 2m`. */
export function formatElapsedShort(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}
