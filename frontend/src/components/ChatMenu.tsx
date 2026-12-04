import { DropdownMenu, type DropdownMenuOption } from '@astryxdesign/core/DropdownMenu';
import { IconButton } from '@astryxdesign/core/IconButton';
import { MessagesSquare } from 'lucide-react';
import type { AgentCli } from '../generated/protocol';
import { chatAgents } from '../lib/chat/agents';
import { cliLabel } from '../lib/tasks';
import { chatOver, useStore } from '../state/store';
import type { SessionState } from '../state/types';
import { AGENTS } from './AgentIcon';

interface ChatMenuProps {
  /** The active pane has a chat. */
  hasChat: boolean;
  /** This tab shows it. */
  shown: boolean;
  /** Installed agents, the default first. */
  agents: AgentCli[];
  onToggle: () => void;
  onNew: (agent: AgentCli) => void;
}

export function useChatMenuState(session: SessionState | undefined) {
  const config = useStore((state) => state.config);
  const sandboxHealth = useStore((state) => state.sandboxHealth);
  const window = session?.windows[session.active_window];
  const pane = window?.zoomed_pane
    ? window.panes.find((item) => item.id === window.zoomed_pane)
    : window?.panes[window.active_pane];
  const shown = useStore((state) => chatOver(state, pane?.id));
  return { hasChat: !!pane?.chat, shown, agents: chatAgents(config, session, sandboxHealth) ?? [] };
}

/**
 * Show or hide the active pane's chat, then New chat per installed agent.
 * `elements` draws icons at full size, like the Tools menu's; the menu draws
 * icon components small.
 */
export function chatMenuItems(
  { hasChat, shown, agents, onToggle, onNew }: ChatMenuProps,
  elements = false,
): DropdownMenuOption[] {
  const items: DropdownMenuOption[] = [];
  if (hasChat)
    items.push({
      label: shown ? 'Hide chat' : 'Show chat',
      icon: elements ? <MessagesSquare /> : MessagesSquare,
      onClick: onToggle,
    });
  if (agents.length)
    items.push({
      type: 'section',
      title: 'New chat',
      items: agents.map((agent) => {
        const Logo = AGENTS.get(agent)?.logo;
        return {
          id: agent,
          label: cliLabel(agent),
          icon: Logo && elements ? <Logo width={24} height={24} /> : Logo,
          onClick: () => onNew(agent),
        };
      }),
    });
  return items;
}

/** The status bar or phone dock's chat button. */
export function ChatMenu({ size = 'sm', ...props }: ChatMenuProps & { size?: 'sm' | 'lg' }) {
  return (
    <DropdownMenu
      placement="above"
      alignment="end"
      presentation="adaptive"
      hasChevron={false}
      renderTrigger={(trigger) => (
        <IconButton label="Chat" tooltip="Chat" variant="ghost" size={size} icon={<MessagesSquare />} {...trigger} />
      )}
      items={chatMenuItems(props, size === 'lg')}
    />
  );
}
