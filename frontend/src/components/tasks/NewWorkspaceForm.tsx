import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Selector } from '@astryxdesign/core/Selector';
import { Button } from '@astryxdesign/core/Button';
import { Banner } from '@astryxdesign/core/Banner';
import type { AgentSpec, NewWorkspace, Workspace, WorkspaceInterface } from '../../generated/protocol';
import { useStore } from '../../state/store';
import { AGENT_CLIS, defaultAgent } from '../../lib/tasks';
import { AgentFields, RepoField, useAgentModels } from './NewTaskDialog';
import { SubmitHint, submitKey, type NewFormProps } from './newForm';

interface Props extends NewFormProps {
  /** The repository to start from, such as the active pane's. */
  repo: string;
  /** Called with the new workspace's number; the dialog closes. */
  onCreated: (id: number) => void;
}

type Start = 'new' | 'branch' | 'ref';

// The last agent and interface, per browser.
const DEFAULTS_KEY = 'oodi-workspace-defaults';

interface Defaults {
  repo: string;
  agent: AgentSpec | null;
  interface: WorkspaceInterface | null;
}

function loadDefaults(): Defaults {
  try {
    const saved = JSON.parse(localStorage.getItem(DEFAULTS_KEY) ?? 'null') as Partial<Defaults> | null;
    const agent = saved?.agent;
    return {
      repo: typeof saved?.repo === 'string' ? saved.repo : '',
      agent: agent && AGENT_CLIS.some((c) => c.value === agent.cli) ? agent : null,
      interface: ['chat', 'terminal', 'none'].includes(saved?.interface ?? '') ? saved!.interface! : null,
    };
  } catch {
    return { repo: '', agent: null, interface: null };
  }
}

const INTERFACES: { value: WorkspaceInterface; label: string }[] = [
  { value: 'chat', label: 'An agent in a chat' },
  { value: 'terminal', label: 'An agent in a terminal' },
  { value: 'none', label: 'No agent' },
];

