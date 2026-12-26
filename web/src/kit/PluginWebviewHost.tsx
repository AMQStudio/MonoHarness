import { useEffect, useRef, useState } from "react";
import { THEME } from "./tokens";
import { useMonoApi } from "./MonoClientProvider";
import { useStore } from "../store";
import { DICTS } from "../i18n";
import type { PluginContext, PluginContribution } from "../api/types";
import type { FilePreview } from "../store";
import { cn } from "../lib/utils";
import { findPanel, panelKey } from "./SidePanel";
import { prefixApiUrl } from "../api/http";

/** Host URL of one plugin blob; a plugin can only address its own blobs. */
export function pluginBlobUrl(pluginId: string, handle: string, soulId?: string | null): string {
  const whose = soulId ? `?soul_id=${encodeURIComponent(soulId)}` : "";
  return prefixApiUrl(`/api/plugins/${encodeURIComponent(pluginId)}/blob/${encodeURIComponent(handle)}${whose}`);
}

/** Saves a plugin blob through the authenticated host origin (`mono:download`). */
export function downloadPluginBlob(pluginId: string, handle: string, name?: string, soulId?: string | null): void {
  const a = document.createElement("a");
  a.href = pluginBlobUrl(pluginId, handle, soulId);
  if (name) a.download = name;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
}

/** Opens a plugin view in the side panel by id (`mono:open_panel`). */
export function openPluginPanelById(panelId: string): void {
  const s = useStore.getState();
  const match = findPanel(s.contributions, panelId);
  if (match) s.openPanel(panelKey(match));
}

/**
 * Renders a `plugin:<plugin_id>/<kind>` message part using the plugin's
 * declared `message_parts` webview renderer, or a host fallback card with
 * title/name, mime type, and an Open/Download link when `blob_handle` is set.
 */
export function PluginMessagePartCard({
  partType,
  pluginId,
  partKind,
  data,
}: {
  partType: string;
  pluginId: string;
  partKind: string;
  data: unknown;
}) {
  const match = useStore((s) =>
    s.contributions?.message_parts?.find((c) => c.plugin_id === pluginId && c.id === partKind && Boolean(c.entry)),
  );
  const soulId = useStore((s) => s.activeSoulId);
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  if (match) {
    return (
      <div data-testid="plugin-part-webview" data-part-type={partType}>
        <PluginWebviewHost
          contribution={match}
          embedded
          part={data}
        />
      </div>
    );
  }
  const obj = data && typeof data === "object" ? (data as Record<string, unknown>) : {};
  const label =
    (typeof obj.title === "string" && obj.title.trim()) ||
    (typeof obj.name === "string" && obj.name.trim()) ||
    partType;
  const mime = typeof obj.mime === "string" && obj.mime.trim() ? obj.mime.trim() : undefined;
  const blobHandle =
    typeof obj.blob_handle === "string" && obj.blob_handle.trim() ? obj.blob_handle.trim() : undefined;
  const blobUrl = blobHandle ? pluginBlobUrl(pluginId, blobHandle, soulId) : undefined;
  return (
    <div
      data-testid="plugin-part-fallback"
      data-part-type={partType}
      className="flex max-w-md items-center justify-between gap-3 rounded-xl border border-border bg-surface2/60 px-3 py-2.5 text-sm"
    >
      <div className="min-w-0">
        <p className="truncate font-medium text-fg">{label}</p>
        {mime ? <p className="truncate text-xs text-mutedfg">{mime}</p> : null}
      </div>
      {blobUrl ? (
        <a
          href={blobUrl}
          target="_blank"
          rel="noopener noreferrer"
          className="shrink-0 rounded-lg border border-border bg-surface px-2.5 py-1 text-xs font-medium text-fg hover:bg-hover"
          data-testid="plugin-part-fallback-link"
        >
          {t.open}
        </a>
      ) : null}
    </div>
  );
}

export interface PluginRefPayload {
  label?: string;
  value?: string;
  id?: string;
  title?: string;
  kind?: string;
  text?: string;
}

/** `mono:preview` from a plugin: a blob `handle` of that plugin, or inline `text`. */
export interface PluginPreviewRequest {
  name?: string;
  mime?: string;
  handle?: string;
  text?: string;
}

interface PluginBridgeMessage {
  type: "mono:ready" | "mono:invoke" | "mono:open_panel" | "mono:insert_ref" | "mono:preview" | "mono:download" | "mono:set_context" | "mono:resize";
  context?: PluginContext | null;
  reqId?: string;
  handle?: string;
  height?: number;
  name?: string;
  capability?: string;
  payload?: unknown;
  panelId?: string;
  ref?: PluginRefPayload;
  preview?: PluginPreviewRequest;
}

