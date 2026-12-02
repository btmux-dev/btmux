import { useEffect, useMemo, useRef, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Selector } from '@astryxdesign/core/Selector';
import { Button } from '@astryxdesign/core/Button';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Text } from '@astryxdesign/core/Text';
import { Banner } from '@astryxdesign/core/Banner';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { layerTakesEscape } from '../../lib/layerEscape';
import { Plus, X } from 'lucide-react';
import type { AgentCli, AgentModels, AgentSpec, Fixer, MergeMode, Questions, TaskSpec } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { AGENT_CLIS, EFFORTS, defaultAgent, emptySpec } from '../../lib/tasks';

interface Props {
  isOpen: boolean;
  onClose: () => void;
  request: (msg: ClientMessage) => Promise<string | null>;
}

// The last submitted agents, stages, questions, merge mode, and repository, per browser.
const DEFAULTS_KEY = 'btmux-task-defaults';
const MAX_STAGES = 8;
const DEFAULT_EFFORT = '';
const DEFAULT_MODEL = '';
// The reviewer choice for the implementer itself.
const IMPLEMENTER = 'implementer';
const AS_IMPLEMENTER = "The implementer's";
// Longer menus get a search field.
const SEARCH_FROM = 9;

async function fetchModels(cli: AgentCli): Promise<AgentModels> {
  try {
    const response = await fetch(`/api/agent-models/${cli}`, { cache: 'no-store' });
    if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
    return (await response.json()) as AgentModels;
  } catch (error) {
    return { models: [], default: null, error: error instanceof Error ? error.message : String(error) };
  }
}

function loadDefaults(): TaskSpec {
  const spec = emptySpec();
  try {
    const saved = JSON.parse(localStorage.getItem(DEFAULTS_KEY) ?? 'null');
    if (saved && typeof saved === 'object') {
      return {
        ...spec,
        repo: typeof saved.repo === 'string' ? saved.repo : spec.repo,
        implementer: saved.implementer ?? spec.implementer,
        stages: Array.isArray(saved.stages) ? saved.stages : spec.stages,
        merge: saved.merge === 'auto' ? 'auto' : 'manual',
        implementer_questions: saved.implementer_questions === 'decide' ? 'decide' : 'ask',
        reviewer_questions: saved.reviewer_questions === 'ask' ? 'ask' : 'decide',
      };
    }
  } catch {
    // Use the built-in defaults.
  }
  return spec;
}

function saveDefaults(spec: TaskSpec) {
  try {
    const { repo, implementer, stages, merge, implementer_questions, reviewer_questions } = spec;
    localStorage.setItem(
      DEFAULTS_KEY,
      JSON.stringify({ repo, implementer, stages, merge, implementer_questions, reviewer_questions }),
    );
  } catch {
    // Storage full or disabled; nothing to keep.
  }
}

