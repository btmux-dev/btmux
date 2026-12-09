import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Selector } from '@astryxdesign/core/Selector';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { X } from 'lucide-react';
import type { Dependency, OnCancel, TaskView as Task } from '../../generated/protocol';
import { useState } from 'react';
import { dependencyCandidates, dependencyLinks, endedUnmerged, type DependencyLink } from '../../lib/tasks';

const ON_CANCEL: { value: OnCancel; label: string }[] = [
  { value: 'cancel', label: 'If canceled: cancel too' },
  { value: 'unblock', label: 'If canceled: start anyway' },
];

function linkBadge({ task, state }: DependencyLink) {
  if (!task) return <Badge label="Deleted" variant="red" />;
  if (state === 'met') return <Badge label={endedUnmerged(task) ? 'Ended' : 'Merged'} variant="green" />;
  if (state === 'dead') return <Badge label="Canceled" variant="red" />;
  if (task.phase === 'draft') return <Badge label="Not started" variant="purple" />;
  return null;
}

/** The tasks a draft waits for, each with what its cancellation does. */
export function DependencyPicker({
  value,
  onChange,
  tasks,
  self,
}: {
  value: Dependency[];
  onChange: (value: Dependency[]) => void;
  tasks: Task[];
  /** The draft's own number, which it can't wait for. */
  self: number | null;
}) {
  const links = dependencyLinks({ dependencies: value }, tasks);
  // Remounts the add menu empty after each pick, even one the server refuses.
  const [picks, setPicks] = useState(0);
  const candidates = dependencyCandidates(tasks, self).filter((t) => !value.some((d) => d.task === t.id));
  return (
    <VStack gap={2} data-task-dependencies>
      {links.map((link) => {
        const id = link.dependency.task;
        return (
          <HStack key={id} gap={2} vAlign="center" wrap="wrap" data-task-dependency={id}>
            <Text maxLines={1} className="min-w-0 flex-1">
              <Text type="inherit" color="secondary" hasTabularNumbers>
                #{id}
              </Text>{' '}
              {link.task?.title ?? 'Deleted task'}
            </Text>
            {linkBadge(link)}
            <Selector
              label={`If #${id} is canceled`}
              isLabelHidden
              size="sm"
              width={220}
              options={ON_CANCEL}
              value={link.dependency.on_cancel}
              onChange={(rule) =>
                onChange(value.map((d) => (d.task === id ? { ...d, on_cancel: rule as OnCancel } : d)))
              }
            />
            <IconButton
              label={`Don't wait for #${id}`}
              icon={<X />}
              size="sm"
              variant="ghost"
              onClick={() => onChange(value.filter((d) => d.task !== id))}
            />
          </HStack>
        );
      })}
      <Selector
        label="Wait for"
        isLabelHidden={links.length > 0}
        labelTooltip="Starting this task leaves it blocked until each task here is merged. If one is canceled, ends without a merge, or is deleted, this task is canceled too, or starts anyway, as its row says."
        placeholder="Add a task to wait for"
        hasSearch={candidates.length > 8}
        emptyText="No unfinished tasks"
        width={320}
        options={candidates.map((t) => ({ value: String(t.id), label: `#${t.id} ${t.title}` }))}
        key={picks}
        onChange={(id) => {
          setPicks((n) => n + 1);
          if (id) onChange([...value, { task: Number(id), on_cancel: 'cancel' }]);
        }}
      />
    </VStack>
  );
}
