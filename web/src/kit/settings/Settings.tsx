import { ArrowLeft, Bot, ChevronRight, Cpu, Puzzle, Search, Shield, SlidersHorizontal, Terminal, X, type LucideIcon } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { PHONE, useMedia } from "../../lib/useMedia";
import { SETTINGS_SECTIONS, useStore, type DeploymentMode, type SettingsSection } from "../../store";
import type { Dictionary } from "../../i18n";
import type { SettingsLink } from "../index";
import { IconButton } from "../ui/button";
import { Guard } from "../ui/guard";
import { Cell, List } from "../ui/list";
import { Row } from "../ui/row";
import { useFocusReturn } from "../ui/useFocusReturn";
import { useT } from "../useT";
import { Advanced } from "./Advanced";
import { Assistants } from "./Assistants";
import { General } from "./General";
import { Models } from "./Models";
import { Permissions } from "./Permissions";
import { Plugins } from "./Plugins";

const ICONS: Record<SettingsSection, LucideIcon> = {
  general: SlidersHorizontal, models: Cpu, assistants: Bot, permissions: Shield, plugins: Puzzle, advanced: Terminal,
};
const PAGES: Record<SettingsSection, () => ReactNode> = {
  general: General, models: Models, assistants: Assistants, permissions: Permissions, plugins: Plugins, advanced: Advanced,
};

/** Bilingual `(id, en)` keyword pairs so no keyword can exist in only one language. */
export const SECTION_KEYWORD_PAIRS: Record<SettingsSection, readonly (readonly [id: string, en: string])[]> = {
  general: [
    ["umum", "general"], ["tema", "theme"], ["gelap", "dark"], ["terang", "light"], ["sistem", "system"],
    ["bahasa", "language"], ["indonesia", "english"], ["zona waktu", "timezone"],
    ["notifikasi", "notifications"], ["pemberitahuan", "notification"], ["akun", "account"],
    ["keluar", "logout"], ["tampilan", "appearance"], ["huruf", "font"], ["layar", "display"],
  ],
  models: [
    ["model", "models"], ["penyedia", "providers"], ["ai", "ai"], ["kunci", "api key"],
    ["openai", "openai"], ["anthropic", "anthropic"], ["gemini", "gemini"],
    ["berpikir", "thinking"], ["upaya", "effort"], ["pengarah", "director"],
    ["akun", "account"], ["batas", "limit"], ["anggaran", "budget"], ["token", "token"],
    ["saldo", "balance"], ["harga", "price"], ["cadangan", "backup"], ["pengganti", "fallback"],
  ],
  assistants: [
    ["asisten", "assistants"], ["bot", "bot"], ["nama", "name"], ["instruksi", "instructions"],
    ["karakter", "character"], ["ingatan", "memory"], ["memori", "memory"], ["hapus", "clear"],
    ["profil", "profile"], ["bio", "bio"], ["foto", "photo"], ["avatar", "avatar"],
    ["saling menghubungi", "peers"],
  ],
  permissions: [
    ["izin", "permissions"], ["persetujuan", "approval"], ["ketat", "strict"],
    ["jam tenang", "quiet hours"], ["orang", "people"], ["tamu", "guest"],
    ["pemilik", "owner"], ["privasi", "privacy"], ["keamanan", "security"],
    ["izinkan", "allow"], ["tolak", "deny"],
  ],
  plugins: [
    ["plugin", "plugins"], ["aplikasi", "apps"], ["keahlian", "skill"], ["mcp", "mcp"],
    ["server", "server"], ["pasangkan", "pair"], ["qr", "qr"], ["hubungkan", "connect"],
    ["pasang", "install"], ["channel", "channel"], ["tautan", "link"],
  ],
  advanced: [
    ["lanjutan", "advanced"], ["konfigurasi", "config"], ["aturan", "rules"], ["peran", "role"],
    ["pencarian makna", "embeddings"], ["penyimpanan", "storage"], ["batas waktu", "timeout"],
    ["pengembang", "developer"], ["server", "server"], ["token", "token"],
    ["batas", "limit"], ["cadangan", "backup"],
  ],
};

