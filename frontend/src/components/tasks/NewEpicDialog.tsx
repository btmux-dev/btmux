import { useLayoutEffect, useRef, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Button } from '@astryxdesign/core/Button';
import { Banner } from '@astryxdesign/core/Banner';
import { Switch } from '@astryxdesign/core/Switch';
import { dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import type { EpicView, NewEpic } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { RepoField } from './NewTaskDialog';
import { PLANNER_STARTS_TIP, PLANNER_TIP } from './EpicPage';

interface Props {
  isOpen: boolean;
  /** The primary repository to start from, such as the active pane's. */
  repo: string;
  request: (msg: ClientMessage) => Promise<string | null>;
  onClose: () => void;
  /** Called with the new epic's number. */
  onCreated: (id: number) => void;
}

/** Resolves once the store lists epic `id`, or after 5 s. */
function listed(id: number): Promise<void> {
  const has = () => useStore.getState().epics.some((epic) => epic.id === id);
  if (has()) return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      stop();
      resolve();
    };
    const timer = setTimeout(done, 5000);
    const stop = useStore.subscribe(() => {
      if (has()) done();
    });
  });
}

/** An epic: a goal, which becomes its index.md, an optional primary repository, and its planner there. */
export function NewEpicDialog({ isOpen, repo: initialRepo, request, onClose, onCreated }: Props) {
  const [title, setTitle] = useState('');
  const [body, setBody] = useState('');
  const [repo, setRepo] = useState('');
  const [planner, setPlanner] = useState(false);
  const [plannerStarts, setPlannerStarts] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const titleRef = useRef<HTMLDivElement>(null);

  const wasOpen = useRef(false);
  // Before paint, so the dialog never shows the last form's values.
  useLayoutEffect(() => {
    if (isOpen && !wasOpen.current) {
      setTitle('');
      setBody('');
      setRepo(initialRepo);
      setPlanner(false);
      setPlannerStarts(false);
      setError(null);
      requestAnimationFrame(() => titleRef.current?.querySelector('input')?.focus());
    }
    wasOpen.current = isOpen;
  }, [isOpen, initialRepo]);

  const canSubmit = !submitting && title.trim() !== '';
  const close = () => {
    if (!submitting) onClose();
  };

  // A planner works in the primary repository.
  const withPlanner = planner && repo.trim() !== '';

  const submit = async () => {
    if (!canSubmit) return;
    const epic: NewEpic = {
      title: title.trim(),
      body,
      ...(repo.trim() && { repo: repo.trim() }),
      ...(withPlanner && { planner_starts: plannerStarts }),
    };
    setSubmitting(true);
    setError(null);
    try {
      const response = await fetch('/api/epics', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(epic),
      });
      if (!response.ok) {
        setError((await response.text()) || response.statusText);
        return;
      }
      const created = (await response.json()) as EpicView;
      // Its page shows once the broadcast listing it arrives, which may follow the reply.
      await listed(created.id);
      useStore.getState().showToast(`Epic E${created.id} created: ${created.title}`, 'success');
      // Started apart, so a refusal, which the control socket toasts, leaves the epic to start one from its page.
      if (withPlanner) await request({ type: 'epic_action', id: created.id, action: { type: 'start_planner' } });
      onCreated(created.id);
      onClose();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) close();
      }}
      purpose="form"
      {...dialogSize('M')}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        // React bubbles portal events to the Agents view's handler.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          close();
        }
        if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
          e.preventDefault();
          void submit();
        }
      }}
    >
      <Layout
        header={<DialogHeader title="New epic" onOpenChange={(value) => !value && close()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={4}>
              <VStack ref={titleRef}>
                <TextInput
                  label="Title"
                  isRequired
                  labelTooltip="A short name for the outcome its tasks work toward."
                  value={title}
                  onChange={setTitle}
                  placeholder="Workspaces"
                />
              </VStack>
              <TextArea
                label="Goal"
                isOptional
                labelTooltip="Becomes index.md, the first doc of the epic's shared context, which every prompt of its tasks' agents quotes. Link other docs from it."
                value={body}
                onChange={setBody}
                rows={8}
              />
              <RepoField
                value={repo}
                onChange={setRepo}
                label="Primary repository"
                tooltip="Optional. Where the epic's planner will work. Its tasks may be in any repository."
                isRequired={false}
              />
              <HStack gap={4} vAlign="center" wrap="wrap">
                <Switch
                  label="Start a planner"
                  labelTooltip={`${PLANNER_TIP} Needs a primary repository.`}
                  value={withPlanner}
                  isDisabled={!repo.trim()}
                  onChange={setPlanner}
                />
                {withPlanner && (
                  <Switch
                    label="Planner may start tasks"
                    labelTooltip={PLANNER_STARTS_TIP}
                    value={plannerStarts}
                    onChange={setPlannerStarts}
                  />
                )}
              </HStack>
              {error && <Banner status="error" title="Can't create the epic" description={error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" variant="secondary" isDisabled={submitting} onClick={close} />
              <Button
                label="Create epic"
                variant="primary"
                isDisabled={!canSubmit}
                isLoading={submitting}
                onClick={() => void submit()}
              />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}
