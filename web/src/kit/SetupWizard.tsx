import { AnimatePresence, motion } from "motion/react";
import { CheckCircle2, XCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import type { LocaleSetting, ThemeSetting } from "../api/types";
import { BrandSymbol } from "./Brand";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { cn } from "@/lib/utils";

/**
 * First-run setup wizard (step 2 of the flow lives in kit boundary so
 * MonoSaaS can hide/replace it via hideSetupWizard in the app shell).
 * Triggered by the shell when GET /api/setup/status reports needs_setup.
 */
export function SetupWizard({ onComplete }: { onComplete?: () => void }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  const providers = useStore((s) => s.providers);
  const loadProviders = useStore((s) => s.loadProviders);
  const setNeedsSetup = useStore((s) => s.setNeedsSetup);
  const toast = useStore((s) => s.toast);

  const [step, setStep] = useState(0);
  const [providerId, setProviderId] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [testState, setTestState] = useState<"idle" | "testing" | "ok" | "fail">("idle");
  const [busy, setBusy] = useState(false);

  useEffect(() => { void loadProviders(); }, [loadProviders]);
  useEffect(() => {
    if (!providerId && providers[0]) setProviderId(providers[0].id);
  }, [providers, providerId]);

  const stepLabels = [t.setupStep1, t.setupStep2, t.setupStep3];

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

  async function finish() {
    setBusy(true);
    try {
      await api.completeSetup({
        locale: localeSetting,
        theme,
        provider_id: providerId || undefined,
        api_key: apiKey.trim() || undefined,
      });
      setNeedsSetup(false);
      toast("ok", t.saved);
      onComplete?.();
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex min-h-full items-center justify-center bg-canvas p-4" data-testid="setup-wizard">
      <motion.div
        initial={{ opacity: 0, y: 16 }} animate={{ opacity: 1, y: 0 }}
        transition={{ type: "spring", stiffness: 260, damping: 28 }}
        className="w-full max-w-md rounded-2xl border border-border bg-surface p-6 shadow-xl"
      >
        <div className="mb-5 flex flex-col items-center text-center">
          <BrandSymbol size={52} />
          <h1 className="mt-3 text-xl font-semibold text-fg">{t.setupTitle}</h1>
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

            {step === 1 ? (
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
                <Button type="button" variant="outline" size="sm" disabled={!providerId || testState === "testing"} onClick={() => void testConnection()}>
                  {testState === "testing" ? t.setupTesting : t.setupTest}
                </Button>
                {testState === "ok" ? (
                  <p className="flex items-center gap-1.5 text-sm text-ok"><CheckCircle2 className="size-4" /> {t.setupTestOk}</p>
                ) : null}
                {testState === "fail" ? (
                  <p className="flex items-center gap-1.5 text-sm text-err"><XCircle className="size-4" /> {t.setupTestFail}</p>
                ) : null}
              </div>
            ) : null}

            {step === 2 ? (
              <div className="space-y-3">
                <p className="text-sm text-fg2">
                  {t.language}: <strong>{localeSetting}</strong> · {t.theme}: <strong>{theme}</strong>
                </p>
                <p className="text-sm text-fg2">
                  {t.provider}: <strong>{providers.find((p) => p.id === providerId)?.name ?? providerId ?? "—"}</strong>
                  {apiKey ? <> · {t.configured}</> : null}
                </p>
                {testState === "ok" ? (
                  <p className="flex items-center gap-1.5 text-sm text-ok"><CheckCircle2 className="size-4" /> {t.setupTestOk}</p>
                ) : null}
              </div>
            ) : null}
          </motion.div>
        </AnimatePresence>

        <div className="mt-6 flex items-center justify-between">
          <Button type="button" variant="ghost" disabled={step === 0} onClick={() => setStep((s) => Math.max(0, s - 1))}>{t.setupBack}</Button>
          {step < 2 ? (
            <Button type="button" disabled={step === 1 && !providerId} onClick={() => setStep((s) => Math.min(2, s + 1))}>{t.setupContinue}</Button>
          ) : (
            <Button type="button" disabled={busy} onClick={() => void finish()}>{t.setupFinish}</Button>
          )}
        </div>
      </motion.div>
    </div>
  );
}