const SECTION_KEYWORDS: Record<SettingsSection, readonly string[]> = {
  general: [...new Set(SECTION_KEYWORD_PAIRS.general.flat())],
  models: [...new Set(SECTION_KEYWORD_PAIRS.models.flat())],
  assistants: [...new Set(SECTION_KEYWORD_PAIRS.assistants.flat())],
  permissions: [...new Set(SECTION_KEYWORD_PAIRS.permissions.flat())],
  plugins: [...new Set(SECTION_KEYWORD_PAIRS.plugins.flat())],
  advanced: [...new Set(SECTION_KEYWORD_PAIRS.advanced.flat())],
};

function matchesTokens(tokens: readonly string[], haystack: string): boolean {
  if (tokens.length === 0) return true;
  const lower = haystack.toLowerCase();
  return tokens.every((tok) => lower.includes(tok));
}

function findMatchingKeyword(tokens: readonly string[], label: string, keywords: readonly string[]): string | null {
  if (tokens.length === 0) return null;
  if (matchesTokens(tokens, label)) return null;
  const hit = keywords.find((kw) => tokens.some((tok) => kw.toLowerCase().includes(tok)));
  return hit ?? null;
}

export function sectionLabel(id: SettingsSection, t: Dictionary, managed = false): string {
  const labels: Record<SettingsSection, string> = {
    general: t.setGeneral, models: managed ? t.setModels : t.setProviders, assistants: t.setAssistants, permissions: t.setPermissions, plugins: t.plugins, advanced: t.setAdvanced,
  };
  return labels[id];
}

