/** The next or previous session for cycling, skipping system sessions. */
export function adjacentSession<T extends { id: string; owner?: unknown }>(
  sessions: readonly T[],
  currentSessionId: string,
  delta: -1 | 1,
): T | null {
  const n = sessions.length;
  const currentIndex = sessions.findIndex((session) => session.id === currentSessionId);
  if (currentIndex < 0) return null;
  for (let step = 1; step < n; step++) {
    const session = sessions[(((currentIndex + delta * step) % n) + n) % n];
    if (!session.owner) return session;
  }
  return null;
}

/** Why a system session can't be renamed. */
export const SYSTEM_SESSION_TIP =
  "btmux keeps this session for an epic and names it, so it can't be renamed. Windows and panes work as anywhere; killed, it comes back when needed.";
