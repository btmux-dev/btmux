import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { dialogSize } from '../../lib/dialogSize';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Selector } from '@astryxdesign/core/Selector';
import { Button } from '@astryxdesign/core/Button';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Text } from '@astryxdesign/core/Text';
import { Banner } from '@astryxdesign/core/Banner';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { Icon } from '@astryxdesign/core/Icon';
import { Switch } from '@astryxdesign/core/Switch';
import { Popover } from '@astryxdesign/core/Popover';
import clsx from 'clsx';
import { layerTakesEscape } from '../../lib/layerEscape';
import { Plus, Trash2, X } from 'lucide-react';
import { STAGE_ICONS } from './stageIcons';
import { DependencyPicker } from './DependencyPicker';
import { SubmitHint, submitKey, type NewFormProps } from './newForm';
import type {
  Interface,
  Permissions,
  AgentCli,
  AgentModels,
  AgentSpec,
  Dependency,
  Fixer,
  ProfileTaskSpec,
  MergeMode,
  PlanReview,
  PlanStage,
  Questions,
  ReviewStage,
  Reviser,
  TaskView as Task,
  TaskProfile,
  TaskRequest,
  TaskSpec,
  Workspace,
} from '../../generated/protocol';
import { ownerTask, workspaceAction } from '../../lib/workspaces';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import {
  AGENT_CLIS,
  EFFORTS,
  PERMISSIONS_TIP,
  PERMISSION_OPTIONS,
  STAGE_COLORS,
  applyProfile,
  cliLabel,
  defaultAgent,
  draftSpec,
  emptySpec,
  isProfileRequest,
  profileOf,
  settingsKey,
  type TaskStage,
} from '../../lib/tasks';

interface Props {
  isOpen: boolean;
  onClose: () => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** A draft to amend and start, instead of a new task. */
  draft?: Task | null;
  /** Asks to delete the draft. */
  onDelete?: () => void;
  /** A standalone workspace to make a task of, instead of a new task. */
  promote?: Workspace | null;
  /** The task the workspace became. */
  onPromoted?: (task: number) => void;
  /** The epic a new task joins unless changed, such as the epic page's. */
  epic?: number | null;
}

/** A profile the form took its settings from, which the request names while they're unchanged. */
interface ProfileLink {
  settings: string;
  /** The approval mode shown when linked, which the request's own `permissions` keeps. */
  permissions: Permissions | null;
  /** Keep the overrides while the displayed repository and base are unchanged. */
  request: Pick<ProfileTaskSpec, 'profile' | 'repo' | 'fallback_repo' | 'base' | 'permissions'>;
  repo: string;
  base: string;
}

// The last submitted agents, stages, questions, merge mode, and repository, per browser.
const DEFAULTS_KEY = 'oodi-task-defaults';
export const MAX_STAGES = 8;
const DEFAULT_EFFORT = '';
const DEFAULT_MODEL = '';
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

const isAgent = (value: unknown): value is AgentSpec =>
  !!value && typeof value === 'object' && AGENT_CLIS.some((c) => c.value === (value as AgentSpec).cli);

function savedPlan(value: unknown): PlanStage | null {
  if (!value || typeof value !== 'object') return null;
  const { planner, review } = value as PlanStage;
  if (!isAgent(planner)) return null;
  const reviewer = review && isAgent(review.reviewer) ? review.reviewer : null;
  return {
    planner,
    review: reviewer && { reviewer, reviser: review?.reviser === 'planner' ? 'planner' : 'reviewer' },
  };
}

function loadDefaults(): TaskSpec {
  const spec = emptySpec();
  try {
    const saved = JSON.parse(localStorage.getItem(DEFAULTS_KEY) ?? 'null');
    if (saved && typeof saved === 'object') {
      const plan = savedPlan(saved.plan);
      return {
        ...spec,
        repo: typeof saved.repo === 'string' ? saved.repo : spec.repo,
        plan,
        // Only a planner implements without an agent of its own.
        implementer: isAgent(saved.implementer) ? saved.implementer : plan ? null : spec.implementer,
        stages: Array.isArray(saved.stages) ? saved.stages : spec.stages,
        merge: saved.merge === 'auto' ? 'auto' : 'manual',
        planner_questions: saved.planner_questions === 'decide' ? 'decide' : 'ask',
        implementer_questions: saved.implementer_questions === 'decide' ? 'decide' : 'ask',
        reviewer_questions: saved.reviewer_questions === 'ask' ? 'ask' : 'decide',
        interface: saved.interface === 'tui' || saved.interface === 'chat' ? saved.interface : null,
      };
    }
  } catch {
    // Use the built-in defaults.
  }
  return spec;
}

