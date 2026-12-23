import type { ReactNode } from "react";
import { X } from "lucide-react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { BrandLockup } from "./Brand";
import { Button } from "./ui/button";

/** Page frame of the account and connect screens: brand and language on top, one narrow column. */
export function SetupPage({
  title,
  lead,
  children,
  onClose,
  testId,
}: {
  title: string;
  lead?: string;
  children?: ReactNode;
  onClose?: () => void;
  testId: string;
}) {
  const locale = useStore((s) => s.resolvedLocale);
  const setLocale = useStore((s) => s.setLocale);
  const t = DICTS[locale];
  return (
    <div className="flex h-full min-h-dvh flex-col overflow-y-auto bg-canvas text-fg" data-testid={testId}>
      <header className="flex items-center justify-between gap-3 px-4 py-4 sm:px-6">
        <BrandLockup width={104} variant="mono" />
        <div className="flex items-center gap-1">
          <select
            aria-label={t.language}
            value={locale}
            onChange={(e) => setLocale(e.target.value === "id" ? "id" : "en")}
            className="h-10 cursor-pointer rounded-[6px] bg-transparent px-2 text-sm text-fg hover:bg-hover sm:h-8"
          >
            <option value="en" lang="en" className="bg-surface">English</option>
            <option value="id" lang="id" className="bg-surface">Bahasa Indonesia</option>
          </select>
          {onClose ? (
            <Button variant="ghost" size="icon" className="size-10 sm:size-8" aria-label={t.close} title={t.close} onClick={onClose}>
              <X aria-hidden="true" />
            </Button>
          ) : null}
        </div>
      </header>
      <main className="mx-auto w-full max-w-[488px] px-4 pt-8 pb-12 sm:pt-16">
        <h1 className="text-[28px] leading-9 font-medium tracking-tight">{title}</h1>
        {lead ? <p className="mt-2 text-[15px] leading-6 text-fg2">{lead}</p> : null}
        <div className="mt-6">{children}</div>
      </main>
    </div>
  );
}

/** Class of the text fields on these screens: 3:1 border, 40 px high, clear error state. */
export const SETUP_FIELD =
  "h-10 rounded-[6px] border-control px-3 text-base sm:text-sm aria-invalid:border-err";
