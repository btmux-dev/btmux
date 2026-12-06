import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import clsx from 'clsx';
import type { Task } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { paneIdsInOrder } from '../../state/layout';
import { STARTUP_THEME } from '../../state/startupTheme';
import { getAnimations } from '../../state/configDefaults';
import type { LayoutRect, PaneState, SessionState } from '../../state/types';
import { usePaneTerminal } from '../../hooks/usePaneTerminal';
import { CONNECTION_STATE_LABEL } from '../../lib/connectionState';
import { workspaceFolder } from '../../lib/vscodeFolder';
import { paneRole } from '../../lib/tasks';
import { terminalTransparency, useTerminalOptions } from '../TerminalPane';
import { ChatSurface } from '../ChatSurface';

/** Session › window › pane, the pane numbered as its badge is. */
function panePlace(sessions: SessionState[], paneId: string) {
  for (const session of sessions)
    for (const window of session.windows) {
      const pane = window.panes.find((p) => p.id === paneId);
      if (pane) return { session, window, pane, number: paneIdsInOrder(window.layout).indexOf(paneId) };
    }
  return null;
}

// The whole box, for surfaces positioned in a pane area.
const FULL: LayoutRect = { paneId: '', top: 0, left: 0, width: 100, height: 100 };

interface Props {
  task: Task;
  paneId: string;
  send: (msg: ClientMessage) => void;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
}

/**
 * The task's agent, to answer or steer it here: its pane's terminal, an
 * ordinary viewer of the pane, or its chat. Keys go to it while it has focus;
 * the Agents view leaves keys from `[data-task-agent]` alone.
 */
export function TaskAgent({ task, paneId, send, onGoToPane }: Props) {
  const sessions = useStore((s) => s.allSessions);
  const place = panePlace(sessions, paneId);
  const chatHidden = useStore((s) => s.chatHidden.has(paneId));
  const chat = place?.pane.chat ?? null;
  const showChat = !!chat && !chatHidden;
  const { role, agent } = paneRole(task, paneId);
  const background = useStore((s) => s.config?.theme?.background) ?? STARTUP_THEME.background;
  const [claim, setClaim] = useState<{ fit: () => void } | null>(null);
  // Gone with focus (another step's pane, a finished task), it hands the keys to the view, not <body>.
  const panelRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const panel = panelRef.current;
    return () => {
      if (!panel?.contains(document.activeElement)) return;
      const view = panel.closest<HTMLElement>('[data-agents-view]');
      // Unless something else took them meanwhile, such as a pane as the view closes.
      requestAnimationFrame(() => {
        if (document.activeElement === document.body || !document.activeElement) view?.focus();
      });
    };
  }, []);

  return (
    <VStack ref={panelRef} gap={2} data-task-agent-panel={paneId}>
      <HStack gap={2} vAlign="center" wrap="wrap">
        <VStack gap={0.5} className="min-w-0 flex-1">
          <HStack gap={2} vAlign="center" className="min-w-0">
            <Text type="label" data-task-agent-role>
              {role}
            </Text>
            {agent && (
              <Text type="supporting" color="secondary" maxLines={1}>
                {agent}
              </Text>
            )}
          </HStack>
          {place && (
            <Text type="supporting" color="secondary" maxLines={1} className="btm-mono" data-task-agent-place>
              {place.session.name} › {place.window.name} › pane {place.number}
            </Text>
          )}
        </VStack>
        <HStack gap={2} vAlign="center">
          {chat && chatHidden && (
            <Button
              label="Show the chat"
              size="sm"
              variant="ghost"
              onClick={() => useStore.getState().toggleChat(paneId, true)}
            />
          )}
          {claim && !showChat && (
            <Button
              label="Fit to this screen"
              size="sm"
              variant="secondary"
              tooltip="Another viewer set this pane's size"
              onClick={claim.fit}
            />
          )}
          <Button label="Open in Panes" size="sm" variant="secondary" onClick={() => onGoToPane(paneId)} />
        </HStack>
      </HStack>
      <div
        data-task-agent={paneId}
        // Its own stacking context: the chat sets a z-index for the pane area.
        className="rounded-card-inset-2 relative isolate max-h-[70vh] min-h-64 w-full overflow-hidden"
        style={{ background, aspectRatio: '16 / 10' }}
      >
        {showChat ? (
          <TaskChat
            paneId={paneId}
            chat={chat}
            root={workspaceFolder(place?.pane)}
            send={send}
            // The editor opens over the pane, in the Panes view.
            onOpenFile={() => onGoToPane(paneId)}
          />
        ) : (
          <TaskTerminal paneId={paneId} onClaim={setClaim} />
        )}
      </div>
    </VStack>
  );
}