function saveDefaults(spec: TaskSpec) {
  try {
    const { repo, plan, implementer, stages, merge, planner_questions, implementer_questions, reviewer_questions } =
      spec;
    localStorage.setItem(
      DEFAULTS_KEY,
      JSON.stringify({
        repo,
        plan,
        implementer,
        stages,
        merge,
        planner_questions,
        implementer_questions,
        reviewer_questions,
        interface: spec.interface,
      }),
    );
  } catch {
    // Storage full or disabled; nothing to keep.
  }
}

/** A line about what a profile sets up. */
function describeProfile(profile: TaskProfile): string {
  const implementer = profile.implementer ? cliLabel(profile.implementer.cli) : 'the planner';
  const parts = [
    ...(profile.plan ? [`${cliLabel(profile.plan.planner.cli)} plans`] : []),
    `${implementer} implements`,
    profile.stages.length === 1 ? '1 review' : `${profile.stages.length} reviews`,
    ...(profile.merge === 'auto' ? ['merges itself'] : []),
  ];
  const repo = profile.repo?.split(/[\\/]/).filter(Boolean).pop();
  return [...(repo ? [repo] : []), parts.join(', ')].join(' · ');
}

/** Saves the form's settings under a name. */
function SaveProfileButton({
  spec,
  initialName,
  request,
  onSaved,
}: {
  spec: TaskSpec;
  /** The profile last applied, offered to replace. */
  initialName: string;
  request: (msg: ClientMessage) => Promise<string | null>;
  onSaved: (name: string) => void;
}) {
  const profiles = useStore((s) => s.taskProfiles);
  const [isOpen, setIsOpen] = useState(false);
  const [name, setName] = useState('');
  const [withRepo, setWithRepo] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const replaces = profiles.some((p) => p.name === name.trim());

  const open = (value: boolean) => {
    if (value) {
      const current = profiles.find((p) => p.name === initialName);
      setName(initialName);
      setWithRepo(!!(current?.repo || current?.base));
      setError(null);
    }
    setIsOpen(value);
  };
  const save = async () => {
    if (!name.trim() || saving) return;
    setSaving(true);
    const failure = await request({ type: 'save_task_profile', profile: profileOf(name, spec, withRepo) });
    setSaving(false);
    if (failure) {
      setError(failure);
      return;
    }
    useStore.getState().showToast(`Task profile saved: ${name.trim()}`, 'success');
    onSaved(name.trim());
    setIsOpen(false);
  };

  return (
    <Popover
      label="Save as profile"
      placement="above"
      width={340}
      isOpen={isOpen}
      onOpenChange={open}
      content={
        <VStack gap={3}>
          <TextInput
            label="Profile name"
            isRequired
            labelTooltip="New tasks can start from it: pick it here, or name it with --profile, the API, or MCP. Saving under an existing name replaces that profile."
            value={name}
            onChange={(value) => {
              setName(value);
              setError(null);
            }}
            onKeyDown={(e: React.KeyboardEvent) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void save();
              }
            }}
            placeholder="Thorough review"
          />
          <Switch
            label="Include repository and base branch"
            size="sm"
            value={withRepo}
            onChange={setWithRepo}
            isDisabled={!spec.repo.trim() && !spec.base?.trim()}
          />
          {error && <Banner status="error" title="Can't save the profile" description={error} />}
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="secondary" size="sm" onClick={() => setIsOpen(false)} />
            <Button
              label={replaces ? 'Replace' : 'Save'}
              variant="primary"
              size="sm"
              isDisabled={!name.trim()}
              isLoading={saving}
              onClick={() => void save()}
            />
          </HStack>
        </VStack>
      }
    >
      <Button label="Save as profile" variant="ghost" />
    </Popover>
  );
}

/** An agent of an earlier step offered for this one, which then runs in its session. */
interface SameAgent {
  value: string;
  label: string;
  /** Why model and effort are fixed. */
  message: string;
  isSelected: boolean;
  onSelect: () => void;
}

export function AgentFields({
  label,
  agent,
  same,
  models,
  onChange,
}: {
  label: string;
  agent: AgentSpec;
  same?: SameAgent;
  /** Undefined while loading. */
  models: AgentModels | undefined;
  onChange: (a: AgentSpec) => void;
}) {
  const isSame = !!same?.isSelected;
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
          ...(same ? [{ value: same.value, label: same.label }] : []),
        ]}
        value={isSame && same ? same.value : agent.cli}
        onChange={(value) => {
          if (same && value === same.value) {
            same.onSelect();
            return;
          }
          const cli = value as AgentCli;
          // Models and effort names differ between CLIs.
          const effort = !isSame && agent.effort && EFFORTS[cli].includes(agent.effort) ? agent.effort : null;
          onChange({ cli, model: null, effort });
        }}
      />
      <Selector
        label="Model"
        width={200}
        isDisabled={isSame}
        disabledMessage={same?.message}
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
        isDisabled={isSame}
        disabledMessage={same?.message}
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

