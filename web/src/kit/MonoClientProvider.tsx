import { createContext, useContext, useEffect, type ReactNode } from "react";
import { getMonoApiClient, setMonoApiClient, type MonoApiClient } from "./client";

const MonoApiContext = createContext<MonoApiClient | null>(null);

/**
 * Injects the MonoApiClient for the whole kit subtree and registers it as
 * the active client for the (framework-agnostic) store proxy.
 * Set synchronously during render so child effects (data loading in the
 * app shell) already see the injected client.
 */
export function MonoClientProvider({
  client,
  children,
}: {
  client?: MonoApiClient;
  children: ReactNode;
}) {
  const resolved = client ?? getMonoApiClient();
  if (client) setMonoApiClient(client);
  useEffect(() => {
    if (client) setMonoApiClient(client);
    return () => {
      if (client) setMonoApiClient(null);
    };
  }, [client]);
  return <MonoApiContext.Provider value={resolved}>{children}</MonoApiContext.Provider>;
}

export function useMonoApi(): MonoApiClient {
  const ctx = useContext(MonoApiContext);
  return ctx ?? getMonoApiClient();
}