function AgentFields({
  label,
  agent,
  isImplementer,
  models,
  onChange,
  onImplementer,
}: {
  label: string;
  agent: AgentSpec;
  /** A reviewer that is the implementer, whose model and effort are fixed. */
  isImplementer?: boolean;
  /** Undefined while loading. */
  models: AgentModels | undefined;
  onChange: (a: AgentSpec) => void;
  /** Offers the implementer as a reviewer. */
  onImplementer?: () => void;
}) {
  const list = models?.models ?? [];
  const modelOf = (id: string | null) => (id ? list.find((m) => m.id === id) : (models?.default ?? undefined));
  // Unlisted efforts fall back to the CLI's.
  const effortsOf = (id: string | null) => modelOf(id)?.efforts ?? EFFORTS[agent.cli];
  const efforts = effortsOf(agent.model);
  const modelOptions = [
    { value: DEFAULT_MODEL, label: models?.default ? `Default (${models.default.label})` : 'Default' },
    ...list.map((m) => ({ value: m.id, label: m.label, description: m.description ?? undefined })),
    // A saved model the CLI no longer lists, or before the list loads.
    ...(agent.model && !list.some((m) => m.id === agent.model) ? [{ value: agent.model, label: agent.model }] : []),
  ];
  return (
    <HStack gap={2} vAlign="end" wrap="wrap">
      <Selector
        label={`${label} agent`}
        width={180}
        options={[
          ...AGENT_CLIS.map(({ value, label }) => ({ value: value as string, label })),
          ...(onImplementer ? [{ value: IMPLEMENTER, label: 'Implementer' }] : []),
        ]}
        value={isImplementer ? IMPLEMENTER : agent.cli}
        onChange={(value) => {
          if (value === IMPLEMENTER) {
            onImplementer?.();
            return;
          }
          const cli = value as AgentCli;
          // Models and effort names differ between CLIs.
          const effort = !isImplementer && agent.effort && EFFORTS[cli].includes(agent.effort) ? agent.effort : null;
          onChange({ cli, model: null, effort });
        }}
      />
      <Selector
        label="Model"
        width={200}
        isDisabled={isImplementer}
        disabledMessage={AS_IMPLEMENTER}
        options={modelOptions}
        hasSearch={modelOptions.length >= SEARCH_FROM}
        isLoading={models === undefined}
        status={models?.error ? { type: 'warning', message: `Couldn't list models: ${models.error}` } : undefined}
        statusVariant="tooltip"
        value={agent.model ?? DEFAULT_MODEL}
        onChange={(value) => {
          const model = value || null;
          const effort = agent.effort && effortsOf(model).includes(agent.effort) ? agent.effort : null;
          onChange({ ...agent, model, effort });
        }}
      />
      <Selector
        label="Effort"
        width={140}
        isDisabled={isImplementer}
        disabledMessage={AS_IMPLEMENTER}
        options={[
          { value: DEFAULT_EFFORT, label: 'Default' },
          ...efforts.map((value) => ({ value, label: value })),
          ...(agent.effort && !efforts.includes(agent.effort) ? [{ value: agent.effort, label: agent.effort }] : []),
        ]}
        value={agent.effort ?? DEFAULT_EFFORT}
        onChange={(value) => onChange({ ...agent, effort: value || null })}
      />
    </HStack>
  );
}