/**
 * Posts a message to the opaque-origin plugin frame. Per the WHATWG
 * HTML Standard, a document sandboxed without `allow-same-origin` has
 * an opaque origin serialised as "null": browsers reject a "null"
 * targetOrigin (SyntaxError in Chromium) and silently drop the page
 * origin, so delivery requires "*". The target is scoped strictly to
 * this frame's own contentWindow, and incoming messages are pinned by
 * both event.source and event.origin === "null" in the listener below.
 */
function postToOpaqueSandbox(target: Window | null | undefined, message: unknown): void {
  target?.postMessage(message, "*"); // NOSONAR
}

/** Limits of what a view inside a message, a menu or a settings page can ask for. */
const MIN_EMBEDDED = 44;
const MAX_EMBEDDED = 560;

/** A view that never says `mono:ready` is shown this long after its load, and at the latest. */
const READY_AFTER_LOAD_MS = 450;
const READY_HARD_TIMEOUT_MS = 2500;

/**
 * VS Code-style plugin webview host. Renders the plugin UI in an opaque
 * sandboxed iframe (`sandbox="allow-scripts"`, no `allow-same-origin`),
 * pushes `{type:"mono:theme"}` and `{type:"mono:context"}` on mount/changes,
 * forwards `{type:"mono:event"}` notifications, and bridges
 * `{type:"mono:invoke"}` → POST /api/plugins/:id/ui/invoke →
 * `{type:"mono:invoke_result"}`, plus `{type:"mono:open_panel"}`,
 * `{type:"mono:insert_ref"}`, and `{type:"mono:preview"}`. `{type:"mono:ready"}` says that it is
 * painted in the theme it was given; it stays hidden until then.
 */
