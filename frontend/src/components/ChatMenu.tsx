import { DropdownMenu, type DropdownMenuOption } from '@astryxdesign/core/DropdownMenu';
import { IconButton } from '@astryxdesign/core/IconButton';
import { MessagesSquare } from 'lucide-react';
import type { AgentCli } from '../generated/protocol';
import { cliLabel } from '../lib/tasks';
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

/** The status bar's chat button. */
export function ChatMenu(props: ChatMenuProps) {
  return (
    <DropdownMenu
      placement="above"
      alignment="end"
      presentation="adaptive"
      hasChevron={false}
      renderTrigger={(trigger) => (
        <IconButton label="Chat" tooltip="Chat" variant="ghost" size="sm" icon={<MessagesSquare />} {...trigger} />
      )}
      items={chatMenuItems(props)}
    />
  );
}
