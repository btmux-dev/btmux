import { useLayoutEffect, useRef, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Button } from '@astryxdesign/core/Button';
import { Banner } from '@astryxdesign/core/Banner';
import { dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import type { EpicView, NewEpic } from '../../generated/protocol';
import { useStore } from '../../state/store';
import { RepoField } from './NewTaskDialog';

interface Props {
  isOpen: boolean;
  /** The primary repository to start from, such as the active pane's. */
  repo: string;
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

/** An epic: a goal, which becomes its index.md, and an optional primary repository. */
export function NewEpicDialog({ isOpen, repo: initialRepo, onClose, onCreated }: Props) {
  const [title, setTitle] = useState('');
  const [body, setBody] = useState('');
  const [repo, setRepo] = useState('');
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
      setError(null);
      requestAnimationFrame(() => titleRef.current?.querySelector('input')?.focus());
    }
    wasOpen.current = isOpen;
  }, [isOpen, initialRepo]);

  const canSubmit = !submitting && title.trim() !== '';
  const close = () => {
    if (!submitting) onClose();
  };

  const submit = async () => {
    if (!canSubmit) return;
    const epic: NewEpic = { title: title.trim(), body, ...(repo.trim() && { repo: repo.trim() }) };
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