/** One review stage's reviewer and who fixes what it finds. */
export function StageFields({
  index,
  stage,
  implementer,
  models,
  onChange,
  onRemove,
}: {
  /** From 0. */
  index: number;
  stage: ReviewStage;
  /** Shown when the implementer reviews. */
  implementer: AgentSpec;
  models: Partial<Record<AgentCli, AgentModels>>;
  onChange: (change: { reviewer?: AgentSpec | null; fixer?: Fixer }) => void;
  onRemove?: () => void;
}) {
  return (
    <HStack gap={2} vAlign="end" wrap="wrap">
      <Text type="supporting" color="secondary" hasTabularNumbers>
        {index + 1}.
      </Text>
      <AgentFields
        label={`Stage ${index + 1} reviewer`}
        agent={stage.reviewer ?? implementer}
        same={{
          value: 'implementer',
          label: 'Implementer',
          message: "The implementer's",
          isSelected: !stage.reviewer,
          onSelect: () => onChange({ reviewer: null }),
        }}
        models={models[(stage.reviewer ?? implementer).cli]}
        onChange={(reviewer) => onChange({ reviewer })}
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
          onChange={(fixer) => onChange({ fixer: fixer as Fixer })}
        />
        {onRemove && <IconButton label={`Remove stage ${index + 1}`} icon={<X />} variant="ghost" onClick={onRemove} />}
      </HStack>
    </HStack>
  );
}

const REPO_TIP = 'A directory in a Git repository, or a URL to clone into the clone directory ([tasks] clone-dir).';

/** A repository's directory or URL, with a menu of the repositories panes are in. */
export function RepoField({
  value,
  onChange,
  label = 'Repository',
  tooltip = REPO_TIP,
  isRequired = true,
}: {
  value: string;
  onChange: (repo: string) => void;
  label?: string;
  tooltip?: string;
  isRequired?: boolean;
}) {
  const allSessions = useStore((s) => s.allSessions);
  // Main worktrees of panes' repos, for picking one quickly.
  const knownRepos = useMemo(() => {
    const roots = new Set<string>();
    for (const session of allSessions)
      for (const window of session.windows)
        for (const pane of window.panes) if (pane.git?.main_worktree) roots.add(pane.git.worktree_root);
    return [...roots].sort();
  }, [allSessions]);
  return (
    <HStack gap={2} vAlign="end" wrap="wrap">
      <TextInput
        label={label}
        isRequired={isRequired}
        isOptional={!isRequired}
        labelTooltip={tooltip}
        value={value}
        onChange={onChange}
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
          value={knownRepos.includes(value) ? value : undefined}
          onChange={onChange}
        />
      )}
    </HStack>
  );
}

const NO_EPIC = 'none';

/** The epic a task belongs to, if any: open epics, and the one it's in. */
function EpicField({ value, onChange }: { value: number | null; onChange: (epic: number | null) => void }) {
  const epics = useStore((s) => s.epics);
  const options = epics.filter((e) => e.state === 'open' || e.id === value);
  if (!options.length) return null;
  return (
    <Selector
      label="Epic"
      isOptional
      labelTooltip="An epic groups tasks toward one outcome. Its agents get the epic's docs in every prompt, and may edit them."
      width={360}
      hasSearch={options.length >= SEARCH_FROM}
      options={[
        { value: NO_EPIC, label: 'None' },
        ...[...options].sort((a, b) => b.id - a.id).map((e) => ({ value: String(e.id), label: `E${e.id} ${e.title}` })),
      ]}
      value={value == null ? NO_EPIC : String(value)}
      onChange={(next) => onChange(next === NO_EPIC ? null : Number(next))}
    />
  );
}

/** Each listed CLI's models, asked for once while `isOpen`. */
export function useAgentModels(isOpen: boolean, clis: AgentCli[]) {
  const [models, setModels] = useState<Partial<Record<AgentCli, AgentModels>>>({});
  const requested = useRef(new Set<AgentCli>());
  const key = [...new Set(clis)].sort().join(' ');
  useEffect(() => {
    if (!isOpen) {
      requested.current.clear();
      return;
    }
    for (const cli of key.split(' ') as AgentCli[]) {
      if (requested.current.has(cli)) continue;
      requested.current.add(cli);
      // The last list stays shown meanwhile.
      void fetchModels(cli).then((list) => setModels((prev) => ({ ...prev, [cli]: list })));
    }
  }, [isOpen, key]);
  return models;
}

// Literal class names, for Tailwind to find.
const STAGE_RAILS: Record<TaskStage, string> = {
  plan: 'border-purple-ring',
  implement: 'border-blue-ring',
  review: 'border-orange-ring',
  merge: 'border-teal-ring',
};

