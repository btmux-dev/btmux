import { useStore } from '../state/store';
import { outageLost } from '../lib/connectionState';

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
  if (state === 'connected') return { reconnecting: false, blocking: false, lost: false };
  // Not connected yet at all.
  if (!outage) return { reconnecting: true, blocking: true, lost: false };
  return {
    reconnecting: true,
    blocking: outage.blocking,
    lost: outageLost(outage),
  };
}
