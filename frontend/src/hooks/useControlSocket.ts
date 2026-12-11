import { useEffect, useRef, useCallback } from 'react';
import { useStore } from '../state/store';
import { taskPath } from '../lib/views';
import { taskGroup } from '../lib/tasks';
import { ClientMessage, NotificationLevel, ServerMessage } from '../protocol/messages';
import type { PaneAlert, PaneSnapshot, SessionSnapshot, TaskView as Task } from '../generated/protocol';
import { windowAttended } from '../lib/windowAttention';
import { needsPasskey } from '../components/AuthGate';
import { openInEditor } from '../lib/openInEditor';
import { revealInEditor } from '../lib/nativeEditor/reveal';
import { vscodeRequestEditor } from '../lib/vscodeFallback';
import { atLeast, dismissNotification } from '../lib/notifications';
import { SYSTEM_LIGHT_QUERY, systemColorMode } from '../state/startupTheme';
import { onWake, PING, resuming, watchSocket } from '../lib/liveness';
import { outageLost, type ControlOutage } from '../lib/connectionState';

let nextRequestId = 0;
// Callers awaiting a command's result, by request id.
const pendingRequests = new Map<string, (error: string | null) => void>();
// Worded like the connection dialog, which a resume's quick reconnect doesn't show.
const notSent = () => {
  const outage = useStore.getState().controlOutage;
  return `${outage && !outageLost(outage) ? 'Reconnecting…' : 'Connection lost.'} The command was not sent.`;
};
const RECONNECT_GRACE_MS = 3000;
let osNotificationsOffered = false;

// Shown toasts of panes and tasks that need the user, dismissed once they
// don't, whichever client dealt with them. By pane: whether its agent was
// working when last seen, its task, and the unread alert the toast is for.
const paneToasts = new Map<string, { working: boolean; taskId?: number; alert: PaneAlert | null }>();
// Task toasts that go once the task stops waiting: by task, whether for its
// attention or for its pull request being ready to merge.
const taskToasts = new Map<number, 'attention' | 'ready'>();
const paneToastId = (paneId: string) => `pane-${paneId}`;
const taskToastId = (taskId: number) => `task-${taskId}`;

function findPane(sessions: SessionSnapshot[], paneId: string): PaneSnapshot | undefined {
  for (const session of sessions)
    for (const window of session.windows) {
      const pane = window.panes.find((p) => p.id === paneId);
      if (pane) return pane;
    }
  return undefined;
}

const sameAlert = (a: PaneAlert | null, b: PaneAlert | null) =>
  a?.level === b?.level && a?.title === b?.title && a?.body === b?.body;

/**
 * Dismisses pane toasts once the pane is gone, acknowledged, or working again.
 * After a reconnect (`resync`), also those whose alert was replaced meanwhile:
 * it was acknowledged while this client missed it. Live, a new alert's state
 * comes just before its notification, which replaces the toast.
 */
function clearPaneToasts(sessions: SessionSnapshot[], resync: boolean) {
  for (const [paneId, seen] of paneToasts) {
    const pane = findPane(sessions, paneId);
    const working = pane?.agent_status.state === 'working';
    if (
      !pane ||
      pane.unread == null ||
      (working && !seen.working) ||
      (resync && seen.alert && !sameAlert(pane.unread, seen.alert))
    ) {
      paneToasts.delete(paneId);
      dismissNotification(paneToastId(paneId));
    } else seen.working = working;
  }
}

/** Dismisses task toasts once the task no longer needs the user. */
function clearTaskToasts(tasks: Task[]) {
  const attention = new Set(tasks.filter((task) => task.attention != null).map((task) => task.id));
  const ready = new Set(tasks.filter((task) => taskGroup(task) === 'ready').map((task) => task.id));
  for (const [taskId, kind] of taskToasts)
    if (!(kind === 'ready' ? ready : attention).has(taskId)) {
      taskToasts.delete(taskId);
      dismissNotification(taskToastId(taskId));
    }
  for (const [paneId, seen] of paneToasts)
    if (seen.taskId != null && !attention.has(seen.taskId)) {
      paneToasts.delete(paneId);
      dismissNotification(paneToastId(paneId));
    }
}

// Browsers ignore permission requests outside a user gesture, so ask from a toast button.
function offerOsNotifications(showToast: ReturnType<typeof useStore.getState>['showToast']) {
  if (osNotificationsOffered || typeof Notification === 'undefined' || Notification.permission !== 'default') return;
  osNotificationsOffered = true;
  showToast('Enable desktop notifications?', 'info', {
    body: 'Get alerted when an agent needs you while oodi is in the background.',
    persistent: true,
    action: {
      label: 'Enable',
      // Request within the click; dismiss once the user decides.
      run: (dismiss) =>
        void Notification.requestPermission().then((permission) => {
          if (permission !== 'default') dismiss();
        }),
    },
  });
}

