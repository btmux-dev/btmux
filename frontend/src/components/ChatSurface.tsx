import { memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  ChatComposer,
  ChatComposerDrawer,
  ChatComposerInput,
  ChatDictationButton,
  ChatLayout,
  ChatMessage,
  ChatMessageBubble,
  ChatMessageList,
  ChatSendButton,
  ChatSystemMessage,
  ChatToolCalls,
  type ChatComposerInputHandle,
  type ChatComposerTrigger,
  type ChatComposerTriggerItem,
  type ChatToolCallItem,
  useChatDictation,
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
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { Kbd } from '@astryxdesign/core/Kbd';
import { Link } from '@astryxdesign/core/Link';
import { Markdown, type MarkdownComponents } from '@astryxdesign/core/Markdown';
import { Text } from '@astryxdesign/core/Text';
import { TextInput } from '@astryxdesign/core/TextInput';
import { TextArea } from '@astryxdesign/core/TextArea';
import { Thumbnail } from '@astryxdesign/core/Thumbnail';
import { Token } from '@astryxdesign/core/Token';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import { ToggleButton } from '@astryxdesign/core/ToggleButton';
import { Check, CheckCircle2, Circle, CircleDot, Ellipsis, ImageIcon, Sigma, SquareTerminal } from 'lucide-react';
import type { AgentCli, AgentModels, ChatImage, Delivery, PaneChat } from '../generated/protocol';
import { IS_MAC } from '../lib/nvimKeys';
import { chatConnection, type ChatConnectionState } from '../lib/chat/connection';
import { ChatContext } from './ChatContext';
import { ChatScrollButton } from './ChatScrollButton';
import { shortCount } from '../lib/chat/context';
import { loadedRenderTex, loadRenderTex, type RenderTex } from '../lib/katexLoad';
import {
  backgroundSummary,
  editDiff,
  editStats,
  MAX_ROWS,
  toolTarget,
  type ChatView,
  type Row,
} from '../lib/chat/model';
import { searchPaths } from '../lib/nativeEditor/quickOpen';
import { usePaneMotion } from '../lib/paneMotion';
import { PHONE_QUERY, TOUCH_QUERY } from '../lib/touch';
import { paneRectStyle } from '../state/layout';
import { taskAgentPane } from '../lib/tasks';
import { recentWindowsCover, useStore } from '../state/store';
import { STARTUP_THEME } from '../state/startupTheme';
import type { ClientConfig, LayoutRect } from '../state/types';
import type { ClientMessage } from '../protocol/messages';
import { AGENTS } from './AgentIcon';

const MAX_IMAGES = 4;
const MAX_PROMPT_BYTES = 256 * 1024;
/** Base64 grows by a third; the server takes 10 MiB. */
const MAX_IMAGE_BYTES = 7 * 1024 * 1024;
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];
/** Sends a message now, stopping the running turn. */
const SEND_NOW_KEY = IS_MAC ? 'Cmd+Enter' : 'Ctrl+Enter';
const draftKey = (chat: string) => `oodi-chat-draft:${chat}`;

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
  onOpenFile,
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
  /** After a file link opened its file in the pane's editor, which the chat no longer covers. */
  onOpenFile?: () => void;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  usePaneMotion(rootRef, rect);
  const { view, connected, loaded } = useChat(paneId);
  const canSend = connected && !!view?.live;
  const taskAgent = useStore((s) => taskAgentPane(s.tasks, paneId));
  const connection = chatConnection(paneId);
  const theme = config?.theme ?? STARTUP_THEME;
  const modalOpen = useStore(
    (s) => !!s.overlay || s.settingsOpen || s.fileBrowserOpen || s.switcherOpen || recentWindowsCover(s),
  );
  const inputRef = useRef<ChatComposerInputHandle>(null);
  const mobileInput = useRef<HTMLTextAreaElement>(null);
  const phone = useMediaQuery(PHONE_QUERY);
  const math = useStore((s) => s.chatMath.has(paneId));
  useMathLoad(paneId, math);

  useEffect(() => {
    if (!visible || !focused || modalOpen) return;
    const id = window.setTimeout(() => (phone ? mobileInput.current : inputRef.current)?.focus(), 0);
    return () => window.clearTimeout(id);
  }, [visible, focused, modalOpen, view?.live, phone]);

  const openPath = (path: string, line: number | null) => {
    const absolute = path.startsWith('/') || !root ? path : `${root.replace(/\/$/, '')}/${path}`;
    send({ type: 'editor_view', pane_id: paneId, op: { kind: 'open', path: absolute, line } });
    useStore.getState().toggleChat(paneId, false);
    onOpenFile?.();
  };

  const { effort, efforts } = useEfforts(view);
  const pickEffort = (value: string) => connection.send({ type: 'set_effort', effort: value });
  const agent = view?.agent ?? chat.agent;
  const meta = AGENTS.get(agent);
  return (
    <div
      ref={rootRef}
      data-chat-pane={paneId}
      // The container the header's @max-* classes measure.
      className="@container"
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
          !connection.state.view?.live ||
          !connection.state.view.running ||
          (!target.isContentEditable && target !== mobileInput.current) ||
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
        // The dock's fade (index.css).
        ['--btm-chat-background' as string]: theme.background,
      }}
    >
      <HStack gap={2} vAlign="start" className="shrink-0 px-2 py-1" data-chat-header>
        {/* Wraps rather than truncating; the actions stay top right. */}
        <HStack gap={2} vAlign="center" wrap="wrap" className="min-w-0 flex-1 gap-y-1 [&>*]:max-w-full [&>*]:shrink-0">
          {meta && <Icon icon={meta.logo} size="sm" label={agentName(agent)} />}
          <Text weight="semibold" maxLines={1} className="@max-sm:hidden">
            {agentName(agent)}
          </Text>
          {view && (
            <ModelMenu
              view={view}
              canSend={canSend}
              onPick={(model) => connection.send({ type: 'set_model', model })}
            />
          )}
          {(efforts.length > 0 || effort) && (
            <DropdownMenu
              button={{
                label: effortLabel(effort),
                size: 'sm',
                variant: 'ghost',
                isDisabled: !canSend || !efforts.length,
              }}
              items={effortItems(effort, efforts, pickEffort)}
            />
          )}
          {view && view.info.modes.length > 0 && (
            <DropdownMenu
              button={{ label: modeLabel(view), size: 'sm', variant: 'ghost', isDisabled: !canSend }}
              items={view.info.modes.map((mode) => ({
                label: mode.name,
                onClick: () => connection.send({ type: 'set_mode', mode: mode.id }),
              }))}
            />
          )}
          <StateToken view={view} connected={connected} />
          {/* Apart from each other, as each has its own " · ". */}
          {view && (view.context || view.totals.input + view.totals.output > 0) && (
            <HStack gap={3} vAlign="center" wrap="wrap" className="ml-auto mr-1 gap-y-1 @max-sm:hidden">
              {view.context && <ChatContext context={view.context} />}
              {view.totals.input + view.totals.output > 0 && (
                <Text size="sm" color="secondary" hasTabularNumbers maxLines={1} data-chat-usage>
                  {shortCount(view.totals.input + view.totals.output)} tokens
                  {view.totals.cost > 0 && ` · $${view.totals.cost.toFixed(2)}`}
                </Text>
              )}
            </HStack>
          )}
        </HStack>
        <HStack gap={1} vAlign="center" className="shrink-0">
          <ToggleButton
            label="Render LaTeX"
            tooltip="Render LaTeX"
            size="sm"
            icon={<Sigma />}
            isIconOnly
            isPressed={math}
            onPressedChange={(on) => useStore.getState().setChatMath(paneId, on)}
          />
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
                label: taskAgent ? 'Continue in the TUI (after its task)' : 'Continue in the TUI',
                isDisabled: !canSend || !view?.sessionId || taskAgent,
                onClick: () => connection.send({ type: 'continue_in_tui' }),
              },
              {
                label: 'End the chat',
                isDisabled: !canSend,
                onClick: () => connection.send({ type: 'stop' }),
              },
              {
                label: 'End the chat and close the pane',
                isDisabled: !connected,
                onClick: () => connection.send({ type: 'close' }),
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
              <Button
                label="Resume"
                size="sm"
                isDisabled={!connected}
                onClick={() => connection.send({ type: 'resume' })}
              />
            ) : undefined
          }
        />
      )}
      <Transcript
        paneId={paneId}
        view={view}
        loaded={loaded}
        canSend={canSend}
        math={math}
        openPath={openPath}
        composer={
          <Composer
            key={chat.id}
            chatId={chat.id}
            view={view}
            connected={connected}
            visible={visible && focused && !modalOpen}
            phone={phone}
            mobileInput={mobileInput}
            root={root}
            inputRef={inputRef}
            suggestion={config?.chat_prompt_suggestions === false ? null : (view?.suggestion ?? null)}
            onSend={(text, images, delivery) => connection.send({ type: 'prompt', text, images, delivery })}
            onStop={() => connection.send({ type: 'interrupt' })}
            taskAgent={taskAgent}
            onClose={(onError) => connection.closePane(onError)}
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

function ModelMenu({ view, canSend, onPick }: { view: ChatView; canSend: boolean; onPick: (model: string) => void }) {
  const [list, setList] = useState<AgentModels | null>(null);
  return (
    <DropdownMenu
      button={{ label: view.info.model ?? 'Default model', size: 'sm', variant: 'ghost', isDisabled: !canSend }}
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

/**
 * The chat's effort and the efforts its model takes: the agent's word, else
 * its model list's entry for the model (the default's only for no model).
 */
function useEfforts(view: ChatView | null): { effort: string | null; efforts: string[] } {
  const [list, setList] = useState<AgentModels | null>(null);
  const agent = view?.agent;
  const known = !!view?.info.efforts;
  useEffect(() => {
    if (!agent || known) return;
    let live = true;
    void agentModels(agent).then((models) => live && setList(models));
    return () => {
      live = false;
    };
  }, [agent, known]);
  if (!view) return { effort: null, efforts: [] };
  const model = view.info.model;
  const listed = model
    ? (list?.models.find((m) => m.id === model) ?? (list?.default?.id === model ? list.default : undefined))
    : list?.default;
  return { effort: view.info.effort, efforts: view.info.efforts ?? listed?.efforts ?? [] };
}

const effortLabel = (effort: string | null) => (effort ? `${effort} effort` : 'Default effort');

function effortItems(effort: string | null, efforts: string[], onPick: (effort: string) => void) {
  return efforts.map((value) => ({
    label: value,
    endContent: value === effort ? <Icon icon={Check} size="sm" /> : undefined,
    onClick: () => onPick(value),
  }));
}

function StateToken({ view, connected }: { view: ChatView | null; connected: boolean }) {
  if (!connected) return <Token size="sm" color="gray" label="Reconnecting…" />;
  if (!view) return null;
  if (!view.live) return <Token size="sm" color="gray" label="Ended" />;
  if (view.pending.length) return <Token size="sm" color="yellow" label="Needs you" />;
  if (view.running) return <Token size="sm" color="blue" label="Working" />;
  const background = backgroundSummary(view.background);
  if (background) {
    const tasks = view.background.map((task) => task.description).filter(Boolean);
    const token = <Token size="sm" color="blue" label={`Waiting on ${background}`} data-chat-waiting />;
    return tasks.length ? <Tooltip content={tasks.join(' · ')}>{token}</Tooltip> : token;
  }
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
  canSend,
  math,
  openPath,
  composer,
}: {
  paneId: string;
  view: ChatView | null;
  loaded: boolean;
  canSend: boolean;
  math: boolean;
  openPath: (path: string, line: number | null) => void;
  composer: ReactNode;
}) {
  const connection = chatConnection(paneId);
  const grouped = useMemo(() => (view ? blocks(view.rows) : []), [view, view?.version]);
  // Stable, so rows that didn't change aren't rendered again.
  const answer = useCallback(
    (requestId: string, fields: AnswerFields) => connection.send({ type: 'answer', request_id: requestId, ...fields }),
    [connection],
  );
  const scrollRef = useRef<HTMLDivElement>(null);
  return (
    <ChatLayout
      ref={scrollRef}
      data-chat-scroller
      density="compact"
      composer={composer}
      scrollButton={<ChatScrollButton scrollRef={scrollRef} />}
    >
      <ChatMessageList
        density="compact"
        isStreaming={!!view?.running}
        // Rows above the last context reset: the agent no longer sees them.
        className="[&_[data-chat-row]:has(~[data-chat-row=reset])]:opacity-60"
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
              live={canSend}
              math={math}
              canExplainDenial={view?.agent === 'claude'}
              answer={answer}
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
  math,
  canExplainDenial,
  answer,
}: {
  row: Row;
  rev: number;
  live: boolean;
  math: boolean;
  canExplainDenial: boolean;
  answer: (requestId: string, answer: AnswerFields) => void;
}) {
  switch (row.kind) {
    case 'user':
      return (
        <ChatMessage sender="user" data-chat-row="user">
          <ChatMessageBubble
            metadata={
              row.queued || row.now || row.images ? (
                <Text size="sm" color="secondary">
                  {[
                    row.queued && 'Sent during a turn',
                    row.now && 'Sent now',
                    row.images && `${row.images} image${row.images > 1 ? 's' : ''}`,
                  ]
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
            <ChatMarkdown text={row.text} streaming={row.streaming} math={math} />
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
      return <PermissionCard row={row} live={live} canExplainDenial={canExplainDenial} answer={answer} />;
    case 'question':
      return <QuestionCard row={row} live={live} answer={answer} />;
    case 'turn':
      if (row.reason === 'done') return null;
      return (
        <ChatSystemMessage data-chat-row="turn">
          {row.reason === 'interrupted'
            ? 'Interrupted'
            : row.reason === 'superseded'
              ? 'Stopped for the next message'
              : row.reason === 'limit'
                ? `Stopped at a limit${row.message ? `: ${row.message}` : ''}`
                : `The turn failed${row.message ? `: ${row.message}` : ''}`}
        </ChatSystemMessage>
      );
    case 'error':
      return <ChatSystemMessage data-chat-row="error">{row.message}</ChatSystemMessage>;
    case 'reset':
      return (
        <ChatSystemMessage variant="divider" data-chat-row="reset">
          {row.reset === 'cleared'
            ? 'Context cleared'
            : row.trigger === 'auto'
              ? 'Context compacted automatically'
              : 'Context compacted'}
        </ChatSystemMessage>
      );
    default:
      return null;
  }
});

/**
 * Every link opens in a new tab without access to oodi, whatever its form
 * (Astryx does so only for lowercase `http(s)://`); images aren't loaded.
 */
const MARKDOWN_COMPONENTS: MarkdownComponents = {
  link: ({ href, children }) => (
    <Link href={href} target="_blank" rel="noopener noreferrer">
      {children}
    </Link>
  ),
  image: ({ src, alt }) => (
    <Link href={src} target="_blank" rel="noopener noreferrer">
      <HStack gap={0.5} vAlign="center" className="inline-flex">
        <Icon icon={ImageIcon} size="xsm" />
        {alt || 'Image'}
      </HStack>
    </Link>
  ),
};

/**
 * Loads KaTeX while the pane's math is on. A failed load turns it off, so the
 * toggle shows the source it leaves; turning it on again retries.
 */
function useMathLoad(paneId: string, on: boolean) {
  useEffect(() => {
    if (!on || loadedRenderTex()) return;
    let live = true;
    loadRenderTex().catch(() => {
      if (!live) return;
      const store = useStore.getState();
      store.setChatMath(paneId, false);
      store.showToast("Couldn't load the LaTeX renderer", 'error', {
        id: 'chat-math-load',
        body: 'Try again, or reload the page if it keeps failing.',
        action: { label: 'Reload', run: () => window.location.reload() },
      });
    });
    return () => {
      live = false;
    };
  }, [paneId, on]);
}

/** KaTeX once loaded; the source until then, or if KaTeX rejects it. */
function ChatMath({ value, display }: { value: string; display: 'inline' | 'block' }) {
  const block = display === 'block';
  const [render, setRender] = useState<RenderTex | null>(loadedRenderTex);
  useEffect(() => {
    if (render) return;
    let live = true;
    // A failure is reported by useMathLoad, which turns math off.
    loadRenderTex().then(
      (r) => live && setRender(() => r),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [render]);
  const html = useMemo(() => render?.(value, block) ?? null, [render, value, block]);
  if (html === null)
    return block ? (
      <Text type="inherit" display="block" className="whitespace-pre-wrap">{`$$\n${value}\n$$`}</Text>
    ) : (
      <Text type="inherit">{`$${value}$`}</Text>
    );
  // KaTeX's HTML, rendered with trust: false, needs raw elements.
  return block ? (
    <div className="overflow-x-auto overflow-y-hidden" dangerouslySetInnerHTML={{ __html: html }} />
  ) : (
    // A formula too wide for the message scrolls within it. inline-flex keeps
    // the text baseline (a scrolling inline-block loses it); the padding,
    // offset by margins, leaves room for ink outside KaTeX's boxes, like an
    // italic f's overhang, which the scroll container would clip.
    <span
      className="-mx-1.5 -my-1 inline-flex max-w-full overflow-x-auto overflow-y-hidden px-1.5 py-1"
      data-chat-math-inline
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
}

const MATH_COMPONENTS: MarkdownComponents = { ...MARKDOWN_COMPONENTS, math: ChatMath };

/** Markdown without raw HTML or remote images; links open in a new tab. */
function ChatMarkdown({ text, streaming, math }: { text: string; streaming: boolean; math: boolean }) {
  return (
    <Markdown
      density="compact"
      contentWidth="100%"
      isStreaming={streaming}
      autolink="gfm"
      components={math ? MATH_COMPONENTS : MARKDOWN_COMPONENTS}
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
      {/* Each call's detail stays collapsed. */}
      <ChatToolCalls calls={calls} defaultIsExpanded />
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
  canExplainDenial,
  answer,
}: {
  row: Extract<Row, { kind: 'permission' }>;
  live: boolean;
  canExplainDenial: boolean;
  answer: (requestId: string, answer: AnswerFields) => void;
}) {
  const [reason, setReason] = useState('');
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
          {canExplainDenial && row.options.some((option) => option.id === 'deny') && (
            <TextInput
              label="Reason for denying (optional)"
              size="sm"
              value={reason}
              onChange={setReason}
              isDisabled={!live}
            />
          )}
          <HStack gap={1} wrap="wrap">
            {row.options.map((option, i) => (
              <Button
                key={option.id}
                size="sm"
                label={option.label}
                variant={i === 0 ? 'primary' : 'secondary'}
                isDisabled={!live}
                onClick={() =>
                  answer(row.requestId, {
                    option_id: option.id,
                    text: option.id === 'deny' ? reason.trim() || null : null,
                    answers: {},
                  })
                }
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
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [custom, setCustom] = useState<Record<string, string>>({});
  if (row.done)
    return (
      <ChatSystemMessage data-chat-row="question-done">
        {row.questions.map((q) => q.question).join(' ')}
        {row.outcome ? ` · ${row.outcome}` : ''}
      </ChatSystemMessage>
    );
  const single = row.questions.length === 1 ? row.questions[0] : null;
  const answerFor = (question: (typeof row.questions)[number]) => {
    const other = custom[question.id]?.trim();
    if (!question.multi_select && other) return other;
    return [...(picked[question.id] ?? []), ...(other ? [other] : [])].join(', ');
  };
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
                    variant={picked[question.id]?.includes(option.label) ? 'primary' : 'secondary'}
                    isDisabled={!live}
                    onClick={() => {
                      if (single && !question.multi_select) {
                        submit({ [question.id]: option.label });
                      } else {
                        const prior = picked[question.id] ?? [];
                        const next =
                          question.multi_select && prior.includes(option.label)
                            ? prior.filter((value) => value !== option.label)
                            : [...(question.multi_select ? prior : []), option.label];
                        setPicked({ ...picked, [question.id]: next });
                        if (!question.multi_select) setCustom({ ...custom, [question.id]: '' });
                      }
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
                value={custom[question.id] ?? ''}
                onChange={(value) => {
                  setCustom({ ...custom, [question.id]: value });
                  if (!question.multi_select && value) setPicked({ ...picked, [question.id]: [] });
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && !event.nativeEvent.isComposing && single && answerFor(question)) {
                    event.preventDefault();
                    submit({ [question.id]: answerFor(question) });
                  }
                }}
              />
            </VStack>
          ))}
          {(!single || single.multi_select || !!custom[single.id]) && (
            <Button
              size="sm"
              label="Answer"
              variant="primary"
              isDisabled={!live || row.questions.some((q) => !answerFor(q))}
              onClick={() =>
                submit(Object.fromEntries(row.questions.map((question) => [question.id, answerFor(question)])))
              }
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

/** How long a first Ctrl+C or Ctrl+D waits for the second. */
const CLOSE_ARM_MS = 1500;
const HINT_MS = 4000;
/** The hint's fade before it's removed. */
const HINT_FADE_MS = 300;

/** The letter of a Ctrl chord, by its position when the layout has no Latin letter there. */
function ctrlLetter(event: React.KeyboardEvent): string {
  if (!event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) return '';
  if (/^[a-z]$/i.test(event.key)) return event.key.toLowerCase();
  return /^Key[A-Z]$/.test(event.code) ? event.code.slice(3).toLowerCase() : '';
}

/** Whether text is selected on the page or in the phone's message box. */
function hasSelection(area: HTMLTextAreaElement | null): boolean {
  const selection = document.getSelection();
  if (selection && !selection.isCollapsed && selection.toString()) return true;
  return !!area && document.activeElement === area && area.selectionStart !== area.selectionEnd;
}

/**
 * Ctrl+C in the message input, as agent TUIs take it: stops a turn, else
 * clears the input, else, pressed twice, ends the chat and closes its pane.
 * Ctrl+D in an empty input closes too.
 */
function useCloseKeys({
  connected,
  running,
  hasContent,
  taskAgent,
  mobileInput,
  onStop,
  onClear,
  onClose,
}: {
  connected: boolean;
  /** Whether the agent is mid-turn; false once the chat ended. */
  running: boolean;
  hasContent: boolean;
  taskAgent: boolean;
  mobileInput: React.RefObject<HTMLTextAreaElement | null>;
  onStop: () => void;
  onClear: () => void;
  onClose: (onError: (message: string) => void) => boolean;
}) {
  const [hint, setHint] = useState<{ text: string; error: boolean } | null>(null);
  const [shown, setShown] = useState(false);
  // Refs, so keys before the next render see them.
  const armed = useRef<string | null>(null);
  const visible = useRef(false);
  /** A close was sent and hasn't failed. */
  const closing = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const disarm = useCallback(() => {
    armed.current = null;
    closing.current = false;
    if (!visible.current) return;
    visible.current = false;
    window.clearTimeout(timer.current);
    setShown(false);
    timer.current = window.setTimeout(() => setHint(null), HINT_FADE_MS);
  }, []);
  const show = (text: string, { error = false, arm = null as string | null, ms = HINT_MS } = {}) => {
    armed.current = arm;
    visible.current = true;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(disarm, ms);
    setHint({ text, error });
    setShown(true);
  };
  useEffect(() => {
    if (running && armed.current) disarm();
  }, [running, disarm]);
  // A lost socket drops the close's reply.
  useEffect(() => {
    if (!connected && closing.current) disarm();
  }, [connected, disarm]);

  const onKeyDownCapture = (event: React.KeyboardEvent) => {
    if (['Control', 'Shift', 'Alt', 'Meta'].includes(event.key)) return;
    const target = event.target as HTMLElement;
    const key = ctrlLetter(event);
    // The desktop input stays focusable, not editable, once the chat ends.
    const inInput =
      target === mobileInput.current ||
      (!!target.closest('[data-chat-input]') &&
        (target.isContentEditable || target.getAttribute('aria-disabled') === 'true'));
    if (
      (key !== 'c' && key !== 'd') ||
      !inInput ||
      target.getAttribute('aria-expanded') === 'true' ||
      hasSelection(mobileInput.current) ||
      (key === 'd' && (running || hasContent))
    ) {
      if (!closing.current) disarm();
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    // A held key is one press.
    if (event.repeat || closing.current) return;
    if (key === 'c' && (running || hasContent)) {
      disarm();
      if (running) onStop();
      else onClear();
      return;
    }
    if (taskAgent) {
      show('This chat belongs to a task');
      return;
    }
    if (armed.current !== key) {
      show(`Press Ctrl+${key.toUpperCase()} again to close`, { arm: key, ms: CLOSE_ARM_MS });
      return;
    }
    const sent = onClose((message) => {
      closing.current = false;
      show(message, { error: true });
    });
    if (!sent) {
      show('The chat is reconnecting; try again', { error: true });
      return;
    }
    show('Closing…', { ms: 15_000 });
    closing.current = true;
  };

  return {
    onKeyDownCapture,
    disarm: () => !closing.current && disarm(),
    // Always there, so screen readers announce what appears in it.
    hint: (
      <Text
        size="sm"
        color={hint?.error ? 'inherit' : 'secondary'}
        role="status"
        className={`px-2 transition-opacity duration-(--duration-fast) ${hint ? 'pt-1' : ''} ${hint?.error ? 'text-error' : ''} ${shown ? 'opacity-100' : 'opacity-0'}`}
        data-chat-hint={hint ? '' : undefined}
        data-chat-status
      >
        {hint?.text ?? ''}
      </Text>
    ),
  };
}

function Composer({
  chatId,
  view,
  connected,
  visible,
  phone,
  mobileInput,
  root,
  inputRef,
  suggestion,
  onSend,
  onStop,
  taskAgent,
  onClose,
}: {
  chatId: string;
  view: ChatView | null;
  connected: boolean;
  visible: boolean;
  phone: boolean;
  mobileInput: React.RefObject<HTMLTextAreaElement | null>;
  root: string | null;
  inputRef: React.RefObject<ChatComposerInputHandle | null>;
  /** The agent's guess at the next prompt. */
  suggestion: string | null;
  onSend: (text: string, images: ChatImage[], delivery: Delivery) => boolean;
  onStop: () => void;
  /** Its task's chat, which Ctrl+C doesn't close. */
  taskAgent: boolean;
  /** Ends the chat and closes the pane; false if not connected. */
  onClose: (onError: (message: string) => void) => boolean;
}) {
  const [draft, setDraft] = useState(() => {
    try {
      return sessionStorage.getItem(draftKey(chatId)) ?? '';
    } catch {
      return '';
    }
  });
  const [images, setImages] = useState<Attached[]>([]);
  const updateDraft = (value: string) => {
    setDraft(value);
    try {
      if (value) sessionStorage.setItem(draftKey(chatId), value);
      else sessionStorage.removeItem(draftKey(chatId));
    } catch {
      // The draft stays in memory when storage is disabled or full.
    }
  };

  const live = connected && !!view?.live;
  const running = !!view?.running;
  const dictation = useChatDictation({ inputRef });
  useEffect(() => {
    if ((!visible || !live || phone) && dictation.isListening) dictation.abort();
  }, [visible, live, phone, dictation.isListening, dictation.abort]);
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
    const read = await Promise.allSettled(small.map(readImage));
    if (read.some((result) => result.status === 'rejected')) toast('An image could not be read', 'error');
    const attached = read.flatMap((result) => (result.status === 'fulfilled' ? [result.value] : []));
    setImages((prev) => [...prev, ...attached].slice(0, MAX_IMAGES));
  };

  // `now` stops a running turn to answer the message at once.
  const submit = (value: string, delivery: Delivery = 'steer') => {
    const text = value.trim();
    if (!live || (!text && !images.length)) return;
    if (new TextEncoder().encode(text).length > MAX_PROMPT_BYTES) {
      useStore.getState().showToast('The message exceeds 256 KiB', 'error');
      return;
    }
    if (
      !onSend(
        text,
        images.map(({ mime, data }) => ({ mime, data })),
        running ? delivery : 'steer',
      )
    ) {
      useStore.getState().showToast('The chat is reconnecting; try again', 'error');
      return;
    }
    updateDraft('');
    setImages([]);
    closeKeys.disarm();
  };

  const hasMessage = !!draft.trim() || images.length > 0;
  const touch = useMediaQuery(TOUCH_QUERY);
  // Ghost text in an empty composer, until a turn runs or a request waits.
  // Sending clears it until the echo (`ChatView.prompted`).
  const ghost = live && !running && !view?.pending.length && !draft && !images.length ? suggestion : null;
  const acceptGhost = () => {
    if (!ghost) return;
    if (phone) {
      updateDraft(ghost);
      const input = mobileInput.current;
      input?.focus();
      requestAnimationFrame(() => input?.setSelectionRange(ghost.length, ghost.length));
    } else if (inputRef.current) {
      inputRef.current.focus();
      inputRef.current.insertText(ghost);
    } else {
      updateDraft(ghost);
    }
  };
  // Tab, or Right at the end (an empty draft's caret is), takes it unsent.
  const onGhostKey = (event: React.KeyboardEvent) => {
    if (!ghost || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
    if (!(event.key === 'Tab' && !event.shiftKey) && !(event.key === 'ArrowRight' && !touch)) return;
    event.preventDefault();
    acceptGhost();
  };
  // Ctrl+Enter (Cmd+Enter on macOS too) sends now while a turn runs;
  // otherwise it sends as Enter does. Taken in the capture phase, before an
  // open `/` or `@` menu would take the Enter as a pick.
  const onSendNowKey = (event: React.KeyboardEvent) => {
    const target = event.target as HTMLElement;
    if (
      !running ||
      event.key !== 'Enter' ||
      event.shiftKey ||
      event.altKey ||
      !(event.ctrlKey || (IS_MAC && event.metaKey)) ||
      // An IME may still be using the key, as the composer inputs check.
      event.nativeEvent.isComposing ||
      event.keyCode === 229 ||
      (target !== mobileInput.current && !target.closest?.('[data-chat-input]'))
    )
      return;
    event.preventDefault();
    event.stopPropagation();
    submit(draft, 'now');
  };
  const closeKeys = useCloseKeys({
    connected,
    // A crashed host can leave a turn running in an ended chat.
    running: !!view?.live && running,
    hasContent: !!draft || images.length > 0,
    taskAgent,
    mobileInput,
    onStop,
    onClear: () => {
      updateDraft('');
      setImages([]);
    },
    onClose,
  });

  const placeholder = ghost
    ? ghost
    : !connected
      ? 'Reconnecting…'
      : !live
        ? 'The agent isn’t running'
        : running
          ? `${view?.agent === 'codex' || view?.agent === 'claude' ? 'Steer the turn' : 'Queue a message'}${touch ? '' : `, or ${SEND_NOW_KEY} to send now`}…`
          : `Message ${agentName(view?.agent ?? 'claude')}…`;
  const showStop = live && running && !hasMessage;
  return (
    <VStack
      onKeyDownCapture={(event) => {
        onSendNowKey(event);
        if (!event.isPropagationStopped()) closeKeys.onKeyDownCapture(event);
      }}
    >
      <ChatComposer
        density="balanced"
        elevation="none"
        value={draft}
        onChange={updateDraft}
        onSubmit={submit}
        onStop={onStop}
        isStopShown={showStop}
        isDisabled={!live}
        sendActions={
          live && (
            <>
              {ghost &&
                (touch ? (
                  <Button label="Use suggestion" size="sm" variant="ghost" onClick={acceptGhost} data-chat-suggestion />
                ) : (
                  <span title="Tab accepts the suggestion" data-chat-suggestion>
                    <Kbd keys="Tab" />
                  </span>
                ))}
              {!phone && <ChatDictationButton dictation={dictation} size="sm" />}
              {running && hasMessage && (
                <Tooltip content={`Stop the turn and send this message (${SEND_NOW_KEY})`}>
                  <Button label="Send now" size="sm" variant="secondary" onClick={() => submit(draft, 'now')} />
                </Tooltip>
              )}
              {running && hasMessage && <ChatSendButton isStopShown onStop={onStop} />}
            </>
          )
        }
        sendButton={<ChatSendButton isDisabled={!live || !hasMessage} onSend={() => submit(draft)} />}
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
          phone ? (
            <MobileComposerInput
              inputRef={mobileInput}
              draft={draft}
              onChange={updateDraft}
              onSubmit={submit}
              onFiles={(files) => void addFiles(files)}
              triggers={triggers}
              disabled={!live}
              placeholder={placeholder}
              onKeyDown={onGhostKey}
            />
          ) : (
            <ChatComposerInput
              handleRef={inputRef}
              value={draft}
              onChange={updateDraft}
              onSubmit={submit}
              placeholder={placeholder}
              label="Message"
              maxRows={10}
              triggers={triggers}
              pasteAsToken={false}
              isDisabled={!live}
              onFiles={(files) => void addFiles(files)}
              onKeyDown={onGhostKey}
              data-chat-input
              data-chat-ghost={ghost ? '' : undefined}
            />
          )
        }
      />
      {closeKeys.hint}
    </VStack>
  );
}

function MobileComposerInput({
  inputRef,
  draft,
  onChange,
  onSubmit,
  onFiles,
  triggers,
  disabled,
  placeholder,
  onKeyDown,
}: {
  inputRef: React.RefObject<HTMLTextAreaElement | null>;
  draft: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  onFiles: (files: File[]) => void;
  triggers: ChatComposerTrigger[];
  disabled: boolean;
  placeholder: string;
  onKeyDown: (event: React.KeyboardEvent) => void;
}) {
  const [caret, setCaret] = useState(draft.length);
  const [results, setResults] = useState<{ text: string; items: ChatComposerTriggerItem[] }>({ text: '', items: [] });
  const match = /(?:^|\s)([@/])([^\s]*)$/.exec(draft.slice(0, caret));
  const trigger = !disabled && match ? triggers.find((trigger) => trigger.character === match[1]) : undefined;
  const query = match?.[2] ?? '';
  const token = trigger ? trigger.character + query : '';

  useEffect(() => {
    if (!trigger) return;
    let current = true;
    const timer = window.setTimeout(async () => {
      const items = await (query ? trigger.searchSource.search(query) : trigger.searchSource.bootstrap());
      if (current) setResults({ text: token, items: items.slice(0, 6) });
    }, 150);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [trigger, query, token]);

  return (
    <VStack
      gap={1}
      onKeyDown={(event) => {
        if (event.target === inputRef.current) onKeyDown(event);
        if (
          event.defaultPrevented ||
          event.target !== inputRef.current ||
          event.key !== 'Enter' ||
          event.shiftKey ||
          event.nativeEvent.isComposing ||
          event.keyCode === 229
        )
          return;
        event.preventDefault();
        onSubmit(draft);
      }}
      onDragOver={(event) => {
        if (event.dataTransfer.types.includes('Files')) event.preventDefault();
      }}
      onDrop={(event) => {
        if (disabled || !event.dataTransfer.files.length) return;
        event.preventDefault();
        onFiles([...event.dataTransfer.files]);
      }}
    >
      {trigger && results.text === token && results.items.length > 0 && (
        <HStack gap={1} wrap="wrap">
          {results.items.map((item) => (
            <Button
              key={item.id}
              size="sm"
              label={item.label}
              onClick={() => {
                const value = trigger.onSelect(item);
                if (typeof value !== 'string') return;
                const start = caret - token.length;
                onChange(draft.slice(0, start) + value + draft.slice(caret));
                setCaret(start + value.length);
                inputRef.current?.focus();
                requestAnimationFrame(() =>
                  inputRef.current?.setSelectionRange(start + value.length, start + value.length),
                );
              }}
            />
          ))}
        </HStack>
      )}
      <TextArea
        ref={inputRef}
        label="Message"
        isLabelHidden
        size="sm"
        width="100%"
        rows={2}
        value={draft}
        placeholder={placeholder}
        isDisabled={disabled}
        enterKeyHint="send"
        onChange={(value, event) => {
          setCaret(event.target.selectionStart);
          onChange(value);
        }}
        onPaste={(event) => {
          const files = [...event.clipboardData.files];
          if (!files.length) return;
          event.preventDefault();
          onFiles(files);
        }}
      />
    </VStack>
  );
}
