import { Bell, CalendarClock } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { cn, focusRing } from "../lib/utils";
import { isInternalExpectationFragment } from "../api/client";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";

interface NormalizedReminderItem {
  id: string;
  title: string;
  prompt?: string;
  dueLabel?: string | null;
  cron?: string;
  status: string;
}

function formatDueTimestamp(raw: unknown): string | null {
  if (typeof raw === "number" && Number.isFinite(raw)) {
    const d = new Date(raw);
    if (!Number.isNaN(d.getTime())) {
      return new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(d);
    }
  }
  if (typeof raw === "string" && raw.trim()) {
    const trimmed = raw.trim();
    const ms = /^\d{10,15}$/.test(trimmed) ? Number(trimmed) : Date.parse(trimmed);
    if (Number.isFinite(ms)) {
      const d = new Date(ms);
      if (!Number.isNaN(d.getTime())) {
        return new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(d);
      }
    }
  }
  return null;
}

export function SchedulesButton({
  place,
  soulId,
  variant = "header",
  hasAlert = false,
  scheduleCount = 0,
  align = "right",
}: {
  place?: string | null;
  soulId?: string | null;
  variant?: "header" | "bell-solid" | "bell-outline";
  hasAlert?: boolean;
  scheduleCount?: number;
  align?: "left" | "right";
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const jobs = useStore((s) => s.jobs);
  const loadJobs = useStore((s) => s.loadJobs);
  const [open, setOpen] = useState(false);
  const [notifPerm, setNotifPerm] = useState<NotificationPermission | "unsupported">(() =>
    typeof Notification !== "undefined" ? Notification.permission : "unsupported",
  );
  const [extraPromises, setExtraPromises] = useState<Record<string, unknown>[]>([]);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    void loadJobs();
    if (typeof api.getPromises === "function") {
      void api.getPromises().then(setExtraPromises).catch(() => undefined);
    }
    const onDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, loadJobs, api]);

  const items = useMemo<NormalizedReminderItem[]>(() => {
    const matchingJobs = jobs.filter((j) => {
      if (place) return j.place === place;
      if (soulId) return !j.soul_id || j.soul_id === soulId;
      return true;
    });
    const out: NormalizedReminderItem[] = matchingJobs.map((j) => ({
      id: j.id,
      title: j.label || j.title || j.prompt || j.id,
      prompt: j.prompt,
      dueLabel: formatDueTimestamp(j.due_at ?? j.next_due_ms ?? j.last_run_ms),
      cron: j.cron,
      status: j.status || "active",
    }));
    const seenIds = new Set(out.map((x) => x.id));
    for (const pr of extraPromises) {
      if (isInternalExpectationFragment(pr)) continue;
      const prPlace = typeof pr.place === "string" ? pr.place : undefined;
      const prSoul = typeof pr.soul_id === "string" ? pr.soul_id : undefined;
      if (place && prPlace && prPlace !== place) continue;
      if (!place && soulId && prSoul && prSoul !== soulId) continue;
      const id = String(pr.id ?? "");
      if (id && seenIds.has(id)) continue;
      const title = String(pr.label ?? pr.title ?? pr.text ?? pr.summary ?? (id || "Reminder"));
      out.push({
        id: id || title,
        title,
        prompt: typeof pr.prompt === "string" ? pr.prompt : undefined,
        dueLabel: formatDueTimestamp(pr.due_at ?? pr.next_due_ms ?? pr.due_ms),
        cron: typeof pr.cron === "string" ? pr.cron : undefined,
        status: typeof pr.status === "string" ? pr.status : "open",
      });
    }
    return out;
  }, [jobs, extraPromises, place, soulId]);

  const activeCount = Math.max(
    scheduleCount,
    items.filter((i) => i.status !== "completed" && i.status !== "cancelled").length,
  );

  return (
    <div ref={rootRef} className="relative inline-flex shrink-0 items-center">
      {variant === "header" ? (
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          data-testid="session-schedules-trigger"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={t.schedulesMenuTitle}
          title={t.schedulesMenuTitle}
          onClick={() => setOpen((v) => !v)}
          className="relative"
        >
          <Bell className={cn("size-4", hasAlert ? "fill-current text-ok" : "text-fg2")} aria-hidden="true" />
          {activeCount > 0 ? (
            <span className="absolute -right-0.5 -top-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-accent px-1 text-[9px] font-semibold text-accentfg">
              {activeCount}
            </span>
          ) : null}
        </Button>
      ) : (
        <button
          type="button"
          data-testid={variant === "bell-solid" ? "session-schedule-bell-solid" : "session-schedule-bell-outline"}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={variant === "bell-solid" ? t.promiseUpdate : t.schedulesMenuTitle}
          title={variant === "bell-solid" ? t.promiseUpdate : t.schedulesMenuTitle}
          onClick={(e) => {
            e.stopPropagation();
            setOpen((v) => !v);
          }}
          className={cn(
            focusRing,
            "inline-flex size-5 shrink-0 items-center justify-center rounded hover:bg-surface2",
          )}
        >
          <Bell
            className={cn(
              "size-3.5",
              variant === "bell-solid" ? "fill-current text-ok" : "text-mutedfg",
            )}
            aria-hidden="true"
          />
        </button>
      )}
      {open ? (
        <div
          role="menu"
          aria-label={t.schedulesMenuTitle}
          data-testid="session-schedules-menu"
          className={cn(
            "mono-pop-in absolute top-full z-50 mt-1.5 w-72 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-surface p-2 shadow-xl",
            align === "left" ? "left-0" : "right-0",
          )}
        >
          <div className="mb-1.5 flex items-center gap-1.5 border-b border-border px-1.5 pb-1.5 text-xs font-semibold text-fg">
            <CalendarClock className="size-3.5 text-mutedfg" aria-hidden="true" />
            <span>{t.schedulesMenuTitle}</span>
          </div>
          {items.length === 0 ? (
            <p className="px-2 py-3 text-center text-xs text-mutedfg">{t.noSchedulesForChat}</p>
          ) : (
            <ul className="max-h-64 space-y-1.5 overflow-y-auto">
              {items.map((item) => (
                <li
                  key={item.id}
                  data-testid={`schedule-menu-item-${item.id}`}
                  className="rounded-lg border border-border bg-surface2/50 px-2.5 py-2 text-xs"
                >
                  <div className="flex items-start justify-between gap-2">
                    <span className="font-medium text-fg">{item.title}</span>
                    <span className="shrink-0 rounded-full border border-border bg-surface px-1.5 py-px text-[10px] font-medium text-fg2">
                      {item.status}
                    </span>
                  </div>
                  {item.prompt && item.prompt !== item.title ? (
                    <p className="mt-0.5 line-clamp-2 text-[11px] text-fg2">{item.prompt}</p>
                  ) : null}
                  <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px] text-mutedfg">
                    {item.dueLabel ? <span>{t.scheduleDuePrefix}: {item.dueLabel}</span> : null}
                    {item.cron ? (
                      <span className="rounded bg-surface px-1 py-px font-mono text-fg2">{item.cron}</span>
                    ) : null}
                  </div>
                </li>
              ))}
            </ul>
          )}
          {notifPerm !== "unsupported" && notifPerm !== "granted" ? (
            <div className="mt-2 border-t border-border pt-2">
              {notifPerm === "denied" ? (
                <p className="px-1 text-[11px] text-mutedfg">{t.notificationsDeniedHint}</p>
              ) : (
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  data-testid="schedules-enable-notifications"
                  className="w-full"
                  onClick={() => {
                    void Notification.requestPermission().then((res) => setNotifPerm(res)).catch(() => undefined);
                  }}
                >
                  {t.enableDesktopNotifications}
                </Button>
              )}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
