import type { ReactNode } from 'react';
import { HStack } from '@astryxdesign/core/Layout';
import { List } from '@astryxdesign/core/List';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Text } from '@astryxdesign/core/Text';
import type { TaskView as Task } from '../../generated/protocol';
import { TASK_GROUP_LABELS, type TaskGroup } from '../../lib/tasks';

/** Each group's status dot, also the Agents nav's for recent tasks. */
export const GROUP_DOT: Record<TaskGroup, 'warning' | 'accent' | 'success' | 'neutral'> = {
  attention: 'warning',
  draft: 'neutral',
  blocked: 'neutral',
  running: 'accent',
  checks: 'accent',
  merging: 'accent',
  ready: 'success',
  cleanup: 'neutral',
  finished: 'neutral',
};

interface Props {
  /** From `groupTasks`, maybe capped. */
  groups: [TaskGroup, Task[]][];
  row: (task: Task) => ReactNode;
  /** Finished tasks not rendered, still counted. */
  hiddenFinished?: number;
}

/** Tasks in a list per group, each headed by its dot, label, and count. */
export function TaskGroups({ groups, row, hiddenFinished = 0 }: Props) {
  return groups.map(([group, members]) => (
    <List
      key={group}
      density="compact"
      data-task-group={group}
      header={
        <HStack gap={2} vAlign="center">
          <StatusDot variant={GROUP_DOT[group]} label={TASK_GROUP_LABELS[group]} />
          <Text type="label">{TASK_GROUP_LABELS[group]}</Text>
          <Text type="supporting" color="secondary" hasTabularNumbers data-task-group-count={group}>
            {members.length + (group === 'finished' ? hiddenFinished : 0)}
          </Text>
        </HStack>
      }
    >
      {members.map(row)}
    </List>
  ));
}
