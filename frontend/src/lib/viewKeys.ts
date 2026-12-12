import type { Bind, ClientConfig } from '../generated/protocol';

/**
 * The Agents view's binds: `[agents-keys]`, then `[keys]` binds of shared
 * actions on keys the Agents table leaves free.
 */
export function agentsViewBinds(config: ClientConfig | null): Bind[] {
  if (!config) return [];
  const shared = new Set(config.shared_actions);
  const taken = new Set(config.agents_binds.map((bind) => bind.key));
  return [...config.agents_binds, ...config.binds.filter((bind) => shared.has(bind.action) && !taken.has(bind.key))];
}

/** Whether `action` runs in the Agents view, rather than showing Panes first. */
export function runsInAgents(action: string, config: ClientConfig | null): boolean {
  if (!config) return true;
  return config.shared_actions.includes(action) || config.agents_binds.some((bind) => bind.action === action);
}
