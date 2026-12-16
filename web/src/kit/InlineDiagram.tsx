import { Check, Code2, Copy, Eye, FolderOpen } from "lucide-react";
import { memo, useEffect, useId, useMemo, useRef, useState } from "react";
import { DICTS } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { cn, extractDiagramTitle } from "../lib/utils";
import { useStore } from "../store";
import { useIsDark } from "./Brand";

const INLINE_HTML_CSP =
  `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:; style-src 'unsafe-inline' https: data:; img-src https: data: blob:; font-src https: data:; connect-src https: data: blob:; media-src https: data: blob:; worker-src blob:;">`;

/** Strips leading/trailing triple-backtick fences (e.g. ```mermaid ... ```) in linear time. */
export function stripCodeFences(raw: string): string {
  const lines = raw.trim().split(/\r?\n/);
  if (lines.length === 0) return "";
  if (lines[0].trimStart().startsWith("```")) {
    lines.shift();
  }
  if (lines.length > 0 && lines[lines.length - 1].trim() === "```") {
    lines.pop();
  }
  return lines.join("\n").trim();
}

function cleanupOrphanedMermaidNodes(renderId: string): void {
  if (typeof document === "undefined") return;
  document.getElementById(renderId)?.remove();
  document.getElementById(`d${renderId}`)?.remove();
  for (const el of document.querySelectorAll('svg[id^="dmermaid"], div[id^="dmono-mmd-"]')) {
    el.remove();
  }
}

export function buildSandboxedHtmlDoc(
  rawCode: string,
  frameId: string,
  dark: boolean,
  autoResize = true,
): string {
  const autoResizeStyle = autoResize
    ? `<style>html,body{height:auto!important;min-height:0!important;}</style>`
    : "";
  const resizeScript = autoResize
    ? `<script>
(function(){
  var id = ${JSON.stringify(frameId)};
  function postHeight(){
    try {
      var body = document.body;
      if (!body) return;
      var cs = window.getComputedStyle ? window.getComputedStyle(body) : null;
      var padBottom = cs ? (parseFloat(cs.paddingBottom) || 0) : 0;
      var maxBottom = 0;
      var children = body.children;
      for (var i = 0; i < children.length; i++) {
        var el = children[i];
        var tag = el.tagName;
        if (tag === "SCRIPT" || tag === "STYLE" || tag === "LINK") continue;
        var rect = el.getBoundingClientRect();
        if (rect.height > 0 || rect.width > 0) {
          if (rect.bottom > maxBottom) maxBottom = rect.bottom;
        }
      }
      var h = maxBottom > 0
        ? Math.ceil(maxBottom + padBottom)
        : Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, body.scrollHeight || 0);
      if (h > 0) window.parent.postMessage({ type: "mono:diagram_height", id: id, height: h }, "*");
    } catch (e) {}
  }
  window.addEventListener("load", postHeight);
  if (typeof ResizeObserver !== "undefined") {
    try {
      var ro = new ResizeObserver(postHeight);
      if (document.body) ro.observe(document.body);
      ro.observe(document.documentElement);
    } catch (e) {}
  }
  setTimeout(postHeight, 60);
  setTimeout(postHeight, 250);
})();
</script>`
    : "";
  const baseStyle = `<style>html,body{margin:0;padding:12px;${autoResize ? "height:auto;min-height:0;" : "min-height:100%;"}font-family:system-ui,-apple-system,sans-serif;background:${dark ? "#141413" : "#ffffff"};color:${dark ? "#faf9f6" : "#111111"};}</style>`;
  if (/<head[^>]*>/i.test(rawCode)) {
    let doc = rawCode.replace(/<head([^>]*)>/i, `<head$1>${INLINE_HTML_CSP}`);
    if (autoResizeStyle) {
      doc = /<\/head>/i.test(doc)
        ? doc.replace(/<\/head>/i, `${autoResizeStyle}</head>`)
        : `${autoResizeStyle}${doc}`;
    }
    if (resizeScript) {
      doc = /<\/body>/i.test(doc)
        ? doc.replace(/<\/body>/i, `${resizeScript}</body>`)
        : `${doc}${resizeScript}`;
    }
    return doc;
  }
  if (/^\s*<!doctype|^\s*<html/i.test(rawCode)) {
    return `${INLINE_HTML_CSP}${autoResizeStyle}${rawCode}${resizeScript}`;
  }
  return `<!doctype html><html><head>${INLINE_HTML_CSP}${baseStyle}${autoResizeStyle}</head><body>${rawCode}${resizeScript}</body></html>`;
}

