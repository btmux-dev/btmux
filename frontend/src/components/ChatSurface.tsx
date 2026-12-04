import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  ChatComposer,
  ChatComposerDrawer,
  ChatComposerInput,
  ChatLayout,
  ChatMessage,
  ChatMessageBubble,
  ChatMessageList,
  ChatSystemMessage,
  ChatToolCalls,
  type ChatComposerInputHandle,
  type ChatComposerTrigger,
  type ChatToolCallItem,
} from '@astryxdesign/core/Chat';
import { Banner } from '@astryxdesign/core/Banner';
import { Button } from '@astryxdesign/core/Button';
import { Card } from '@astryxdesign/core/Card';
import { CodeBlock } from '@astryxdesign/core/CodeBlock';
import { Collapsible } from '@astryxdesign/core/Collapsible';
import { DropdownMenu } from '@astryxdesign/core/DropdownMenu';
import { Icon } from '@astryxdesign/core/Icon';
import { IconButton } from '@astryxdesign/core/IconButton';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Link } from '@astryxdesign/core/Link';
import { Markdown } from '@astryxdesign/core/Markdown';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Thumbnail } from '@astryxdesign/core/Thumbnail';
import { Token } from '@astryxdesign/core/Token';
import { CheckCircle2, Circle, CircleDot, Ellipsis, ImageIcon, SquareTerminal } from 'lucide-react';
import type { AgentCli, AgentModels, ChatImage, PaneChat } from '../generated/protocol';
import { chatConnection, type ChatConnectionState } from '../lib/chat/connection';
import { editDiff, editStats, MAX_ROWS, toolTarget, type ChatView, type Row } from '../lib/chat/model';
import { searchPaths } from '../lib/nativeEditor/quickOpen';
import { usePaneMotion } from '../lib/paneMotion';
import { paneRectStyle } from '../state/layout';
import { useStore } from '../state/store';
import { STARTUP_THEME } from '../state/startupTheme';
import type { ClientConfig, LayoutRect } from '../state/types';
import type { ClientMessage } from '../protocol/messages';
import { AGENTS } from './AgentIcon';

const MAX_IMAGES = 4;
/** Base64 grows by a third; the server takes 10 MiB. */
const MAX_IMAGE_BYTES = 7 * 1024 * 1024;
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];
const draftKey = (chat: string) => `btmux-chat-draft:${chat}`;

const models = new Map<AgentCli, Promise<AgentModels>>();
function agentModels(agent: AgentCli): Promise<AgentModels> {
  let list = models.get(agent);
  if (!list) {
    list = fetch(`/api/agent-models/${agent}`, { cache: 'no-store' })
      .then((r) => (r.ok ? (r.json() as Promise<AgentModels>) : Promise.reject(new Error(r.statusText))))
      .catch((error) => {
        models.delete(agent);
        return { models: [], default: null, error: String(error) };
      });
    models.set(agent, list);
  }
  return list;
}

function useChat(paneId: string): ChatConnectionState {
  const connection = chatConnection(paneId);
  const [state, setState] = useState(connection.state);
  const [, render] = useState(0);
  useEffect(() => {
    connection.onError = (message) => useStore.getState().showToast(message, 'error');
    // Views change in place: re-render on every emit.
    return connection.subscribe((next) => {
      setState(next);
      render((n) => n + 1);
    });
  }, [connection]);
  return state;
}

