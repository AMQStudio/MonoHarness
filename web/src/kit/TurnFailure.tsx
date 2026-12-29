import { CircleAlert } from "lucide-react";
import { useState } from "react";
import type { UiMessage } from "../api/types";
import { failureOf, type FailureAction } from "../lib/failures";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { extractUsageResetLabel } from "../lib/utils";
import { useStore } from "../store";
import { productName } from "../i18n";
import { formatProviderName } from "./ProviderBrand";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

/** The provider that failed. */
function useProvider(message: UiMessage): { id?: string; name: string } {
  const t = useT();
  const providers = useStore((s) => s.providers);
  const metrics = message.parts?.findLast((p) => p.kind === "metrics");
  const route = metrics?.kind === "metrics" ? metrics.metrics.provider_route : "";
  const provider = providers.find((p) => p.id === route) ?? providers.find((p) => p.current);
  if (provider) return { id: provider.id, name: formatProviderName(provider.id, provider.name) };
  return { name: route ? formatProviderName(route) : t.theProvider };
}

/** A failed turn: what happened, what is kept, and the step that solves it. */
export function TurnFailure({ message, onSwitchModel, readOnly }: { message: UiMessage; onSwitchModel: () => void; readOnly?: boolean }) {
  const t = useT();
  const api = useMonoApi();
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const provider = useProvider(message);
  const [details, setDetails] = useState(false);
  const [raising, setRaising] = useState(false);
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const store = useStore.getState;

  const failure = failureOf(message.error_code);
  const raw = [
    message.error_code && `code: ${message.error_code}`,
    message.error_upstream_status !== undefined && `status: ${message.error_upstream_status}`,
    message.error, message.error_detail,
  ].filter(Boolean).join("\n");
  const kept = Boolean(message.parts?.some((p) => p.kind === "tool" || p.kind === "speech"));
  const reset = failure.title === "failLimit" || failure.title === "failBudget" ? extractUsageResetLabel(raw) : null;
  const say = (text: string) => text.replace("{provider}", provider.name).replace("{app}", productName());
  const body = [
    reset
      ? (failure.title === "failBudget" ? t.failBudgetReset : t.failLimitReset).replace("{time}", reset)
      : say(t[failure.body]),
    kept ? t.failKept : "",
  ].filter(Boolean).join(" ");

  const again = () => void store().regenerate(message.id);
  const raiseBudget = async () => {
    if (raising) return;
    setRaising(true);
    try {
      const state = store();
      const activeChat = state.conversations.find((c) => c.place === state.activePlace);
      const soulId = activeChat?.kind === "contact" ? activeChat.main : undefined;
      const usage = await api.getUsage(soulId);
      const budget = (usage.budget && typeof usage.budget === "object" ? usage.budget : {}) as Record<string, unknown>;
      const used = typeof budget.used === "number" ? budget.used : 0;
      const limit = typeof budget.limit === "number" ? budget.limit : null;
      const appBudget = (usage.app_budget && typeof usage.app_budget === "object" ? usage.app_budget : budget) as Record<string, unknown>;
      const appUsed = typeof appBudget.used === "number" ? appBudget.used : used;
      const appLimit = typeof appBudget.limit === "number" ? appBudget.limit : 0;
      if (soulId && limit !== null && used >= limit) {
        await api.updateSoul(soulId, { config_patch: { limits: { daily_token_budget: Math.max(used, limit) + 100_000 } } });
      } else {
        await api.patchConfig({ model: { daily_token_budget: Math.max(appUsed, appLimit) + 100_000 } });
      }
      await store().regenerate();
    } catch {
      store().setSettings(true, "advanced", "model.daily_token_budget");
    } finally {
      setRaising(false);
    }
  };
  const actions: Record<FailureAction, { label: string; run: () => void }> = {
    connect: { label: t.connect, run: () => store().setConnectModelOpen(true) },
    key: { label: t.failUpdateKey, run: () => store().setConnectModelOpen(provider.id ?? true) },
    model: { label: t.failChangeModel, run: onSwitchModel },
    again: { label: t.tryAgain, run: again },
    continue: kept ? { label: t.continueTurn, run: () => void store().sendMessage(t.continueMessage) } : { label: t.tryAgain, run: again },
    edit: {
      label: t.editMessage,
      run: () => {
        store().setDraft(store().messages.findLast((m) => m.role === "user")?.text ?? "");
        document.querySelector<HTMLTextAreaElement>("#message")?.focus();
      },
    },
    settings: { label: t.settings, run: () => { store().setSettings(true, "advanced", "model.daily_token_budget"); } },
    raiseBudget: { label: t.failBudgetRaise, run: () => void raiseBudget() },
  };
  // Hosted accounts have no keys, providers or limits of their own to change.
  const barred: FailureAction[] = [...(managed ? ["connect", "key", "settings", "raiseBudget"] as const : []), ...(readOnly ? ["again", "continue", "edit", "raiseBudget"] as const : [])];
  const allowed = (action: FailureAction | undefined) => action && !barred.includes(action) ? action : undefined;
  const [main, second] = [...new Set([allowed(failure.action), allowed(failure.other), allowed("again")])].filter((a) => a !== undefined);
  return (
    <div role="alert" data-testid="turn-failure" data-failure={message.error_code} className="mt-3 flex gap-2.5 rounded-lg border border-border bg-surface p-4 text-sm">
      <CircleAlert className="mt-0.5 size-4 shrink-0 text-err" aria-hidden="true" />
      <div className="min-w-0 flex-1">
        <p className="font-medium text-fg">{say(t[failure.title])}</p>
        <p className="mt-0.5 max-w-[60ch] text-fg2">{body}</p>
        <div className="mt-3 flex flex-wrap gap-2">
          {main ? <Button size="sm" onClick={actions[main].run}>{actions[main].label}</Button> : null}
          {main && second && actions[second].label !== actions[main].label ? <Button size="sm" variant="outline" onClick={actions[second].run}>{actions[second].label}</Button> : null}
          {raw && !managed ? <Button size="sm" variant="ghost" aria-expanded={details} onClick={() => setDetails(!details)}>{details ? t.hideDetails : t.showDetails}</Button> : null}
        </div>
        <Reveal>{details ? (
          <div className="pt-3"><div className="rounded-md bg-surface2 p-3">
            <pre className="thin-scroll max-h-48 overflow-auto font-mono text-xs leading-5 whitespace-pre-wrap break-words text-fg2">{raw}</pre>
            <Button size="xs" variant="outline" className="mt-2" onClick={() => copyToClipboard(raw)}>{isCopied ? t.copied : t.copy}</Button>
          </div></div>
        ) : null}</Reveal>
      </div>
    </div>
  );
}