/**
 * Shared sandboxed HTML/SVG preview iframe used by both chat inline previews
 * (`InlineDiagram`) and the Workspace artifact pane (`ArtifactSplitPane`).
 */
export const SandboxedHtmlPreview = memo(function SandboxedHtmlPreview({
  title,
  code,
  autoResize = false,
  testId = "inline-html-iframe",
  className,
}: {
  title: string;
  code: string;
  autoResize?: boolean;
  testId?: string;
  className?: string;
}) {
  const dark = useIsDark();
  const [frameHeight, setFrameHeight] = useState(240);
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const reactId = useId();
  const frameId = useMemo(() => `mono-html-${reactId.replace(/[^a-zA-Z0-9_-]/g, "")}`, [reactId]);

  useEffect(() => {
    if (!autoResize) return;
    const onMsg = (ev: MessageEvent) => {
      if (ev.origin !== "null" && ev.origin !== window.location.origin) return;
      if (!iframeRef.current?.contentWindow || ev.source !== iframeRef.current.contentWindow) return;
      const d = ev.data as { type?: string; id?: string; height?: number } | null;
      if (d?.type === "mono:diagram_height" && d.id === frameId && typeof d.height === "number" && Number.isFinite(d.height)) {
        setFrameHeight(Math.min(560, Math.max(160, Math.ceil(d.height) + 8)));
      }
    };
    window.addEventListener("message", onMsg);
    return () => window.removeEventListener("message", onMsg);
  }, [autoResize, frameId]);

  const srcDoc = useMemo(
    () => buildSandboxedHtmlDoc(code, frameId, dark, autoResize),
    [code, frameId, dark, autoResize],
  );

  return (
    <iframe
      ref={iframeRef}
      title={title}
      data-testid={testId}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      srcDoc={srcDoc}
      style={autoResize ? { height: frameHeight, minHeight: 160 } : undefined}
      className={cn("block w-full border-0 bg-canvas", className)}
    />
  );
});