/** The pane's terminal, a viewer like a pane's: input, and a claim, size it. */
function TaskTerminal({
  paneId,
  onClaim,
}: {
  paneId: string;
  /** Offers a claim while another viewer has the size, else null. */
  onClaim: (claim: { fit: () => void } | null) => void;
}) {
  const config = useStore((s) => s.config);
  const termOptions = useTerminalOptions(config);
  const containerRef = useRef<HTMLDivElement>(null);
  const visibleRef = useRef(true);
  const { term, termRef, claimRef, owns, connection, connectionError, initialReplayRendered } = usePaneTerminal({
    containerRef,
    paneId,
    termOptions,
    visibleRef,
  });

  useEffect(() => {
    term?.setTheme(config?.theme ?? STARTUP_THEME);
  }, [config?.theme, term]);
  const transparent = terminalTransparency(config);
  useEffect(() => {
    term?.setTransparent(transparent);
  }, [transparent, term]);

  // Until the terminal has focus, the wheel scrolls the task's details: an
  // agent's full-screen interface would take it as arrow keys.
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const onWheel = (e: WheelEvent) => {
      if (!container.contains(document.activeElement)) e.stopPropagation();
    };
    container.addEventListener('wheel', onWheel, { capture: true });
    return () => container.removeEventListener('wheel', onWheel, { capture: true });
  }, []);

  // A quick connect shows no label, which would only flash by.
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    setSlow(false);
    if (connection === 'connected') return;
    const timer = window.setTimeout(() => setSlow(true), 1000);
    return () => window.clearTimeout(timer);
  }, [connection]);

  const offer = connection === 'connected' && !owns;
  useEffect(() => {
    // Focus stays on the terminal, not the button that goes.
    const fit = () => {
      claimRef.current?.();
      termRef.current?.focus();
    };
    onClaim(offer ? { fit } : null);
    return () => onClaim(null);
  }, [offer, onClaim, claimRef, termRef]);

  return (
    <>
      {/* A gutter in the terminal's color, as panes have. */}
      <div
        ref={containerRef}
        data-task-terminal={paneId}
        className="absolute inset-3"
        // `visibility` keeps layout, so the grid is sized while the replay stays hidden.
        style={{ visibility: initialReplayRendered ? 'visible' : 'hidden' }}
      />
      {connection !== 'connected' && (slow || connectionError) && (
        <div
          role="status"
          // Over the terminal, which shows its last screen while it reconnects.
          style={{ zIndex: 1 }}
          className={clsx(
            'absolute inset-0 flex items-center justify-center text-sm text-secondary',
            getAnimations(config) && 'animate-pulse',
          )}
        >
          {connectionError ?? CONNECTION_STATE_LABEL[connection]}
        </div>
      )}
    </>
  );
}

/** The pane's chat, focused once clicked, as a pane's is once selected. */
function TaskChat({
  paneId,
  chat,
  root,
  send,
  onOpenFile,
}: {
  paneId: string;
  chat: NonNullable<PaneState['chat']>;
  root: string | null;
  send: (msg: ClientMessage) => void;
  onOpenFile: () => void;
}) {
  const config = useStore((s) => s.config);
  const [focused, setFocused] = useState(false);
  return (
    <div
      className="absolute inset-0"
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setFocused(false);
      }}
    >
      <ChatSurface
        paneId={paneId}
        chat={chat}
        root={root}
        rect={{ ...FULL, paneId }}
        visible
        focused={focused}
        zoomed={false}
        config={config}
        send={send}
        onActivate={() => setFocused(true)}
        onOpenFile={onOpenFile}
      />
    </div>
  );
}
