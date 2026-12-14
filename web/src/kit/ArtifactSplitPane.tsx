import { AnimatePresence, motion } from "motion/react";
import { Check, Copy, Download, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DICTS } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Textarea } from "./ui/textarea";
import { cn } from "@/lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

function extForKind(kind: string): string {
  switch (kind) {
    case "html": return "html";
    case "markdown": case "doc": return "md";
    case "svg": return "svg";
    case "code": return "txt";
    default: return "txt";
  }
}

function isHtmlKind(kind: string, content: string): boolean {
  return kind === "html" || kind === "svg" || /^\s*<!doctype html|^\s*<html[\s>]/i.test(content) || /^\s*<svg[\s>]/i.test(content);
}

/**
 * Claude-style artifact split pane. Live HTML/SVG preview is sandboxed
 * (opaque origin: allow-scripts only, no-referrer) so artifact code can
 * never reach the parent session/cookies.
 */
export function ArtifactSplitPane() {
  const t = useT();
  const api = useMonoApi();
  const artifact = useStore((s) => s.selectedArtifact);
  const open = useStore((s) => s.artifactOpen);
  const setOpen = useStore((s) => s.setArtifactOpen);
  const toast = useStore((s) => s.toast);
  const { isCopied, copyToClipboard } = useCopyToClipboard();

  const [viewingVersion, setViewingVersion] = useState<number | null>(null);
  const [tab, setTab] = useState<"preview" | "code">("preview");
  const [width, setWidth] = useState(440);
  const [reviseText, setReviseText] = useState("");
  const dragRef = useRef<{ startX: number; startW: number } | null>(null);

  const versions = useMemo(
    () => artifact?.versions?.length ? artifact.versions : artifact ? [{ version: artifact.current_version, content: artifact.content }] : [],
    [artifact],
  );
  const activeVersion = viewingVersion ?? artifact?.current_version ?? 1;
  const content =
    versions.find((v) => v.version === activeVersion)?.content ?? artifact?.content ?? "";
  const html = artifact ? isHtmlKind(artifact.kind, content) : false;
  const isMarkdown = artifact?.kind === "markdown" || artifact?.kind === "doc";

  useEffect(() => {
    if (artifact) {
      setViewingVersion(artifact.current_version);
      setTab(isHtmlKind(artifact.kind, artifact.content) || artifact.kind === "markdown" || artifact.kind === "doc" ? "preview" : "code");
      setReviseText("");
    }
  }, [artifact?.id, artifact?.current_version]);

  function download() {
    if (!artifact) return;
    const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${artifact.title.replace(/[^\w-]+/g, "-") || "artifact"}.${extForKind(artifact.kind)}`;
    a.click();
    URL.revokeObjectURL(url);
  }

  async function saveRevision() {
    if (!artifact || !reviseText.trim()) return;
    try {
      const updated = await api.addArtifactVersion(artifact.id, reviseText);
      useStore.setState((s) => ({
        selectedArtifact: updated,
        artifacts: s.artifacts.map((a) => (a.id === updated.id ? updated : a)),
      }));
      setViewingVersion(updated.current_version);
      setReviseText("");
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  function onDragStart(e: React.PointerEvent) {
    dragRef.current = { startX: e.clientX, startW: width };
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
  }
  function onDragMove(e: React.PointerEvent) {
    if (!dragRef.current) return;
    const delta = dragRef.current.startX - e.clientX;
    setWidth(Math.min(720, Math.max(300, dragRef.current.startW + delta)));
  }
  function onDragEnd() {
    dragRef.current = null;
  }

  return (
    <AnimatePresence>
      {open && artifact ? (
        <motion.section
          aria-label={t.artifactTitle}
          initial={{ x: 48, opacity: 0 }} animate={{ x: 0, opacity: 1 }} exit={{ x: 48, opacity: 0 }}
          transition={{ type: "spring", stiffness: 320, damping: 34 }}
          style={{ width }}
          className="fixed inset-y-0 right-0 z-40 flex w-full max-w-[100vw] flex-col border-l border-border bg-surface shadow-xl sm:static sm:max-w-none sm:shadow-none"
        >
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize artifact pane"
            onPointerDown={onDragStart}
            onPointerMove={onDragMove}
            onPointerUp={onDragEnd}
            className="absolute inset-y-0 -left-1 z-10 hidden w-2 cursor-col-resize touch-none sm:block hover:bg-silver/40"
          />
          <div className="flex items-center gap-2 border-b border-border px-3 py-2">
            <span className="min-w-0 flex-1 truncate text-sm font-semibold text-fg" title={artifact.title}>{artifact.title}</span>
            <select
              aria-label={t.version}
              value={activeVersion}
              onChange={(e) => setViewingVersion(Number(e.target.value))}
              className="h-7 rounded-md border border-border bg-surface px-1.5 text-xs text-fg outline-none"
            >
              {versions.map((v) => (
                <option key={v.version} value={v.version}>v{v.version}</option>
              ))}
            </select>
          </div>

          <div className="flex items-center gap-1.5 border-b border-border px-3 py-2">
            <div className="flex rounded-lg border border-border bg-surface2 p-0.5" role="tablist" aria-label={t.preview}>
              {(["preview", "code"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  role="tab"
                  aria-selected={tab === mode}
                  onClick={() => setTab(mode)}
                  className={cn(
                    "relative rounded-md px-2.5 py-1 text-xs font-medium",
                    tab === mode ? "text-fg" : "text-mutedfg hover:text-fg",
                  )}
                >
                  {tab === mode ? (
                    <motion.span layoutId="artifact-tab-indicator" className="absolute inset-0 rounded-md bg-surface shadow-sm" transition={{ type: "spring", stiffness: 420, damping: 32 }} />
                  ) : null}
                  <span className="relative">{mode === "preview" ? t.preview : t.code}</span>
                </button>
              ))}
            </div>
            <div className="ml-auto flex items-center gap-1">
              <Button variant="ghost" size="sm" onClick={() => copyToClipboard(content)} aria-label={t.copy}>
                {isCopied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                <span className="hidden sm:inline">{isCopied ? t.copied : t.copy}</span>
              </Button>
              <Button variant="ghost" size="sm" onClick={download} aria-label={t.download}>
                <Download className="size-3.5" />
                <span className="hidden sm:inline">{t.download}</span>
              </Button>
              <Button variant="ghost" size="icon-sm" onClick={() => setOpen(false)} aria-label={t.close}>
                <X className="size-4" />
              </Button>
            </div>
          </div>

          <div className="thin-scroll min-h-0 flex-1 overflow-y-auto">
            {tab === "code" ? (
              <pre className="p-4 font-mono text-[13px] leading-relaxed text-fg whitespace-pre-wrap break-words">{content}</pre>
            ) : html ? (
              <iframe
                title={artifact.title}
                sandbox="allow-scripts"
                referrerPolicy="no-referrer"
                srcDoc={content}
                className="h-full min-h-[50vh] w-full bg-white"
              />
            ) : isMarkdown ? (
              <div className="md px-5 py-4">
                <ReactMarkdown remarkPlugins={[remarkGfm]}>{content}</ReactMarkdown>
              </div>
            ) : (
              <pre className="p-4 font-mono text-[13px] leading-relaxed text-fg whitespace-pre-wrap break-words">{content}</pre>
            )}
          </div>

          <div className="border-t border-border p-3">
            <Textarea
              value={reviseText}
              onChange={(e) => setReviseText(e.target.value)}
              rows={2}
              placeholder={t.revise}
              aria-label={t.revise}
              className="mb-2 min-h-0"
            />
            <div className="flex justify-end">
              <Button size="sm" disabled={!reviseText.trim()} onClick={() => void saveRevision()}>{t.revise}</Button>
            </div>
          </div>
        </motion.section>
      ) : null}
    </AnimatePresence>
  );
}
