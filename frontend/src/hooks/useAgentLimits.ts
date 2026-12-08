import { useEffect, useState } from 'react';
import type { AgentLimits } from '../generated/protocol';
import { LIMITS_POLL_MS, nextLimitsPoll } from '../lib/agentUsage';

// Survives the Usage tab unmounting, so reopening it shows limits at once.
let lastRead: AgentLimits[] | null = null;

/**
 * Polls while mounted and the tab is visible; each read makes the server run the agent CLIs.
 * A reply sent while the server was still reading is followed by a quicker poll or two.
 * Null until the first read settles.
 */
export function useAgentLimits(): AgentLimits[] | null {
  const [limits, setLimits] = useState(lastRead);
  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    // Each opening or reveal starts a new run; replies to an earlier one are dropped, as they may
    // arrive after the new run's and hold older limits.
    let run = 0;
    let retries = 0;
    const read = (current: number) => {
      const obsolete = () => current !== run || controller.signal.aborted;
      fetch('/api/agent-limits', { signal: controller.signal, cache: 'no-store' })
        .then((response) => {
          if (!response.ok) throw new Error(`HTTP ${response.status}`);
          return response.json() as Promise<AgentLimits[]>;
        })
        .then((reply) => {
          if (obsolete()) return;
          lastRead = reply;
          setLimits(reply);
          const next = nextLimitsPoll(reply, retries);
          retries = next.retries;
          timer = setTimeout(() => read(current), next.delay);
        })
        // Keeps what it has; the server already keeps limits through failed reads.
        .catch(() => {
          if (obsolete()) return;
          setLimits((had) => had ?? []);
          timer = setTimeout(() => read(current), LIMITS_POLL_MS);
        });
    };
    const schedule = () => {
      clearTimeout(timer);
      timer = undefined;
      run += 1;
      retries = 0;
      if (!document.hidden) read(run);
    };
    schedule();
    document.addEventListener('visibilitychange', schedule);
    return () => {
      controller.abort();
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', schedule);
    };
  }, []);
  return limits;
}
