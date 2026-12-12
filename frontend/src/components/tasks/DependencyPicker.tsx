import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Card } from '@astryxdesign/core/Card';
import { List, ListItem } from '@astryxdesign/core/List';
import { Link } from '@astryxdesign/core/Link';
import { Selector } from '@astryxdesign/core/Selector';
import { IconButton } from '@astryxdesign/core/IconButton';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Text } from '@astryxdesign/core/Text';
import { X } from 'lucide-react';
import type { Dependency, OnCancel, TaskView as Task } from '../../generated/protocol';
import { useLayoutEffect, useRef, useState } from 'react';
import { dependencyCandidates, dependencyLinks, dependencyStatus, type DependencyLink } from '../../lib/tasks';
import { taskPath } from '../../lib/views';
import { isDesktopApp } from '../../lib/desktopApp';
import { RouterLink } from '../RouterLink';

const ON_CANCEL: { value: OnCancel; label: string }[] = [
  { value: 'cancel', label: 'cancel this too' },
  { value: 'unblock', label: 'start anyway' },
];

const WAIT_TIP =
  'Starting this task leaves it blocked until each task here is merged. If one is canceled, ends without a merge, or is deleted, this task is canceled too, or starts anyway, as its row says.';

/** Rows stop growing here, so their controls stay near the title in a wide column. */
const ROWS_MAX_WIDTH = '40rem';

/** One dependency: its status and linked title, then its cancel rule, editable with `onRule`. */
function DependencyRow({
  link,
  onRule,
  onRemove,
  newTab,
}: {
  link: DependencyLink;
  onRule?: (rule: OnCancel) => void;
  onRemove?: () => void;
  /** Opens the upstream in a new tab, leaving what's open here alone. */
  newTab?: boolean;
}) {
  const id = link.dependency.task;
  const status = dependencyStatus(link);
  const rule = link.dependency.on_cancel;
  return (
    <ListItem
      data-task-dependency={id}
      align="first-line"
      startContent={<StatusDot variant={status.dot} label={status.label} />}
      label={
        <Text maxLines={1}>
          {/* The desktop app opens new tabs in the default browser, which may not be signed in. */}
          {link.task && !(newTab && isDesktopApp()) ? (
            <Link
              href={taskPath(id)}
              as={RouterLink}
              {...(newTab && { target: '_blank', rel: 'noopener' })}
              data-task-dependency-link
            >
              <Text type="inherit" color="secondary" hasTabularNumbers>
                #{id}
              </Text>{' '}
              {link.task.title}
            </Link>
          ) : (
            <>
              <Text type="inherit" color="secondary" hasTabularNumbers>
                #{id}
              </Text>{' '}
              {link.task?.title ?? 'Deleted task'}
            </>
          )}
        </Text>
      }
      description={
        <HStack gap={1.5} vAlign="center" wrap="wrap">
          <Text type="supporting" data-task-dependency-status>
            {status.label}
          </Text>
          {/* The separator leads the rule, so a wrapped rule doesn't leave it dangling. */}
          <HStack gap={1} vAlign="center">
            <Text type="supporting" color="secondary">
              <Text type="inherit" aria-hidden>
                ·{' '}
              </Text>
              If canceled:
            </Text>
            {onRule ? (
              <Selector
                label={`If #${id} is canceled`}
                isLabelHidden
                size="sm"
                options={ON_CANCEL}
                value={rule}
                onChange={(value) => onRule(value as OnCancel)}
              />
            ) : (
              <Text type="supporting">{ON_CANCEL.find((o) => o.value === rule)?.label}</Text>
            )}
          </HStack>
        </HStack>
      }
      endContent={
        onRemove && (
          <IconButton label={`Don't wait for #${id}`} icon={<X />} size="sm" variant="ghost" onClick={onRemove} />
        )
      }
    />
  );
}

/** A task's dependencies as rows, read-only without `onChange`. */
export function DependencyList({
  links,
  onChange,
  newTab,
}: {
  links: DependencyLink[];
  newTab?: boolean;
  onChange?: (value: Dependency[]) => void;
}) {
  if (!links.length) return null;
  const value = links.map((l) => l.dependency);
  return (
    <Card padding={0} maxWidth={ROWS_MAX_WIDTH} data-task-dependency-rows>
      <List density="compact" hasDividers>
        {links.map((link) => {
          const id = link.dependency.task;
          return (
            <DependencyRow
              key={id}
              link={link}
              newTab={newTab}
              onRule={
                onChange && ((rule) => onChange(value.map((d) => (d.task === id ? { ...d, on_cancel: rule } : d))))
              }
              onRemove={onChange && (() => onChange(value.filter((d) => d.task !== id)))}
            />
          );
        })}
      </List>
    </Card>
  );
}

/** The tasks a draft waits for, each with what its cancellation does. */
export function DependencyPicker({
  value,
  onChange,
  tasks,
  self,
  isInForm = false,
}: {
  value: Dependency[];
  onChange: (value: Dependency[]) => void;
  tasks: Task[];
  /** The draft's own number, which it can't wait for. */
  self: number | null;
  /** In the New task form: rows get a "Wait for" heading, as nothing else heads them, and titles open in a new tab, keeping the form. */
  isInForm?: boolean;
}) {
  const links = dependencyLinks({ dependencies: value }, tasks);
  // Remounts the add menu empty after each pick, even one the server refuses.
  const [picks, setPicks] = useState(0);
  const candidates = dependencyCandidates(tasks, self).filter((t) => !value.some((d) => d.task === t.id));
  // A pick remounts the menu, and a removal takes its row's button: focus goes back to the menu.
  const addRef = useRef<HTMLDivElement>(null);
  const refocus = useRef(false);
  useLayoutEffect(() => {
    if (!refocus.current) return;
    refocus.current = false;
    const active = document.activeElement;
    if (!active || active === document.body || !active.isConnected)
      addRef.current?.querySelector<HTMLElement>('button[aria-haspopup]')?.focus();
  });
  const change = (next: Dependency[]) => {
    refocus.current = true;
    onChange(next);
  };
  return (
    <VStack gap={2} data-task-dependencies>
      {isInForm && links.length > 0 && (
        <HStack gap={1} vAlign="center">
          <Text type="label" data-task-dependencies-heading>
            Wait for
          </Text>
          <InfoTip label="About waiting for tasks" content={WAIT_TIP} />
        </HStack>
      )}
      <DependencyList links={links} onChange={change} newTab={isInForm} />
      <VStack ref={addRef} data-dependency-add>
        <Selector
          label="Wait for"
          isLabelHidden={links.length > 0}
          labelTooltip={WAIT_TIP}
          placeholder="Add a task to wait for"
          // Typing filters, rather than picking the first match.
          hasSearch={candidates.length > 0}
          emptyText="No unfinished tasks"
          width={320}
          options={candidates.map((t) => ({ value: String(t.id), label: `#${t.id} ${t.title}` }))}
          key={picks}
          onChange={(id) => {
            setPicks((n) => n + 1);
            if (id) change([...value, { task: Number(id), on_cancel: 'cancel' }]);
          }}
        />
      </VStack>
    </VStack>
  );
}