/** One part of the task, marked in its color, with its fields along a rail of that color. */
function StageSection({
  stage,
  title,
  tip,
  end,
  children,
}: {
  stage: TaskStage;
  title: string;
  tip: string;
  end?: React.ReactNode;
  children?: React.ReactNode;
}) {
  return (
    <VStack gap={2} data-task-form-stage={stage}>
      <HStack gap={2} vAlign="center" hAlign="between">
        <HStack gap={1.5} vAlign="center">
          <Icon icon={STAGE_ICONS[stage]} size="sm" color={STAGE_COLORS[stage]} />
          <Text type="label">{title}</Text>
          <InfoTip label={`About ${title.toLowerCase()}`} content={tip} />
        </HStack>
        {end}
      </HStack>
      {children && (
        <VStack gap={3} className={clsx('border-l-2 pl-4', STAGE_RAILS[stage])}>
          {children}
        </VStack>
      )}
    </VStack>
  );
}

const QUESTION_OPTIONS = [
  { value: 'ask', label: 'Ask me' },
  { value: 'decide', label: 'Decide itself' },
];

/** The agent in a workspace that may take a promoted task's first step, as the server picks it. */
function useWorkspaceAgent(ws: Workspace | null | undefined): { cli: AgentCli; borrowable: boolean } | null {
  const allSessions = useStore((s) => s.allSessions);
  if (!ws) return null;
  const panes = allSessions.flatMap((s) => s.windows).flatMap((w) => w.panes);
  for (const id of [ws.agent?.pane_id, ws.shell_pane]) {
    const status = panes.find((p) => p.id === id)?.agent_status;
    const cli = AGENT_CLIS.find((c) => c.value === status?.agent)?.value;
    // Only chats that switch approval modes: see `agrees` in promote.rs.
    if (cli) return { cli, borrowable: status?.source === 'chat' && (cli === 'claude' || cli === 'codex') };
  }
  return null;
}

/** A draft to amend and start, or a workspace to make a task of, in a dialog of its own. */
export function NewTaskDialog(props: Props) {
  const { isOpen, onClose, draft, promote } = props;
  const [busy, setBusy] = useState(false);
  const close = () => {
    if (!busy) onClose();
  };
  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) close();
      }}
      purpose="form"
      {...dialogSize('L')}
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
          <DialogHeader
            title={draft ? `Draft #${draft.id}` : promote ? `Make W${promote.id} a task` : 'New task'}
            onOpenChange={(value) => !value && close()}
          />
        }
        content={<NewTaskForm {...props} onClose={close} onDone={onClose} isActive onBusyChange={setBusy} />}
      />
    </Dialog>
  );
}

