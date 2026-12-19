// HTTP plumbing shared by the API client: base path, CSRF token, raw-JSON coercion and SSE reading.

let monoApiBasePrefix = "";
export function setMonoApiBasePrefix(prefix: string): void {
  let end = prefix.length;
  while (end > 0 && prefix.charCodeAt(end - 1) === 47) end -= 1;
  monoApiBasePrefix = prefix.slice(0, end);
}
export function getMonoApiBasePrefix(): string {
  return monoApiBasePrefix;
}
export function prefixApiUrl(url: string): string {
  return url.startsWith("/api/") && monoApiBasePrefix ? `${monoApiBasePrefix}${url}` : url;
}

export function buildWorkspaceFileUrl(
  path: string,
  options?: { soulId?: string; pluginId?: string; download?: boolean },
): string {
  const params = new URLSearchParams();
  params.set("path", path);
  if (options?.soulId) params.set("soul_id", options.soulId);
  if (options?.pluginId) params.set("plugin_id", options.pluginId);
  if (options?.download) params.set("download", "1");
  return prefixApiUrl(`/api/workspace/file?${params.toString()}`);
}

export function isMockApi(): boolean {
  // Consumer-neutral mock switch: localStorage only, so the same source runs
  // under Vite and other bundlers/consumers without build-tool env leaks.
  // Set localStorage mono_mock_api=1 to preview.
  try {
    return typeof localStorage !== "undefined" && localStorage.getItem("mono_mock_api") === "1";
  } catch {
    return false;
  }
}

let csrfToken: string | null = null;
export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}
export function readCsrf(): string {
  if (csrfToken) return csrfToken;
  if (typeof document !== "undefined") {
    const meta = document.querySelector<HTMLMetaElement>('meta[name="mono-csrf"]');
    if (meta?.content) return meta.content;
  }
  return "";
}

export type Raw = Record<string, unknown>;
export const rec = (v: unknown): Raw => (v && typeof v === "object" ? (v as Raw) : {});
export const str = (v: unknown, fallback = ""): string =>
  typeof v === "string" ? v : v == null ? fallback : String(v);
export const arr = <T,>(v: unknown): T[] => (Array.isArray(v) ? (v as T[]) : []);

export class ApiRequestError extends Error {
  readonly status: number;
  readonly code?: string;
  constructor(message: string, status: number, code?: string) {
    super(message);
    this.name = "ApiRequestError";
    this.status = status;
    this.code = code;
  }
}

export const json = (body: unknown): RequestInit => ({ headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
export const post = (body?: unknown): RequestInit => (body === undefined ? { method: "POST" } : { method: "POST", ...json(body) });

/** Parse an SSE fetch response body, calling onEvent for each parsed data payload. */
export async function readSseStream(
  res: Response,
  onEvent: (data: Raw) => void,
): Promise<void> {
  const reader = res.body?.getReader();
  if (!reader) throw new Error("Streaming not supported by this response");
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.indexOf("\n\n")) >= 0) {
      const chunk = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 2);
      let eventType = "";
      for (const line of chunk.split("\n")) {
        if (line.startsWith("event:")) {
          eventType = line.slice(6).trim();
          continue;
        }
        if (!line.startsWith("data:")) continue;
        const payload = line.slice(5).trim();
        if (!payload || payload === "[DONE]") continue;
        try {
          const parsed = JSON.parse(payload) as Raw;
          if (eventType && !parsed.type) parsed.type = eventType;
          onEvent(parsed);
        } catch { /* skip partial */ }
      }
    }
  }
}
