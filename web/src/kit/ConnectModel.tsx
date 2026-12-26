import * as Dialog from "@radix-ui/react-dialog";
import { ChevronRight, Loader2 } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { ApiRequestError } from "../api/client";
import type { ConnectModelRequest, DetectedAccess, ProviderPreset } from "../api/types";
import { DICTS, type Dictionary } from "../i18n";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { ModelFileProblem } from "./ModelFileProblem";
import { useMonoApi } from "./MonoClientProvider";
import { ProviderLogo } from "./ProviderBrand";
import { SetupPage } from "./SetupPage";
import { Button } from "./ui/button";
import { Input, Select } from "./ui/field";
import { Inside, Reveal, useStay } from "./ui/stay";
import { useFocusReturn } from "./ui/useFocusReturn";

/** Providers shown before "More". The order is the server's. */
const FIRST_CHOICES = 5;

type Choice = { kind: "preset"; preset: ProviderPreset } | { kind: "custom" };
/** `name` is null for a server given by its address, so its label follows the language. */
type Failure = { code: string; name: string | null; detail: string; models: string[] };

/** What happened and what to do, for each typed reason of `POST /api/setup/connect`. */
export function connectFailureText(code: string, name: string | null, t: Dictionary): string {
  const text: Record<string, string> = {
    key_missing: t.connectKeyMissing,
    key_rejected: t.connectKeyRejected,
    no_credit: t.connectNoCredit,
    rate_limited: t.connectRateLimited,
    unreachable: t.connectUnreachable,
    timeout: t.connectTimeout,
    no_models: t.connectNoModels,
  };
  const message = (text[code] ?? t.connectFailed).replaceAll("{name}", name ?? t.connectThisServer);
  // A brand keeps its own spelling (xAI, vLLM); "this server" may start the sentence.
  return name === null ? message.charAt(0).toUpperCase() + message.slice(1) : message;
}

function toFailure(error: unknown, name: string | null): Failure {
  if (error instanceof ApiRequestError) {
    const models = error.data?.models;
    return {
      code: error.code ?? "",
      name,
      detail: error.message,
      models: Array.isArray(models) ? models.filter((m): m is string => typeof m === "string") : [],
    };
  }
  return { code: "", name, detail: error instanceof Error ? error.message : "", models: [] };
}

function detectedHint(source: DetectedAccess["source"], t: Dictionary): string {
  if (source === "local") return t.connectFoundLocal;
  return source === "saved" ? t.connectFoundSaved : t.connectFoundKey;
}

/**
 * Connects one model account. The server tests the account with a real completion and saves
 * it only when that works, so finishing this screen means the first message gets a reply.
 */
