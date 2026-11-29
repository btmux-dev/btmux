import { useEffect, useSyncExternalStore } from 'react';
import type { UpdateStatus } from '../generated/protocol';
import { useStore } from '../state/store';

const REFRESH_MS = 60 * 60 * 1000;

let status: UpdateStatus | null = null;
let inFlight: AbortController | null = null;
const listeners = new Set<() => void>();

function set(next: UpdateStatus) {
  status = next;
  for (const listener of listeners) listener();
}

/** Ask `/api/update` again; the server caches the release for 10 minutes. */
export function refreshUpdateStatus() {
  inFlight?.abort();
  const controller = new AbortController();
  inFlight = controller;
  fetch('/api/update', { signal: controller.signal, cache: 'no-store' })
    .then(async (response) => {
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      set(await response.json());
    })
    .catch((error: unknown) => {
      if (!controller.signal.aborted)
        set({ state: 'error', message: error instanceof Error ? error.message : String(error) });
    })
    .finally(() => {
      if (inFlight === controller) inFlight = null;
    });
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The server's update status, refreshed hourly and when its version changes. */
export function useUpdateStatus(): UpdateStatus | null {
  const version = useStore((s) => s.config?.version);
  useEffect(() => {
    if (!version) return;
    refreshUpdateStatus();
    const timer = window.setInterval(refreshUpdateStatus, REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [version]);
  return useSyncExternalStore(subscribe, () => status);
}
