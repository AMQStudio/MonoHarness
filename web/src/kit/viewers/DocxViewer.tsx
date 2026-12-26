import { Loader2 } from "lucide-react";
import mammoth from "mammoth";
import { useEffect, useState } from "react";
import { SandboxedHtmlPreview } from "../InlineDiagram";
import { useT } from "../useT";

export default function DocxViewer({
  name,
  buffer,
}: {
  name: string;
  buffer: ArrayBuffer;
}) {
  const t = useT();
  const [html, setHtml] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setHtml(null);
    setError(null);
    void mammoth
      .convertToHtml({ arrayBuffer: buffer })
      .then((res) => {
        if (!alive) return;
        const wrapped = `<style>body{max-width:740px;margin:0 auto;padding:24px;line-height:1.65;font-size:15px;}h1,h2,h3{line-height:1.3;margin-top:1.25em;}table{border-collapse:collapse;width:100%;margin:1em 0;}td,th{border:1px solid rgba(128,128,128,0.35);padding:6px 10px;}img{max-width:100%;height:auto;}</style>${res.value || `<p><em>${t.emptyDocument}</em></p>`}`;
        setHtml(wrapped);
      })
      .catch((e) => {
        if (!alive) return;
        setError(e instanceof Error ? e.message : t.docxParseError);
      });
    return () => {
      alive = false;
    };
  }, [buffer, t.docxParseError, t.emptyDocument]);

  if (error) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid="docx-fallback">
        {error}
      </div>
    );
  }

  if (html === null) {
    return (
      <div className="mono-late flex items-center justify-center p-8 text-xs text-mutedfg" data-testid="docx-loading">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        {t.renderingDocument}
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="docx-viewer">
      <SandboxedHtmlPreview
        title={name}
        code={html}
        autoResize={false}
        testId="docx-sandbox-iframe"
        className="h-full min-h-[60vh] flex-1 bg-canvas"
      />
    </div>
  );
}