const formatCount = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 10_000 ? 0 : 1)}k` : String(n));

function agentName(agent: AgentCli): string {
  return agent === 'agy' ? 'Antigravity CLI' : (AGENTS.get(agent)?.name ?? agent);
}

/** An agent shown as a chat over its pane. */
export function ChatSurface({
  paneId,
  chat,
  root,
  rect,
  visible,
  focused,
  zoomed,
  config,
  send,
  onActivate,
}: {
  paneId: string;
  chat: PaneChat;
  /** Where `@` mentions search: the pane's worktree or directory. */
  root: string | null;
  rect: LayoutRect;
  visible: boolean;
  focused: boolean;
  zoomed: boolean;
  config: ClientConfig | null;
  send: (msg: ClientMessage) => void;
  onActivate: () => void;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  usePaneMotion(rootRef, rect);
  const { view, connected, loaded } = useChat(paneId);
  const connection = chatConnection(paneId);
  const theme = config?.theme ?? STARTUP_THEME;
  const modalOpen = useStore(
    (s) => !!s.overlay || s.settingsOpen || s.fileBrowserOpen || s.switcherOpen || s.windowGridOpen || s.agentGridOpen,
  );
  const inputRef = useRef<ChatComposerInputHandle>(null);

  useEffect(() => {
    if (!visible || !focused || modalOpen) return;
    const id = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => window.clearTimeout(id);
  }, [visible, focused, modalOpen, view?.live]);

  const openPath = (path: string, line: number | null) => {
    const absolute = path.startsWith('/') || !root ? path : `${root.replace(/\/$/, '')}/${path}`;
    send({ type: 'editor_view', pane_id: paneId, op: { kind: 'open', path: absolute, line } });
    useStore.getState().toggleChat(paneId, false);
  };

  const agent = view?.agent ?? chat.agent;
  const meta = AGENTS.get(agent);
  return (
    <div
      ref={rootRef}
      data-chat-pane={paneId}
      inert={!visible}
      aria-hidden={!visible}
      onMouseDown={() => {
        if (!focused) onActivate();
      }}
      // Esc in the message input stops a turn, unless it closes a menu there.
      // From the connection's state, so it holds whatever was rendered.
      onKeyDownCapture={(event) => {
        const target = event.target as HTMLElement;
        if (
          event.key !== 'Escape' ||
          !connection.state.view?.running ||
          !target.isContentEditable ||
          target.getAttribute('aria-expanded') === 'true'
        )
          return;
        event.preventDefault();
        event.stopPropagation();
        connection.send({ type: 'interrupt' });
      }}
      style={{
        position: 'absolute',
        ...paneRectStyle(rect),
        border: `1px solid ${zoomed ? theme.magenta : focused ? theme.blue : theme.selectionBackground}`,
        borderRadius: 'var(--radius-container)',
        zIndex: 31,
        display: 'flex',
        flexDirection: 'column',
        overflow: 'hidden',
        visibility: visible ? undefined : 'hidden',
        background: theme.background,
        color: theme.foreground,
      }}
    >
      <HStack gap={2} vAlign="center" className="shrink-0 px-2 py-1" data-chat-header>
        {meta && <Icon icon={meta.logo} size="sm" label={agentName(agent)} />}
        <Text weight="semibold" maxLines={1} className="@max-sm:hidden">
          {agentName(agent)}
        </Text>
        {view && <ModelMenu view={view} onPick={(model) => connection.send({ type: 'set_model', model })} />}
        {view && view.info.modes.length > 0 && (
          <DropdownMenu
            button={{ label: modeLabel(view), size: 'sm', variant: 'ghost', isDisabled: !view.live }}
            items={view.info.modes.map((mode) => ({
              label: mode.name,
              onClick: () => connection.send({ type: 'set_mode', mode: mode.id }),
            }))}
          />
        )}
        <StateToken view={view} connected={connected} />
        <HStack gap={1} vAlign="center" className="ml-auto min-w-0">
          {view && view.totals.input + view.totals.output > 0 && (
            <Text size="sm" color="secondary" hasTabularNumbers maxLines={1} className="@max-md:hidden" data-chat-usage>
              {formatCount(view.totals.input + view.totals.output)} tokens
              {view.totals.cost > 0 && ` · $${view.totals.cost.toFixed(2)}`}
            </Text>
          )}
          <IconButton
            label="Show the terminal"
            tooltip="Show the terminal"
            size="sm"
            variant="ghost"
            icon={<SquareTerminal />}
            onClick={() => useStore.getState().toggleChat(paneId, false)}
          />
          <DropdownMenu
            hasChevron={false}
            alignment="end"
            renderTrigger={(props) => (
              <IconButton
                label="Chat actions"
                tooltip="Chat actions"
                size="sm"
                variant="ghost"
                icon={<Ellipsis />}
                {...props}
              />
            )}
            items={[
              {
                label: 'Continue in the TUI',
                isDisabled: !view?.live || !view.sessionId,
                onClick: () => connection.send({ type: 'continue_in_tui' }),
              },
              {
                label: 'End the chat',
                isDisabled: !view?.live,
                onClick: () => connection.send({ type: 'stop' }),
              },
            ]}
          />
        </HStack>
      </HStack>
      {view?.plan && <PlanCard entries={view.plan} />}
      {loaded && view && !view.live && (
        <Banner
          status="info"
          container="section"
          title="The agent isn't running"
          description={view.sessionId ? 'Resume continues its session.' : undefined}
          endContent={
            view.sessionId ? (
              <Button label="Resume" size="sm" onClick={() => connection.send({ type: 'resume' })} />
            ) : undefined
          }
        />
      )}
      <Transcript
        paneId={paneId}
        view={view}
        loaded={loaded}
        openPath={openPath}
        composer={
          <Composer
            chatId={chat.id}
            view={view}
            root={root}
            inputRef={inputRef}
            onSend={(text, images) => connection.send({ type: 'prompt', text, images })}
            onStop={() => connection.send({ type: 'interrupt' })}
          />
        }
      />
    </div>
  );
}

function modeLabel(view: ChatView): string {
  const mode = view.info.modes.find((m) => m.id === view.info.mode);
  return mode?.name ?? view.info.mode ?? 'Mode';
}

function ModelMenu({ view, onPick }: { view: ChatView; onPick: (model: string) => void }) {
  const [list, setList] = useState<AgentModels | null>(null);
  return (
    <DropdownMenu
      button={{ label: view.info.model ?? 'Default model', size: 'sm', variant: 'ghost', isDisabled: !view.live }}
      onOpenChange={(open) => {
        if (open) void agentModels(view.agent).then(setList);
      }}
      items={
        list === null
          ? [{ label: 'Loading…', isDisabled: true }]
          : list.models.length === 0
            ? [{ label: list.error ? 'Models unavailable' : 'No models', isDisabled: true }]
            : list.models.map((model) => ({
                label: model.label,
                description: model.description ?? undefined,
                onClick: () => onPick(model.id),
              }))
      }
    />
  );
}

function StateToken({ view, connected }: { view: ChatView | null; connected: boolean }) {
  if (!connected) return <Token size="sm" color="gray" label="Reconnecting…" />;
  if (!view) return null;
  if (!view.live) return <Token size="sm" color="gray" label="Ended" />;
  if (view.pending.length) return <Token size="sm" color="yellow" label="Needs you" />;
  if (view.running) return <Token size="sm" color="blue" label="Working" />;
  const last = view.lastTurn?.reason;
  if (last === 'error' || last === 'limit') return <Token size="sm" color="red" label="Failed" />;
  return <Token size="sm" color="gray" label="Ready" />;
}

function PlanCard({ entries }: { entries: { content: string; status: string }[] }) {
  const done = entries.filter((e) => e.status === 'completed').length;
  return (
    <Collapsible
      className="shrink-0 px-3"
      data-chat-plan
      trigger={
        <Text size="sm" weight="semibold">
          Plan · {done}/{entries.length}
        </Text>
      }
    >
      <VStack gap={0.5} className="max-h-40 overflow-y-auto pb-1">
        {entries.map((entry, i) => (
          <HStack key={i} gap={1} vAlign="center">
            <Icon
              icon={entry.status === 'completed' ? CheckCircle2 : entry.status === 'in_progress' ? CircleDot : Circle}
              size="xsm"
              color={entry.status === 'completed' ? 'success' : entry.status === 'in_progress' ? 'accent' : 'secondary'}
            />
            <Text size="sm" color={entry.status === 'completed' ? 'secondary' : 'primary'}>
              {entry.content}
            </Text>
          </HStack>
        ))}
      </VStack>
    </Collapsible>
  );
}

/** Rows, with runs of tool calls as one group. */
type Block = { key: string; rows: Row[] };
function blocks(rows: Row[]): Block[] {
  const out: Block[] = [];
  for (const row of rows) {
    const last = out[out.length - 1];
    if (row.kind === 'tool' && last?.rows[0].kind === 'tool') last.rows.push(row);
    else out.push({ key: row.key, rows: [row] });
  }
  return out;
}

function Transcript({
  paneId,
  view,
  loaded,
  openPath,
  composer,
}: {
  paneId: string;
  view: ChatView | null;
  loaded: boolean;
  openPath: (path: string, line: number | null) => void;
  composer: ReactNode;
}) {
  const connection = chatConnection(paneId);
  const grouped = useMemo(() => (view ? blocks(view.rows) : []), [view, view?.version]);
  return (
    <ChatLayout density="compact" composer={composer}>
      <ChatMessageList
        density="compact"
        isStreaming={!!view?.running}
        emptyState={
          <Text color="secondary" className="p-4">
            {loaded ? 'Send a message to start.' : 'Loading…'}
          </Text>
        }
      >
        {view && view.hidden > 0 && (
          <ChatSystemMessage variant="divider">
            {view.hidden} earlier {view.hidden === 1 ? 'entry' : 'entries'} not shown (at most {MAX_ROWS})
          </ChatSystemMessage>
        )}
        {grouped.map((block) =>
          block.rows[0].kind === 'tool' ? (
            <ToolGroup key={block.key} rows={block.rows} openPath={openPath} />
          ) : (
            <RowView
              key={block.key}
              row={block.rows[0]}
              rev={block.rows[0].rev}
              live={!!view?.live}
              answer={(requestId, answer) => connection.send({ type: 'answer', request_id: requestId, ...answer })}
            />
          ),
        )}
      </ChatMessageList>
    </ChatLayout>
  );
}

type AnswerFields = { option_id: string | null; text: string | null; answers: Record<string, string> };

const RowView = memo(function RowView({
  row,
  live,
  answer,
}: {
  row: Row;
  rev: number;
  live: boolean;
  answer: (requestId: string, answer: AnswerFields) => void;
}) {
  switch (row.kind) {
    case 'user':
      return (
        <ChatMessage sender="user" data-chat-row="user">
          <ChatMessageBubble
            metadata={
              row.queued || row.images ? (
                <Text size="sm" color="secondary">
                  {[row.queued && 'Sent during a turn', row.images && `${row.images} image${row.images > 1 ? 's' : ''}`]
                    .filter(Boolean)
                    .join(' · ')}
                </Text>
              ) : undefined
            }
          >
            <Text className="whitespace-pre-wrap [overflow-wrap:anywhere]">{row.text}</Text>
          </ChatMessageBubble>
        </ChatMessage>
      );
    case 'assistant':
      return (
        <ChatMessage sender="assistant" data-chat-row="assistant">
          <ChatMessageBubble variant="ghost">
            <ChatMarkdown text={row.text} streaming={row.streaming} />
          </ChatMessageBubble>
        </ChatMessage>
      );
    case 'thinking':
      return (
        <ChatMessage sender="assistant" data-chat-row="thinking">
          <Collapsible
            defaultIsOpen={false}
            chevronPosition="start"
            trigger={
              <Text size="sm" color="secondary">
                {row.streaming ? 'Thinking…' : 'Thought'}
              </Text>
            }
          >
            <Text size="sm" color="secondary" className="whitespace-pre-wrap">
              {row.text}
            </Text>
          </Collapsible>
        </ChatMessage>
      );
    case 'permission':
      return <PermissionCard row={row} live={live} answer={answer} />;
    case 'question':
      return <QuestionCard row={row} live={live} answer={answer} />;
    case 'turn':
      if (row.reason === 'done') return null;
      return (
        <ChatSystemMessage data-chat-row="turn">
          {row.reason === 'interrupted'
            ? 'Interrupted'
            : row.reason === 'limit'
              ? `Stopped at a limit${row.message ? `: ${row.message}` : ''}`
              : `The turn failed${row.message ? `: ${row.message}` : ''}`}
        </ChatSystemMessage>
      );
    case 'error':
      return <ChatSystemMessage data-chat-row="error">{row.message}</ChatSystemMessage>;
    default:
      return null;
  }
});

/** Markdown without raw HTML or remote images; links open in a new tab. */
function ChatMarkdown({ text, streaming }: { text: string; streaming: boolean }) {
  return (
    <Markdown
      density="compact"
      contentWidth="100%"
      isStreaming={streaming}
      autolink="gfm"
      components={{
        image: ({ src, alt }) => (
          <Link href={src} target="_blank" rel="noopener noreferrer">
            <HStack gap={0.5} vAlign="center" className="inline-flex">
              <Icon icon={ImageIcon} size="xsm" />
              {alt || 'Image'}
            </HStack>
          </Link>
        ),
      }}
    >
      {text}
    </Markdown>
  );
}

function ToolGroup({ rows, openPath }: { rows: Row[]; openPath: (path: string, line: number | null) => void }) {
  const calls: ChatToolCallItem[] = rows.flatMap((row) => {
    if (row.kind !== 'tool') return [];
    const stats = editStats(row.edits);
    const target = row.edits.length || row.locations.length ? undefined : toolTarget(row);
    return [
      {
        key: row.id,
        name: row.title,
        target: target === row.title ? undefined : target,
        status: row.status === 'completed' ? 'complete' : row.status === 'failed' ? 'error' : row.status,
        additions: stats.additions || undefined,
        deletions: stats.deletions || undefined,
        errorMessage: row.status === 'failed' ? (row.output ?? undefined) : undefined,
        stats: (row.locations.length > 0 || row.edits.length > 0) && (
          <HStack gap={1} className="inline-flex">
            {[...new Set([...row.edits.map((e) => e.path), ...row.locations.map((l) => l.path)])]
              .slice(0, 3)
              .map((path) => {
                const line = row.locations.find((l) => l.path === path)?.line ?? null;
                return (
                  <Link
                    key={path}
                    href="#"
                    data-chat-path={path}
                    onClick={(event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      openPath(path, line);
                    }}
                  >
                    {path.slice(path.lastIndexOf('/') + 1)}
                    {line ? `:${line}` : ''}
                  </Link>
                );
              })}
          </HStack>
        ),
        resultDetail: <ToolDetail row={row} />,
      },
    ];
  });
  return (
    <ChatMessage sender="assistant" data-chat-row="tools">
      <ChatToolCalls calls={calls} />
    </ChatMessage>
  );
}

function ToolDetail({ row }: { row: Extract<Row, { kind: 'tool' }> }) {
  if (row.edits.length)
    return (
      <VStack gap={1}>
        {row.edits.map((edit, i) => (
          <CodeBlock
            key={i}
            title={edit.path}
            code={editDiff(edit)}
            isDiff
            size="sm"
            width="100%"
            maxHeight={320}
            hasLanguageLabel={false}
          />
        ))}
      </VStack>
    );
  const input = toolTarget(row);
  const output = row.output?.trim();
  if (!output && !input) return null;
  return (
    <VStack gap={1}>
      {input && <CodeBlock code={input} size="sm" width="100%" isWrapped hasCopyButton={false} />}
      {output && <CodeBlock code={output} size="sm" width="100%" maxHeight={320} />}
    </VStack>
  );
}

function PermissionCard({
  row,
  live,
  answer,
}: {
  row: Extract<Row, { kind: 'permission' }>;
  live: boolean;
  answer: (requestId: string, answer: AnswerFields) => void;
}) {
  if (row.done)
    return (
      <ChatSystemMessage data-chat-row="permission-done">
        {row.title}
        {row.outcome ? ` · ${row.outcome}` : ''}
      </ChatSystemMessage>
    );
  return (
    <ChatMessage sender="assistant" data-chat-row="permission">
      <Card padding={3} variant="yellow" data-chat-request={row.requestId}>
        <VStack gap={2}>
          <Text weight="semibold">{row.title}</Text>
          {row.detail && (
            <Text size="sm" color="secondary" className="whitespace-pre-wrap">
              {row.detail}
            </Text>
          )}
          <HStack gap={1} wrap="wrap">
            {row.options.map((option, i) => (
              <Button
                key={option.id}
                size="sm"
                label={option.label}
                variant={i === 0 ? 'primary' : option.kind.startsWith('reject') ? 'secondary' : 'secondary'}
                isDisabled={!live}
                onClick={() => answer(row.requestId, { option_id: option.id, text: null, answers: {} })}
              />
            ))}
          </HStack>
        </VStack>
      </Card>
    </ChatMessage>
  );
}

function QuestionCard({
  row,
  live,
  answer,
}: {
  row: Extract<Row, { kind: 'question' }>;
  live: boolean;
  answer: (requestId: string, answer: AnswerFields) => void;
}) {
  const [picked, setPicked] = useState<Record<string, string>>({});
  if (row.done)
    return (
      <ChatSystemMessage data-chat-row="question-done">
        {row.questions.map((q) => q.question).join(' ')}
        {row.outcome ? ` · ${row.outcome}` : ''}
      </ChatSystemMessage>
    );
  const single = row.questions.length === 1 ? row.questions[0] : null;
  const submit = (answers: Record<string, string>) => answer(row.requestId, { option_id: null, text: null, answers });
  return (
    <ChatMessage sender="assistant" data-chat-row="question">
      <Card padding={3} variant="blue" data-chat-request={row.requestId}>
        <VStack gap={3}>
          {row.questions.map((question) => (
            <VStack key={question.id} gap={1}>
              {question.header && (
                <Text size="sm" color="secondary">
                  {question.header}
                </Text>
              )}
              <Text weight="semibold">{question.question}</Text>
              <HStack gap={1} wrap="wrap">
                {question.options.map((option) => (
                  <Button
                    key={option.label}
                    size="sm"
                    label={option.label}
                    tooltip={option.description ?? undefined}
                    variant={picked[question.id] === option.label ? 'primary' : 'secondary'}
                    isDisabled={!live}
                    onClick={() => {
                      const next = { ...picked, [question.id]: option.label };
                      // One question: a choice is the answer.
                      if (single) submit(next);
                      else setPicked(next);
                    }}
                  />
                ))}
              </HStack>
              <TextInput
                label="Other answer"
                isLabelHidden
                placeholder="Other…"
                size="sm"
                isDisabled={!live}
                value={question.options.some((o) => o.label === picked[question.id]) ? '' : (picked[question.id] ?? '')}
                onChange={(value) => setPicked({ ...picked, [question.id]: value })}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && single && picked[question.id]?.trim()) submit(picked);
                }}
              />
            </VStack>
          ))}
          {!single && (
            <Button
              size="sm"
              label="Answer"
              variant="primary"
              isDisabled={!live || row.questions.some((q) => !picked[q.id]?.trim())}
              onClick={() => submit(picked)}
            />
          )}
        </VStack>
      </Card>
    </ChatMessage>
  );
}

interface Attached extends ChatImage {
  url: string;
  name: string;
}

function readImage(file: File): Promise<Attached> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      resolve({ mime: file.type, data: url.slice(url.indexOf(',') + 1), url, name: file.name || 'Pasted image' });
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

function Composer({
  chatId,
  view,
  root,
  inputRef,
  onSend,
  onStop,
}: {
  chatId: string;
  view: ChatView | null;
  root: string | null;
  inputRef: React.RefObject<ChatComposerInputHandle | null>;
  onSend: (text: string, images: ChatImage[]) => boolean;
  onStop: () => void;
}) {
  const [draft, setDraft] = useState(() => localStorage.getItem(draftKey(chatId)) ?? '');
  const [images, setImages] = useState<Attached[]>([]);
  useEffect(() => {
    const id = window.setTimeout(() => {
      if (draft) localStorage.setItem(draftKey(chatId), draft);
      else localStorage.removeItem(draftKey(chatId));
    }, 300);
    return () => window.clearTimeout(id);
  }, [chatId, draft]);

  const live = !!view?.live;
  const running = !!view?.running;
  const commands = view?.info.commands ?? [];
  const triggers = useMemo<ChatComposerTrigger[]>(
    () => [
      {
        character: '/',
        menuLabel: 'Commands',
        searchSource: {
          search: (query: string) =>
            commands
              .filter((c) => c.name.toLowerCase().includes(query.toLowerCase()))
              .slice(0, 50)
              .map((c) => ({ id: c.name, label: `/${c.name}`, auxiliaryData: c.description })),
          bootstrap: () => commands.slice(0, 50).map((c) => ({ id: c.name, label: `/${c.name}` })),
        },
        onSelect: (item) => `/${item.id} `,
      },
      ...(root
        ? [
            {
              character: '@',
              menuLabel: 'Files',
              searchSource: {
                search: async (query: string) =>
                  query
                    ? (await searchPaths(root, query).catch(() => [])).slice(0, 30).map((p) => ({
                        id: p.relative,
                        label: p.relative,
                      }))
                    : [],
                bootstrap: () => [],
              },
              onSelect: (item: { id: string }) => `@${item.id} `,
            } satisfies ChatComposerTrigger,
          ]
        : []),
    ],
    [commands, root],
  );

  const addFiles = async (files: File[]) => {
    const toast = useStore.getState().showToast;
    const accepted = files.filter((file) => IMAGE_TYPES.includes(file.type));
    if (accepted.length < files.length) toast('Only PNG, JPEG, GIF, and WebP images can be attached', 'info');
    const room = MAX_IMAGES - images.length;
    if (accepted.length > room) toast(`At most ${MAX_IMAGES} images per message`, 'info');
    const small = accepted.slice(0, Math.max(0, room)).filter((file) => {
      if (file.size <= MAX_IMAGE_BYTES) return true;
      toast(`${file.name || 'The image'} is over 7 MiB`, 'error');
      return false;
    });
    const read = await Promise.all(small.map(readImage));
    setImages((prev) => [...prev, ...read].slice(0, MAX_IMAGES));
  };

  const submit = (value: string) => {
    const text = value.trim();
    if (!text && !images.length) return;
    if (
      !onSend(
        text,
        images.map(({ mime, data }) => ({ mime, data })),
      )
    ) {
      useStore.getState().showToast('The chat is reconnecting; try again', 'error');
      return;
    }
    setDraft('');
    setImages([]);
  };

  const placeholder = !live
    ? 'The agent isn’t running'
    : running
      ? view?.agent === 'codex'
        ? 'Steer the turn…'
        : 'Queue a message…'
      : `Message ${agentName(view?.agent ?? 'claude')}…`;
  return (
    <ChatComposer
      density="compact"
      value={draft}
      onChange={setDraft}
      onSubmit={submit}
      onStop={onStop}
      isStopShown={running && !draft.trim() && !images.length}
      isDisabled={!live}
      drawer={
        images.length > 0 ? (
          <ChatComposerDrawer label="Images">
            <HStack gap={1}>
              {images.map((image, i) => (
                <Thumbnail
                  key={i}
                  src={image.url}
                  label={image.name}
                  alt={image.name}
                  onRemove={() => setImages((prev) => prev.filter((_, j) => j !== i))}
                />
              ))}
            </HStack>
          </ChatComposerDrawer>
        ) : undefined
      }
      input={
        <ChatComposerInput
          handleRef={inputRef}
          value={draft}
          onChange={setDraft}
          onSubmit={submit}
          placeholder={placeholder}
          label="Message"
          maxRows={10}
          triggers={triggers}
          pasteAsToken={false}
          isDisabled={!live}
          onFiles={(files) => void addFiles(files)}
        />
      }
    />
  );
}
