import { inTauri } from "./env";
import type { StokeApi } from "./types";

export type * from "./types";
export { ApiError, errorMessage } from "./errors";
export { inTauri } from "./env";

let adapter: Promise<StokeApi> | null = null;

function load(): Promise<StokeApi> {
  adapter ??= inTauri
    ? import("./tauri").then((m) => m.createTauriApi())
    : import("./mock").then((m) => {
        const mock = m.createMockApi();
        if (import.meta.env.DEV) Object.assign(window, { __stokeMock: mock });
        return mock;
      });
  return adapter;
}

/** Replaces the adapter, for tests. */
export function setApiAdapter(next: StokeApi) {
  adapter = Promise.resolve(next);
}

/**
 * The single entry point to the backend. Each method forwards to the adapter,
 * which is loaded lazily so the mock never runs inside Tauri.
 */
export const api: StokeApi = new Proxy({} as StokeApi, {
  get(_target, prop) {
    if (prop === "then") return undefined;
    return (...args: unknown[]) => load().then((a) => (a[prop as keyof StokeApi] as (...x: unknown[]) => Promise<unknown>)(...args));
  },
});
