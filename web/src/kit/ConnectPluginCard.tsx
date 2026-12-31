import { Check } from "lucide-react";
import { useEffect, useState } from "react";
import type { TurnQuestionItem } from "../api/types";
import { useStore } from "../store";
import { ConnectSteps, useInteraction } from "./ConnectSteps";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { Button } from "./ui/button";
import { useT } from "./useT";

/** Connects a plugin inside a chat: a phone or a website gives the answer. */
export function ConnectPluginCard({ messageId, item, pluginId }: { messageId: string; item: TurnQuestionItem; pluginId: string }) {
  const t = useT();
  const skip = useStore((s) => s.dismissQuestion);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const plugin = useStore((s) => s.plugins.find((p) => p.id === pluginId));
  const closed = !!(item.answered || item.dismissed);
  const live = useInteraction(closed ? undefined : item.id);
  const [busy, setBusy] = useState(false);
  const name = getPluginDisplayName({ id: pluginId, name: plugin?.name, display_name: plugin?.display_name });
  const connected = !!item.answered || live?.state.status === "completed";
  // Once connected, the plugin tells its own name and logo.
  const known = !!plugin;
  useEffect(() => { if (!known || connected) void loadPlugins(); }, [known, connected, loadPlugins]);
  const over = closed || live === null || live?.state.status === "cancelled";
  const title = (connected ? t.pluginConnected : t.connectPlugin).replace("{name}", name);

  return (
    <div role="region" aria-label={title} data-testid="connect-plugin-card" className="mt-2.5 w-fit min-w-[min(16rem,100%)] max-w-full space-y-3 rounded-xl border border-border bg-surface2/60 p-4 text-sm text-fg">
      <p className="flex min-w-0 items-center gap-2 font-medium wrap-anywhere">
        <PluginIcon id={pluginId} name={plugin?.name} displayName={plugin?.display_name} iconUrl={plugin?.icon_url} iconSvg={plugin?.icon_svg} size={20} />
        <span className="min-w-0">{title}</span>
        {connected ? <Check className="size-4 shrink-0 text-ok" aria-hidden="true" /> : null}
      </p>
      {connected || over ? null : <>
        {item.question ? <p className="max-w-prose wrap-anywhere text-fg2">{item.question}</p> : null}
        {live ? <ConnectSteps live={live} /> : null}
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => { setBusy(true); void skip(messageId, item.id).finally(() => setBusy(false)); }}>{t.connectLater}</Button>
      </>}
      {over && !connected ? <p className="text-fg2">{item.dismissed ? t.questionSkipped : t.connectEnded}</p> : null}
    </div>
  );
}
