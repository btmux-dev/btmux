import { useEffect, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { dialogSize } from '../../lib/dialogSize';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { Banner } from '@astryxdesign/core/Banner';
import type { ReviewStage, TaskView as Task } from '../../generated/protocol';
import { layerTakesEscape } from '../../lib/layerEscape';
import { defaultAgent } from '../../lib/tasks';
import { StageFields, useAgentModels } from './NewTaskDialog';

interface Props {
  /** Open while set. */
  task: Task | null;
  onClose: () => void;
  /** Resolves to the error, if any. */
  add: (stage: ReviewStage) => Promise<string | null>;
}

/** Like the task's last stage, else a reviewer of another agent. */
function defaultStage(task: Task | null): ReviewStage {
  return (
    task?.stages[task.stages.length - 1] ?? {
      reviewer: defaultAgent(task?.implementer.cli === 'codex' ? 'claude' : 'codex'),
      fixer: 'reviewer',
    }
  );
}

/** A review stage to add after an unfinished task's others. */
export function AddReviewDialog({ task, onClose, add }: Props) {
  const isOpen = task !== null;
  const [stage, setStage] = useState<ReviewStage>(() => defaultStage(task));
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const taskId = task?.id;
  useEffect(() => {
    if (!task) return;
    setStage(defaultStage(task));
    setError(null);
    // Only when opened for a task, not on each of its updates.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId]);
  const implementer = task?.implementer ?? defaultAgent();
  const models = useAgentModels(isOpen, [(stage.reviewer ?? implementer).cli]);

  const submit = async () => {
    if (submitting) return;
    setSubmitting(true);
    const failure = await add(stage);
    setSubmitting(false);
    if (failure) setError(failure);
    else onClose();
  };

  const ready = task?.phase === 'ready';
  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) onClose();
      }}
      purpose="form"
      {...dialogSize('S')}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        // React bubbles portal events to the Agents view's handler.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
      }}
    >
      <Layout
        header={
          <DialogHeader
            title={task ? `Add a review stage to task #${task.id}` : 'Add a review stage'}
            onOpenChange={(value) => !value && onClose()}
          />
        }
        content={
          <LayoutContent padding={4}>
            <VStack gap={4}>
              <Text type="supporting" color="secondary">
                {ready
                  ? 'The task goes back to review. If btmux marked its pull request ready, it becomes a draft again until the review is done.'
                  : 'It runs after the task’s other review stages.'}
              </Text>
              {task && (
                <StageFields
                  index={task.stages.length}
                  stage={stage}
                  implementer={implementer}
                  models={models}
                  onChange={(change) => setStage((prev) => ({ ...prev, ...change }))}
                />
              )}
              {error && <Banner status="error" title="Can't add the stage" description={error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" variant="secondary" onClick={onClose} />
              <Button
                label="Add stage"
                variant="primary"
                isDisabled={submitting}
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
