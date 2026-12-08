import { useEffect, useState } from 'react';
import type { AgentLimits } from '../generated/protocol';
import { LIMITS_POLL_MS, nextLimitsPoll } from '../lib/agentUsage';

// Survives the Usage tab unmounting, so reopening it shows limits at once.
let lastRead: AgentLimits[] | null = null;

/**
 * Polls while mounted and the tab is visible; each read makes the server run the agent CLIs.
 * A reply with older limits is followed by a quicker poll or two, for the read it started.
 * Null until the first read settles.
 */
export function useAgentLimits(): AgentLimits[] | null {
  const [limits, setLimits] = useState(lastRead);
  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    // Each opening or reveal starts a new run; replies from an earlier one schedule nothing.
    let run = 0;
    let retries = 0;
    const read = (current: number) => {
      fetch('/api/agent-limits', { signal: controller.signal, cache: 'no-store' })
        .then((response) => {
          if (!response.ok) throw new Error(`HTTP ${response.status}`);
          return response.json() as Promise<AgentLimits[]>;
        })
        .then((reply) => {
          lastRead = reply;
          setLimits(reply);
          if (current !== run) return;
          const next = nextLimitsPoll(reply, Date.now() / 1000, retries);
          retries = next.retries;
          timer = setTimeout(() => read(current), next.delay);
        })
        // Keeps what it has; the server already keeps limits through failed reads.
        .catch(() => {
          if (controller.signal.aborted) return;
          setLimits((had) => had ?? []);
          if (current === run) timer = setTimeout(() => read(current), LIMITS_POLL_MS);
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
