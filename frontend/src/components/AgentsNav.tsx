import { useNavigate } from 'react-router-dom';
import { SideNavItem, SideNavSection, useSideNavCollapse } from '@astryxdesign/core/SideNav';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Icon } from '@astryxdesign/core/Icon';
import { Badge } from '@astryxdesign/core/Badge';
import { Text } from '@astryxdesign/core/Text';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { HStack } from '@astryxdesign/core/Layout';
import {
  ChartColumn,
  CircleAlert,
  FolderGit2,
  Layers,
  ListTodo,
  MonitorPlay,
  Plus,
  type LucideIcon,
} from 'lucide-react';
import { useStore } from '../state/store';
import { needsYouCount, taskGroup } from '../lib/tasks';
import { epicStatus, epicTasks, unfinished, type EpicStatus } from '../lib/epics';
import { useRecentItems } from '../lib/recentAgents';
import {
  AGENTS_PAGE_TITLES,
  agentsPagePath,
  epicPath,
  isTasksTab,
  taskPath,
  type AgentsRoute,
  type AgentsTab,
} from '../lib/views';
import { GROUP_DOT } from './tasks/TasksView';
import { RouterLink } from './RouterLink';

const PAGE_ICONS: Record<AgentsTab, LucideIcon> = {
  'needs-you': CircleAlert,
  epics: Layers,
  tasks: ListTodo,
  workspaces: FolderGit2,
  live: MonitorPlay,
  usage: ChartColumn,
};

const EPIC_DOT: Record<EpicStatus, 'accent' | 'success' | 'neutral'> = {
  open: 'accent',
  idle: 'success',
  closed: 'neutral',
};

/** How many recent tasks and epics the nav lists. */
const RECENT_SHOWN = 5;

/** What the "+" creates: what the page's header button does, else a task. */
function newLabel(tab: AgentsTab | undefined): string {
  return tab === 'epics' ? 'New epic' : tab === 'workspaces' ? 'New workspace' : 'New task';
}

/**
 * Each page's count: what it lists that is still open; Usage has none. Needs you counts
 * only tasks, as it lists; the Agents item's badge also counts blocked agents.
 */
function usePageCounts(): Partial<Record<AgentsTab, number>> {
  const needsYou = useStore((s) => needsYouCount(s.tasks));
  const epics = useStore((s) => s.epics.filter((epic) => epic.state !== 'closed').length);
  const tasks = useStore((s) => s.tasks.filter(unfinished).length);
  const workspaces = useStore((s) => s.workspaces.filter((ws) => ws.phase === 'active').length);
  const live = useStore((s) => {
    let count = 0;
    for (const session of s.allSessions)
      for (const win of session.windows) for (const pane of win.panes) if (s.agentPanes.has(pane.id)) count++;
    return count;
  });
  return { 'needs-you': needsYou, epics, tasks, workspaces, live };
}

/**
 * The Agents view's nav body: its pages, each with a count, and the tasks and
 * epics this browser opened last. The selected page follows the route.
 */
export function AgentsNav({ route, closeSurfaces }: { route: AgentsRoute | null; closeSurfaces: () => void }) {
  // The rail, not the saved setting: the mobile drawer is expanded either way.
  const { isCollapsed: rail } = useSideNavCollapse();
  const navigate = useNavigate();
  const counts = usePageCounts();
  const tab = route?.tab;
  const create = () => {
    closeSurfaces();
    const state = useStore.getState();
    // Each request waits for its page, as the keys' new-task and the like do (AgentsView).
    if (tab === 'epics') state.setNewEpicRequested({ repo: '' });
    else if (tab === 'workspaces') state.setNewWorkspaceRequested({ repo: '' });
    else {
      if (!isTasksTab(tab)) navigate(agentsPagePath('tasks'));
      state.setNewTaskRequested(true);
    }
  };
  const label = newLabel(tab);
  return (
    <>
      <SideNavSection
        title="Agents"
        // The collapsed rail clips endContent; it gets a nav item below instead.
        endContent={
          rail ? undefined : (
            <IconButton label={label} tooltip={label} variant="ghost" size="sm" icon={<Plus />} onClick={create} />
          )
        }
      >
        {(Object.keys(AGENTS_PAGE_TITLES) as AgentsTab[]).map((page) => {
          const title = AGENTS_PAGE_TITLES[page];
          const count = counts[page];
          const warning = page === 'needs-you';
          return (
            <SideNavItem
              key={page}
              // The rail's tooltip shows the label, so it carries the count.
              label={rail && count ? `${title} · ${count}` : title}
              aria-label={count !== undefined ? `${title}, ${count}` : undefined}
              data-agents-page={page}
              icon={<Icon icon={PAGE_ICONS[page]} size="sm" color={warning && count ? 'warning' : 'secondary'} />}
              endContent={
                rail || count === undefined ? undefined : warning ? (
                  count > 0 ? (
                    <Badge variant="warning" label={count} data-page-count={page} />
                  ) : undefined
                ) : (
                  <Text type="supporting" color="secondary" hasTabularNumbers data-page-count={page}>
                    {count}
                  </Text>
                )
              }
              href={agentsPagePath(page)}
              as={RouterLink}
              isSelected={tab === page}
              onClick={closeSurfaces}
            />
          );
        })}
        {rail && <SideNavItem label={label} icon={Plus} onClick={create} />}
      </SideNavSection>
      {!rail && <RecentSection closeSurfaces={closeSurfaces} />}
    </>
  );
}

/** The tasks and epics this browser opened last, without those that are gone. */
function RecentSection({ closeSurfaces }: { closeSurfaces: () => void }) {
  const recent = useRecentItems();
  const tasks = useStore((s) => s.tasks);
  const epics = useStore((s) => s.epics);
  const rows = recent
    .flatMap((item) => {
      if (item.kind === 'task') {
        const task = tasks.find((t) => t.id === item.id);
        return task
          ? [
              {
                key: `task-${task.id}`,
                ref: `#${task.id}`,
                title: task.title,
                href: taskPath(task.id),
                dot: GROUP_DOT[taskGroup(task)],
              },
            ]
          : [];
      }
      const epic = epics.find((e) => e.id === item.id);
      return epic
        ? [
            {
              key: `epic-${epic.id}`,
              ref: `E${epic.id}`,
              title: epic.title,
              href: epicPath(epic.id),
              dot: EPIC_DOT[epicStatus(epic, epicTasks(epic.id, tasks))],
            },
          ]
        : [];
    })
    .slice(0, RECENT_SHOWN);
  if (rows.length === 0) return null;
  return (
    <SideNavSection title="Recent">
      {rows.map((row) => (
        <SideNavItem
          key={row.key}
          label={row.title}
          aria-label={`${row.ref} ${row.title}`}
          data-recent-item={row.key}
          icon={
            <HStack gap={1.5} vAlign="center" className="shrink-0">
              <StatusDot variant={row.dot} label="" aria-hidden />
              <Text type="supporting" color="secondary" hasTabularNumbers className="btm-mono">
                {row.ref}
              </Text>
            </HStack>
          }
          href={row.href}
          as={RouterLink}
          onClick={closeSurfaces}
        />
      ))}
    </SideNavSection>
  );
}