/** A standalone workspace: a worktree and window for work outside tasks, with an optional first agent. */
export function NewWorkspaceForm({ isOpen, isActive, repo: initialRepo, onClose, onBusyChange, onCreated }: Props) {
  const config = useStore((s) => s.config);
  const [repo, setRepo] = useState('');
  const [prompt, setPrompt] = useState('');
  const [title, setTitle] = useState('');
  const [start, setStart] = useState<Start>('new');
  const [base, setBase] = useState('');
  const [branch, setBranch] = useState('');
  const [ref, setRef] = useState('');
  const [agent, setAgent] = useState<AgentSpec>(() => defaultAgent());
  const [iface, setIface] = useState<WorkspaceInterface>('chat');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const promptRef = useRef<HTMLDivElement>(null);
  const repoRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLDivElement>(null);
  const models = useAgentModels(isOpen && isActive && iface !== 'none', [agent.cli]);

  const wasOpen = useRef(false);
  // Before paint, so the dialog never shows the last form's values.
  useLayoutEffect(() => {
    if (isOpen && !wasOpen.current) {
      const saved = loadDefaults();
      const startRepo = initialRepo || saved.repo;
      const startIface = saved.interface ?? config?.workspace_interface ?? 'chat';
      setRepo(startRepo);
      setPrompt('');
      setTitle('');
      setStart('new');
      setBase('');
      setBranch('');
      setRef('');
      setAgent(saved.agent ?? defaultAgent(config?.chat_default_agent ?? 'claude'));
      setIface(startIface);
      setError(null);
      // The first field left to fill: the repository, else the prompt, else the title.
      if (isActive)
        requestAnimationFrame(() => {
          const field = !startRepo
            ? repoRef.current?.querySelector('input')
            : startIface !== 'none'
              ? promptRef.current?.querySelector('textarea')
              : titleRef.current?.querySelector('input');
          field?.focus();
        });
    }
    wasOpen.current = isOpen;
  }, [isOpen, isActive, initialRepo, config?.chat_default_agent, config?.workspace_interface]);
  useEffect(() => onBusyChange?.(submitting), [submitting, onBusyChange]);

  const missing = !repo.trim() || (start === 'branch' && !branch.trim()) || (start === 'ref' && !ref.trim());
  const canSubmit = !submitting && !missing;
  const close = () => {
    if (!submitting) onClose();
  };

  const submit = async () => {
    if (!canSubmit) return;
    const workspace: NewWorkspace = {
      repo: repo.trim(),
      ...(title.trim() && { title: title.trim() }),
      ...(prompt.trim() && iface !== 'none' && { prompt }),
      ...(start !== 'ref' && base.trim() && { base: base.trim() }),
      ...(start === 'branch' && { branch: branch.trim() }),
      ...(start === 'ref' && { ref: ref.trim() }),
      interface: iface,
      ...(iface !== 'none' && {
        agent: agent.cli,
        ...(agent.model && { model: agent.model }),
        ...(agent.effort && { effort: agent.effort }),
      }),
    };
    setSubmitting(true);
    setError(null);
    try {
      const response = await fetch('/api/workspaces', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(workspace),
      });
      if (!response.ok) {
        setError((await response.text()) || response.statusText);
        return;
      }
      const created = (await response.json()) as Workspace;
      try {
        localStorage.setItem(DEFAULTS_KEY, JSON.stringify({ repo: workspace.repo, agent, interface: iface }));
      } catch {}
      useStore.getState().showToast(`Workspace W${created.id} setting up: ${created.title}`, 'success');
      onCreated(created.id);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <VStack className="h-full min-h-0" onKeyDownCapture={submitKey(submit)}>
      <Layout
        content={
          <LayoutContent padding={4}>
            <VStack gap={4}>
              <VStack ref={repoRef}>
                <RepoField value={repo} onChange={setRepo} />
              </VStack>
              <HStack gap={2} vAlign="end" wrap="wrap">
                <Selector
                  label="Check out"
                  width={220}
                  options={[
                    { value: 'new', label: 'A new branch' },
                    { value: 'branch', label: 'A branch by name' },
                    { value: 'ref', label: 'A ref, detached' },
                  ]}
                  value={start}
                  onChange={(value) => setStart(value as Start)}
                />
                {start === 'branch' && (
                  <TextInput
                    label="Branch"
                    isRequired
                    labelTooltip="A branch to work on: a local one, which cleanup never deletes; else the remote's, through a local branch tracking it that oodi makes and cleanup deletes, keeping the remote's; else a new branch of that name."
                    value={branch}
                    onChange={setBranch}
                    width={240}
                    controlClassName="btm-mono"
                  />
                )}
                {start === 'ref' && (
                  <TextInput
                    label="Ref"
                    isRequired
                    labelTooltip="A tag, branch, or commit to check out with no branch, such as to try a release."
                    value={ref}
                    onChange={setRef}
                    placeholder="v1.2.0"
                    width={240}
                    controlClassName="btm-mono"
                  />
                )}
                {start !== 'ref' && (
                  <TextInput
                    label="Base branch"
                    isOptional
                    labelTooltip={
                      start === 'new'
                        ? 'Where the new ws-N branch starts. Empty: the remote’s default branch.'
                        : 'Where a new branch of that name starts. Empty: the remote’s default branch.'
                    }
                    value={base}
                    onChange={setBase}
                    placeholder="The remote's default branch"
                    width={240}
                    controlClassName="btm-mono"
                  />
                )}
              </HStack>
              <HStack gap={2} vAlign="end" wrap="wrap">
                <Selector
                  label="Start"
                  labelTooltip="An agent starts in the workspace's window once it's set up, as a chat or in a terminal. The default is [workspaces] interface, else [tasks] interface."
                  width={220}
                  options={INTERFACES}
                  value={iface}
                  onChange={(value) => setIface(value as WorkspaceInterface)}
                />
                {iface !== 'none' && (
                  <AgentFields label="First" agent={agent} models={models[agent.cli]} onChange={setAgent} />
                )}
              </HStack>
              {iface !== 'none' && (
                <VStack ref={promptRef}>
                  <TextArea
                    label="Prompt"
                    isOptional
                    labelTooltip="The agent's first prompt, sent as written. Without one, the agent waits for you."
                    value={prompt}
                    onChange={setPrompt}
                    rows={6}
                  />
                </VStack>
              )}
              <VStack ref={titleRef}>
                <TextInput
                  label="Title"
                  isOptional
                  labelTooltip="How the Workspaces page lists it. Empty: the prompt's first line, else the branch."
                  value={title}
                  onChange={setTitle}
                  placeholder={prompt.trim().split('\n', 1)[0] || branch.trim() || ref.trim() || 'ws-N'}
                />
              </VStack>
              {error && <Banner status="error" title="Can't create the workspace" description={error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end" vAlign="center">
              <SubmitHint label="create workspace" />
              <HStack gap={2} className="ml-auto">
                <Button label="Cancel" variant="secondary" isDisabled={submitting} onClick={close} />
                <Button
                  label="Create workspace"
                  variant="primary"
                  isDisabled={!canSubmit}
                  isLoading={submitting}
                  onClick={() => void submit()}
                />
              </HStack>
            </HStack>
          </LayoutFooter>
        }
      />
    </VStack>
  );
}
