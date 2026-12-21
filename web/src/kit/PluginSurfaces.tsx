import { Suspense, lazy, useEffect } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { openPluginPanelById } from "./PluginWebviewHost";
import { UniversalFilePreview } from "./UniversalFilePreview";

const PluginWebviewHost = lazy(() => import("./PluginWebviewHost").then((m) => ({ default: m.PluginWebviewHost })));

/**
 * Host surfaces for plugin UI: the active plugin chat panel and the file preview a plugin
 * requests with `mono:preview`. Every app shell renders this once.
 */
export function PluginSurfaces() {
  const dict = DICTS[useStore((s) => s.resolvedLocale)];
  const activePluginPanel = useStore((s) => s.activePluginPanel);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const pluginPreview = useStore((s) => s.pluginPreview);
  const setPluginPreview = useStore((s) => s.setPluginPreview);

  useEffect(() => {
    if (!pluginPreview) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPluginPreview(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pluginPreview, setPluginPreview]);

  return (
    <>
      {activePluginPanel ? (
        <Suspense fallback={null}>
          <PluginWebviewHost
            contribution={activePluginPanel}
            open
            onClose={() => setActivePluginPanel(null)}
            onOpenPanel={openPluginPanelById}
            onPreview={setPluginPreview}
          />
        </Suspense>
      ) : null}
      {pluginPreview ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
          role="dialog"
          aria-modal="true"
          aria-label={pluginPreview.name ?? "Preview"}
          data-testid="plugin-preview-modal"
          onClick={() => setPluginPreview(null)}
        >
          <div
            className="flex max-h-[85dvh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border border-border bg-surface shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
              <span className="truncate text-sm font-semibold text-fg">{pluginPreview.name ?? "Preview"}</span>
              <button
                type="button"
                className="rounded-lg px-2 py-1 text-xs text-mutedfg hover:bg-surface2 hover:text-fg"
                onClick={() => setPluginPreview(null)}
              >
                {dict.close}
              </button>
            </div>
            <div className="min-h-0 flex-1 overflow-auto p-3">
              <UniversalFilePreview
                name={pluginPreview.name ?? "file"}
                mime={pluginPreview.mime}
                streamUrl={pluginPreview.streamUrl}
                textContent={pluginPreview.text}
              />
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}
