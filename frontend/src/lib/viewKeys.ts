import type { Bind, ClientConfig } from '../generated/protocol';

/** The Agents view's binds after the prefix: the server resolves the whole table. */
export function agentsViewBinds(config: ClientConfig | null): Bind[] {
  return config?.agents_binds ?? [];
}

/**
 * Whether `action` runs in the Agents view, rather than showing Panes first.
 * Membership is the action's, whatever keys the tables give it.
 */
export function runsInAgents(action: string, config: ClientConfig | null): boolean {
  if (!config) return true;
  return config.shared_actions.includes(action) || config.agents_actions.includes(action);
}
