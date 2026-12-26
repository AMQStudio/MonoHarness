import JSZip from "jszip";
import { ChevronLeft, ChevronRight, Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "../ui/button";
import { useT } from "../useT";
import { cn } from "../../lib/utils";

interface ParsedSlide {
  number: number;
  paragraphs: string[];
  notes: string;
  images: string[];
}

function extractSlideParagraphs(xmlText: string): string[] {
  const doc = new DOMParser().parseFromString(xmlText, "text/xml");
  const pNodes = Array.from(doc.getElementsByTagName("a:p"));
  const out: string[] = [];
  for (const p of pNodes) {
    const texts = Array.from(p.getElementsByTagName("a:t"))
      .map((t) => t.textContent ?? "")
      .join("");
    const trimmed = texts.trim();
    if (trimmed) out.push(trimmed);
  }
  return out;
}

function resolveSlideNum(path: string): number | null {
  const prefix = "ppt/slides/slide";
  if (!path.startsWith(prefix) || !path.endsWith(".xml")) return null;
  const numPart = path.slice(prefix.length, -4);
  if (!numPart || !/^\d+$/.test(numPart)) return null;
  return Number.parseInt(numPart, 10);
}

export default function PptxViewer({ buffer }: { buffer: ArrayBuffer }) {
  const t = useT();
  const [slides, setSlides] = useState<ParsedSlide[]>([]);
  const [index, setIndex] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const createdUrls: string[] = [];
    setLoading(true);
    setError(null);
    setIndex(0);

    const parse = async (): Promise<ParsedSlide[]> => {
      const zip = await JSZip.loadAsync(buffer);
      const slideEntries: { num: number; path: string }[] = [];
      for (const path of Object.keys(zip.files)) {
        const num = resolveSlideNum(path);
        if (num !== null) slideEntries.push({ num, path });
      }
      slideEntries.sort((a, b) => a.num - b.num);

      const mediaUrlByPath = new Map<string, string>();
      const results: ParsedSlide[] = [];

      for (const entry of slideEntries) {
        const xmlText = await zip.file(entry.path)?.async("text");
        const paragraphs = xmlText ? extractSlideParagraphs(xmlText) : [];

        const notesPath = `ppt/notesSlides/notesSlide${entry.num}.xml`;
        const notesXml = await zip.file(notesPath)?.async("text");
        const notes = notesXml ? extractSlideParagraphs(notesXml).join(" ") : "";

        const images: string[] = [];
        const relsPath = `ppt/slides/_rels/slide${entry.num}.xml.rels`;
        const relsXml = await zip.file(relsPath)?.async("text");
        if (relsXml) {
          const relDoc = new DOMParser().parseFromString(relsXml, "text/xml");
          const rels = Array.from(relDoc.getElementsByTagName("Relationship"));
          for (const rel of rels) {
            const target = rel.getAttribute("Target") ?? "";
            if (!target.includes("media/")) continue;
            const cleanTarget = target.replace(/^(\.\.\/)+/, "ppt/").replace(/^\/+/, "");
            const normalized = cleanTarget.startsWith("ppt/") ? cleanTarget : `ppt/media/${cleanTarget.split("media/").pop() ?? ""}`;
            let url = mediaUrlByPath.get(normalized);
            if (!url) {
              const fileObj = zip.file(normalized);
              if (fileObj) {
                const blob = await fileObj.async("blob");
                url = URL.createObjectURL(blob);
                createdUrls.push(url);
                mediaUrlByPath.set(normalized, url);
              }
            }
            if (url) images.push(url);
          }
        }
        results.push({ number: entry.num, paragraphs, notes, images });
      }
      return results;
    };

    void parse()
      .then((res) => {
        if (!alive) return;
        setSlides(res);
        setLoading(false);
      })
      .catch((e) => {
        if (!alive) return;
        setError(e instanceof Error ? e.message : t.pptxParseError);
        setLoading(false);
      });

    return () => {
      alive = false;
      for (const url of createdUrls) {
        URL.revokeObjectURL(url);
      }
    };
  }, [buffer, t.pptxParseError]);

  if (loading) {
    return (
      <div className="mono-late flex items-center justify-center p-8 text-xs text-mutedfg" data-testid="pptx-loading">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        {t.loadingSlides}
      </div>
    );
  }

  if (error || slides.length === 0) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid="pptx-fallback">
        {error ?? t.pptxEmpty}
      </div>
    );
  }

  const current = slides[Math.min(index, slides.length - 1)];
  const [heading, ...body] = current.paragraphs;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 p-4" data-testid="pptx-viewer">
      <div className="flex items-center justify-between gap-2">
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={index <= 0}
          onClick={() => setIndex((i) => Math.max(0, i - 1))}
          aria-label={t.previousSlide}
        >
          <ChevronLeft className="size-3.5" aria-hidden="true" />
          {t.prevShort}
        </Button>
        <span className="font-mono text-xs text-mutedfg" data-testid="pptx-slide-counter">
          {t.slideCounter.replace("{n}", String(index + 1)).replace("{total}", String(slides.length))}
        </span>
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={index >= slides.length - 1}
          onClick={() => setIndex((i) => Math.min(slides.length - 1, i + 1))}
          aria-label={t.nextSlide}
        >
          {t.nextShort}
          <ChevronRight className="size-3.5" aria-hidden="true" />
        </Button>
      </div>

      <div className="flex min-h-[260px] flex-1 flex-col justify-center rounded-2xl border border-border bg-surface p-6">
        {heading ? (
          <h3 className="text-lg font-semibold leading-snug text-fg">{heading}</h3>
        ) : (
          <p className="text-xs italic text-mutedfg">{t.slideLabel.replace("{n}", String(current.number))}</p>
        )}
        {body.length > 0 ? (
          <ul className="mt-3 space-y-1.5 text-sm leading-relaxed text-fg2">
            {body.map((line, i) => (
              <li key={i} className="flex items-start gap-2">
                <span className="mt-2 size-1.5 shrink-0 rounded-full bg-mutedfg" aria-hidden="true" />
                <span>{line}</span>
              </li>
            ))}
          </ul>
        ) : null}
        {current.images.length > 0 ? (
          <div className="mt-4 flex flex-wrap gap-2">
            {current.images.map((src, i) => (
              <img
                key={i}
                src={src}
                alt={`Slide ${current.number} visual ${i + 1}`}
                className="max-h-48 rounded-lg border border-border object-contain"
              />
            ))}
          </div>
        ) : null}
      </div>

      {current.notes ? (
        <div className="rounded-xl border border-border bg-surface2/50 p-3 text-xs text-fg2">
          <span className="font-semibold text-fg">{t.slideNotes} </span>
          {current.notes}
        </div>
      ) : null}

      {slides.length > 1 ? (
        <div className="flex gap-1 overflow-x-auto pb-1">
          {slides.map((s, idx) => (
            <button
              key={s.number}
              type="button"
              onClick={() => setIndex(idx)}
              className={cn(
                "shrink-0 rounded-md border px-2 py-1 text-2xs font-mono transition-colors",
                idx === index ? "border-accent bg-surface font-semibold text-fg" : "border-border bg-surface2/50 text-mutedfg hover:text-fg",
              )}
            >
              #{idx + 1}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}
