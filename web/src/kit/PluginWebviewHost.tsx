import { AnimatePresence, motion } from "motion/react";
import { X } from "lucide-react";
import { useEffect, useRef } from "react";
import { BRAND } from "./tokens";
import { useMonoApi } from "./MonoClientProvider";
import { useStore } from "../store";
import { DICTS } from "../i18n";
import type { PluginContribution } from "../api/types";
import { Button } from "./ui/button";

interface PluginBridgeMessage {
  type: "mono:invoke" | "mono:open_panel" | "mono:insert_ref" | "mono:preview";
  reqId?: string;
  capability?: string;
  payload?: unknown;
  panelId?: string;
  ref?: { id?: string; title?: string; kind?: string; text?: string };
  preview?: { name?: string; mime?: string; streamUrl?: string; text?: string };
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
  contribution, embedded = false, open, onClose, onOpenPanel, onInsertRef, onPreview, lastEvent,
}: {
  contribution: PluginContribution;
  embedded?: boolean;
  open?: boolean;
  onClose?: () => void;
  onOpenPanel?: (panelId: string) => void;
  onInsertRef?: (ref: { id?: string; title?: string; kind?: string; text?: string }) => void;
  onPreview?: (preview: { name?: string; mime?: string; streamUrl?: string; text?: string }) => void;
  lastEvent?: { event: string; payload?: unknown } | null;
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
      soulId: activeSoulId,
      place: activePlace,
      locale: resolvedLocale,
      theme: dark ? "dark" : "light",
    });
  }

  useEffect(() => { postTheme(); }, [pluginId, entry, dark]);
  useEffect(() => { postContext(); }, [pluginId, entry, activeSoulId, activePlace, resolvedLocale, dark]);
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
      if (data.type === "mono:preview") {
        if (data.preview && typeof data.preview === "object") onPreview?.(data.preview);
        return;
      }
      if (data.type !== "mono:invoke") return;
      const reqId = data.reqId;
      void api.pluginUiInvoke(pluginId, data.capability ?? "", data.payload)
        .then((result) => {
          postToOpaqueSandbox(frameRef.current?.contentWindow, {
            type: "mono:invoke_result",
            reqId,
            ok: true,
            result,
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
      src={`/api/plugins/${encodeURIComponent(pluginId)}/ui/${entry}`}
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
