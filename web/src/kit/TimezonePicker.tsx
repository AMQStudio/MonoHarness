import { Check, ChevronDown, Clock, Search } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { cn, focusRing } from "../lib/utils";
import { Popover } from "./ui/popover";

const FALLBACK_TIMEZONES = [
  "UTC",
  "Asia/Jakarta",
  "Asia/Makassar",
  "Asia/Jayapura",
  "Asia/Singapore",
  "Asia/Kuala_Lumpur",
  "Asia/Bangkok",
  "Asia/Tokyo",
  "Asia/Seoul",
  "Asia/Shanghai",
  "Asia/Hong_Kong",
  "Asia/Taipei",
  "Asia/Manila",
  "Asia/Kolkata",
  "Asia/Dubai",
  "Asia/Riyadh",
  "Europe/London",
  "Europe/Paris",
  "Europe/Berlin",
  "Europe/Amsterdam",
  "Europe/Zurich",
  "Europe/Madrid",
  "Europe/Rome",
  "Europe/Istanbul",
  "America/New_York",
  "America/Chicago",
  "America/Denver",
  "America/Los_Angeles",
  "America/Toronto",
  "America/Sao_Paulo",
  "Australia/Sydney",
  "Australia/Melbourne",
  "Pacific/Auckland",
];

function getAllTimezones(): string[] {
  try {
    const intl = Intl as typeof Intl & { supportedValuesOf?: (key: string) => string[] };
    const list = intl.supportedValuesOf?.("timeZone");
    if (Array.isArray(list) && list.length > 0) {
      return list.includes("UTC") ? list : ["UTC", ...list];
    }
  } catch { /* fallback below */ }
  return FALLBACK_TIMEZONES;
}

export function detectBrowserTimezone(): string | null {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    return tz && tz.trim() ? tz.trim() : null;
  } catch {
    return null;
  }
}

export function formatTimezoneTime(tz: string, nowMs: number): { time: string; offset: string } {
  try {
    const now = new Date(nowMs);
    const time = new Intl.DateTimeFormat(undefined, {
      timeZone: tz,
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hour12: false,
    }).format(now);
    let offset = "";
    try {
      const parts = new Intl.DateTimeFormat("en-US", {
        timeZone: tz,
        timeZoneName: "shortOffset",
      }).formatToParts(now);
      offset = parts.find((p) => p.type === "timeZoneName")?.value ?? "";
    } catch { /* ignore */ }
    return { time, offset };
  } catch {
    return { time: "--:--:--", offset: "" };
  }
}

