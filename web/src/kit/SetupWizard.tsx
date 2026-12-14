import { AnimatePresence, motion, useReducedMotion, type TargetAndTransition } from "motion/react";
import { CheckCircle2, ChevronLeft, ChevronRight, ShieldCheck, X, XCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import type { LocaleSetting, ThemeSetting } from "../api/types";
import { BrandSymbol } from "./Brand";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { cn } from "@/lib/utils";

type SlideKind = "continuum" | "bots" | "valve" | "plugins";

/** Lottie-style vector micro-scenes: spring keyframes on transform/opacity
 *  only; with prefers-reduced-motion they render as calm static art. */
function TourScene({ kind }: { kind: SlideKind }) {
  const reduce = useReducedMotion();
  const loop = (animate: TargetAndTransition) =>
    reduce ? {} : { animate, transition: { duration: 2.6, repeat: Infinity, ease: "easeInOut" as const } };
  return (
    <svg viewBox="0 0 220 130" className="h-32 w-full text-graphite" role="img" aria-hidden="true">
      {kind === "continuum" ? (
        <>
          <motion.g {...loop({ rotate: [0, 360], scale: [1, 1.06, 1] })} style={{ originX: "110px", originY: "65px" }}>
            <circle cx="110" cy="65" r="34" fill="none" stroke="currentColor" strokeWidth="2" className="text-silver" />
            <motion.ellipse
              cx="110" cy="65"
              fill="none" stroke="currentColor" strokeWidth="2.5"
              className="text-terra"
              {...(reduce ? {} : { animate: { rx: [34, 62, 34], ry: [34, 16, 34] }, transition: { duration: 3.2, repeat: Infinity, ease: "easeInOut" } } as never)}
            />
          </motion.g>
          <circle cx="110" cy="65" r="5" fill="currentColor" className="text-graphite" />
        </>
      ) : null}
      {kind === "bots" ? (
        <>
          <motion.g {...loop({ rotate: [0, 360] })} style={{ originX: "110px", originY: "65px" }}>
            <circle cx="110" cy="65" r="46" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="3 5" className="text-silver" />
            {[0, 120, 240].map((deg) => {
              const rad = (deg * Math.PI) / 180;
              return <circle key={deg} cx={110 + 46 * Math.cos(rad)} cy={65 + 46 * Math.sin(rad)} r="9" fill="currentColor" className="text-graphite" opacity="0.85" />;
            })}
          </motion.g>
          <circle cx="110" cy="65" r="15" fill="currentColor" className="text-terra" />
          <circle cx="110" cy="65" r="15" fill="none" stroke="currentColor" strokeWidth="1.5" className="text-carbon" />
        </>
      ) : null}
      {kind === "valve" ? (
        <>
          <motion.g {...loop({ scale: [1, 1.05, 1], opacity: [0.85, 1, 0.85] })} style={{ originX: "110px", originY: "65px" }}>
            <path d="M110 22 L146 36 V66 C146 90 130 104 110 112 C90 104 74 90 74 66 V36 Z" fill="none" stroke="currentColor" strokeWidth="2.5" className="text-graphite" />
            <path d="M96 66 L106 76 L126 54" fill="none" stroke="currentColor" strokeWidth="4" strokeLinecap="round" strokeLinejoin="round" className="text-terra" />
          </motion.g>
          <circle cx="110" cy="65" r="52" fill="none" stroke="currentColor" strokeWidth="1" strokeDasharray="2 6" className="text-silver" />
        </>
      ) : null}
      {kind === "plugins" ? (
        <>
          {[[34, 26], [96, 26], [158, 26], [65, 78], [127, 78]].map(([x, y], i) => (
            <motion.rect
              key={`${x}-${y}`}
              x={x} y={y} width="34" height="30" rx="7"
              fill="none" stroke="currentColor" strokeWidth="2"
              className={i === 2 ? "text-terra" : "text-graphite"}
              {...(reduce ? {} : { animate: { y: [0, -5, 0] }, transition: { duration: 2.2, repeat: Infinity, delay: i * 0.22, ease: "easeInOut" } } as never)}
            />
          ))}
          <motion.path d="M52 41 h16 M114 41 h16 M176 41 h16 M83 93 h16 M145 93 h16" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" className="text-silver" {...loop({ opacity: [0.4, 1, 0.4] })} />
        </>
      ) : null}
    </svg>
  );
}

/**
 * Essential-only Getting Started: (1) animated 4-slide welcome tour,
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
  const pausedRef = useRef(false);

  const slides: { kind: SlideKind; title: string; body: string }[] = [
    { kind: "continuum", title: t.tourContinuumTitle, body: t.tourContinuumBody },
    { kind: "bots", title: t.tourBotsTitle, body: t.tourBotsBody },
    { kind: "valve", title: t.tourValveTitle, body: t.tourValveBody },
    { kind: "plugins", title: t.tourPluginsTitle, body: t.tourPluginsBody },
  ];

  useEffect(() => { void loadProviders(); }, [loadProviders]);
  useEffect(() => {
    if (!providerId && providers[0]) setProviderId(providers[0].id);
  }, [providers, providerId]);

  // Gentle auto-advance; pauses on hover/focus and with reduced motion.
  useEffect(() => {
    if (step !== 0 || reduce) return;
    const id = setInterval(() => {
      if (!pausedRef.current) setSlide((s) => (s + 1) % slides.length);
    }, 4500);
    return () => clearInterval(id);
  }, [step, reduce]);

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
      className={cn("flex items-center justify-center bg-canvas p-4", onClose ? "fixed inset-0 z-50 overflow-y-auto" : "min-h-full")}
      data-testid="setup-wizard"
      onMouseEnter={() => { pausedRef.current = true; }}
      onMouseLeave={() => { pausedRef.current = false; }}
      onFocus={() => { pausedRef.current = true; }}
      onBlur={() => { pausedRef.current = false; }}
    >
      <motion.div
        initial={{ opacity: 0, y: 16 }} animate={{ opacity: 1, y: 0 }}
        transition={{ type: "spring", stiffness: 260, damping: 28 }}
        className="relative w-full max-w-md rounded-2xl border border-border bg-surface p-6 shadow-xl"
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
            transition={{ type: "spring", stiffness: 360, damping: 32 }}
          >
            {step === 0 ? (
              <div className="space-y-3">
                <div className="rounded-xl border border-border bg-surface2/60 px-4 py-3" data-testid="tour-slide">
                  <TourScene kind={current.kind} key={current.kind} />
                  <AnimatePresence mode="wait" initial={false}>
                    <motion.div
                      key={current.kind}
                      initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -8 }}
                      transition={{ duration: 0.25 }}
                      className="text-center"
                    >
                      <h2 className="text-base font-semibold text-fg">{current.title}</h2>
                      <p className="mt-1 text-sm leading-relaxed text-fg2">{current.body}</p>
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
                        className={cn("h-2 rounded-full transition-all duration-200", i === slide ? "w-6 bg-accent" : "w-2 bg-silver hover:bg-graphite")}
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
                <label className="block space-y-1.5">
                  <span className="text-sm font-medium text-fg">{t.setupSelectProvider}</span>
                  <select
                    value={providerId}
                    onChange={(e) => { setProviderId(e.target.value); setTestState("idle"); }}
                    aria-label={t.setupSelectProvider}
                    className="h-9 w-full rounded-lg border border-border bg-surface px-2 text-sm text-fg outline-none focus-visible:border-ring"
                  >
                    {providers.map((p) => (
                      <option key={p.id} value={p.id}>{p.name}</option>
                    ))}
                  </select>
                </label>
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