export function PluginWebviewHost({
  contribution, soulId, embedded = false, tall = false, onInsertRef, onPreview, onContextSet, lastEvent, part,
}: {
  contribution: PluginContribution;
  /** The assistant it is about, when that is not the one of the open chat; `null` for all of them. */
  soulId?: string | null;
  /** Inline in a turn, a menu or a settings page; otherwise it fills its container. */
  embedded?: boolean;
  /** Room for a view with a list to choose from. */
  tall?: boolean;
  onInsertRef?: (ref: PluginRefPayload) => void;
  /** Replaces the side panel as the place where `mono:preview` files open. */
  onPreview?: (preview: FilePreview) => void;
  /** Called after the plugin attached something to the conversation, or removed it. */
  onContextSet?: () => void;
  lastEvent?: { event: string; payload?: unknown } | null;
  part?: unknown;
}) {
  const api = useMonoApi();
  const theme = useStore((s) => s.theme);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const activeSoulId = useStore((s) => (soulId === undefined ? s.activeSoulId : soulId));
  const activePlace = useStore((s) => s.activePlace);
  const t = DICTS[resolvedLocale];
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [ready, setReady] = useState(false);
  /** What the view says it needs; only a view inside something else is as high as that. */
  const [height, setHeight] = useState<number | null>(null);
  const pluginId = contribution.plugin_id;
  const entry = contribution.entry ?? "";
  const frameSrc = prefixApiUrl(`/api/plugins/${encodeURIComponent(pluginId)}/ui/${entry}`);

  useEffect(() => {
    setLoaded(false);
    setReady(false);
    const hardTimer = window.setTimeout(() => setReady(true), READY_HARD_TIMEOUT_MS);
    return () => window.clearTimeout(hardTimer);
  }, [frameSrc]);

  useEffect(() => {
    if (!loaded || ready) return;
    // Plugins that do not send mono:ready still appear shortly after load.
    const fallbackTimer = window.setTimeout(() => setReady(true), READY_AFTER_LOAD_MS);
    return () => window.clearTimeout(fallbackTimer);
  }, [loaded, ready]);

  const dark =
    theme === "dark" ||
    (theme === "system" && typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches);

  function postTheme() {
    postToOpaqueSandbox(frameRef.current?.contentWindow, {
      type: "mono:theme",
      mode: dark ? "dark" : "light",
      tokens: THEME[dark ? "dark" : "light"],
    });
  }

  // What this plugin attached to the conversation; undefined until it is known.
  const attached = useStore((s) => s.contexts.find((c) => c.plugin_id === pluginId)?.label);
  const [context, setContext] = useState<PluginContext | null | undefined>(undefined);
  useEffect(() => {
    let stale = false;
    const load = activePlace ? api.getContext(pluginId, activePlace).catch(() => null) : Promise.resolve(null);
    void load.then((value) => { if (!stale) setContext(value); });
    return () => { stale = true; };
  }, [api, pluginId, activePlace, attached]);

  function postContext() {
    if (context === undefined) return;
    postToOpaqueSandbox(frameRef.current?.contentWindow, {
      type: "mono:context",
      soul_id: activeSoulId,
      session_place: activePlace,
      context,
      locale: resolvedLocale,
      theme: dark ? "dark" : "light",
      ...(part !== undefined ? { part } : {}),
    });
  }

  useEffect(() => { postTheme(); }, [pluginId, entry, dark]);
  useEffect(() => { postContext(); }, [pluginId, entry, activeSoulId, activePlace, resolvedLocale, dark, part, context]);
  useEffect(() => {
    if (!lastEvent) return;
    postToOpaqueSandbox(frameRef.current?.contentWindow, {
      type: "mono:event",
      event: lastEvent.event,
      payload: lastEvent.payload,
    });
  }, [lastEvent]);

  useEffect(() => {
    const onMessage = (ev: MessageEvent) => {
      // Opaque-origin sandbox: accept only messages from our own frame,
      // verified by both source window and serialised origin ("null").
      if (ev.source !== frameRef.current?.contentWindow || ev.origin !== "null") return;
      const data = ev.data as PluginBridgeMessage | null;
      if (!data) return;
      if (data.type === "mono:ready") {
        setReady(true);
        return;
      }
      if (data.type === "mono:open_panel") {
        if (typeof data.panelId === "string" && data.panelId) openPluginPanelById(data.panelId);
        return;
      }
      if (data.type === "mono:insert_ref") {
        if (data.ref && typeof data.ref === "object") onInsertRef?.(data.ref);
        return;
      }
      if (data.type === "mono:download") {
        // The opaque frame has no session; the host downloads from its own origin.
        if (typeof data.handle === "string" && data.handle) downloadPluginBlob(pluginId, data.handle, data.name, activeSoulId);
        return;
      }
      if (data.type === "mono:preview") {
        const req = data.preview;
        if (!req || typeof req !== "object") return;
        const str = (v: unknown) => (typeof v === "string" && v ? v : undefined);
        const handle = str(req.handle);
        (onPreview ?? useStore.getState().setPluginPreview)({
          name: str(req.name),
          mime: str(req.mime),
          text: str(req.text),
          streamUrl: handle ? pluginBlobUrl(pluginId, handle, activeSoulId) : undefined,
        });
        return;
      }
      if (data.type === "mono:resize") {
        if (typeof data.height === "number" && Number.isFinite(data.height)) setHeight(Math.min(MAX_EMBEDDED, Math.max(MIN_EMBEDDED, Math.ceil(data.height))));
        return;
      }
      if (data.type === "mono:set_context") {
        // Only a person can attach something: the click in the frame counts for this page as well.
        if (navigator.userActivation && !navigator.userActivation.isActive) return;
        const next = data.context;
        if (next !== null && (typeof next?.id !== "string" || typeof next.label !== "string")) return;
        void useStore.getState().setContext(pluginId, next).then((done) => { if (done) onContextSet?.(); });
        return;
      }
      if (data.type !== "mono:invoke") return;
      const reqId = data.reqId;
      void api.pluginUiInvoke(pluginId, data.capability ?? "", data.payload, activeSoulId ?? undefined, activePlace ?? undefined)
        .then((envelope) => {
          // The HTTP envelope is {ok, result, receipt}; the frame gets only the result.
          const res = (envelope ?? {}) as { ok?: boolean; result?: unknown; error?: unknown; detail?: unknown };
          const ok = res.ok !== false;
          postToOpaqueSandbox(frameRef.current?.contentWindow, {
            type: "mono:invoke_result",
            reqId,
            ok,
            ...(ok ? { result: res.result ?? envelope } : { error: String(res.detail ?? res.error ?? "invoke failed") }),
          });
        })
        .catch((e: unknown) => {
          postToOpaqueSandbox(frameRef.current?.contentWindow, {
            type: "mono:invoke_result",
            reqId,
            ok: false,
            error: e instanceof Error ? e.message : String(e),
          });
        });
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [api, pluginId, activeSoulId, activePlace, onInsertRef, onPreview, onContextSet]);

  return (
    <div
      className={cn("relative overflow-hidden bg-canvas", embedded ? cn("rounded-2xl", height === null && (tall ? "h-80" : "h-48")) : "h-full")}
      style={embedded && height !== null ? { height } : undefined}
      data-testid={embedded ? "plugin-webview-embedded" : undefined}
    >
      {ready ? null : <p role="status" className="mono-late pointer-events-none absolute inset-0 grid place-items-center text-xs text-mutedfg">{t.loading}</p>}
      <iframe
        ref={frameRef}
        data-testid="plugin-webview-frame"
        title={contribution.title}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        src={frameSrc}
        style={{ colorScheme: dark ? "dark" : "light" }}
        className={cn("relative h-full w-full border-0 transition-opacity", ready ? "opacity-100" : "opacity-0")}
        onLoad={() => { setLoaded(true); postTheme(); postContext(); }}
      />
    </div>
  );
}