export const InlineDiagram = memo(function InlineDiagram({
  kind,
  code,
  compactHeader = false,
  deferred = false,
}: {
  kind: "mermaid" | "html";
  code: string;
  compactHeader?: boolean;
  deferred?: boolean;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const dark = useIsDark();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const [mode, setMode] = useState<"preview" | "code">("preview");
  const [activated, setActivated] = useState(false);
  const [svg, setSvg] = useState<string | null>(null);
  const [mermaidErr, setMermaidErr] = useState<string | null>(null);
  const reactId = useId();
  const safeId = useMemo(() => `mono-mmd-${reactId.replace(/[^a-zA-Z0-9_-]/g, "")}`, [reactId]);
  const cleanCode = useMemo(
    () => (kind === "mermaid" ? stripCodeFences(code) : code),
    [kind, code],
  );

  useEffect(() => {
    if (kind !== "mermaid" || mode !== "preview") return;
    if (!cleanCode) {
      setSvg(null);
      setMermaidErr(null);
      return;
    }
    let alive = true;
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const mod = await import("mermaid");
          const mermaid = mod.default;
          mermaid.initialize({
            startOnLoad: false,
            theme: dark ? "dark" : "neutral",
            securityLevel: "strict",
            suppressErrorRendering: true,
          });
          const rendered = await mermaid.render(safeId, cleanCode);
          cleanupOrphanedMermaidNodes(safeId);
          if (alive) {
            setSvg(rendered.svg);
            setMermaidErr(null);
          }
        } catch (err) {
          cleanupOrphanedMermaidNodes(safeId);
          if (alive) {
            setSvg(null);
            setMermaidErr(err instanceof Error ? err.message : t.diagramRenderError);
          }
        }
      })();
    }, 120);
    return () => {
      alive = false;
      window.clearTimeout(timer);
      cleanupOrphanedMermaidNodes(safeId);
    };
  }, [kind, mode, cleanCode, dark, safeId, t.diagramRenderError]);

  const title = useMemo(() => extractDiagramTitle(cleanCode, kind, kind === "mermaid" ? "Diagram" : "HTML Preview"), [cleanCode, kind]);

  return (
    <div
      data-testid={`inline-diagram-${kind}`}
      className="my-3 overflow-hidden rounded-xl border border-border bg-surface shadow-xs"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-surface2/60 px-3 py-1.5 text-xs">
        <div className="flex items-center gap-1" role="tablist" aria-label={title}>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "preview"}
            onClick={() => setMode("preview")}
            className={cn(
              "inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-medium transition-colors",
              mode === "preview" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
            )}
          >
            <Eye className="size-3" aria-hidden="true" />
            {t.diagramPreview}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "code"}
            onClick={() => setMode("code")}
            className={cn(
              "inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-medium transition-colors",
              mode === "code" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
            )}
          >
            <Code2 className="size-3" aria-hidden="true" />
            {t.diagramCode}
          </button>
          {!compactHeader ? (
            <span className="ml-1.5 hidden truncate font-mono text-[11px] text-mutedfg sm:inline">{kind}</span>
          ) : null}
        </div>
        <div className="flex items-center gap-1">
          {!compactHeader ? (
            <button
              type="button"
              onClick={() => void createArtifactFromCode(code, kind === "mermaid" ? "mermaid" : "html", title, { open: true, origin: "manual" })}
              className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] text-fg2 transition-colors hover:bg-surface hover:text-fg"
              aria-label={t.openAsArtifact}
              title={t.openAsArtifact}
            >
              <FolderOpen className="size-3" aria-hidden="true" />
              <span className="hidden sm:inline">{t.artifacts}</span>
            </button>
          ) : null}
          <button
            type="button"
            onClick={() => copyToClipboard(code)}
            className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] text-fg2 transition-colors hover:bg-surface hover:text-fg"
            aria-label={isCopied ? t.copied : t.copy}
          >
            {isCopied ? <Check className="size-3 text-ok" aria-hidden="true" /> : <Copy className="size-3" aria-hidden="true" />}
            <span>{isCopied ? t.copied : t.copy}</span>
          </button>
        </div>
      </div>

      {mode === "code" ? (
        <pre className="m-0 overflow-x-auto bg-carbon p-4 font-mono text-[13px] leading-relaxed text-paper">
          <code>{cleanCode}</code>
        </pre>
      ) : kind === "mermaid" ? (
        <div className="overflow-x-auto bg-surface p-4">
          {svg && !mermaidErr ? (
            <div
              data-testid="mermaid-svg-container"
              className="flex justify-center [&_svg]:max-w-full"
              dangerouslySetInnerHTML={{ __html: svg }}
            />
          ) : (
            <div className="space-y-2" data-testid="mermaid-fallback">
              {mermaidErr ? <p className="text-xs text-mutedfg">{t.diagramRenderError}</p> : null}
              <pre className="m-0 overflow-x-auto rounded-lg bg-carbon p-3 font-mono text-[12px] leading-relaxed text-paper">
                <code>{cleanCode}</code>
              </pre>
            </div>
          )}
        </div>
      ) : deferred && !activated ? (
        <div
          data-testid="inline-html-deferred-placeholder"
          className="flex flex-col items-center justify-center gap-2 bg-surface/60 px-4 py-8 text-center"
        >
          <p className="text-xs text-mutedfg">{title}</p>
          <button
            type="button"
            onClick={() => setActivated(true)}
            className="inline-flex items-center gap-1.5 rounded-full border border-border bg-surface px-3 py-1.5 text-xs font-medium text-fg hover:bg-surface2"
          >
            <Eye className="size-3.5" aria-hidden="true" />
            {t.clickToActivatePreview}
          </button>
        </div>
      ) : (
        <SandboxedHtmlPreview title={title} code={cleanCode} autoResize testId="inline-html-iframe" />
      )}
    </div>
  );
});
