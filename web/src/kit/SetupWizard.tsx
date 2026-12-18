import { AnimatePresence, motion, useReducedMotion, type Transition } from "motion/react";
import { Check, CheckCircle2, ChevronLeft, ChevronRight, FileText, Globe, MessageCircle, Plus, ShieldCheck, Sparkles, X, XCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { DICTS, type Dictionary } from "../i18n";
import { useStore } from "../store";
import type { LocaleSetting, ThemeSetting } from "../api/types";
import { BrandSymbol } from "./Brand";
import { useMonoApi } from "./MonoClientProvider";
import { ProviderSelect } from "./ProviderBrand";
import { springSnappy } from "./motion";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { cn } from "../lib/utils";

type SlideKind = "continuum" | "bots" | "valve" | "plugins";

const STAGE_EASE = [0.22, 1, 0.36, 1] as const;

function loopTx(duration: number, times?: number[]): Transition {
  return {
    duration,
    times,
    ease: STAGE_EASE,
    repeat: Infinity,
    repeatDelay: 1.1,
  };
}

/** Crisp tactile pointer cursor using GPU transforms only. */
function StageCursor({
  animate,
  times,
  duration = 3.8,
}: {
  animate: { x: number[]; y: number[]; scale?: number[]; opacity?: number[] };
  times: number[];
  duration?: number;
}) {
  return (
    <motion.div
      aria-hidden="true"
      className="pointer-events-none absolute left-0 top-0 z-20"
      animate={animate}
      transition={loopTx(duration, times)}
    >
      <svg width="16" height="18" viewBox="0 0 16 18" fill="none" className="drop-shadow-xs">
        <path
          d="M2.2 1.8 L13.4 9.2 L8.1 10.3 L5.2 15.6 Z"
          className="fill-accent stroke-canvas"
          strokeWidth="1.4"
          strokeLinejoin="round"
        />
      </svg>
    </motion.div>
  );
}

/** Tactile click ring pulse at a fixed coordinate (transform + opacity only). */
function ClickPulse({
  x,
  y,
  times,
  duration = 3.8,
}: {
  x: number;
  y: number;
  times: number[];
  duration?: number;
}) {
  return (
    <motion.span
      aria-hidden="true"
      style={{ left: x, top: y }}
      className="pointer-events-none absolute z-10 size-5 -translate-x-1/2 -translate-y-1/2 rounded-full border border-accent"
      animate={{
        scale: [0.4, 0.4, 1.5, 1.8, 1.8],
        opacity: [0, 0, 0.65, 0, 0],
      }}
      transition={loopTx(duration, times)}
    />
  );
}

/** Scene 1: Continuous Memory — masked text rise into recalled memory card. */
function MemoryScene({ t, reduce }: { t: Dictionary; reduce: boolean }) {
  const duration = 3.8;
  const times = [0, 0.16, 0.36, 0.62, 1];
  return (
    <div className="relative flex h-44 w-full flex-col overflow-hidden rounded-xl border border-borderstrong/80 bg-canvas font-sans select-none" aria-hidden="true">
      <div className="flex items-center justify-between border-b border-border bg-sidebar/70 px-3 py-1.5">
        <div className="flex items-center gap-1.5">
          <span className="size-1.5 rounded-full bg-borderstrong" />
          <span className="size-1.5 rounded-full bg-borderstrong" />
          <span className="size-1.5 rounded-full bg-borderstrong" />
        </div>
        <span className="text-[10px] font-medium tracking-tight text-mutedfg">Mono</span>
      </div>

      <div className="relative flex flex-1 flex-col justify-center gap-2.5 px-4 py-3">
        {/* Mask-line reveal + user prompt pill */}
        <div className="flex flex-col items-end">
          <motion.div
            className="overflow-hidden"
            animate={reduce ? undefined : {
              y: [12, 0, 0, -2, -2],
              clipPath: [
                "inset(100% 0% 0% 0%)",
                "inset(0% 0% 0% 0%)",
                "inset(0% 0% 0% 0%)",
                "inset(0% 0% 0% 0%)",
                "inset(0% 0% 0% 0%)",
              ],
              opacity: [0, 1, 1, 0.88, 0.88],
            }}
            transition={reduce ? undefined : loopTx(duration, times)}
          >
            <div className="rounded-2xl rounded-br-sm border border-border bg-surface2 px-3 py-1.5 text-[11px] font-medium text-fg shadow-2xs">
              {t.tourScene1Prompt}
            </div>
          </motion.div>
          <motion.div
            className="mt-1 h-px w-28 origin-right bg-borderstrong"
            animate={reduce ? undefined : { scaleX: [0, 1, 1, 0.35, 0.35], opacity: [0, 0.9, 0.9, 0.4, 0.4] }}
            transition={reduce ? undefined : loopTx(duration, times)}
          />
        </div>

        {/* Recalled memory card */}
        <motion.div
          className="rounded-xl border border-borderstrong bg-surface px-3 py-2.5 shadow-xs"
          animate={reduce ? undefined : {
            y: [16, 16, 12, 0, 0],
            scale: [0.95, 0.95, 0.96, 1, 1],
            clipPath: [
              "inset(100% 0% 0% 0%)",
              "inset(100% 0% 0% 0%)",
              "inset(100% 0% 0% 0%)",
              "inset(0% 0% 0% 0%)",
              "inset(0% 0% 0% 0%)",
            ],
            opacity: [0, 0, 0, 1, 1],
          }}
          transition={reduce ? undefined : loopTx(duration, times)}
        >
          <div className="flex items-center gap-1.5">
            <span className="inline-flex items-center gap-1 rounded-full border border-border bg-sidebar px-2 py-0.5 text-[10px] font-medium text-fg2">
              <Sparkles className="size-2.5 text-terra" />
              {t.tourScene1Badge}
            </span>
          </div>
          <p className="mt-1.5 text-[12px] font-medium leading-snug text-fg">{t.tourScene1Reply}</p>
        </motion.div>
      </div>
    </div>
  );
}

/** Scene 2: Multiple Assistants, One Workspace — cursor selects second assistant and chat slides in. */
function AssistantsScene({ t, reduce }: { t: Dictionary; reduce: boolean }) {
  const duration = 3.8;
  const times = [0, 0.25, 0.4, 0.56, 1];
  return (
    <div className="relative flex h-44 w-full overflow-hidden rounded-xl border border-borderstrong/80 bg-canvas font-sans select-none" aria-hidden="true">
      {/* Mini Sidebar */}
      <div className="relative flex w-[43%] flex-col border-r border-border bg-sidebar p-2.5">
        <div className="mb-2 flex items-center gap-1 px-1">
          <span className="size-1.5 rounded-full bg-borderstrong" />
          <span className="size-1.5 rounded-full bg-borderstrong" />
          <span className="size-1.5 rounded-full bg-borderstrong" />
        </div>
        <div className="relative space-y-1.5">
          {/* Active row sliding pill */}
          <motion.div
            className="absolute inset-x-0 top-0 h-[38px] rounded-lg border border-borderstrong bg-surface shadow-2xs"
            animate={reduce ? { y: 44 } : { y: [0, 0, 0, 44, 44] }}
            transition={reduce ? undefined : loopTx(duration, times)}
          />
          <div className="relative z-10 flex h-[38px] items-center gap-2 px-2">
            <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-accent text-[10px] font-semibold text-accentfg">M</span>
            <div className="min-w-0 flex-1">
              <p className="truncate text-[11px] font-semibold text-fg">Mono</p>
              <p className="truncate text-[9px] text-mutedfg">{t.tourScene2Sub1}</p>
            </div>
          </div>
          <motion.div
            className="relative z-10 flex h-[38px] items-center gap-2 px-2"
            animate={reduce ? undefined : { scale: [1, 1, 0.96, 1, 1] }}
            transition={reduce ? undefined : loopTx(duration, times)}
          >
            <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-graphite text-[10px] font-semibold text-paper">S</span>
            <div className="min-w-0 flex-1">
              <p className="truncate text-[11px] font-semibold text-fg">Sushi</p>
              <p className="truncate text-[9px] text-mutedfg">{t.tourScene2Sub2}</p>
            </div>
          </motion.div>
        </div>
      </div>

      {/* Mini Chat Canvas */}
      <div className="relative flex flex-1 flex-col justify-center overflow-hidden bg-canvas p-3">
        <motion.div
          className="absolute inset-x-3 rounded-xl border border-border bg-surface p-2.5 shadow-2xs"
          animate={reduce ? { y: -64, opacity: 0 } : { y: [0, 0, 0, -56, -56], opacity: [1, 1, 1, 0, 0] }}
          transition={reduce ? undefined : loopTx(duration, times)}
        >
          <div className="flex items-center gap-1.5">
            <span className="size-2 rounded-full bg-accent" />
            <span className="text-[10px] font-semibold text-fg">Mono</span>
          </div>
          <p className="mt-1.5 text-[11px] leading-snug text-fg2">{t.tourScene2Chat1}</p>
        </motion.div>

        <motion.div
          className="rounded-xl border border-borderstrong bg-surface p-2.5 shadow-xs"
          animate={reduce ? { y: 0, opacity: 1 } : { y: [56, 56, 56, 0, 0], opacity: [0, 0, 0, 1, 1] }}
          transition={reduce ? undefined : loopTx(duration, times)}
        >
          <div className="flex items-center gap-1.5">
            <span className="size-2 rounded-full bg-terra" />
            <span className="text-[10px] font-semibold text-fg">Sushi</span>
          </div>
          <p className="mt-1.5 text-[11px] leading-snug text-fg">{t.tourScene2Chat2}</p>
        </motion.div>
      </div>

      {!reduce ? (
        <>
          <ClickPulse x={86} y={102} times={[0, 0.34, 0.4, 0.56, 1]} duration={duration} />
          <StageCursor
            duration={duration}
            times={[0, 0.28, 0.38, 0.46, 1]}
            animate={{
              x: [195, 84, 84, 84, 84],
              y: [118, 98, 98, 98, 98],
              scale: [1, 1, 0.84, 1, 1],
              opacity: [0, 1, 1, 1, 0],
            }}
          />
        </>
      ) : null}
    </div>
  );
}

/** Scene 3: Human-First Permission — permission card springs in, cursor clicks Approve, then Approved, then Saved. */
function PermissionScene({ t, reduce }: { t: Dictionary; reduce: boolean }) {
  const duration = 4.2;
  const times = [0, 0.16, 0.36, 0.46, 0.68, 1];
  return (
    <div className="relative flex h-44 w-full items-center justify-center overflow-hidden rounded-xl border border-borderstrong/80 bg-canvas p-3 font-sans select-none" aria-hidden="true">
      <motion.div
        className="w-full max-w-[260px] rounded-xl border border-borderstrong bg-surface p-3 shadow-sm"
        animate={reduce ? undefined : {
          y: [14, 0, 0, 0, 0, 0],
          scale: [0.94, 1, 1, 1, 1, 1],
          opacity: [0, 1, 1, 1, 1, 1],
        }}
        transition={reduce ? undefined : loopTx(duration, times)}
      >
        <div className="flex items-center justify-between">
          <span className="text-[10px] font-semibold text-fg">Mono</span>
          <span className="rounded-full border border-border bg-sidebar px-1.5 py-0.5 text-[9px] font-semibold text-fg2">R2</span>
        </div>
        <p className="mt-1.5 text-[12px] font-semibold text-fg">{t.tourScene3Question}</p>
        <p className="mt-0.5 text-[10px] text-mutedfg">{t.tourScene3Detail}</p>

        <div className="mt-3 flex items-center justify-end gap-1.5">
          <span className="rounded-full border border-border bg-surface2 px-2.5 py-1 text-[10px] font-medium text-fg2">
            {t.cancel}
          </span>
          {/* Morphing Carbon -> Approved -> Saved pill */}
          <motion.div
            className="relative flex h-6 min-w-[78px] items-center justify-center overflow-hidden rounded-full bg-accent px-2.5 text-[10px] font-semibold text-accentfg"
            animate={reduce ? undefined : { scale: [1, 1, 0.92, 1.04, 1, 1] }}
            transition={reduce ? undefined : loopTx(duration, times)}
          >
            {/* Confirmed green overlay layer (opacity/scale only) */}
            <motion.span
              className="absolute inset-0 rounded-full bg-ok"
              animate={reduce ? { opacity: 1 } : { opacity: [0, 0, 0, 1, 1, 1] }}
              transition={reduce ? undefined : loopTx(duration, times)}
            />
            {/* Label 1: Approve */}
            <motion.span
              className="relative z-10 flex items-center gap-1"
              animate={reduce ? { opacity: 0, y: -14 } : {
                y: [0, 0, 0, -14, -14, -14],
                opacity: [1, 1, 1, 0, 0, 0],
              }}
              transition={reduce ? undefined : loopTx(duration, times)}
            >
              {t.approve}
            </motion.span>
            {/* Label 2: Approved */}
            <motion.span
              className="absolute inset-0 z-10 flex items-center justify-center gap-1 text-paper"
              animate={reduce ? { opacity: 0, y: -14 } : {
                y: [14, 14, 14, 0, -14, -14],
                opacity: [0, 0, 0, 1, 0, 0],
              }}
              transition={reduce ? undefined : loopTx(duration, times)}
            >
              {t.tourScene3Approved} <Check className="size-3" />
            </motion.span>
            {/* Label 3: Saved */}
            <motion.span
              className="absolute inset-0 z-10 flex items-center justify-center gap-1 text-paper"
              animate={reduce ? { opacity: 1, y: 0 } : {
                y: [14, 14, 14, 14, 0, 0],
                opacity: [0, 0, 0, 0, 1, 1],
              }}
              transition={reduce ? undefined : loopTx(duration, times)}
            >
              {t.tourScene3Saved} <Check className="size-3" />
            </motion.span>
          </motion.div>
        </div>
      </motion.div>

      {!reduce ? (
        <>
          <ClickPulse x={246} y={120} times={[0, 0.34, 0.42, 0.56, 1]} duration={duration} />
          <StageCursor
            duration={duration}
            times={[0, 0.24, 0.36, 0.45, 0.65, 1]}
            animate={{
              x: [140, 244, 244, 244, 244, 244],
              y: [152, 118, 118, 118, 118, 118],
              scale: [1, 1, 0.84, 1, 1, 1],
              opacity: [0, 1, 1, 1, 0, 0],
            }}
          />
        </>
      ) : null}
    </div>
  );
}

/** Scene 4: Extensible with Plugins & Artifacts — composer + expands plugin tiles, click opens split-pane preview. */
function PluginsScene({ t, reduce }: { t: Dictionary; reduce: boolean }) {
  const duration = 4.2;
  const times = [0, 0.16, 0.32, 0.52, 0.68, 1];
  const plugins = [
    { icon: FileText, label: t.tourScene4Plugin1, selected: true },
    { icon: Globe, label: t.tourScene4Plugin2, selected: false },
    { icon: MessageCircle, label: t.tourScene4Plugin3, selected: false },
  ];

  return (
    <div className="relative flex h-44 w-full overflow-hidden rounded-xl border border-borderstrong/80 bg-canvas font-sans select-none" aria-hidden="true">
      {/* Left chat + composer + tiles */}
      <motion.div
        className="relative flex flex-1 flex-col justify-between p-3"
        animate={reduce ? { x: -2 } : { x: [0, 0, 0, 0, -4, -4] }}
        transition={reduce ? undefined : loopTx(duration, times)}
      >
        <div className="w-[74%] rounded-xl border border-border bg-surface p-2 text-[10px] text-fg2 shadow-2xs">
          {t.tourScene4Prompt}
        </div>

        {/* Expanding plugin tiles */}
        <div className="flex flex-wrap gap-1.5">
          {plugins.map((p, idx) => {
            const Icon = p.icon;
            return (
              <motion.div
                key={p.label}
                className={cn(
                  "relative flex items-center gap-1 overflow-hidden rounded-lg border px-2 py-1 text-[10px] font-medium shadow-2xs",
                  reduce && p.selected
                    ? "border-accent bg-accent text-accentfg"
                    : "border-borderstrong bg-surface text-fg",
                )}
                animate={reduce ? undefined : {
                  y: [10, 10, 0, 0, 0, 0],
                  scale: p.selected ? [0.88, 0.88, 1, 0.93, 1, 1] : [0.88, 0.88, 1, 1, 1, 1],
                  opacity: [0, 0, 1, 1, 1, 1],
                }}
                transition={reduce ? undefined : {
                  ...loopTx(duration, times),
                  delay: idx * 0.04,
                }}
              >
                {!reduce && p.selected ? (
                  <motion.span
                    className="absolute inset-0 bg-accent"
                    animate={{ opacity: [0, 0, 0, 1, 1, 1] }}
                    transition={loopTx(duration, times)}
                  />
                ) : null}
                <motion.span
                  className="relative z-10 flex items-center gap-1"
                  animate={reduce || !p.selected ? undefined : {
                    color: ["var(--fg)", "var(--fg)", "var(--fg)", "var(--accent-fg)", "var(--accent-fg)", "var(--accent-fg)"],
                  }}
                  transition={reduce || !p.selected ? undefined : loopTx(duration, times)}
                >
                  <Icon className="size-3" />
                  {p.label}
                </motion.span>
              </motion.div>
            );
          })}
        </div>

        {/* Mini Composer pill with + button */}
        <div className="flex items-center gap-2 rounded-full border border-borderstrong bg-surface px-2 py-1 shadow-2xs">
          <motion.span
            className="flex size-5 items-center justify-center rounded-full bg-accent text-accentfg"
            animate={reduce ? undefined : { scale: [1, 0.85, 1.05, 1, 1, 1] }}
            transition={reduce ? undefined : loopTx(duration, times)}
          >
            <Plus className="size-3" />
          </motion.span>
          <span className="h-1.5 w-20 rounded-full bg-ivory" />
        </div>
      </motion.div>

      {/* Mini Split-Pane Artifact Preview sliding in */}
      <motion.div
        className="flex w-[44%] flex-col justify-between border-l border-borderstrong bg-surface p-2.5 shadow-sm"
        animate={reduce ? { x: 0, clipPath: "inset(0% 0% 0% 0%)", opacity: 1 } : {
          x: [140, 140, 140, 140, 0, 0],
          clipPath: [
            "inset(0% 0% 0% 100%)",
            "inset(0% 0% 0% 100%)",
            "inset(0% 0% 0% 100%)",
            "inset(0% 0% 0% 100%)",
            "inset(0% 0% 0% 0%)",
            "inset(0% 0% 0% 0%)",
          ],
          opacity: [0, 0, 0, 0, 1, 1],
        }}
        transition={reduce ? undefined : loopTx(duration, times)}
      >
        <div>
          <div className="flex items-center justify-between border-b border-border pb-1.5">
            <span className="text-[10px] font-semibold text-fg">{t.tourScene4PreviewTitle}</span>
            <span className="rounded bg-sidebar px-1 py-0.5 text-[8px] font-medium text-fg2">{t.preview}</span>
          </div>
          <p className="mt-2 text-[11px] font-semibold text-fg">{t.tourScene4PreviewLine1}</p>
          <p className="mt-1 text-[10px] text-fg2">{t.tourScene4PreviewLine2}</p>
        </div>
        <div className="space-y-1">
          <div className="h-1.5 w-full rounded-full bg-surface2" />
          <div className="h-1.5 w-3/4 rounded-full bg-surface2" />
        </div>
      </motion.div>

      {!reduce ? (
        <>
          <ClickPulse x={28} y={146} times={[0, 0.1, 0.18, 0.28, 1]} duration={duration} />
          <ClickPulse x={48} y={92} times={[0, 0.44, 0.52, 0.64, 1]} duration={duration} />
          <StageCursor
            duration={duration}
            times={[0, 0.14, 0.24, 0.48, 0.56, 1]}
            animate={{
              x: [90, 26, 26, 46, 46, 46],
              y: [150, 144, 144, 90, 90, 90],
              scale: [1, 0.84, 1, 0.84, 1, 1],
              opacity: [0, 1, 1, 1, 0, 0],
            }}
          />
        </>
      ) : null}
    </div>
  );
}

function TourStage({ kind, t }: { kind: SlideKind; t: Dictionary }) {
  const reduce = Boolean(useReducedMotion());
  if (kind === "continuum") return <MemoryScene t={t} reduce={reduce} />;
  if (kind === "bots") return <AssistantsScene t={t} reduce={reduce} />;
  if (kind === "valve") return <PermissionScene t={t} reduce={reduce} />;
  return <PluginsScene t={t} reduce={reduce} />;
}

/**
 * Essential-only Getting Started: (1) Apple-Keynote-style 4-slide mini-UI tour,
 * (2) language & theme, (3) one provider + write-only key + Test & Start
 * (or Skip). Triggered after first registration (`needs_setup`) and
 * re-openable from Owner Profile → Getting Started / Help.
 */
export function SetupWizard({ onComplete, onClose }: { onComplete?: () => void; onClose?: () => void }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  const providers = useStore((s) => s.providers);
  const loadProviders = useStore((s) => s.loadProviders);
  const setNeedsSetup = useStore((s) => s.setNeedsSetup);
  const setSetupWizardOpen = useStore((s) => s.setSetupWizardOpen);
  const toast = useStore((s) => s.toast);
  const reduce = useReducedMotion();

  const [step, setStep] = useState(0);
  const [slide, setSlide] = useState(0);
  const [providerId, setProviderId] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [testState, setTestState] = useState<"idle" | "testing" | "ok" | "fail">("idle");
  const [busy, setBusy] = useState(false);
  const [paused, setPaused] = useState(false);
  const cardRef = { current: null as HTMLElement | null };

  useEffect(() => {
    if (!onClose) return;
    const prev = document.activeElement as HTMLElement | null;
    const timer = window.setTimeout(() => {
      const card = cardRef.current;
      if (!card) return;
      const first = card.querySelector("button, input, select, textarea, [tabindex]:not([tabindex='-1'])") as HTMLElement | null;
      (first ?? card).focus();
    }, 0);
    return () => { window.clearTimeout(timer); if (prev && document.contains(prev)) prev.focus(); };
  }, [onClose]);

  const slides: { kind: SlideKind; title: string; body: string }[] = [
    { kind: "continuum", title: t.tourContinuumTitle, body: t.tourContinuumBody },
    { kind: "bots", title: t.tourBotsTitle, body: t.tourBotsBody },
    { kind: "valve", title: t.tourValveTitle, body: t.tourValveBody },
    { kind: "plugins", title: t.tourPluginsTitle, body: t.tourPluginsBody },
  ];

  useEffect(() => { void loadProviders(); }, [loadProviders]);
  useEffect(() => {
    if (!providerId) { const preferred = providers.find((p) => p.current) ?? providers.find((p) => p.configured) ?? providers[0]; if (preferred) setProviderId(preferred.id); }
  }, [providers, providerId]);

  // Gentle auto-advance; pauses on hover/focus/reduced motion and resets cleanly on every slide change.
  useEffect(() => {
    if (step !== 0 || reduce || paused) return;
    const id = setTimeout(() => {
      setSlide((s) => (s + 1) % slides.length);
    }, 5200);
    return () => clearTimeout(id);
  }, [step, slide, reduce, paused, slides.length]);

  const stepLabels = [t.setupStepTour, t.setupStepPrefs, t.setupStepProvider];

  async function testConnection() {
    if (!providerId) return;
    setTestState("testing");
    try {
      if (apiKey.trim()) await api.setProviderSecret(providerId, apiKey.trim());
      const res = await api.testProvider(providerId);
      setTestState(res.ok ? "ok" : "fail");
    } catch {
      setTestState("fail");
    }
  }

  async function finish(skip = false) {
    setBusy(true);
    try {
      if (skip) {
        try { localStorage.setItem("mono_setup_skipped", "1"); } catch { /* noop */ }
        await api.completeSetup({ locale: localeSetting, theme }).catch(() => undefined);
      } else {
        try { localStorage.removeItem("mono_setup_skipped"); } catch { /* noop */ }
        await api.completeSetup({
          locale: localeSetting,
          theme,
          provider_id: providerId || undefined,
          api_key: apiKey.trim() || undefined,
        });
        toast("ok", t.saved);
      }
      setNeedsSetup(false);
      setSetupWizardOpen(false);
      onClose?.();
      onComplete?.();
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusy(false);
    }
  }

  const current = slides[slide] ?? slides[0];

  return (
    <div
      role={onClose ? "dialog" : undefined}
      aria-modal={onClose ? "true" : undefined}
      aria-label={onClose ? t.gettingStartedTitle : undefined}
      className={cn("flex items-center justify-center bg-canvas p-4", onClose ? "fixed inset-0 z-50 overflow-y-auto" : "min-h-full")}
      data-testid="setup-wizard"
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setPaused(false);
      }}
    >
      <motion.div
        ref={(el) => { cardRef.current = el; }}
        tabIndex={onClose ? -1 : undefined}
        initial={{ opacity: 0, y: 16 }} animate={{ opacity: 1, y: 0 }}
        transition={{ type: "spring", stiffness: 260, damping: 28 }}
        className="relative w-full max-w-md rounded-2xl border border-border bg-surface p-6 shadow-xl outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {onClose ? (
          <Button type="button" variant="ghost" size="icon-sm" className="absolute right-3 top-3" aria-label={t.close} onClick={onClose}>
            <X className="size-4" />
          </Button>
        ) : null}
        <div className="mb-5 flex flex-col items-center text-center">
          <BrandSymbol size={52} />
          <h1 className="mt-3 text-xl font-semibold text-fg">{t.gettingStartedTitle}</h1>
          <ol className="mt-4 flex w-full items-center gap-1" aria-label={stepLabels[step]}>
            {stepLabels.map((label, i) => (
              <li key={label} className="flex flex-1 flex-col items-center gap-1">
                <span className={cn("h-1.5 w-full rounded-full", i <= step ? "bg-accent" : "bg-surface2 border border-border")} />
                <span className={cn("text-[10px]", i === step ? "font-semibold text-fg" : "text-mutedfg")}>{label}</span>
              </li>
            ))}
          </ol>
        </div>

        <AnimatePresence mode="wait" initial={false}>
          <motion.div
            key={step}
            initial={{ opacity: 0, x: 24 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0, x: -24 }}
            transition={springSnappy}
          >
            {step === 0 ? (
              <div className="space-y-3">
                <div className="overflow-hidden rounded-xl border border-border bg-surface2/50 p-3" data-testid="tour-slide">
                  <AnimatePresence mode="wait" initial={false}>
                    <motion.div
                      key={current.kind}
                      initial={reduce ? false : { x: 20, clipPath: "inset(0% 0% 0% 10%)", opacity: 0 }}
                      animate={{ x: 0, clipPath: "inset(0% 0% 0% 0%)", opacity: 1 }}
                      exit={reduce ? undefined : { x: -20, clipPath: "inset(0% 10% 0% 0%)", opacity: 0 }}
                      transition={springSnappy}
                      className="space-y-3"
                    >
                      <TourStage kind={current.kind} t={t} />
                      <div className="px-1 text-center">
                        <h2 className="text-base font-semibold text-fg">{current.title}</h2>
                        <p className="mt-1 text-sm leading-relaxed text-fg2">{current.body}</p>
                      </div>
                    </motion.div>
                  </AnimatePresence>
                </div>
                <div className="flex items-center justify-center gap-2">
                  <Button type="button" variant="ghost" size="icon-sm" aria-label={t.tourBack} disabled={slide === 0} onClick={() => setSlide((s) => Math.max(0, s - 1))}>
                    <ChevronLeft className="size-4" />
                  </Button>
                  <div className="flex items-center gap-1.5" role="tablist" aria-label={t.gettingStartedTitle}>
                    {slides.map((s, i) => (
                      <button
                        key={s.kind}
                        type="button"
                        role="tab"
                        aria-selected={i === slide}
                        aria-label={s.title}
                        onClick={() => setSlide(i)}
                        className={cn("h-2 rounded-full transition-[width,opacity] duration-200", i === slide ? "w-6 bg-accent opacity-100" : "w-2 bg-silver opacity-65 hover:bg-graphite hover:opacity-90")}
                      />
                    ))}
                  </div>
                  <Button type="button" variant="ghost" size="icon-sm" aria-label={t.tourNext} disabled={slide === slides.length - 1} onClick={() => setSlide((s) => Math.min(slides.length - 1, s + 1))}>
                    <ChevronRight className="size-4" />
                  </Button>
                </div>
              </div>
            ) : null}

            {step === 1 ? (
              <div className="space-y-4">
                <fieldset>
                  <legend className="mb-2 text-sm font-medium text-fg">{t.language}</legend>
                  <div className="flex gap-2">
                    {(["auto", "en", "id"] as LocaleSetting[]).map((v) => (
                      <Button key={v} type="button" variant={localeSetting === v ? "default" : "outline"} size="sm" onClick={() => setLocale(v)} aria-pressed={localeSetting === v}>
                        {v === "auto" ? t.auto : v.toUpperCase()}
                      </Button>
                    ))}
                  </div>
                </fieldset>
                <fieldset>
                  <legend className="mb-2 text-sm font-medium text-fg">{t.theme}</legend>
                  <div className="flex gap-2">
                    {(["light", "dark", "system"] as ThemeSetting[]).map((v) => (
                      <Button key={v} type="button" variant={theme === v ? "default" : "outline"} size="sm" onClick={() => setTheme(v)} aria-pressed={theme === v}>
                        {v === "light" ? t.light : v === "dark" ? t.dark : t.system}
                      </Button>
                    ))}
                  </div>
                </fieldset>
              </div>
            ) : null}

            {step === 2 ? (
              <div className="space-y-4">
                <div className="space-y-1.5">
                  <span className="block text-sm font-medium text-fg">{t.setupSelectProvider}</span>
                  <ProviderSelect
                    providers={providers}
                    value={providerId}
                    onChange={(v) => { setProviderId(v); setTestState("idle"); }}
                    ariaLabel={t.setupSelectProvider}
                    configuredLabel={t.configured}
                  />
                </div>
                <label className="block space-y-1.5">
                  <span className="text-sm font-medium text-fg">{t.setupApiKey}</span>
                  <Input
                    type="password"
                    autoComplete="off"
                    value={apiKey}
                    onChange={(e) => { setApiKey(e.target.value); setTestState("idle"); }}
                    placeholder="sk-…"
                    aria-describedby="setup-key-hint"
                  />
                  <span id="setup-key-hint" className="block text-xs text-mutedfg">{t.setupApiKeyHint}</span>
                </label>
                <div className="flex flex-wrap items-center gap-2">
                  <Button type="button" variant="outline" size="sm" disabled={!providerId || testState === "testing"} onClick={() => void testConnection()}>
                    {testState === "testing" ? t.setupTesting : t.setupTest}
                  </Button>
                  {testState === "ok" ? (
                    <p className="flex items-center gap-1.5 text-sm text-ok"><CheckCircle2 className="size-4" /> {t.setupTestOk}</p>
                  ) : null}
                  {testState === "fail" ? (
                    <p className="flex items-center gap-1.5 text-sm text-err"><ShieldCheck className="size-4" aria-hidden="true" /><XCircle className="size-4" /> {t.setupTestFail}</p>
                  ) : null}
                </div>
              </div>
            ) : null}
          </motion.div>
        </AnimatePresence>

        <div className="mt-6 flex items-center justify-between gap-2">
          <Button type="button" variant="ghost" disabled={step === 0} onClick={() => setStep((s) => Math.max(0, s - 1))}>{t.setupBack}</Button>
          <div className="flex items-center gap-2">
            {step === 2 ? (
              <Button type="button" variant="ghost" disabled={busy} onClick={() => void finish(true)}>{t.skipForNow}</Button>
            ) : null}
            {step < 2 ? (
              <Button type="button" onClick={() => setStep((s) => Math.min(2, s + 1))}>{t.setupContinue}</Button>
            ) : (
              <Button type="button" disabled={busy} onClick={() => void finish(false)}>{t.testAndStart}</Button>
            )}
          </div>
        </div>
      </motion.div>
    </div>
  );
}
