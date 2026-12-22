import { AnimatePresence, motion } from "motion/react";
import { X } from "lucide-react";
import { useEffect, useRef } from "react";
import { BRAND } from "./tokens";
import { useMonoApi } from "./MonoClientProvider";
import { useStore } from "../store";
import { DICTS } from "../i18n";
import type { PluginContribution } from "../api/types";
import { Button } from "./ui/button";
import { useStore as getStore } from "../store";
import { prefixApiUrl } from "../api/http";

/** Host URL of one plugin blob; a plugin can only address its own blobs. */
export function pluginBlobUrl(pluginId: string, handle: string): string {
  return prefixApiUrl(`/api/plugins/${encodeURIComponent(pluginId)}/blob/${encodeURIComponent(handle)}`);
}

/** Saves a plugin blob through the authenticated host origin (`mono:download`). */
export function downloadPluginBlob(pluginId: string, handle: string, name?: string): void {
  const a = document.createElement("a");
  a.href = pluginBlobUrl(pluginId, handle);
  if (name) a.download = name;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
}

/** Resolves a panel id across declared panel surfaces and opens it. */
export function openPluginPanelById(panelId: string): void {
  const s = getStore.getState();
  const c = s.contributions;
  if (!c) return;
  const all = [...c.chat_panels, ...c.right_panels, ...c.sidebar_views];
  const match = all.find((p) => p.id === panelId || `${p.plugin_id}:${p.id}` === panelId);
  if (match) s.setActivePluginPanel(match);
}

