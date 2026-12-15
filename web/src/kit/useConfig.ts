import { useEffect, useState } from "react";
import { useMonoApi } from "./MonoClientProvider";

export function useConfig(soulId?: string) {
  const api = useMonoApi();
  const [config, setConfig] = useState<Record<string, unknown>>({});
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    let alive = true;
    setLoaded(false);
    void api.getConfig(soulId).then((c) => { if (alive) { setConfig(c); setLoaded(true); } }).catch(() => { if (alive) setLoaded(true); });
    return () => { alive = false; };
  }, [api, soulId]);
  async function save(patch: Record<string, unknown>) {
    const next = await api.patchConfig(patch, soulId);
    setConfig((c) => ({ ...c, ...next }));
    return next;
  }
  return { config, setConfig, loaded, save };
}
