import { useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import clsx from 'clsx';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { paneIdsInOrder } from '../../state/layout';
import { STARTUP_THEME } from '../../state/startupTheme';
import { getAnimations } from '../../state/configDefaults';
import type { LayoutRect, PaneState, SessionState } from '../../state/types';
import { usePaneTerminal } from '../../hooks/usePaneTerminal';
import { CONNECTION_STATE_LABEL } from '../../lib/connectionState';
import { workspaceFolder } from '../../lib/vscodeFolder';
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
  /** What the agent does, such as "Implementer". */
  role: string;
  /** Its CLI and model, if known. */
  agent: string | null;
  paneId: string;
  send: (msg: ClientMessage) => void;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
  /** The page key table's action for Open in Panes (`data-agent-action`). */
  openAction?: string;
}

/**
 * A task's or workspace's agent, or an epic's planner, to answer or steer it here: its pane's terminal, an
 * ordinary viewer of the pane, or its chat. Keys go to it while it has focus;
 * the Agents view leaves keys from `[data-task-agent]` alone.
 */
export function TaskAgent({ role, agent, paneId, send, onGoToPane, openAction }: Props) {
  const sessions = useStore((s) => s.allSessions);
  const place = panePlace(sessions, paneId);
  const chatHidden = useStore((s) => s.chatHidden.has(paneId));
  const chat = place?.pane.chat ?? null;
  const showChat = !!chat && !chatHidden;
  const background = useStore((s) => s.config?.theme?.background) ?? STARTUP_THEME.background;
  const [claim, setClaim] = useState<{ fit: () => void } | null>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  useFocusInView(boxRef);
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
    <VStack
      ref={panelRef}
      gap={2}
      data-task-agent-panel={paneId}
      className="@min-[50rem]/detail:min-h-0 @min-[50rem]/detail:flex-1"
    >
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
          <Button
            label="Open in Panes"
            size="sm"
            variant="secondary"
            data-agent-action={openAction}
            onClick={() => onGoToPane(paneId)}
          />
        </HStack>
      </HStack>
      <div
        ref={boxRef}
        data-task-agent={paneId}
        // Its own stacking context: the chat sets a z-index for the pane area.
        // Stacked, the detail area's height (`cqh`, a size container around the detail page) less the role row and a
        // sliver of what follows, so it fills the area once scrolled to and shrinks with the iOS keyboard; at
        // least room for a chat's header, a few messages, and its composer (useFocusInView keeps it in view).
        // Beside the details (see AgentSplit), the rest of the view's height.
        className="rounded-card-inset-2 relative isolate h-[calc(100cqh-4.5rem)] min-h-64 w-full overflow-hidden @min-[50rem]/detail:h-auto @min-[50rem]/detail:min-h-0 @min-[50rem]/detail:flex-1"
        style={{ background }}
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

/**
 * Until the agent has focus, the wheel over it scrolls the task's details
 * when it is stacked among them; beside them, in no scroller, it scrolls the
 * agent.
 */
function useWheelToDetails(ref: RefObject<HTMLElement | null>, focused: () => boolean) {
  const focusedRef = useRef(focused);
  focusedRef.current = focused;
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      // Ctrl is the browser's zoom (and a trackpad's pinch).
      if (e.ctrlKey || focusedRef.current()) return;
      const details = detailsScroller(el);
      if (!details) return;
      e.preventDefault();
      e.stopPropagation();
      const unit =
        e.deltaMode === WheelEvent.DOM_DELTA_LINE
          ? 16
          : e.deltaMode === WheelEvent.DOM_DELTA_PAGE
            ? details.clientHeight
            : 1;
      details.scrollBy({ top: e.deltaY * unit, left: e.deltaX * unit });
    };
    el.addEventListener('wheel', onWheel, { capture: true, passive: false });
    return () => el.removeEventListener('wheel', onWheel, { capture: true });
  }, [ref]);
}

/**
 * Stacked, keeps the focused agent's input (a chat's composer, a terminal's
 * bottom, where agents prompt) in the details' view as they resize, as when
 * the iOS keyboard opens.
 */
function useFocusInView(ref: RefObject<HTMLElement | null>) {
  useEffect(() => {
    const box = ref.current;
    const detail = box?.closest<HTMLElement>('[data-agent-split]');
    if (!box || !detail) return;
    const observer = new ResizeObserver(() => {
      // Split, the agent is in no scroller.
      const details = detailsScroller(box);
      if (!details || !box.contains(document.activeElement)) return;
      const view = details.getBoundingClientRect();
      // A chat's composer, else the box: a terminal's input follows its cursor.
      const focused = document.activeElement;
      const target = focused instanceof HTMLElement && !focused.closest('[data-pane-terminal]') ? focused : box;
      const rect = target.getBoundingClientRect();
      // Its bottom at the view's bottom if cut off there, else, if it fits, its top at the view's top.
      if (rect.bottom > view.bottom) details.scrollTop += rect.bottom - view.bottom;
      else if (rect.top < view.top && rect.height <= view.height) details.scrollTop += rect.top - view.top;
    });
    observer.observe(box);
    observer.observe(detail);
    return () => observer.disconnect();
  }, [ref]);
}

/** The detail page's element that scrolls around `el`, if one does. */
function detailsScroller(el: HTMLElement): HTMLElement | null {
  const detail = el.closest<HTMLElement>('[data-agent-split]');
  for (let node = el.parentElement; node && detail?.contains(node); node = node.parentElement) {
    const overflow = getComputedStyle(node).overflowY;
    if (overflow === 'auto' || overflow === 'scroll') return node;
  }
  return null;
}

/**
 * The task terminal's font size: a fixed share of panes', so more columns fit
 * beside the details, but never above theirs, which may be under 10px. A fixed
 * factor, as a new size rebuilds the terminal.
 */
const taskFontSize = (size: number) => Math.min(size, Math.max(10, Math.round(size * 0.8)));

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
  const paneOptions = useTerminalOptions(config);
  const termOptions = useMemo(
    () => paneOptions && { ...paneOptions, fontSize: taskFontSize(paneOptions.fontSize) },
    [paneOptions],
  );
  const containerRef = useRef<HTMLDivElement>(null);
  const visibleRef = useRef(true);
  const { term, termRef, claimRef, owns, connection, connectionError, initialReplayRendered } = usePaneTerminal({
    containerRef,
    paneId,
    termOptions,
    visibleRef,
    // The iOS keyboard resizes the box in steps; the agent redraws once.
    fitDelay: 150,
  });

  useEffect(() => {
    term?.setTheme(config?.theme ?? STARTUP_THEME);
  }, [config?.theme, term]);
  const transparent = terminalTransparency(config);
  useEffect(() => {
    term?.setTransparent(transparent);
  }, [transparent, term]);

  // An agent's full-screen interface would take the wheel as arrow keys.
  useWheelToDetails(containerRef, () => !!containerRef.current?.contains(document.activeElement));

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
  const ref = useRef<HTMLDivElement>(null);
  const focusedRef = useRef(focused);
  focusedRef.current = focused;
  useWheelToDetails(ref, () => focusedRef.current || !!ref.current?.contains(document.activeElement));
  return (
    <div
      ref={ref}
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
