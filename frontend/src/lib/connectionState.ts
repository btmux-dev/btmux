// Shared state model + copy for the app's several auto-reconnecting
// WebSockets (control, pane PTY, sysstat, files), so "connecting" reads the
// same way everywhere instead of each socket inventing its own wording.
export type ConnectionState = 'connecting' | 'connected' | 'reconnecting';

export const CONNECTION_STATE_LABEL: Record<Exclude<ConnectionState, 'connected'>, string> = {
  connecting: 'Connecting…',
  reconnecting: 'Reconnecting…',
};

/** The control socket's time reconnecting. */
export interface ControlOutage {
  /** When the connection was lost (`Date.now()`). */
  since: number;
  /** Lost while the page was suspended or just after (a locked phone), which is expected. */
  resumed: boolean;
  /** Attempts that ended without connecting. */
  failures: number;
}
