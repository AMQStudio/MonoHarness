import type { ReactNode } from "react";
import { X } from "lucide-react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { BrandLockup } from "./Brand";
import { Button } from "./ui/button";

/** Page frame of the account and connect screens: brand and language on top, one card in the middle. */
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
    <div className="flex h-full min-h-dvh flex-col overflow-y-auto bg-sidebar text-fg" data-testid={testId}>
      <header className="flex items-center justify-between gap-3 px-4 py-4 sm:px-6">
        <BrandLockup width={104} />
        <div className="flex items-center gap-1">
          <select
            aria-label={t.language}
            value={locale}
            onChange={(e) => setLocale(e.target.value === "id" ? "id" : "en")}
            className="h-10 cursor-pointer rounded-md bg-transparent px-2 text-sm text-fg hover:bg-hover md:h-8"
          >
            <option value="en" lang="en" className="bg-surface">English</option>
            <option value="id" lang="id" className="bg-surface">Bahasa Indonesia</option>
          </select>
          {onClose ? (
            <Button variant="ghost" size="icon" className="size-10 md:size-8" aria-label={t.close} title={t.close} onClick={onClose}>
              <X aria-hidden="true" />
            </Button>
          ) : null}
        </div>
      </header>
      <main className="mono-rise mx-auto mb-10 w-full max-w-[520px] bg-canvas px-5 py-8 max-sm:flex-1 max-sm:rounded-t-3xl max-sm:mb-0 sm:my-auto sm:rounded-3xl sm:px-9 sm:py-9">
        <h1 className="text-2xl font-semibold tracking-[-0.015em]">{title}</h1>
        {lead ? <p className="mt-2 text-base leading-6 text-fg2">{lead}</p> : null}
        <div className="mt-6">{children}</div>
      </main>
    </div>
  );
}