/** Shared `onOpenPanel` / `onPreview` handlers for every `PluginWebviewHost` mount. */
export function pluginHostCallbacks(): {
  onOpenPanel: (panelId: string) => void;
  onPreview: (preview: PluginPreviewPayload) => void;
} {
  return {
    onOpenPanel: openPluginPanelById,
    onPreview: (preview) => getStore.getState().setPluginPreview(preview),
  };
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
  if (match) {
    return (
      <div data-testid="plugin-part-webview" data-part-type={partType}>
        <PluginWebviewHost
          contribution={match}
          embedded
          part={data}
          {...pluginHostCallbacks()}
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
  const blobUrl = blobHandle ? pluginBlobUrl(pluginId, blobHandle) : undefined;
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
          className="shrink-0 rounded-lg border border-border bg-surface px-2.5 py-1 text-xs font-medium text-fg hover:bg-surface2"
          data-testid="plugin-part-fallback-link"
        >
          Open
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

/** What the host preview renders; `streamUrl` is always built by the host. */
export interface PluginPreviewPayload {
  name?: string;
  mime?: string;
  streamUrl?: string;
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
  type: "mono:invoke" | "mono:open_panel" | "mono:insert_ref" | "mono:preview" | "mono:download";
  reqId?: string;
  handle?: string;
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

function themeTokens(dark: boolean): Record<string, string> {
  return dark
    ? { paper: BRAND.paper, surface: BRAND.darkSurface, surface2: BRAND.darkSurface2, fg: BRAND.paper, border: "#2E2E2B", mutedfg: "#A8A59C" }
    : { paper: BRAND.paper, surface: "#FFFFFF", surface2: "#F1EFE8", fg: BRAND.carbon, border: "#D8D5CC", mutedfg: "#6F6D66" };
}

/**
 * VS Code-style plugin webview host. Renders the plugin UI in an opaque
 * sandboxed iframe (`sandbox="allow-scripts"`, no `allow-same-origin`),
 * pushes `{type:"mono:theme"}` and `{type:"mono:context"}` on mount/changes,
 * forwards `{type:"mono:event"}` notifications, and bridges
 * `{type:"mono:invoke"}` → POST /api/plugins/:id/ui/invoke →
 * `{type:"mono:invoke_result"}`, plus `{type:"mono:open_panel"}`,
 * `{type:"mono:insert_ref"}`, and `{type:"mono:preview"}`.
 */
export function PluginWebviewHost({
  contribution, embedded = false, open, onClose, onOpenPanel, onInsertRef, onPreview, lastEvent, part,
}: {
  contribution: PluginContribution;
  embedded?: boolean;
  open?: boolean;
  onClose?: () => void;
  onOpenPanel?: (panelId: string) => void;
  onInsertRef?: (ref: PluginRefPayload) => void;
  onPreview?: (preview: PluginPreviewPayload) => void;
  lastEvent?: { event: string; payload?: unknown } | null;
  part?: unknown;
}) {
  const api = useMonoApi();
  const theme = useStore((s) => s.theme);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const activePlace = useStore((s) => s.activePlace);
  const t = DICTS[resolvedLocale];
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const pluginId = contribution.plugin_id;
  const entry = contribution.entry ?? "";

  const dark =
    theme === "dark" ||
    (theme === "system" && typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches);

  function postTheme() {
    postToOpaqueSandbox(frameRef.current?.contentWindow, {
      type: "mono:theme",
      mode: dark ? "dark" : "light",
      tokens: themeTokens(dark),
    });
  }

  function postContext() {
    postToOpaqueSandbox(frameRef.current?.contentWindow, {
      type: "mono:context",
      soul_id: activeSoulId,
      session_place: activePlace,
      locale: resolvedLocale,
      theme: dark ? "dark" : "light",
      ...(part !== undefined ? { part } : {}),
    });
  }

  useEffect(() => { postTheme(); }, [pluginId, entry, dark]);
  useEffect(() => { postContext(); }, [pluginId, entry, activeSoulId, activePlace, resolvedLocale, dark, part]);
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
      if (data.type === "mono:open_panel") {
        if (typeof data.panelId === "string" && data.panelId) onOpenPanel?.(data.panelId);
        return;
      }
      if (data.type === "mono:insert_ref") {
        if (data.ref && typeof data.ref === "object") onInsertRef?.(data.ref);
        return;
      }
      if (data.type === "mono:download") {
        // The opaque frame has no session; the host downloads from its own origin.
        if (typeof data.handle === "string" && data.handle) downloadPluginBlob(pluginId, data.handle, data.name);
        return;
      }
      if (data.type === "mono:preview") {
        const req = data.preview;
        if (!req || typeof req !== "object") return;
        const str = (v: unknown) => (typeof v === "string" && v ? v : undefined);
        const handle = str(req.handle);
        onPreview?.({
          name: str(req.name),
          mime: str(req.mime),
          text: str(req.text),
          streamUrl: handle ? pluginBlobUrl(pluginId, handle) : undefined,
        });
        return;
      }
      if (data.type !== "mono:invoke") return;
      const reqId = data.reqId;
      void api.pluginUiInvoke(pluginId, data.capability ?? "", data.payload)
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
  }, [api, pluginId, onOpenPanel, onInsertRef, onPreview]);

  const frame = (
    <iframe
      ref={frameRef}
      data-testid="plugin-webview-frame"
      title={contribution.title}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      src={prefixApiUrl(`/api/plugins/${encodeURIComponent(pluginId)}/ui/${entry}`)}
      className="h-full w-full border-0 bg-paper"
      onLoad={() => { postTheme(); postContext(); }}
    />
  );

  if (embedded) {
    return (
      <div className="h-48 overflow-hidden rounded-xl border border-border" data-testid="plugin-webview-embedded">
        {frame}
      </div>
    );
  }

  return (
    <AnimatePresence>
      {open ? (
        <motion.aside
          role="dialog"
          aria-modal="false"
          aria-label={contribution.title}
          data-testid="plugin-webview-panel"
          initial={{ x: 420, opacity: 0 }}
          animate={{ x: 0, opacity: 1 }}
          exit={{ x: 420, opacity: 0 }}
          transition={{ type: "spring", stiffness: 320, damping: 34 }}
          className="fixed inset-y-0 right-0 z-40 flex w-full max-w-md flex-col border-l border-border bg-surface shadow-2xl"
        >
          <div className="flex items-center gap-2 border-b border-border px-4 py-3">
            <h2 className="min-w-0 flex-1 truncate text-[15px] font-semibold text-fg">{contribution.title}</h2>
            {onClose ? (
              <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label={t.closePanel}>
                <X className="size-4" />
              </Button>
            ) : null}
          </div>
          <div className="min-h-0 flex-1">{frame}</div>
        </motion.aside>
      ) : null}
    </AnimatePresence>
  );
}