/** Settings as a centered floating dialog on desktop; on phones, grouped rows and section sub-pages. */
export function Settings({ visibleSections, links = [], deploymentMode }: {
  visibleSections?: SettingsSection[];
  links?: SettingsLink[];
  deploymentMode?: DeploymentMode;
}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const storeMode = useStore((s) => s.deploymentMode);
  const managed = (deploymentMode ?? storeMode) === "managed";
  const open = useStore((s) => s.settingsOpen);
  const menu = useStore((s) => s.settingsMenu);
  const wanted = useStore((s) => s.settingsSection);
  const item = useStore((s) => s.settingsItem);
  const setSettings = useStore((s) => s.setSettings);
  const openSettingsMenu = useStore((s) => s.openSettingsMenu);
  const plugins = useStore((s) => s.plugins);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const dialogOpen = useStore((s) => s.connectModelOpen || s.assistantForm !== null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const page = useRef<HTMLDivElement>(null);
  const backdropDownRef = useRef(false);
  const titleId = useId();
  const [query, setQuery] = useState("");

  const sections = SETTINGS_SECTIONS.filter((id) => (!managed || id !== "advanced") && (!visibleSections || visibleSections.includes(id)));
  const current = sections.includes(wanted) ? wanted : sections[0];
  const tokens = useMemo(() => query.trim().toLowerCase().split(/\s+/).filter(Boolean), [query]);
  const matchedSections = useMemo(
    () =>
      sections
        .map((id) => {
          const label = sectionLabel(id, t, managed);
          const dynamicKeywords =
            id === "plugins"
              ? plugins.flatMap((p) => [
                  p.display_name ?? "",
                  p.name,
                  p.summary?.[resolvedLocale] ?? "",
                  p.description ?? "",
                ]).filter(Boolean)
              : [];
          const keywords = dynamicKeywords.length > 0 ? [...SECTION_KEYWORDS[id], ...dynamicKeywords] : SECTION_KEYWORDS[id];
          const ok = matchesTokens(tokens, `${label} ${keywords.join(" ")}`);
          return ok ? { id, label, hint: findMatchingKeyword(tokens, label, keywords) } : null;
        })
        .filter((entry): entry is { id: SettingsSection; label: string; hint: string | null } => entry !== null),
    [sections, t, managed, tokens, plugins, resolvedLocale],
  );
  const matchedLinks = useMemo(
    () => links.filter((link) => matchesTokens(tokens, link.label)),
    [links, tokens],
  );

  useFocusReturn(open && !phone, dialogRef);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    page.current?.scrollTo?.({ top: 0 });
  }, [open, menu, current, item]);
  useEffect(() => {
    if (!open || dialogOpen || phone) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape" && !e.defaultPrevented) setSettings(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, dialogOpen, phone, setSettings]);

  if (!open || !current) return null;
  const Current = PAGES[current];

  if (phone) {
    if (menu) {
      const mainSections = sections.filter((id) => id !== "plugins" && id !== "advanced");
      const extraSections = sections.filter((id) => id === "advanced");
      const row = (id: SettingsSection) => {
        const Icon = ICONS[id];
        return (
          <Cell
            key={id}
            testId={`settings-${id}`}
            icon={<Icon aria-hidden="true" />}
            title={<span className="text-[15px]">{sectionLabel(id, t, managed)}</span>}
            value={<ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />}
            onClick={() => setSettings(true, id)}
          />
        );
      };
      return (
        <div ref={dialogRef} data-testid="settings-page" className="fixed inset-0 z-20 flex flex-col bg-canvas text-fg">
          <main
            ref={page}
            className="thin-scroll min-h-0 flex-1 overflow-y-auto pt-[calc(18px+env(safe-area-inset-top,0px))] pr-[calc(16px+env(safe-area-inset-right,0px))] pb-[calc(96px+env(safe-area-inset-bottom,0px))] pl-[calc(16px+env(safe-area-inset-left,0px))]"
          >
            <div className="mx-auto max-w-[688px] space-y-5">
              <h1 className="px-1 text-[22px] leading-7 font-semibold text-fg">{t.settings}</h1>
              {mainSections.length > 0 ? <List testId="settings-groups-main">{mainSections.map(row)}</List> : null}
              {extraSections.length > 0 ? <List testId="settings-groups-extra">{extraSections.map(row)}</List> : null}
              {links.length > 0 ? (
                <List testId="settings-links">
                  {links.map((link) => (
                    <Cell
                      key={link.label}
                      icon={link.icon}
                      title={<span className="text-[15px]">{link.label}</span>}
                      value={<ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />}
                      onClick={link.onOpen}
                    />
                  ))}
                </List>
              ) : null}
            </div>
          </main>
        </div>
      );
    }

    const showBack = current !== "plugins" && !item;
    return (
      <div ref={dialogRef} data-testid="settings-page" className="fixed inset-0 z-20 flex flex-col bg-canvas text-fg">
        {showBack ? (
          <div className="pointer-events-none fixed inset-x-0 top-0 z-30 flex items-center pt-[calc(10px+env(safe-area-inset-top,0px))] pb-2 pl-[calc(12px+env(safe-area-inset-left,0px))]">
            <div aria-hidden="true" className="mono-fade-top pointer-events-none absolute inset-x-0 top-0 -z-10 h-[calc(100%+18px)]" />
            <button
              type="button"
              aria-label={t.backToSettings}
              onClick={openSettingsMenu}
              className="mono-glass pointer-events-auto inline-flex min-h-11 items-center gap-1.5 rounded-full px-3.5 text-[15px] font-medium text-fg2 transition-colors hover:text-fg"
            >
              <ArrowLeft className="size-4 shrink-0" aria-hidden="true" />
              <span>{t.back}</span>
            </button>
          </div>
        ) : null}
        <main
          ref={page}
          className={`thin-scroll min-h-0 flex-1 overflow-y-auto pr-[calc(16px+env(safe-area-inset-right,0px))] pb-[calc(96px+env(safe-area-inset-bottom,0px))] pl-[calc(16px+env(safe-area-inset-left,0px))] text-[15px] ${showBack ? "pt-[calc(68px+env(safe-area-inset-top,0px))]" : "pt-[calc(18px+env(safe-area-inset-top,0px))]"}`}
        >
          <div className="mx-auto max-w-[688px]"><Guard of={current}><Current /></Guard></div>
        </main>
      </div>
    );
  }

  return (
    <div
      data-testid="settings-backdrop"
      className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      onMouseDown={(e) => { backdropDownRef.current = e.target === e.currentTarget; }}
      onClick={(e) => {
        if (backdropDownRef.current && e.target === e.currentTarget) setSettings(false);
        backdropDownRef.current = false;
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-testid="settings-page"
        className="grid h-[min(800px,calc(100dvh-2rem))] w-[calc(100vw-2rem)] max-w-[1024px] grid-cols-[224px_minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)] overflow-hidden rounded-2xl border border-border bg-canvas text-fg shadow-overlay"
      >
        <div className="col-span-2 flex items-center justify-between border-b border-border bg-canvas px-5 py-3.5">
          <h2 id={titleId} className="text-base font-semibold text-fg">{t.settings}</h2>
          <IconButton label={t.close} onClick={() => setSettings(false)} className="text-fg2 hover:text-fg">
            <X aria-hidden="true" />
          </IconButton>
        </div>
        <nav aria-label={t.settings} className="flex min-h-0 flex-col gap-2 border-r border-border bg-sidebar p-3 dark:bg-canvas">
          <div className="relative shrink-0">
            <Search aria-hidden="true" className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-mutedfg" />
            <input
              type="text"
              role="searchbox"
              data-testid="settings-search"
              aria-label={t.settingsSearchPlaceholder}
              placeholder={t.settingsSearchPlaceholder}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape" && query) {
                  e.preventDefault();
                  e.stopPropagation();
                  setQuery("");
                }
              }}
              className="h-9 w-full min-w-0 rounded-lg border border-border bg-surface pr-8 pl-8 text-[14px] text-fg transition-colors outline-none placeholder:text-mutedfg focus-visible:border-fg focus-visible:ring-1 focus-visible:ring-fg dark:bg-surface2"
            />
            {query ? (
              <button
                type="button"
                aria-label={t.close}
                onClick={() => setQuery("")}
                className="absolute top-1/2 right-1.5 grid size-6 -translate-y-1/2 place-items-center rounded-md text-mutedfg hover:bg-hover hover:text-fg"
              >
                <X className="size-3.5" aria-hidden="true" />
              </button>
            ) : null}
          </div>
          <ul className="thin-scroll min-h-0 flex-1 space-y-0.5 overflow-y-auto">
            {matchedSections.map(({ id, label, hint }) => {
              const Icon = ICONS[id];
              return (
                <li key={id} className="shrink-0">
                  <Row
                    icon={<Icon aria-hidden="true" />}
                    active={id === current}
                    aria-current={id === current ? "page" : undefined}
                    data-testid={`settings-${id}`}
                    className="min-h-10 rounded-lg px-2.5 text-[15px] [&_svg:not([class*='size-'])]:size-[17px]"
                    onClick={() => setSettings(true, id)}
                  >
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate">{label}</span>
                      {hint ? <span className="truncate text-xs font-normal text-mutedfg">{hint}</span> : null}
                    </span>
                  </Row>
                </li>
              );
            })}
            {matchedSections.length === 0 && matchedLinks.length === 0 ? (
              <li data-testid="settings-search-empty" className="px-2.5 py-3 text-sm text-mutedfg">{t.searchEmpty}</li>
            ) : null}
          </ul>
          {matchedLinks.length > 0 ? (
            <ul className="mt-auto shrink-0 space-y-0.5 border-t border-border pt-2.5" data-testid="settings-links">
              {matchedLinks.map((link) => (
                <li key={link.label}>
                  <Row
                    icon={link.icon}
                    className="min-h-10 rounded-lg px-2.5 text-[15px] [&_svg:not([class*='size-'])]:size-[17px]"
                    onClick={link.onOpen}
                  >
                    {link.label}
                  </Row>
                </li>
              ))}
            </ul>
          ) : null}
        </nav>
        <main ref={page} className="thin-scroll min-h-0 min-w-0 overflow-y-auto bg-canvas px-7 py-6 text-[15px] leading-relaxed">
          <div className="mx-auto max-w-[688px]"><Guard of={current}><Current /></Guard></div>
        </main>
      </div>
    </div>
  );
}