export function useControlSocket() {
  const wsRef = useRef<WebSocket | null>(null);
  const setSessions = useStore((s) => s.setSessions);
  const setAllSessions = useStore((s) => s.setAllSessions);
  const setAgentPanes = useStore((s) => s.setAgentPanes);
  const setConfig = useStore((s) => s.setConfig);
  const setControlConnectionState = useStore((s) => s.setControlConnectionState);
  const showToast = useStore((s) => s.showToast);

  useEffect(() => {
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;
    let graceTimer: number | undefined;
    let disposed = false;
    // This connection's id; the server names the client that shows OS notifications.
    let clientId: number | null = null;
    // Set while reconnecting; attempts that fail add to it.
    let outage: ControlOutage | null = null;
    const clearGrace = () => {
      clearTimeout(graceTimer);
      graceTimer = undefined;
    };
    const updateGrace = () => {
      // Give a resumed page the grace period once it is visible.
      if (!outage || outage.blocking || (outage.resumed && document.visibilityState === 'hidden')) {
        clearGrace();
        return;
      }
      graceTimer ??= window.setTimeout(() => {
        graceTimer = undefined;
        if (!outage || (outage.resumed && document.visibilityState === 'hidden')) return;
        outage = { ...outage, blocking: true };
        setControlConnectionState('reconnecting', outage);
      }, RECONNECT_GRACE_MS);
    };
    // The server shows the dark or light scheme the system of the browser that
    // last reported (or was focused) prefers, while `appearance` is `auto`.
    const reportColorMode = () => {
      if (ws?.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: 'system_color_mode', mode: systemColorMode() }));
      }
    };
    const reportFocus = () => {
      if (clientId != null && ws?.readyState === WebSocket.OPEN && windowAttended()) {
        ws.send(JSON.stringify({ type: 'focus_client' }));
        reportColorMode();
      }
    };
    window.addEventListener('focus', reportFocus);
    document.addEventListener('visibilitychange', reportFocus);
    document.addEventListener('visibilitychange', updateGrace);
    const systemLight = window.matchMedia?.(SYSTEM_LIGHT_QUERY);
    systemLight?.addEventListener('change', reportColorMode);

    function connect() {
      if (disposed) return;

      const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      reconnectTimer = null;
      const socket = new WebSocket(`${protocol}//${window.location.host}/ws/control?color_mode=${systemColorMode()}`);
      ws = socket;
      wsRef.current = socket;
      // Got the state, so its loss is a new outage rather than a failed attempt.
      let established = false;

      socket.onopen = () => {
        console.log('[oodi] control socket connected');
      };

      // Show an OS notification if preferences allow and this client is the target.
      // Whether the user is looking at the task a notification is about.
      const taskShown = (taskId: number | undefined, away: boolean) =>
        taskId != null && !away && window.location.pathname === taskPath(taskId);
      const notifyOs = (
        msg: { level: NotificationLevel; body: string | null; os_client: number | null },
        title: string,
        tag?: string,
        onClick?: () => void,
      ) => {
        const prefs = useStore.getState().config?.notifications;
        const osWanted = (prefs?.os ?? true) && atLeast(msg.level, prefs?.['os-level'] ?? 'attention');
        const osTarget = msg.os_client == null || msg.os_client === clientId;
        // Some webviews (e.g. WKWebView) lack the Notification API.
        if (
          osWanted &&
          osTarget &&
          !windowAttended() &&
          typeof Notification !== 'undefined' &&
          Notification.permission === 'granted'
        ) {
          const notification = new Notification(title, { body: msg.body ?? undefined, tag });
          notification.onclick = () => {
            window.focus();
            onClick?.();
            notification.close();
          };
        }
        if (osWanted) offerOsNotifications(showToast);
      };

      socket.onmessage = (ev) => {
        if (ws !== socket) return;
        const msg: ServerMessage = JSON.parse(ev.data);
        if (msg.type === 'client') {
          clientId = msg.id;
          useStore.getState().updateAgentTelemetry([], true);
          // Sent again after it on connect, if the server has it.
          useStore.getState().setTailscale(null);
          useStore.getState().setConnect(null);
          reportFocus();
        } else if (msg.type === 'state') {
          setSessions(msg.sessions);
          setAllSessions(msg.all_sessions);
          setAgentPanes(msg.agent_panes);
          clearPaneToasts(msg.all_sessions, !established);
          established = true;
          outage = null;
          clearGrace();
          setControlConnectionState('connected');
        } else if (msg.type === 'agent_telemetry') {
          useStore.getState().updateAgentTelemetry(msg.panes, msg.replace, msg.removed_panes);
        } else if (msg.type === 'command_result') {
          if (msg.error) showToast(msg.error, 'error');
          if (msg.request_id) {
            pendingRequests.get(msg.request_id)?.(msg.error);
            pendingRequests.delete(msg.request_id);
          }
        } else if (msg.type === 'config') {
          const previous = useStore.getState().config?.version;
          setConfig(msg.config);
          // On reconnect after an upgrade or restart.
          if (previous && previous !== msg.config.version) {
            showToast(`oodi server updated to ${msg.config.version}`, 'success', { body: `Was ${previous}` });
          }
        } else if (msg.type === 'toast') {
          showToast(msg.message, msg.level, { persistent: msg.persistent });
        } else if (msg.type === 'pane_notification') {
          const away = !windowAttended();
          const paneId = msg.pane_id;
          // tag per pane so a burst from one pane coalesces into a single
          // updating banner instead of stacking N popups (renotify
          // defaults to false, so updates don't re-alert).
          const taskId = msg.task_id ?? undefined;
          notifyOs(msg, msg.title || `Agent: ${msg.event}`, `oodi-pane-${paneId}`, () =>
            taskId != null ? useStore.getState().navigateToTask(taskId) : useStore.getState().navigateToPane(paneId),
          );
          if (msg.level === 'attention' || msg.level === 'error') {
            // Show an in-app toast unless the user is looking at the notified pane or task.
            const state = useStore.getState();
            const match = window.location.pathname.match(/^\/s\/([^/]+)/);
            const activeSessionName = match ? decodeURIComponent(match[1]) : null;
            const activeSession = activeSessionName
              ? state.allSessions.find((s) => s.name === activeSessionName)
              : null;
            const focusedPaneId = activeSession
              ? activeSession.windows[activeSession.active_window]?.panes[
                  activeSession.windows[activeSession.active_window]?.active_pane
                ]?.id
              : null;
            if ((away || msg.pane_id !== focusedPaneId) && !taskShown(taskId, away)) {
              const label = msg.title || msg.event;
              // One per pane: a newer one replaces it, as the OS notification's tag does.
              showToast(label, msg.level, {
                body: msg.body ?? undefined,
                paneId: msg.pane_id,
                taskId,
                id: paneToastId(paneId),
              });
              // The pane's state, sent just before, has the alert it keeps.
              const pane = findPane(state.allSessions, paneId);
              const working = pane?.agent_status.state === 'working';
              paneToasts.set(paneId, { working, taskId, alert: pane?.unread ?? null });
            }
          }
        } else if (msg.type === 'notification') {
          const taskId = msg.task_id ?? undefined;
          notifyOs(
            msg,
            msg.title,
            undefined,
            taskId != null ? () => useStore.getState().navigateToTask(taskId) : undefined,
          );
          if (!taskShown(taskId, !windowAttended())) {
            showToast(msg.title, msg.level, {
              body: msg.body ?? undefined,
              taskId,
              ...(taskId != null && { id: taskToastId(taskId) }),
            });
            // The task's state came first. Others, like a merge, just expire.
            const task = useStore.getState().tasks.find((t) => t.id === taskId);
            if (task?.attention) taskToasts.set(task.id, 'attention');
            else if (task && taskGroup(task) === 'ready') taskToasts.set(task.id, 'ready');
            else if (taskId != null) taskToasts.delete(taskId);
          }
        } else if (msg.type === 'focus_pane') {
          useStore.getState().navigateToPane(msg.pane_id);
        } else if (msg.type === 'open_file_browser') {
          useStore.getState().navigateToPane(msg.pane_id);
          useStore.getState().setFileBrowserOpen(true, msg.path, msg.pane_id, msg.mode, msg.focus_file);
        } else if (msg.type === 'editor_reveal') {
          revealInEditor(msg.pane_id, msg.path, msg.line);
        } else if (msg.type === 'open_nvim') {
          useStore.getState().navigateToPane(msg.pane_id);
          useStore.getState().setNvimOpen(true, msg.pane_id);
        } else if (msg.type === 'open_vscode') {
          const store = useStore.getState();
          const editor = vscodeRequestEditor(store.config, msg.explicit, document.hasFocus());
          if (editor) {
            store.navigateToPane(msg.pane_id);
            // VS Code already has the file; another editor is asked for it here.
            if (editor === 'vscode') store.setVscodeOpen(true, msg.pane_id);
            else openInEditor((m) => wsRef.current?.send(JSON.stringify(m)), msg.pane_id, msg.path, msg.line, editor);
          }
        } else if (msg.type === 'editor_shut_down') {
          if (useStore.getState().editorShutDown(msg.editor, msg.id) && !msg.replay)
            showToast(`${msg.editor === 'vscode' ? 'VS Code' : 'Neovim'} shut down`, 'info');
        } else if (msg.type === 'update') {
          useStore.getState().setUpdateStatus(msg.status);
        } else if (msg.type === 'tailscale') {
          useStore.getState().setTailscale(msg.status);
        } else if (msg.type === 'sandbox') {
          useStore.getState().setSandboxHealth(msg.health);
        } else if (msg.type === 'connect') {
          useStore.getState().setConnect(msg.status);
        } else if (msg.type === 'chat_contexts') {
          useStore.getState().updateChatContexts(msg.contexts, msg.replace);
        } else if (msg.type === 'widgets') {
          useStore.getState().setWidgets(msg.widgets);
        } else if (msg.type === 'popups') {
          useStore.getState().setPopups(msg.popups);
        } else if (msg.type === 'forge') {
          useStore.getState().setForges(msg.statuses);
        } else if (msg.type === 'tasks') {
          useStore.getState().setTasks(msg.tasks);
          clearTaskToasts(msg.tasks);
        } else if (msg.type === 'workspaces') {
          useStore.getState().setWorkspaces(msg.workspaces);
        } else if (msg.type === 'epics') {
          useStore.getState().setEpics(msg.epics);
        } else if (msg.type === 'task_profiles') {
          useStore.getState().setTaskProfiles(msg.profiles);
        }
      };

      socket.onerror = (ev) => {
        console.error('[oodi] control socket error:', ev);
      };

      const lost = (retryingOnWake: boolean) => {
        if (ws !== socket) return;
        ws = null;
        if (!disposed)
          fetch('/api/sessions', { cache: 'no-store' })
            .then((response) => {
              if (disposed || needsPasskey(response)) return;
              if (response.status === 401) window.dispatchEvent(new Event('oodi-auth-required'));
            })
            .catch(() => {});
        wsRef.current = null;
        clientId = null;
        // A socket the suspension closed (iOS closes them while the page is
        // hidden) reconnects at once; its `close` can come after the wake.
        const resumed = established && resuming();
        for (const resolve of pendingRequests.values()) resolve(resumed ? 'Reconnecting…' : 'Connection lost');
        pendingRequests.clear();
        if (!disposed) {
          if (established) {
            outage = { resumed, failures: 0, blocking: false };
          } else if (!outage) {
            outage = { resumed: false, failures: 1, blocking: true };
          } else if (!retryingOnWake && (!outage.resumed || document.visibilityState === 'visible')) {
            outage = { ...outage, failures: outage.failures + 1, blocking: true };
          }
          setControlConnectionState('reconnecting', outage);
          updateGrace();
          const delay = resumed ? 0 : 2000;
          console.log(`[oodi] control socket closed, reconnecting in ${delay / 1000}s...`);
          reconnectTimer = window.setTimeout(connect, delay);
        }
      };
      socket.onclose = () => lost(false);
      watchSocket(socket, PING, (reason) => {
        lost(reason === 'wake');
        socket.close();
        if (reconnectTimer !== null) clearTimeout(reconnectTimer);
        connect();
      });
    }

    connect();
    // The network is back: retry now rather than after the delay.
    const offWake = onWake(() => {
      if (disposed || ws || reconnectTimer === null) return;
      clearTimeout(reconnectTimer);
      connect();
    });

    return () => {
      disposed = true;
      offWake();
      window.removeEventListener('focus', reportFocus);
      document.removeEventListener('visibilitychange', reportFocus);
      document.removeEventListener('visibilitychange', updateGrace);
      systemLight?.removeEventListener('change', reportColorMode);
      clearGrace();
      if (reconnectTimer) clearTimeout(reconnectTimer);
      ws?.close();
    };
  }, [setSessions, setAllSessions, setAgentPanes, setConfig, setControlConnectionState, showToast]);

  const send = useCallback((msg: ClientMessage) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ ...msg, request_id: String(++nextRequestId) }));
    } else {
      useStore.getState().showToast(notSent(), 'error');
    }
  }, []);

  /** Like `send`, resolving with the command's error, or null once it succeeded. */
  const request = useCallback(
    (msg: ClientMessage) =>
      new Promise<string | null>((resolve) => {
        if (wsRef.current?.readyState !== WebSocket.OPEN) {
          const message = notSent();
          useStore.getState().showToast(message, 'error');
          return resolve(message);
        }
        const id = String(++nextRequestId);
        pendingRequests.set(id, resolve);
        wsRef.current.send(JSON.stringify({ ...msg, request_id: id }));
      }),
    [],
  );

  useEffect(() => {
    // Browser tests' handle on this tab's control socket (`settled` in browser-test-utils.ts).
    if (!import.meta.env.VITE_OODI_TEST) return;
    const w = window as { __oodiTest?: { connected(): boolean; request: typeof request } };
    w.__oodiTest = { connected: () => wsRef.current?.readyState === WebSocket.OPEN, request };
    return () => void delete w.__oodiTest;
  }, [request]);

  return { send, request };
}