/** A task to queue: what to do, where, and which agents implement and review it. */
export function NewTaskDialog({ isOpen, onClose, request }: Props) {
  const [spec, setSpec] = useState<TaskSpec>(loadDefaults);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const titleRef = useRef<HTMLDivElement>(null);
  const allSessions = useStore((s) => s.allSessions);

  // Main worktrees of panes' repos, for picking one quickly.
  const knownRepos = useMemo(() => {
    const roots = new Set<string>();
    for (const session of allSessions)
      for (const window of session.windows)
        for (const pane of window.panes) if (pane.git?.main_worktree) roots.add(pane.git.worktree_root);
    return [...roots].sort();
  }, [allSessions]);

  // Each CLI's models, asked for once per opening.
  const [models, setModels] = useState<Partial<Record<AgentCli, AgentModels>>>({});
  const requested = useRef(new Set<AgentCli>());
  const clis = [
    ...new Set([spec.implementer.cli, ...spec.stages.map((stage) => (stage.reviewer ?? spec.implementer).cli)]),
  ]
    .sort()
    .join(' ');
  useEffect(() => {
    if (!isOpen) {
      requested.current.clear();
      return;
    }
    for (const cli of clis.split(' ') as AgentCli[]) {
      if (requested.current.has(cli)) continue;
      requested.current.add(cli);
      // The last list stays shown meanwhile.
      void fetchModels(cli).then((list) => setModels((prev) => ({ ...prev, [cli]: list })));
    }
  }, [isOpen, clis]);

  const wasOpen = useRef(false);
  useEffect(() => {
    if (isOpen && !wasOpen.current) {
      setError(null);
      requestAnimationFrame(() => titleRef.current?.querySelector('input')?.focus());
    }
    wasOpen.current = isOpen;
  }, [isOpen]);

  const update = (change: Partial<TaskSpec>) => setSpec((prev) => ({ ...prev, ...change }));
  const canSubmit = !submitting && spec.title.trim() !== '' && spec.repo.trim() !== '';

  const submit = async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    const task = { ...spec, base: spec.base?.trim() || null };
    const failure = await request({ type: 'create_task', task });
    setSubmitting(false);
    if (failure) {
      setError(failure);
      return;
    }
    saveDefaults(task);
    useStore.getState().showToast(`Task queued: ${task.title.trim()}`, 'success');
    setSpec({ ...loadDefaults(), title: '', body: '' });
    onClose();
  };

  const setStage = (index: number, change: { reviewer?: AgentSpec | null; fixer?: Fixer }) =>
    update({ stages: spec.stages.map((stage, i) => (i === index ? { ...stage, ...change } : stage)) });

  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) onClose();
      }}
      purpose="form"
      width={860}
      maxHeight="90dvh"
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        // React bubbles portal events to agent view's handler.
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
      }}
    >
      <Layout
        header={<DialogHeader title="New task" onOpenChange={(value) => !value && onClose()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={4}>
              <VStack ref={titleRef}>
                <TextInput
                  label="Title"
                  isRequired
                  value={spec.title}
                  onChange={(title) => update({ title })}
                  placeholder="Fix the login timeout"
                />
              </VStack>
              <TextArea
                label="Description"
                labelTooltip="Optional. What should be accomplished. The agents read it as written; without it, they get only the title."
                value={spec.body}
                onChange={(body) => update({ body })}
                rows={8}
              />
              <HStack gap={2} vAlign="end" wrap="wrap">
                <TextInput
                  label="Repository"
                  isRequired
                  labelTooltip="A directory in a Git repository, or a URL to clone into the clone directory ([tasks] clone-dir)."
                  value={spec.repo}
                  onChange={(repo) => update({ repo })}
                  placeholder="~/src/project or https://github.com/owner/project"
                  width="100%"
                  containerClassName="min-w-0 flex-1"
                  controlClassName="btm-mono"
                />
                {knownRepos.length > 0 && (
                  <Selector
                    label="Known repositories"
                    isLabelHidden
                    variant="secondary"
                    placeholder="Open repositories"
                    hasSearch
                    options={knownRepos.map((root) => ({
                      value: root,
                      label: root.split(/[\\/]/).pop() || root,
                      description: root,
                    }))}
                    value={knownRepos.includes(spec.repo) ? spec.repo : undefined}
                    onChange={(repo) => update({ repo })}
                  />
                )}
              </HStack>
              <TextInput
                label="Base branch"
                isOptional
                labelTooltip="Where the work starts and its pull request goes. Empty: the remote's default branch."
                value={spec.base ?? ''}
                onChange={(base) => update({ base })}
                placeholder="The remote's default branch"
                width={320}
              />
              <VStack gap={2}>
                <HStack gap={1} vAlign="center">
                  <Text type="label">Implementer</Text>
                  <InfoTip
                    label="About the implementer"
                    content="Writes and commits the change in the task's worktree and names its branch. Its summary becomes the pull request's description."
                  />
                </HStack>
                <HStack gap={2} vAlign="end" wrap="wrap">
                  <AgentFields
                    label="Implementer"
                    agent={spec.implementer}
                    models={models[spec.implementer.cli]}
                    onChange={(implementer) => update({ implementer })}
                  />
                  <Selector
                    label="Implementer's questions"
                    labelTooltip="Decide itself: it settles what's unclear, lists its decisions in each step's summary (the first becomes the pull request's description), and asks only when it can't go on without you. Permission prompts still come to you."
                    width={190}
                    options={[
                      { value: 'ask', label: 'Ask me' },
                      { value: 'decide', label: 'Decide itself' },
                    ]}
                    value={spec.implementer_questions}
                    onChange={(value) => update({ implementer_questions: value as Questions })}
                  />
                </HStack>
              </VStack>
              <VStack gap={2}>
                <HStack gap={2} vAlign="center" hAlign="between">
                  <HStack gap={1} vAlign="center">
                    <Text type="label">Review stages</Text>
                    <InfoTip
                      label="About review stages"
                      content="Stages run one at a time, each reviewing everything since the base branch. Reviewer fixes: it fixes what it finds. Implementer fixes: it reports findings, and the implementer fixes them. With the implementer as reviewer, its session is asked to review its own work and fix what it finds."
                    />
                  </HStack>
                  <Button
                    label="Add stage"
                    variant="ghost"
                    size="sm"
                    icon={<Plus />}
                    isDisabled={spec.stages.length >= MAX_STAGES}
                    onClick={() =>
                      update({
                        stages: [
                          ...spec.stages,
                          spec.stages[spec.stages.length - 1] ?? { reviewer: defaultAgent('codex'), fixer: 'reviewer' },
                        ],
                      })
                    }
                  />
                </HStack>
                {spec.stages.length === 0 && (
                  <Text type="supporting" color="secondary">
                    No reviews: the implementation goes straight to a pull request.
                  </Text>
                )}
                {spec.stages.map((stage, index) => (
                  <HStack key={index} gap={2} vAlign="end" wrap="wrap">
                    <Text type="supporting" color="secondary" hasTabularNumbers>
                      {index + 1}.
                    </Text>
                    <AgentFields
                      label={`Stage ${index + 1} reviewer`}
                      agent={stage.reviewer ?? spec.implementer}
                      isImplementer={!stage.reviewer}
                      models={models[(stage.reviewer ?? spec.implementer).cli]}
                      onChange={(reviewer) => setStage(index, { reviewer })}
                      onImplementer={() => setStage(index, { reviewer: null })}
                    />
                    <HStack gap={2} vAlign="end">
                      <Selector
                        label="Fixes"
                        width={190}
                        options={[
                          { value: 'reviewer', label: 'Reviewer fixes' },
                          { value: 'implementer', label: 'Implementer fixes' },
                        ]}
                        isDisabled={!stage.reviewer}
                        disabledMessage="The implementer fixes what it finds in its own work"
                        // The stage's own choice comes back with another reviewer.
                        value={stage.reviewer ? stage.fixer : 'implementer'}
                        onChange={(fixer) => setStage(index, { fixer: fixer as Fixer })}
                      />
                      <IconButton
                        label={`Remove stage ${index + 1}`}
                        icon={<X />}
                        variant="ghost"
                        onClick={() => update({ stages: spec.stages.filter((_, i) => i !== index) })}
                      />
                    </HStack>
                  </HStack>
                ))}
              </VStack>
              {spec.stages.some((stage) => stage.reviewer) && (
                <Selector
                  label="Reviewers' questions"
                  labelTooltip="Don't ask me: reviewers whose findings the implementer fixes put questions in their findings, for it to settle; the others decide themselves. The implementer reviewing its own work follows its own setting."
                  width={320}
                  options={[
                    { value: 'ask', label: 'Ask me' },
                    { value: 'decide', label: "Don't ask me" },
                  ]}
                  value={spec.reviewer_questions}
                  onChange={(value) => update({ reviewer_questions: value as Questions })}
                />
              )}
              <Selector
                label="Merging"
                labelTooltip="Merging uses [tasks] merge-method, squash by default. Afterward btmux removes the worktree, its window, and the branch."
                width={320}
                options={[
                  { value: 'manual', label: 'I merge the pull request' },
                  { value: 'auto', label: 'Merge once checks pass' },
                ]}
                value={spec.merge}
                onChange={(merge) => update({ merge: merge as MergeMode })}
              />
              {error && <Banner status="error" title="Can't create the task" description={error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" variant="secondary" onClick={onClose} />
              <Button
                label="Create task"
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
