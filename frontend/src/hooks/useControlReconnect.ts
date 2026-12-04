import { useEffect, useState } from 'react';
import { useStore } from '../state/store';

/** How long reconnecting runs before the blocking dialog shows; a resumed phone is usually back sooner. */
export const RECONNECT_GRACE_MS = 3000;

export interface ControlReconnect {
  /** The control socket isn't connected, so the UI shows stale state. */
  reconnecting: boolean;
  /** Reconnecting took long or an attempt failed: the blocking dialog shows. */
  blocking: boolean;
  /** Lost while the page was visible, or attempts keep failing, rather than closed by a suspension. */
  lost: boolean;
}

export function useControlReconnect(): ControlReconnect {
  const state = useStore((s) => s.controlConnectionState);
  const outage = useStore((s) => s.controlOutage);
  const since = outage?.since ?? null;
  // The outage that outlasted the grace period.
  const [overdue, setOverdue] = useState<number | null>(null);
  useEffect(() => {
    if (since === null) return;
    const timer = window.setTimeout(() => setOverdue(since), Math.max(0, since + RECONNECT_GRACE_MS - Date.now()));
    return () => window.clearTimeout(timer);
  }, [since]);
  if (state === 'connected') return { reconnecting: false, blocking: false, lost: false };
  // Not connected yet at all.
  if (!outage) return { reconnecting: true, blocking: true, lost: false };
  return {
    reconnecting: true,
    blocking: outage.failures > 0 || overdue === since,
    lost: !outage.resumed || outage.failures > 1,
  };
}
