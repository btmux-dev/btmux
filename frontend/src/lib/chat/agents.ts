import type { AgentCli, ClientConfig } from '../../generated/protocol';
import type { SessionState } from '../../state/types';
import { useStore } from '../../state/store';
import { startChat } from './start';

export const NO_CHAT_AGENTS = 'No chat agent is installed: install Claude Code, Codex, or Antigravity CLI';

/**
 * The agents New chat offers in a session, `[chat] default-agent` first. A
 * sandboxed session's chats run in its guest, which has its own.
 */
export function chatAgents(config: ClientConfig | null, session: SessionState | null | undefined): AgentCli[] {
  const agents = (session?.runtime.type === 'multipass' ? config?.guest_chat_agents : config?.chat_agents) ?? [];
  const first = config?.chat_default_agent;
  return [...agents].sort((a, b) => Number(b === first) - Number(a === first));
}

/** Starts a chat beside the session's active pane. */
export function newChat(sessionId: string, agent: AgentCli) {
  const session = useStore.getState().getSession(sessionId);
  const win = session?.windows[session.active_window];
  const paneId = win?.panes[win.active_pane]?.id ?? null;
  void startChat({ agent, pane_id: paneId, session_id: paneId ? null : sessionId });
}
