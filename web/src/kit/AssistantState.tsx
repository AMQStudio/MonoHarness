import { CircleAlert, Gauge } from "lucide-react";
import { money, usedShare } from "../lib/money";
import { PROFILE_TAB, chatAt, useStore } from "../store";
import { formatProviderName } from "./ProviderBrand";
import { Button } from "./ui/button";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

/** Above the message field: why this assistant cannot answer, or that its day is nearly used up, and what helps. */
export function AssistantState() {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const soul = useStore((s) => { const chat = chatAt(s, s.activePlace); return chat?.kind === "contact" ? s.souls.find((x) => x.id === chat.main) : undefined; });
  const provider = useStore((s) => formatProviderName(soul?.trouble?.provider ?? "", s.providers.find((p) => p.id === soul?.trouble?.provider)?.name));
  // The account of the model is the host's there.
  const managed = useStore((s) => s.deploymentMode === "managed");
  const connect = useStore((s) => s.setConnectModelOpen);
  const openPanel = useStore((s) => s.openPanel);
  const profile = () => openPanel(PROFILE_TAB);
  const share = usedShare(soul?.usage);
  const { trouble, usage } = soul ?? {};
  const fill = (text: string) => text.replace("{name}", soul?.name ?? "").replace("{provider}", provider).replace("{n}", String(share)).replace("{used}", money(usage?.today ?? 0, locale)).replace("{limit}", money(usage?.limit ?? 0, locale));
  return (
    <Reveal>{trouble ? (
      <div role="status" data-testid="assistant-trouble" className="mb-2 flex flex-wrap items-center gap-2 rounded-3xl bg-surface2 py-2 pr-2 pl-4 text-sm">
        <CircleAlert aria-hidden="true" className="size-4 shrink-0 text-err" />
        <span className="min-w-0 flex-1 basis-52">{fill(trouble.code === "quota_used" ? t.troubleQuota : trouble.code === "key_refused" ? t.troubleKey : t.troubleOther)}</span>
        {managed ? null : <Button size="sm" onClick={() => connect(trouble.provider || true)}>{t.troubleFix}</Button>}
        <Button size="sm" variant="outline" onClick={profile}>{t.troubleSwitch}</Button>
      </div>
    ) : share !== null && share >= 80 ? (
      <div role="status" data-testid="usage-warning" className="mb-2 flex flex-wrap items-center gap-2 rounded-3xl bg-surface2 py-2 pr-2 pl-4 text-sm">
        <Gauge aria-hidden="true" className="size-4 shrink-0 text-warn" />
        <span className="min-w-0 flex-1 basis-52">{fill(share >= 100 ? t.limitReached : t.limitNear)}</span>
        <Button size="sm" variant="outline" onClick={profile}>{t.changeLimit}</Button>
      </div>
    ) : null}</Reveal>
  );
}
