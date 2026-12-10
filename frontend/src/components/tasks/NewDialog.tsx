import { useMemo, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutHeader, VStack } from '@astryxdesign/core/Layout';
import { Tab, TabList } from '@astryxdesign/core/TabList';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import { NARROW_QUERY } from '../../lib/touch';
import { NEW_KINDS, NEW_LABELS, type NewKind, type NewRequest } from '../../lib/newItem';
import type { ClientMessage } from '../../protocol/messages';
import { NewTaskForm } from './NewTaskDialog';
import { NewEpicForm } from './NewEpicForm';
import { NewWorkspaceForm } from './NewWorkspaceForm';

const TAB_LABELS: Record<NewKind, string> = { task: 'Task', epic: 'Epic', workspace: 'Workspace' };

interface Props {
  /** What to open on, while open; else null. */
  opened: NewRequest | null;
  onClose: () => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** A task was created or saved as a draft. */
  onTaskCreated: () => void;
  onEpicCreated: (id: number) => void;
  onWorkspaceCreated: (id: number) => void;
}

/**
 * The one way to create tasks, epics, and workspaces: a form for each, behind
 * a switch. The forms stay mounted while it's open, so switching keeps what was typed.
 */
export function NewDialog({ opened, onClose, request, onTaskCreated, onEpicCreated, onWorkspaceCreated }: Props) {
  const isOpen = opened !== null;
  const [shown, setShown] = useState<NewKind>('task');
  // What it opened with, kept while it closes.
  const [start, setStart] = useState<NewRequest>({ kind: 'task' });
  // Set while rendering, so the forms open on it.
  const [last, setLast] = useState<NewRequest | null>(null);
  if (opened !== last) {
    setLast(opened);
    if (opened) {
      setShown(opened.kind);
      setStart(opened);
    }
  }
  const narrow = useMediaQuery(NARROW_QUERY);

  // Forms submitting, which keep it open.
  const [busy, setBusy] = useState<ReadonlySet<NewKind>>(new Set());
  const onBusy = useMemo(() => {
    const change = (form: NewKind) => (value: boolean) =>
      setBusy((prev) => {
        if (prev.has(form) === value) return prev;
        const next = new Set(prev);
        if (value) next.add(form);
        else next.delete(form);
        return next;
      });
    return { task: change('task'), epic: change('epic'), workspace: change('workspace') };
  }, []);
  const close = () => {
    if (busy.size === 0) onClose();
  };

  const panel = (form: NewKind, content: React.ReactNode) => (
    <VStack
      id={`new-${form}`}
      role="tabpanel"
      aria-label={TAB_LABELS[form]}
      data-new-form={form}
      className={shown === form ? 'h-full min-h-0' : 'hidden'}
    >
      {content}
    </VStack>
  );

  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) close();
      }}
      purpose="form"
      // A fixed height, so switching forms doesn't resize it.
      {...dialogSize('L', { fixed: true, fullscreen: narrow })}
      data-new-dialog={shown}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        // React bubbles portal events to the Agents view's handler.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          close();
        }
      }}
    >
      <Layout
        header={
          <DialogHeader title={NEW_LABELS[shown]} hasDivider={false} onOpenChange={(value) => !value && close()} />
        }
        content={
          <Layout
            header={
              <LayoutHeader paddingBlockEnd={0}>
                <TabList
                  value={shown}
                  onChange={(value) => setShown(value as NewKind)}
                  role="tablist"
                  hasDivider
                  isFullBleed
                >
                  {NEW_KINDS.map((form) => (
                    <Tab key={form} value={form} label={TAB_LABELS[form]} panelId={`new-${form}`} />
                  ))}
                </TabList>
              </LayoutHeader>
            }
            content={
              <>
                {panel(
                  'task',
                  <NewTaskForm
                    isOpen={isOpen}
                    isActive={shown === 'task'}
                    onClose={onClose}
                    onBusyChange={onBusy.task}
                    request={request}
                    epic={start.epic ?? null}
                    onCreated={onTaskCreated}
                  />,
                )}
                {panel(
                  'epic',
                  <NewEpicForm
                    isOpen={isOpen}
                    isActive={shown === 'epic'}
                    repo={start.repo ?? ''}
                    onClose={onClose}
                    onBusyChange={onBusy.epic}
                    onCreated={onEpicCreated}
                  />,
                )}
                {panel(
                  'workspace',
                  <NewWorkspaceForm
                    isOpen={isOpen}
                    isActive={shown === 'workspace'}
                    repo={start.repo ?? ''}
                    onClose={onClose}
                    onBusyChange={onBusy.workspace}
                    onCreated={onWorkspaceCreated}
                  />,
                )}
              </>
            }
          />
        }
      />
    </Dialog>
  );
}
