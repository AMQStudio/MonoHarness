import { api as defaultApiClient } from "../api/client";

/**
 * MonoApiClient — the ONLY backend boundary for kit components.
 * UI components must never hardcode endpoints/localhost; they receive a
 * client through MonoClientProvider (or useMonoApi). The MonoHarness app
 * shell injects the real same-origin client from src/api/client.ts;
 * MonoSaaS (or tests) can inject a different implementation of this
 * interface (e.g. backed by its own SaaS API) without touching kit UI.
 */
export type MonoApiClient = typeof defaultApiClient;

let currentClient: MonoApiClient | null = null;

export function setMonoApiClient(client: MonoApiClient | null): void {
  currentClient = client;
}

export function getMonoApiClient(): MonoApiClient {
  return currentClient ?? defaultApiClient;
}

export { defaultApiClient };