export function ConnectModel({
  provider,
  onConnected,
  onSkip,
  onClose,
}: {
  /** Chosen from the start, with its key field open. */
  provider?: string;
  onConnected: () => void;
  onSkip?: () => void;
  onClose?: () => void;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const [detected, setDetected] = useState<DetectedAccess[] | null>(null);
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [showAll, setShowAll] = useState(false);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [apiKey, setApiKey] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [modelId, setModelId] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [failure, setFailure] = useState<Failure | null>(null);
  const keyRef = useRef<HTMLInputElement>(null);
  const urlRef = useRef<HTMLInputElement>(null);
  const errorId = useId();

  useEffect(() => {
    let current = true;
    void Promise.all([
      api.detectAccess().catch(() => []),
      api.listProviderPresets().catch(() => []),
    ]).then(([found, all]) => {
      if (!current) return;
      setPresets(all);
      setDetected(found);
      const preset = all.find((p) => p.id === provider);
      if (preset) setChoice({ kind: "preset", preset });
    });
    return () => { current = false; };
  }, [api, provider]);

  function choose(next: Choice) {
    setChoice(next);
    setShowAll(false); // keep the fields next to the choice, not below a long list
    setFailure(null);
    setModelId("");
    setApiKey("");
    requestAnimationFrame(() => (next.kind === "custom" ? urlRef : keyRef).current?.focus());
  }

  async function connect(id: string, name: string | null, body: ConnectModelRequest) {
    if (busy) return;
    setBusy(id);
    setFailure(null);
    try {
      await api.connectModel(body);
      onConnected();
    } catch (error) {
      const failed = toFailure(error, name);
      setFailure(failed);
      setModelId("");
      const preset = presets.find((p) => p.id === body.provider_id);
      if (preset && (!choice || choice.kind !== "preset" || choice.preset.id !== preset.id)) {
        setChoice({ kind: "preset", preset });
      }
      if (failed.code.startsWith("key_")) requestAnimationFrame(() => keyRef.current?.focus());
    } finally {
      setBusy(null);
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    if (!choice) return;
    const extra = { api_key: apiKey.trim() || undefined, model_id: modelId || undefined };
    if (choice.kind === "custom") {
      void connect("form", null, { base_url: baseUrl.trim(), ...extra });
    } else {
      void connect("form", choice.preset.display_name, { provider_id: choice.preset.id, ...extra });
    }
  }

  const ready = detected !== null;
  const found = detected ?? [];
  const chosenId = choice?.kind === "preset" ? choice.preset.id : null;
  const isFound = (p: ProviderPreset) => found.some((d) => d.id === p.id);
  // A provider found above is offered again only for a different key, and is named that way.
  const label = (p: ProviderPreset) => (isFound(p) ? t.connectOtherKeyOf.replace("{name}", p.display_name) : p.display_name);
  const offered = presets.filter((p) => !(p.keyless && isFound(p)));
  const visible = showAll ? offered : offered.filter((p) => !isFound(p)).slice(0, FIRST_CHOICES);
  const shown = offered.filter((p) => visible.includes(p) || p.id === chosenId);
  const needsKey = choice?.kind === "preset" && !choice.preset.keyless;
  const hasSavedKey = found.some((d) => d.id === chosenId && d.source !== "local");
  const blocked =
    (choice?.kind === "custom" && !baseUrl.trim()) || (needsKey && !apiKey.trim() && !hasSavedKey);
  const keyFailed = failure?.code.startsWith("key_") ?? false;
  const skip = onSkip ? (
    <Button variant="ghost" className={cn("h-10 px-3 md:h-9", !choice && "-ml-3")} disabled={busy !== null} onClick={onSkip}>{t.skipForNow}</Button>
  ) : null;

  const tile = (active: boolean) =>
    cn(
      "flex h-11 min-w-0 items-center gap-1.5 rounded-xl border bg-surface2 px-2.5 text-left text-sm font-medium transition-colors hover:bg-hover disabled:opacity-50",
      active ? "border-fg ring-1 ring-fg" : "border-transparent",
    );

  return (
    <SetupPage
      title={found.length > 0 && onSkip ? t.connectAlmostReady : t.connectTitle}
      lead={ready ? (found.length > 0 ? t.connectFoundLead : t.connectLead) : undefined}
      onClose={onClose}
      testId="connect-model"
    >
      <div aria-busy={!ready} className="space-y-6">
        <ModelFileProblem />
        {found.length > 0 ? (
          <ul className="overflow-hidden rounded-xl border border-border bg-surface">
            {found.map((d) => (
              <li key={d.id} className="border-t border-border first:border-t-0">
                <button
                  type="button"
                  disabled={busy !== null}
                  onClick={() => void connect(d.id, d.display_name, { provider_id: d.id })}
                  className="flex w-full items-center gap-3.5 px-4 py-3.5 text-left transition-colors hover:bg-hover focus-visible:-outline-offset-2"
                >
                  <ProviderLogo id={d.id} name={d.display_name} size={24} />
                  <span className="min-w-0 flex-1">
                    <span className="block font-medium">{d.display_name}</span>
                    <span className="block text-xs leading-5 text-mutedfg">
                      {busy === d.id ? t.connecting : detectedHint(d.source, t)}
                    </span>
                  </span>
                  {busy === d.id ? (
                    <Loader2 className="size-4 animate-spin" aria-hidden="true" />
                  ) : (
                    <ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />
                  )}
                </button>
              </li>
            ))}
          </ul>
        ) : null}

        {ready ? (
          <form onSubmit={submit} noValidate className="space-y-5">
            <fieldset disabled={busy !== null}>
              <legend className={cn("mb-2.5 text-sm font-medium", found.length === 0 && "sr-only")}>
                {found.length > 0 ? t.connectAnother : t.connectTitle}
              </legend>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
                {shown.map((p) => (
                  <button key={p.id} type="button" aria-pressed={chosenId === p.id} onClick={() => choose({ kind: "preset", preset: p })} className={tile(chosenId === p.id)}>
                    <ProviderLogo id={p.id} name={p.display_name} size={18} />
                    <span className="truncate" title={label(p)}>{label(p)}</span>
                  </button>
                ))}
                {showAll || choice?.kind === "custom" ? (
                  <button type="button" aria-pressed={choice?.kind === "custom"} onClick={() => choose({ kind: "custom" })} className={tile(choice?.kind === "custom")}>
                    <span className="truncate">{t.connectOtherServer}</span>
                  </button>
                ) : null}
                {showAll ? null : (
                  <button type="button" onClick={() => setShowAll(true)} className={tile(false)}>{t.connectMore}</button>
                )}
              </div>
            </fieldset>

            <Reveal>{choice ? (
              <div className="space-y-4">
                <Reveal>{choice.kind === "custom" ? (
                  <label className="grid gap-1.5">
                    <span className="font-medium">{t.connectAddress}</span>
                    <Input ref={urlRef} type="url" inputMode="url" autoComplete="off" spellCheck={false} value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder="http://127.0.0.1:8080/v1" />
                    <span className="block text-xs leading-[18px] text-mutedfg">{t.connectAddressHint}</span>
                  </label>
                ) : null}</Reveal>
                <Reveal>{needsKey || choice.kind === "custom" ? (
                  <label className="grid gap-1.5">
                    <span className="font-medium">
                      {choice.kind === "custom" ? t.connectKeyOptional : isFound(choice.preset) ? label(choice.preset) : t.connectKeyOf.replace("{name}", choice.preset.display_name)}
                    </span>
                    <Input
                      ref={keyRef}
                      type="password"
                      autoComplete="off"
                      spellCheck={false}
                      value={apiKey}
                      onChange={(e) => { setApiKey(e.target.value); if (keyFailed) setFailure(null); }}
                      aria-invalid={keyFailed || undefined}
                      aria-describedby={keyFailed ? errorId : undefined}
                     
                      data-testid="connect-key"
                    />
                  </label>
                ) : null}</Reveal>
                <Reveal>{choice.kind === "preset" && choice.preset.keyless && !failure ? (
                  <p className="text-xs leading-[18px] text-mutedfg">{t.connectStartLocal.replaceAll("{name}", choice.preset.display_name)}</p>
                ) : null}</Reveal>
              </div>
            ) : null}</Reveal>

            <Reveal>{failure ? (
              <div className="space-y-2 text-xs leading-[18px]">
                <p id={errorId} role="alert" className="text-err">{connectFailureText(failure.code, failure.name, t)}</p>
                {failure.detail && failure.code !== "key_missing" ? (
                  <details className="text-mutedfg">
                    <summary className="w-fit cursor-pointer">{t.showDetails}</summary>
                    <pre className="mt-1.5 max-h-40 overflow-auto rounded-md bg-surface2 p-2.5 font-mono text-xs break-words whitespace-pre-wrap">{failure.detail}</pre>
                  </details>
                ) : null}
              </div>
            ) : null}</Reveal>
            <Reveal>{failure && failure.code === "no_models" && failure.models.length > 0 ? (
              <label className="grid gap-1.5">
                <span className="font-medium">{t.model}</span>
                <Select value={modelId} onChange={(e) => setModelId(e.target.value)}>
                  <option value="">{t.connectChooseModel}</option>
                  {failure.models.map((m) => <option key={m} value={m}>{m}</option>)}
                </Select>
              </label>
            ) : null}</Reveal>
            <Reveal>{choice?.kind === "preset" && choice.preset.key_url ? (
              <a href={choice.preset.key_url} target="_blank" rel="noreferrer" className="inline-block text-xs leading-6 underline underline-offset-2">
                {t.connectGetKey.replace("{name}", choice.preset.display_name)}
              </a>
            ) : null}</Reveal>

            <div className="flex items-center gap-2">
              {choice ? (
                <Button type="submit" className="mono-swap px-4" disabled={busy !== null || blocked}>
                  {busy === "form" ? <Loader2 className="animate-spin" aria-hidden="true" /> : null}
                  {busy === "form" ? t.connecting : t.connect}
                </Button>
              ) : null}
              {skip}
            </div>
          </form>
        ) : null}
        <p className="sr-only" role="status">{busy ? t.connecting : ""}</p>
      </div>
    </SetupPage>
  );
}

/** The connect screen over the open app, for adding an account later. */
export function ConnectDialog({ provider, onClose }: { provider?: string; onClose: () => void }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const finishSetup = useStore((s) => s.finishSetup);
  const page = useRef<HTMLDivElement | null>(null);
  const { shown, leaving, open } = useStay(true, page);
  useFocusReturn(open, page);
  if (!shown) return null;
  return (
    <Dialog.Root open={open} onOpenChange={(next) => { if (!next) onClose(); }}>
      <Dialog.Portal forceMount>
        <Dialog.Content
          ref={page}
          forceMount
          inert={leaving}
          data-leaving={leaving}
          aria-describedby={undefined}
          onCloseAutoFocus={(e) => e.preventDefault()}
          className="mono-sheet fixed inset-0 z-50 bg-canvas outline-none"
        >
          <Dialog.Title className="sr-only">{t.connectTitle}</Dialog.Title>
          <Inside><ConnectModel provider={provider} onClose={onClose} onConnected={() => { onClose(); void finishSetup(); }} /></Inside>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

/** Shown above the composer while no model can answer. */
export function ConnectCard({ onConnect }: { onConnect: () => void }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  return (
    <div role="region" aria-label={t.connectTitle} data-testid="connect-card" className="mb-2 flex flex-wrap items-center gap-3 rounded-xl border border-border bg-surface px-4 py-3">
      <div className="min-w-0 flex-1">
        <p className="font-medium text-fg">{t.connectCardTitle}</p>
        <p className="text-xs leading-[18px] text-mutedfg">{t.connectCardBody}</p>
      </div>
      <Button className="px-4" onClick={onConnect}>{t.connect}</Button>
    </div>
  );
}
