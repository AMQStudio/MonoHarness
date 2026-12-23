import { Lightbulb } from "lucide-react";

/**
 * Plain-language guide card opening every Settings tab: what the tab
 * controls and when to touch it (EN/ID via i18n strings upstream).
 */
export function LightbulbGuide({ text }: { text: string }) {
  return (
    <div
      data-testid="lightbulb-guide"
      className="mb-4 flex items-start gap-3 rounded-xl border border-border bg-surface2 px-3.5 py-3"
    >
      <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full bg-surface text-fg2" aria-hidden="true">
        <Lightbulb className="size-4" />
      </span>
      <p className="text-xs leading-relaxed text-fg2">{text}</p>
    </div>
  );
}