/** A task to queue: what to do, where, and which agents plan, implement, and review it. */
export function NewTaskForm({
  isOpen,
  isActive,
  onClose,
  onBusyChange,
  request,
  draft,
  onDelete,
  promote,
  onPromoted,
  epic: presetEpic = null,
  onDone,
}: Props &
  NewFormProps & {
    /** Called once the task is created, saved, started, or promoted, which closes the form. */
    onDone: () => void;
  }) {
  const [spec, setSpec] = useState<TaskSpec>(loadDefaults);
  // The profile last applied or saved.
  const [profileName, setProfileName] = useState('');
  const profiles = useStore((s) => s.taskProfiles);
  const [link, setLink] = useState<ProfileLink | null>(null);
  // The tasks it waits for.
  const [dependencies, setDependencies] = useState<Dependency[]>([]);
  const tasks = useStore((s) => s.tasks);
  // The epic it joins.
  const [epic, setEpic] = useState<number | null>(null);
  const [submitting, setSubmitting] = useState<'start' | 'draft' | null>(null);
  const [error, setError] = useState<{ title: string; description: string } | null>(null);
  // A closed epic keeps its drafts parked: edited, not started.
  const parkedIn = useStore((s) =>
    draft?.epic != null && s.epics.some((e) => e.id === draft.epic && e.state === 'closed') ? draft.epic : null,
  );
  const titleRef = useRef<HTMLDivElement>(null);
  const addStageRef = useRef<HTMLButtonElement>(null);
  const defaultInterface = useStore((s) => s.config?.task_interface ?? 'chat');
  const defaultPermissions = useStore((s) => s.config?.task_permissions ?? 'auto');
  const workspaceAgent = useWorkspaceAgent(promote);

  // The planner's agent when it implements.
  const implementer = spec.implementer ?? spec.plan?.planner ?? defaultAgent();
  // Each CLI's models, asked for once per opening.
  const models = useAgentModels(isOpen && isActive, [
    implementer.cli,
    ...(spec.plan ? [spec.plan.planner.cli] : []),
    ...(spec.plan?.review ? [spec.plan.review.reviewer.cli] : []),
    ...spec.stages.map((stage) => (stage.reviewer ?? implementer).cli),
  ]);

  const wasOpen = useRef(false);
  // Before paint, so the dialog never shows the last form's values.
  useLayoutEffect(() => {
    if (isOpen && !wasOpen.current) {
      setError(null);
      setEpic(draft ? draft.epic : promote ? null : presetEpic);
      if (draft) {
        // Opened when the draft was, not as it changes.
        const opened = draftSpec(draft, profiles);
        const linked = draft.request && isProfileRequest(draft.request) ? draft.request : null;
        setSpec(opened);
        setDependencies(draft.dependencies);
        setProfileName(linked?.profile.trim() ?? '');
        setLink(
          linked
            ? {
                settings: settingsKey(opened),
                permissions: opened.permissions,
                request: linked,
                repo: opened.repo,
                base: opened.base ?? '',
              }
            : null,
        );
      } else if (promote) {
        // Its agent, if it has one, so the first step can go to it.
        const defaults = loadDefaults();
        const agent: AgentSpec | null = promote.agent
          ? { cli: promote.agent.cli, model: promote.agent.model, effort: promote.agent.effort }
          : null;
        setSpec({
          ...defaults,
          title: promote.title,
          body: promote.agent?.prompt?.trim() ?? '',
          repo: promote.repo_root ?? promote.repo,
          base: null,
          ...(agent && defaults.plan ? { plan: { ...defaults.plan, planner: agent } } : {}),
          ...(agent && !defaults.plan ? { implementer: agent } : {}),
        });
        setDependencies([]);
        setProfileName('');
        setLink(null);
      } else {
        // Each new task starts from the defaults.
        setSpec({ ...loadDefaults(), title: '', body: '' });
        setDependencies([]);
        setProfileName('');
        setLink(null);
      }
      if (isActive) requestAnimationFrame(() => titleRef.current?.querySelector('input')?.focus());
    }
    wasOpen.current = isOpen;
  }, [isOpen, isActive, draft, profiles, promote, presetEpic]);
  useEffect(() => onBusyChange?.(!!submitting), [submitting, onBusyChange]);

  const update = (change: Partial<TaskSpec>) => setSpec((prev) => ({ ...prev, ...change }));
  const canSubmit = !submitting && spec.title.trim() !== '' && spec.repo.trim() !== '';
  // The profile's settings, unchanged: the request names it, so a draft takes its settings when started.
  const linked =
    link && link.request.profile.trim() === profileName && link.settings === settingsKey(spec) ? link : null;
  const missingProfile = linked && !profiles.some((p) => p.name === profileName);

  const close = () => {
    if (!submitting) onClose();
  };

  /** The form as a request: the profile's name while its settings are unchanged, else the settings. */
  const requestOf = (task: TaskSpec): TaskRequest => {
    if (!linked) return task;
    const base = task.base ?? '';
    const sameRepo = task.repo.trim() === linked.repo.trim();
    const sameBase = base.trim() === linked.base.trim();
    return {
      title: task.title,
      body: task.body,
      profile: linked.request.profile,
      repo: sameRepo ? linked.request.repo : task.repo,
      fallback_repo: sameRepo ? linked.request.fallback_repo : null,
      // Empty: the remote's default, not the profile's.
      base: sameBase ? linked.request.base : base,
      // A mode changed here overrides the profile's, and keeps the link.
      permissions: task.permissions === linked.permissions ? linked.request.permissions : task.permissions,
    };
  };

  const submit = async (mode: 'start' | 'draft') => {
    if (!canSubmit || (mode === 'start' && parkedIn != null)) return;
    setSubmitting(mode);
    setError(null);
    const task = { ...spec, base: spec.base?.trim() || null };
    if (promote) {
      const result = await workspaceAction(promote.id, { type: 'promote', task: requestOf(task) });
      setSubmitting(null);
      if (!result.ok) {
        setError({ title: `Can't make W${promote.id} a task`, description: result.error });
        return;
      }
      const id = result.workspace ? ownerTask(result.workspace) : null;
      useStore.getState().showToast(`Task ${id != null ? `#${id} ` : ''}queued: ${task.title.trim()}`, 'success');
      onDone();
      if (id != null) onPromoted?.(id);
      return;
    }
    const asked = requestOf(draft || mode === 'draft' ? spec : task);
    const changedDependencies = !!draft && JSON.stringify(dependencies) !== JSON.stringify(draft.dependencies);
    let failure: string | null = null;
    if (changedDependencies)
      failure = await request({
        type: 'task_action',
        id: draft.id,
        action: { type: 'set_dependencies', dependencies },
      });
    if (!failure && draft) {
      failure = await request({
        type: 'task_action',
        id: draft.id,
        // The epic changes with the rest, so a refusal changes nothing.
        action: {
          type: mode === 'start' ? 'start' : 'update_draft',
          request: asked,
          ...(epic !== draft.epic ? { epic } : {}),
        },
      });
    } else if (!failure) {
      failure = await request({
        type: 'create_task',
        task: mode === 'draft' ? asked : task,
        draft: mode === 'draft',
        dependencies,
        epic,
      });
    }
    setSubmitting(null);
    if (failure) {
      const title =
        draft && mode === 'start'
          ? "Can't start the draft"
          : mode === 'draft'
            ? "Can't save the draft"
            : "Can't create the task";
      setError({ title, description: failure });
      return;
    }
    if (!draft) saveDefaults(task);
    const title = task.title.trim();
    useStore.getState().showToast(mode === 'draft' ? `Draft saved: ${title}` : `Task queued: ${title}`, 'success');
    onDone();
  };

  const setStage = (index: number, change: { reviewer?: AgentSpec | null; fixer?: Fixer }) =>
    update({ stages: spec.stages.map((stage, i) => (i === index ? { ...stage, ...change } : stage)) });

  // Turned off and on again, planning and its review come back as they were.
  const lastPlan = useRef<PlanStage>({ planner: defaultAgent(), review: null });
  const lastReview = useRef<PlanReview>({ reviewer: defaultAgent('codex'), reviser: 'reviewer' });
  const setPlan = (change: Partial<PlanStage>) => spec.plan && update({ plan: { ...spec.plan, ...change } });
  const togglePlan = (on: boolean) => {
    if (on) {
      update({ plan: lastPlan.current });
      return;
    }
    if (spec.plan) lastPlan.current = spec.plan;
    // Without a planner, the implementer keeps its agent.
    update({ plan: null, implementer });
  };
  const togglePlanReview = (on: boolean) => {
    if (!on && spec.plan?.review) lastReview.current = spec.plan.review;
    setPlan({ review: on ? lastReview.current : null });
  };
  const hasReviewers = !!spec.plan?.review || spec.stages.some((stage) => stage.reviewer);

  const pickProfile = (name: string) => {
    const profile = profiles.find((p) => p.name === name);
    if (!profile) return;
    const applied = applyProfile(spec, profile);
    setSpec(applied);
    setProfileName(name);
    setLink({
      settings: settingsKey(applied),
      permissions: applied.permissions,
      request: {
        profile: name,
        repo: null,
        fallback_repo: spec.repo.trim() || null,
        base: applied.base === profile.base ? null : applied.base,
        permissions: null,
      },
      repo: applied.repo,
      base: applied.base ?? '',
    });
  };
  const deleteProfile = async (name: string) => {
    const failure = await request({ type: 'delete_task_profile', name });
    if (failure) {
      useStore.getState().showToast(`Can't delete the profile: ${failure}`, 'error');
      return;
    }
    useStore.getState().showToast(`Task profile deleted: ${name}`, 'info');
  };
  const pickedProfile = profiles.some((p) => p.name === profileName) ? profileName : undefined;
  // What Mod+Enter does: the primary button's, else, in a closed epic, saving the draft.
  const keyMode = parkedIn != null ? 'draft' : 'start';
  const keyLabel = keyMode === 'draft' ? 'save draft' : draft ? 'start' : promote ? 'make task' : 'create task';

  return (
    <VStack className="h-full min-h-0" onKeyDownCapture={submitKey(() => submit(keyMode))}>
      <Layout
        content={
          <LayoutContent padding={4}>
            <VStack gap={4}>
              {profiles.length > 0 && (
                <HStack gap={2} vAlign="end">
                  <Selector
                    label="Profile"
                    labelTooltip={
                      linked
                        ? 'Fills in the saved agents, review stages, questions, and merging. While you leave them as they are, a draft takes them from the profile when it starts, so changes to the profile meanwhile apply; once you change them, the draft keeps yours.'
                        : "Fills in the saved agents, review stages, questions, and merging. A saved repository uses its saved base branch or the remote's default. You can edit the form after applying a profile."
                    }
                    width={360}
                    placeholder="Pick a saved profile"
                    hasSearch={profiles.length >= SEARCH_FROM}
                    options={profiles.map((p) => ({ value: p.name, label: p.name, description: describeProfile(p) }))}
                    value={pickedProfile}
                    onChange={pickProfile}
                  />
                  {pickedProfile && (
                    <IconButton
                      label={`Delete profile ${pickedProfile}`}
                      icon={<Trash2 />}
                      variant="ghost"
                      onClick={() => void deleteProfile(pickedProfile)}
                    />
                  )}
                </HStack>
              )}
              {missingProfile && (
                <HStack gap={2} vAlign="center" wrap="wrap">
                  <Text color="secondary">Profile {profileName} was deleted.</Text>
                  <Button
                    label="Use current settings"
                    variant="secondary"
                    onClick={() => {
                      setLink(null);
                      setProfileName('');
                    }}
                  />
                </HStack>
              )}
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
              {promote ? (
                <VStack gap={1} data-promote-place>
                  <Text type="supporting" color="secondary">
                    {promote.detached
                      ? `It works in W${promote.id}'s worktree, on the branch checked out there, which must be a branch by then. Reviews cover everything since the ref it started from.`
                      : `It works in W${promote.id}'s worktree, on ${promote.branch ?? 'its branch'}, and its pull request goes to ${promote.base ?? 'its base'}. Reviews cover everything since the workspace started.`}
                  </Text>
                  <Text type="supporting" color="secondary" data-promote-agent>
                    {workspaceAgent?.borrowable && (spec.interface ?? defaultInterface) === 'chat'
                      ? `W${promote.id}'s agent (${cliLabel(workspaceAgent.cli)}) takes the first step if it's idle, switched to the task's approval mode, keeping what it knows; otherwise a new agent does.`
                      : workspaceAgent?.borrowable
                        ? `A new agent takes the first step: W${promote.id}'s agent is a chat, and this task's agents run in terminals.`
                        : workspaceAgent
                          ? `A new agent takes the first step: oodi can't set the approval mode of W${promote.id}'s agent (${cliLabel(workspaceAgent.cli)}), which stays as it is.`
                          : 'A new agent takes the first step.'}
                  </Text>
                </VStack>
              ) : (
                <RepoField value={spec.repo} onChange={(repo) => update({ repo })} />
              )}
              <HStack gap={2} vAlign="end" wrap="wrap">
                {(!promote || promote.detached) && (
                  <TextInput
                    label="Base branch"
                    isOptional
                    labelTooltip={
                      promote
                        ? "Where its pull request goes. Reviews cover what was done since the ref the workspace was checked out from. Empty: the remote's default branch."
                        : "Where the work starts and its pull request goes. Empty: the remote's default branch."
                    }
                    value={spec.base ?? ''}
                    onChange={(base) => update({ base })}
                    placeholder="The remote's default branch"
                    width={320}
                  />
                )}
                <Selector
                  label="Agents run as"
                  labelTooltip="For every agent of the task. Chats run agents headless, shown as a chat over their pane. Unset, [tasks] interface decides."
                  width={190}
                  options={[
                    { value: 'tui', label: 'Terminals' },
                    { value: 'chat', label: 'Chats' },
                  ]}
                  value={spec.interface ?? defaultInterface}
                  onChange={(value) => update({ interface: value as Interface })}
                />
                <Selector
                  label="Approval mode"
                  labelTooltip={`${PERMISSIONS_TIP} Unset, [tasks] permissions decides.`}
                  width={190}
                  options={PERMISSION_OPTIONS}
                  value={spec.permissions ?? defaultPermissions}
                  onChange={(value) => update({ permissions: value as Permissions })}
                />
              </HStack>
              {!promote && <EpicField value={epic} onChange={setEpic} />}
              {!promote && (
                <DependencyPicker
                  value={dependencies}
                  onChange={setDependencies}
                  tasks={tasks}
                  self={draft?.id ?? null}
                  isInForm
                />
              )}
              {(spec.permissions ?? defaultPermissions) === 'bypass' && (
                <Banner
                  status="warning"
                  title="Agents run without a sandbox"
                  description="With Bypass, the task's agents never ask and run directly on this host, with your access to every file and command."
                />
              )}
              <StageSection
                stage="plan"
                title="Plan"
                tip="Optional. A planner works out how to carry out the task, without changing files, and reports its plan, which the implementer follows. A plan reviewer can check it first: it revises the plan itself, or reports findings for the planner to revise it."
                end={<Switch label="Plan first" size="sm" value={!!spec.plan} onChange={togglePlan} />}
              >
                {spec.plan && (
                  <>
                    <HStack gap={2} vAlign="end" wrap="wrap">
                      <AgentFields
                        label="Planner"
                        agent={spec.plan.planner}
                        models={models[spec.plan.planner.cli]}
                        onChange={(planner) => setPlan({ planner })}
                      />
                      <Selector
                        label="Planner's questions"
                        labelTooltip="Decide itself: it settles what's unclear and lists its decisions in the plan. Planning is where your answers help most."
                        width={190}
                        options={QUESTION_OPTIONS}
                        value={spec.planner_questions}
                        onChange={(value) => update({ planner_questions: value as Questions })}
                      />
                    </HStack>
                    <Switch label="Review the plan" size="sm" value={!!spec.plan.review} onChange={togglePlanReview} />
                    {spec.plan.review && (
                      <HStack gap={2} vAlign="end" wrap="wrap">
                        <AgentFields
                          label="Plan reviewer"
                          agent={spec.plan.review.reviewer}
                          models={models[spec.plan.review.reviewer.cli]}
                          onChange={(reviewer) =>
                            spec.plan?.review && setPlan({ review: { ...spec.plan.review, reviewer } })
                          }
                        />
                        <Selector
                          label="Revises"
                          width={190}
                          options={[
                            { value: 'reviewer', label: 'Reviewer revises' },
                            { value: 'planner', label: 'Planner revises' },
                          ]}
                          value={spec.plan.review.reviser}
                          onChange={(reviser) =>
                            spec.plan?.review &&
                            setPlan({ review: { ...spec.plan.review, reviser: reviser as Reviser } })
                          }
                        />
                      </HStack>
                    )}
                  </>
                )}
              </StageSection>
              <StageSection
                stage="implement"
                title="Implement"
                tip="The implementer writes and commits the change in the task's worktree and names its branch. Its summary becomes the pull request's description. With a plan, it follows the plan; choose Planner to have the planner implement it in its own session."
              >
                <HStack gap={2} vAlign="end" wrap="wrap">
                  <AgentFields
                    label="Implementer"
                    agent={implementer}
                    same={
                      spec.plan
                        ? {
                            value: 'planner',
                            label: 'Planner',
                            message: "The planner's",
                            isSelected: spec.implementer === null,
                            onSelect: () => update({ implementer: null }),
                          }
                        : undefined
                    }
                    models={models[implementer.cli]}
                    onChange={(agent) => update({ implementer: agent })}
                  />
                  <Selector
                    label="Implementer's questions"
                    labelTooltip="Decide itself: it settles what's unclear, lists its decisions in each step's summary (the implementation's becomes the pull request's description), and asks only when it can't go on without you. Permission prompts still come to you."
                    width={190}
                    options={QUESTION_OPTIONS}
                    value={spec.implementer_questions}
                    onChange={(value) => update({ implementer_questions: value as Questions })}
                  />
                </HStack>
              </StageSection>
              <StageSection
                stage="review"
                title="Review stages"
                tip="Stages run one at a time, each reviewing everything since the base branch. Reviewer fixes: it fixes what it finds. Implementer fixes: it reports findings, and the implementer fixes them. With the implementer as reviewer, its session is asked to review its own work and fix what it finds."
                end={
                  <Button
                    ref={addStageRef}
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
                }
              >
                {spec.stages.length === 0 && (
                  <Text type="supporting" color="secondary">
                    No reviews: the implementation goes straight to a pull request.
                  </Text>
                )}
                {spec.stages.map((stage, index) => (
                  <StageFields
                    key={index}
                    index={index}
                    stage={stage}
                    implementer={implementer}
                    models={models}
                    onChange={(change) => setStage(index, change)}
                    onRemove={() => {
                      update({ stages: spec.stages.filter((_, i) => i !== index) });
                      // Its remove button goes with it.
                      requestAnimationFrame(() => addStageRef.current?.focus());
                    }}
                  />
                ))}
                {hasReviewers && (
                  <Selector
                    label="Reviewers' questions"
                    labelTooltip="For the plan reviewer and every review stage. Don't ask me: reviewers whose findings another agent fixes put questions in their findings, for it to settle; the others decide themselves. The implementer reviewing its own work follows its own setting."
                    width={320}
                    options={[
                      { value: 'ask', label: 'Ask me' },
                      { value: 'decide', label: "Don't ask me" },
                    ]}
                    value={spec.reviewer_questions}
                    onChange={(value) => update({ reviewer_questions: value as Questions })}
                  />
                )}
              </StageSection>
              <StageSection
                stage="merge"
                title="Merge"
                tip="oodi opens a draft pull request after the implementation and marks it ready after the last review. Merging uses [tasks] merge-method, squash by default. Afterward oodi removes the worktree, its window, and the branch."
              >
                <Selector
                  label="Merging"
                  width={320}
                  options={[
                    { value: 'manual', label: 'I merge the pull request' },
                    { value: 'auto', label: 'Merge once checks pass' },
                  ]}
                  value={spec.merge}
                  onChange={(merge) => update({ merge: merge as MergeMode })}
                />
              </StageSection>
              {error && <Banner status="error" {...error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="between" wrap="wrap">
              <HStack gap={4} vAlign="center">
                <SaveProfileButton spec={spec} initialName={profileName} request={request} onSaved={setProfileName} />
                <SubmitHint label={keyLabel} />
              </HStack>
              <HStack gap={2} wrap="wrap">
                {draft && onDelete && (
                  <Button label="Delete" variant="ghost" isDisabled={!!submitting} onClick={onDelete} />
                )}
                <Button label="Cancel" variant="secondary" isDisabled={!!submitting} onClick={close} />
                {!promote && (
                  <Button
                    label={draft ? 'Save draft' : 'Save as draft'}
                    tooltip={
                      draft ? undefined : 'Saves the task without starting it, for you to review and start later.'
                    }
                    variant="secondary"
                    isDisabled={!canSubmit}
                    isLoading={submitting === 'draft'}
                    onClick={() => void submit('draft')}
                  />
                )}
                <Button
                  label={draft ? 'Start' : promote ? 'Make task' : 'Create task'}
                  variant="primary"
                  tooltip={parkedIn != null ? `E${parkedIn} is closed: reopen it first` : undefined}
                  isDisabled={!canSubmit || parkedIn != null}
                  isLoading={submitting === 'start'}
                  onClick={() => void submit('start')}
                />
              </HStack>
            </HStack>
          </LayoutFooter>
        }
      />
    </VStack>
  );
}
