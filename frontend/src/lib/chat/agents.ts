import type { AgentCli, ClientConfig, SandboxHealth } from '../../generated/protocol';
import type { SessionState } from '../../state/types';
import { useStore } from '../../state/store';
import { startChat } from './start';

/** Why New chat offers nothing: `agents` from `chatAgents`. */
export function noChatAgents(agents: AgentCli[] | null, session: SessionState | null | undefined): string {
  if (session?.runtime.type !== 'multipass')
    return 'No chat agent is installed: install Claude Code, Codex, Antigravity CLI, or Grok Build';
  return agents
    ? 'No chat agent is installed in the sandbox for this shell'
    : 'The sandbox hasn’t reported its chat agents yet: start it, or try again shortly';
}

/**
 * The agents New chat offers in a session, `[chat] default-agent` first. A
 * sandboxed session's chats run in its guest, which has its own.
 */
export function chatAgents(
  config: ClientConfig | null,
  session: SessionState | null | undefined,
  sandboxHealth: SandboxHealth | null,
): AgentCli[] | null {
  const agents =
    session?.runtime.type === 'multipass' ? sandboxHealth?.chat_agents[session.runtime.shell] : config?.chat_agents;
  if (!agents) return null;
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
