import { Check } from "lucide-react";
import { useEffect, useState } from "react";
import { ConnectSteps, useInteraction } from "../ConnectSteps";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Reveal } from "../ui/stay";
import { useT } from "../useT";
import { SettingRow, errorText } from "./parts";

/** Connects a plugin with an app or phone from its settings page. */
export function Pairing({ pluginId, soulId, onPaired }: { pluginId: string; soulId?: string; onPaired: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const [card, setCard] = useState<string>();
  const [error, setError] = useState<string>();
  const [starting, setStarting] = useState(false);
  const live = useInteraction(card);
  const paired = live?.state.status === "completed";
  const over = live === null || live?.state.status === "cancelled";
  // Nobody can answer the card once the page is left.
  useEffect(() => () => { if (card) void api.cancelInteraction(card).catch(() => undefined); }, [api, card]);
  useEffect(() => { if (paired) void onPaired(); }, [paired]);

  const start = async () => {
    setError(undefined);
    setStarting(true);
    try { setCard((await api.pairPlugin(pluginId, soulId)).id); } catch (e) { setError(errorText(e, t.errorGeneric)); } finally { setStarting(false); }
  };

  return (
    <div data-testid="pairing">
      <SettingRow label={paired ? t.paired : t.setPairLabel} hint={paired ? undefined : t.setPairHint} error={error}>
        {paired ? <Check className="size-4 text-ok" aria-hidden="true" /> : <Button size="sm" variant="outline" disabled={starting || (!!card && !over)} onClick={() => void start()}>{t.setPair}</Button>}
      </SettingRow>
      <Reveal>{live && !paired && !over ? <div className="pb-4"><ConnectSteps live={live} /></div> : null}</Reveal>
    </div>
  );
}
