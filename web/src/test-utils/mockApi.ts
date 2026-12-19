/** API stubs shared by component tests: one way to make the default client answer. */
import { vi, type MockInstance } from "vitest";
import { defaultApiClient, type MonoApiClient } from "../kit/client";

type Method = keyof MonoApiClient;

/**
 * Makes each named method of the default API client resolve to the given value and returns the
 * spies by name. `vi.restoreAllMocks()` undoes it.
 */
export function mockApi<K extends Method>(values: { [P in K]: Awaited<ReturnType<MonoApiClient[P]>> }) {
  const spies = {} as { [P in K]: MockInstance<MonoApiClient[P]> };
  for (const name of Object.keys(values) as K[]) {
    spies[name] = vi.spyOn(defaultApiClient, name).mockResolvedValue(values[name] as never) as never;
  }
  return spies;
}