export function TimezonePicker({
  value,
  onChange,
  ariaLabel,
  autoDetect = false,
  disabled = false,
  className,
}: {
  value: string;
  onChange: (tz: string) => void;
  ariaLabel?: string;
  autoDetect?: boolean;
  disabled?: boolean;
  className?: string;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [autoDetectedTz, setAutoDetectedTz] = useState<string | null>(null);
  const listboxId = useId();
  const autoDetectedRef = useRef(false);

  const allTimezones = useMemo(() => getAllTimezones(), []);

  useEffect(() => {
    const id = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);

  useEffect(() => {
    if (!autoDetect || autoDetectedRef.current) return;
    if (value && value !== "UTC") return;
    let already = false;
    try {
      already = localStorage.getItem("mono_tz_autodetected") === "1";
    } catch { /* noop */ }
    if (already) return;
    const detected = detectBrowserTimezone();
    autoDetectedRef.current = true;
    if (detected && detected !== value) {
      try { localStorage.setItem("mono_tz_autodetected", "1"); } catch { /* noop */ }
      setAutoDetectedTz(detected);
      onChange(detected);
    }
  }, [autoDetect, value, onChange]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      const priority = new Set<string>([
        ...(value ? [value] : []),
        ...(detectBrowserTimezone() ? [detectBrowserTimezone()!] : []),
        "UTC",
        "Asia/Jakarta",
        "Asia/Singapore",
        "Asia/Tokyo",
        "Europe/London",
        "America/New_York",
        "America/Los_Angeles",
      ]);
      const head = [...priority].filter((tz) => allTimezones.includes(tz) || tz === value);
      const rest = allTimezones.filter((tz) => !priority.has(tz)).slice(0, 72);
      return [...head, ...rest];
    }
    return allTimezones.filter((tz) => tz.toLowerCase().includes(q)).slice(0, 80);
  }, [allTimezones, query, value]);

  const activeTz = value || detectBrowserTimezone() || "UTC";
  const activePreview = formatTimezoneTime(activeTz, nowMs);

  return (
    <div className={cn("relative", className)}>
      <Popover
        open={open}
        onOpenChange={setOpen}
        side="bottom"
        align="start"
        sideOffset={4}
        role={undefined}
        className="mono-pop-in z-50 w-[var(--radix-popover-trigger-width)] min-w-[280px] rounded-xl border border-border bg-surface p-2 shadow-xl"
        trigger={
      <button
        type="button"
        disabled={disabled}
        aria-haspopup="listbox"
        aria-controls={listboxId}
        aria-label={ariaLabel ?? t.timezone}
        data-testid="timezone-picker-trigger"
        className={cn(
          "flex h-9 w-full items-center gap-2 rounded-lg border border-border bg-surface px-2.5 text-left text-sm text-fg transition-colors hover:border-borderstrong disabled:cursor-not-allowed disabled:opacity-60",
          focusRing,
        )}
      >
        <Clock className="size-4 shrink-0 text-mutedfg" aria-hidden="true" />
        <span className="min-w-0 flex-1 truncate font-mono text-xs">{value || activeTz}</span>
        {autoDetectedTz && autoDetectedTz === value ? (
          <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">
            {t.timezoneDetected}
          </span>
        ) : null}
        <span className="shrink-0 font-mono text-xs tabular-nums text-mutedfg" data-testid="timezone-live-preview">
          {activePreview.time}{activePreview.offset ? ` · ${activePreview.offset}` : ""}
        </span>
        <ChevronDown className={cn("size-4 shrink-0 text-mutedfg transition-transform duration-150", open && "rotate-180")} aria-hidden="true" />
      </button>
        }
      >
          <div className="relative mb-2">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-mutedfg" aria-hidden="true" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t.timezoneSearchPlaceholder}
              aria-label={t.timezoneSearchPlaceholder}
              data-testid="timezone-search"
              className="h-8 w-full rounded-lg border border-border bg-surface2/60 pl-8 pr-2.5 text-xs text-fg placeholder:text-mutedfg outline-none focus-visible:border-ring"
            />
          </div>
          <ul
            id={listboxId}
            role="listbox"
            aria-label={ariaLabel ?? t.timezone}
            className="thin-scroll max-h-60 space-y-0.5 overflow-y-auto"
          >
            {filtered.length === 0 ? (
              <li className="px-2.5 py-2 text-xs text-mutedfg">{t.noResults}</li>
            ) : (
              filtered.map((tz) => {
                const selected = tz === value;
                const { time, offset } = formatTimezoneTime(tz, nowMs);
                return (
                  <li key={tz} role="option" aria-selected={selected}>
                    <button
                      type="button"
                      onClick={() => {
                        setAutoDetectedTz(null);
                        onChange(tz);
                        setOpen(false);
                        setQuery("");
                      }}
                      className={cn(
                        "flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                        selected && "bg-sidebar/70 font-medium",
                      )}
                    >
                      <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg">{tz}</span>
                      {offset ? (
                        <span className="shrink-0 rounded border border-border bg-surface2 px-1 py-px font-mono text-[10px] text-mutedfg">
                          {offset}
                        </span>
                      ) : null}
                      <span className="shrink-0 font-mono text-[11px] tabular-nums text-fg2">{time}</span>
                      {selected ? <Check className="size-3.5 shrink-0 text-fg" aria-hidden="true" /> : null}
                    </button>
                  </li>
                );
              })
            )}
          </ul>
      </Popover>
    </div>
  );
}
