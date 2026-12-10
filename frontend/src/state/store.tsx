import { create } from 'zustand';
import { type Notification, showNotification } from '../lib/notifications';
import type { PaneTerminal as Terminal } from '../lib/paneTerminal';
import { SessionState, SessionSummary, ClientConfig, LayoutRect, Overlay } from './types';
import type { ClientMessage, NotificationLevel } from '../protocol/messages';
import type { ConnectionState, ControlOutage } from '../lib/connectionState';
import type {
  AgentTelemetry,
  ConnectStatus,
  Editor,
  EpicView,
  ForgeStatus,
  PaneContext,
  TaskView as Task,
  TaskProfile,
  Workspace,
  PopupSummary,
  TailscaleStatus,
  SandboxHealth,
  UpdateStatus,
  WidgetSummary,
} from '../generated/protocol';
import { mergeTelemetry } from '../lib/agentUsage';
import { cacheThemes } from './startupTheme';
import { taskPath } from '../lib/views';

export const forgeKey = (repoId: string, branch: string) => `${repoId}\n${branch}`;

export type FileBrowserMode = 'files' | 'git' | 'process';

interface AppStore {
  // All sessions from server (broadcast to all tabs)
  sessions: SessionSummary[];
  allSessions: SessionState[];
  config: ClientConfig | null;
  // Local-only settings preview. It never crosses the control socket and is
  // cleared when the settings overlay unmounts.
  configPreview: ClientConfig | null;
  settingsOpen: boolean;
  prefixActive: boolean;
  overlay: Overlay | null;
  // The panes view's recent windows (prefix + w). `recentWindowsMounted` flips true on
  // first open and stays true, so its thumbnail mirrors stay warm.
  recentWindowsOpen: boolean;
  recentWindowsMounted: boolean;
  /** The window the recent windows view zooms into as it closes; the shown one if null. */
  recentWindowsTarget: string | null;
  /** Whether the recent windows view hides the panes, which then can't take focus. */
  panesHidden: boolean;
  /** Panes whose agent hooks report a running session. */
  agentPanes: Set<string>;
  /** Whether this client shows pressed keys. Local UI state. */
  keyOverlay: boolean;
  setKeyOverlay: (on: boolean) => void;
  /** Open `btmux pick`, `confirm`, and `input` widgets. */
  widgets: WidgetSummary[];
  /** Open `btmux popup` popups, over their panes. */
  popups: PopupSummary[];
  /** The popup this tab shows, which owns the keyboard. */
  popupShown: PopupSummary | null;
  /** Pull request and CI status by `forgeKey(repo_id, branch)`. */
  forges: Map<string, ForgeStatus>;
  /** Every task, as the server last sent them. */
  tasks: Task[];
  setTasks: (tasks: Task[]) => void;
  /** The server has sent the tasks since this page loaded. */
  tasksLoaded: boolean;
  workspaces: Workspace[];
  setWorkspaces: (workspaces: Workspace[]) => void;
  epics: EpicView[];
  /** Whether the server has sent its epics yet. */
  epicsLoaded: boolean;
  setEpics: (epics: EpicView[]) => void;
  taskProfiles: TaskProfile[];
  setTaskProfiles: (taskProfiles: TaskProfile[]) => void;
  setForges: (statuses: ForgeStatus[]) => void;
  agentTelemetry: Record<string, AgentTelemetry>;
  updateAgentTelemetry: (panes: AgentTelemetry[], replace?: boolean, removed?: string[]) => void;
  /** Chats' context windows by pane, for views not following the chat. */
  chatContexts: Record<string, PaneContext>;
  updateChatContexts: (contexts: PaneContext[], replace: boolean) => void;
  // The server's `--tailscale` status; null without it.
  tailscale: TailscaleStatus | null;
  // How the server's version compares to the latest release; null until known.
  updateStatus: UpdateStatus | null;
  // The Multipass sandbox's heartbeat, while a session uses it.
  sandboxHealth: SandboxHealth | null;
  // The server's btmux connect status; null without a registration.
  connect: ConnectStatus | null;
  // display-panes (prefix + q): briefly overlays each pane's index on the active
  // window. While true the keybinding hook captures digit presses to select a
  // pane by number (and any other key dismisses it); it auto-hides on a timer.
  paneNumbersVisible: boolean;
  // Session/window switcher modal (prefix + s / choose-tree). A centered modal
  // with a session→window tree and a live pane preview. Like the recent windows view it
  // takes over the keyboard while open (the keybinding hook early-returns).
  switcherOpen: boolean;
  // The new-task action asked for the New task dialog, which the Agents view opens once its Tasks tab shows.
  newTaskRequested: boolean;
  // The new-workspace action, likewise for the Workspaces tab, with the repository to start from.
  newWorkspaceRequested: { repo: string } | null;
  // The new-epic action, likewise for the New epic dialog on the Epics tab, with the repository to start from.
  newEpicRequested: { repo: string } | null;
  // The phone-width sidebar drawer, opened from the status bar.
  mobileNavOpen: boolean;
  // Neovim surface (prefix + e with editor = neovim), pinned over nvimPaneId.
  nvimOpen: boolean;
  nvimPaneId: string | null;
  // The pinned pane's rect in the shown window, published by the active SessionPane.
  nvimRect: LayoutRect | null;
  // VS Code surface (prefix + e with editor = vscode), pinned like Neovim.
  vscodeOpen: boolean;
  vscodePaneId: string | null;
  vscodeRect: LayoutRect | null;
  // Bumped when VS Code's server stops, so the surface drops its stale iframe.
  vscodeEpoch: number;
  // The id of the last VS Code shutdown this tab applied.
  vscodeShutdown: string | null;
  // The folder VS Code shows, from its address.
  vscodeFolder: string | null;
  // Bumped each time the surface is shown, which may switch it to its pane's folder.
  vscodeShown: number;
  browserOpen: boolean;
  browserPaneId: string | null;
  browserRect: LayoutRect | null;
  // A pane divider is being dragged: terminals keep their grids until it ends.
  dividerDragging: boolean;
  setDividerDragging: (dragging: boolean) => void;
  // File browser overlay (prefix + f / g)
  fileBrowserOpen: boolean;
  fileBrowserCwd: string | null;
  fileBrowserInitialMode: FileBrowserMode;
  fileBrowserFocusFile: string | null;
  // The pane whose slot the file browser occupies. Null when closed.
  fileBrowserPaneId: string | null;
  // State of the /ws/control socket. The frontend holds no canonical state, so
  // while this isn't 'connected' the UI is showing stale data.
  controlConnectionState: ConnectionState;
  // The control socket's current outage, if any.
  controlOutage: ControlOutage | null;
  // Live emulator per mounted pane, registered by TerminalPane.
  // Non-reactive (mutated in place, nothing subscribes): it exists so actions
  // that run outside the pane tree — e.g. capture-pane in useKeybindings — can
  // read a pane's emulator buffer. SessionPane's registryRef is for focus only.
  terminals: Map<string, Terminal>;
  // Panes whose LaTeX overlay is open. Local UI state, never sent to the server.
  latexPanes: Set<string>;
  // Chat panes rendering `$…$` and `$$…$$` math. Local UI state.
  chatMath: Set<string>;
  setChatMath: (paneId: string, on: boolean) => void;
  // Chat panes showing their terminal instead of the chat. Local UI state.
  chatHidden: Set<string>;
  toggleChat: (paneId: string, shown?: boolean) => void;
  // Pane whose native editor an epic's page shows, which the Panes view then leaves to it. Local UI state.
  pageEditorPaneId: string | null;
  setPageEditorPaneId: (paneId: string | null) => void;
  // Pane whose scrollback search bar is open (prefix + /), if any.
  searchPaneId: string | null;
  setSearchPaneId: (paneId: string | null) => void;
  // Router navigate fn, registered by AppInner (which lives inside <BrowserRouter>).
  // Lets code outside the router — the control socket's OS-notification onclick —
  // do SPA navigation. Non-reactive (set once, read on demand).
  navigateFn: ((path: string) => void) | null;
  // Control sender paired with navigateFn so notification clicks can activate
  // the server-authoritative window and pane before changing the route.
  controlSendFn: ((message: ClientMessage) => void) | null;
  setSessions: (sessions: SessionSummary[]) => void;
  setAllSessions: (allSessions: SessionState[]) => void;
  setConfig: (config: ClientConfig) => void;
  setConfigPreview: (config: ClientConfig | null) => void;
  setSettingsOpen: (open: boolean) => void;
  setControlConnectionState: (state: ConnectionState, outage?: ControlOutage | null) => void;
  registerTerminal: (paneId: string, term: Terminal) => void;
  unregisterTerminal: (paneId: string, term: Terminal) => void;
  setPrefixActive: (active: boolean) => void;
  setOverlay: (overlay: Overlay | null) => void;
  setRecentWindowsOpen: (open: boolean, target?: string) => void;
  setPanesHidden: (hidden: boolean) => void;
  setAgentPanes: (paneIds: string[]) => void;
  setWidgets: (widgets: WidgetSummary[]) => void;
  setPopups: (popups: PopupSummary[]) => void;
  setPopupShown: (popup: PopupSummary | null) => void;
  setTailscale: (status: TailscaleStatus | null) => void;
  setUpdateStatus: (status: UpdateStatus | null) => void;
  setSandboxHealth: (health: SandboxHealth | null) => void;
  setConnect: (status: ConnectStatus | null) => void;
  setPaneNumbersVisible: (visible: boolean) => void;
  setSwitcherOpen: (open: boolean) => void;
  setNewTaskRequested: (requested: boolean) => void;
  setNewWorkspaceRequested: (requested: { repo: string } | null) => void;
  setNewEpicRequested: (requested: { repo: string } | null) => void;
  setMobileNavOpen: (open: boolean) => void;
  showToast: (
    message: string,
    level?: NotificationLevel,
    opts?: Pick<Notification, 'body' | 'paneId' | 'taskId' | 'persistent' | 'id' | 'action'>,
  ) => void;
  toggleLatex: (paneId: string) => void;
  setFileBrowserOpen: (
    open: boolean,
    cwd?: string | null,
    paneId?: string | null,
    initialMode?: FileBrowserMode,
    focusFile?: string | null,
  ) => void;
  // Opening pins the surface to paneId (default: the current pin).
  setNvimOpen: (open: boolean, paneId?: string | null) => void;
  setNvimRect: (rect: LayoutRect | null) => void;
  setVscodeOpen: (open: boolean, paneId?: string | null) => void;
  setVscodeRect: (rect: LayoutRect | null) => void;
  setVscodeFolder: (folder: string | null) => void;
  /** Close the surface of an editor whose server was shut down; false if VS Code's `id` was already applied. */
  editorShutDown: (editor: Editor, id: string | null) => boolean;
  setBrowserOpen: (open: boolean, paneId?: string | null) => void;
  setBrowserRect: (rect: LayoutRect | null) => void;
  // Hide the editor surfaces over paneId, revealing its terminal.
  hideEditorSurfaces: (paneId: string) => void;
  setNavigateFn: (fn: ((path: string) => void) | null) => void;
  setControlSendFn: (fn: ((message: ClientMessage) => void) | null) => void;
  // Navigate to the window containing a pane, if it can be located.
  navigateToPane: (paneId: string) => void;
  /** Shows a task in the Agents view, closing what would cover it. */
  navigateToTask: (taskId: number) => void;
  // Derive a session snapshot by id from allSessions
  getSession: (sessionId: string) => SessionState | null;
  getActivePaneId: (sessionId: string) => string | null;
}

/** Closes whichever surface covers `paneId`: only one can. */
const surfacesOff = (s: AppStore, paneId: string | null): Partial<AppStore> => ({
  ...(s.nvimOpen && s.nvimPaneId === paneId && { nvimOpen: false }),
  ...(s.vscodeOpen && s.vscodePaneId === paneId && { vscodeOpen: false }),
  ...(s.browserOpen && s.browserPaneId === paneId && { browserOpen: false }),
});

const sameRect = (a: LayoutRect | null, b: LayoutRect | null) =>
  a === b ||
  (!!a &&
    !!b &&
    a.paneId === b.paneId &&
    a.top === b.top &&
    a.left === b.left &&
    a.width === b.width &&
    a.height === b.height);

/** Relayed tabs get no browser or VS Code surface; the server refuses both. */
function unavailableOverRelay(config: ClientConfig | null, name: string): boolean {
  if (!config?.relayed) return false;
  showNotification({ message: `${name} isn't available over btmux connect`, level: 'info' });
  return true;
}

/** The pane's snapshot, from any session. */
export function findPaneState(s: { allSessions: SessionState[] }, paneId: string | null | undefined) {
  if (!paneId) return undefined;
  for (const session of s.allSessions)
    for (const win of session.windows) {
      const pane = win.panes.find((p) => p.id === paneId);
      if (pane) return pane;
    }
  return undefined;
}

/** Whether the native editor is shown over the pane (shared server state). */
export const editorShown = (s: { allSessions: SessionState[] }, paneId: string | null | undefined) =>
  !!findPaneState(s, paneId)?.editor.shown;

/** The native editor is what this tab shows over the pane: no local surface covers it. */
/** Whether this tab shows the pane's chat over it. */
/** Whether the recent windows view has the keyboard: from opening until the panes show again. */
export const recentWindowsCover = (s: AppStore) => s.recentWindowsOpen || s.panesHidden;

export const chatOver = (s: AppStore, paneId: string | null | undefined) =>
  !!paneId &&
  !!findPaneState(s, paneId)?.chat &&
  !s.chatHidden.has(paneId) &&
  !(s.nvimOpen && s.nvimPaneId === paneId) &&
  !(s.vscodeOpen && s.vscodePaneId === paneId) &&
  !(s.browserOpen && s.browserPaneId === paneId);

/** The chat's message input over the pane: an editable field, or a phone's textarea. */
export const chatInput = (paneId: string) => {
  const pane = `[data-chat-pane="${CSS.escape(paneId)}"]`;
  return document.querySelector(`${pane} [contenteditable="true"], ${pane} textarea`);
};

export const nativeEditorOver = (s: AppStore, paneId: string | null | undefined) =>
  !!paneId &&
  !chatOver(s, paneId) &&
  editorShown(s, paneId) &&
  !(s.nvimOpen && s.nvimPaneId === paneId) &&
  !(s.vscodeOpen && s.vscodePaneId === paneId) &&
  !(s.browserOpen && s.browserPaneId === paneId);

/** The native editor's input over the pane. */
export const nativeEditorInput = (paneId: string) =>
  document.querySelector(`[data-native-editor][data-pane-id="${CSS.escape(paneId)}"]`);

const KEY_OVERLAY_STORAGE = 'btmux.keyOverlay';

/** On with `?keys` in the URL (for recordings), else as this browser last left it. */
function initialKeyOverlay(): boolean {
  if (typeof window === 'undefined') return false;
  if (new URLSearchParams(window.location.search).has('keys')) return true;
  try {
    return localStorage.getItem(KEY_OVERLAY_STORAGE) === '1';
  } catch {
    return false;
  }
}

// Terminals of a pane that a later one replaced in `terminals`, oldest first.
const replacedTerminals = new Map<string, Terminal[]>();

/** The registered terminal rendered into `element`, whichever `terminals` lists for its pane. */
export function terminalAt(element: Element | null | undefined): Terminal | undefined {
  if (!element) return undefined;
  for (const term of useStore.getState().terminals.values()) if (term.element === element) return term;
  for (const list of replacedTerminals.values()) for (const term of list) if (term.element === element) return term;
  return undefined;
}

export const useStore = create<AppStore>((set, get) => ({
  sessions: [],
  allSessions: [],
  config: null,
  configPreview: null,
  settingsOpen: false,
  prefixActive: false,
  overlay: null,
  recentWindowsOpen: false,
  recentWindowsMounted: false,
  recentWindowsTarget: null,
  panesHidden: false,
  agentPanes: new Set(),
  keyOverlay: initialKeyOverlay(),
  setKeyOverlay: (keyOverlay) => {
    try {
      localStorage.setItem(KEY_OVERLAY_STORAGE, keyOverlay ? '1' : '');
    } catch {
      // Not remembered without storage.
    }
    set({ keyOverlay });
  },
  widgets: [],
  popups: [],
  popupShown: null,
  forges: new Map(),
  tasks: [],
  tasksLoaded: false,
  setTasks: (tasks) => set({ tasks, tasksLoaded: true }),
  workspaces: [],
  setWorkspaces: (workspaces) => set({ workspaces }),
  epics: [],
  epicsLoaded: false,
  setEpics: (epics) => set({ epics, epicsLoaded: true }),
  taskProfiles: [],
  setTaskProfiles: (taskProfiles) => set({ taskProfiles }),
  setForges: (statuses) => set({ forges: new Map(statuses.map((s) => [forgeKey(s.repo_id, s.branch), s])) }),
  agentTelemetry: {},
  updateAgentTelemetry: (panes, replace = false, removed = []) =>
    set((state) => {
      const agentTelemetry = replace ? {} : { ...state.agentTelemetry };
      for (const pane of panes) agentTelemetry[pane.pane_id] = mergeTelemetry(agentTelemetry[pane.pane_id], pane);
      for (const id of removed) delete agentTelemetry[id];
      return { agentTelemetry };
    }),
  chatContexts: {},
  updateChatContexts: (contexts, replace) =>
    set((state) => {
      const chatContexts = replace ? {} : { ...state.chatContexts };
      for (const context of contexts) chatContexts[context.pane_id] = context;
      return { chatContexts };
    }),
  tailscale: null,
  updateStatus: null,
  sandboxHealth: null,
  connect: null,
  paneNumbersVisible: false,
  switcherOpen: false,
  newTaskRequested: false,
  newWorkspaceRequested: null,
  newEpicRequested: null,
  mobileNavOpen: false,
  nvimOpen: false,
  nvimPaneId: null,
  nvimRect: null,
  vscodeOpen: false,
  vscodePaneId: null,
  vscodeRect: null,
  vscodeEpoch: 0,
  vscodeShutdown: null,
  vscodeFolder: null,
  vscodeShown: 0,
  browserOpen: false,
  browserPaneId: null,
  browserRect: null,
  dividerDragging: false,
  setDividerDragging: (dragging) => set({ dividerDragging: dragging }),
  fileBrowserOpen: false,
  fileBrowserCwd: null,
  fileBrowserInitialMode: 'files',
  fileBrowserFocusFile: null,
  fileBrowserPaneId: null,
  controlConnectionState: 'connecting',
  controlOutage: null,
  terminals: new Map(),
  latexPanes: new Set(),
  chatMath: new Set(),
  setChatMath: (paneId, on) =>
    set((s) => {
      if (s.chatMath.has(paneId) === on) return s;
      const next = new Set(s.chatMath);
      if (on) next.add(paneId);
      else next.delete(paneId);
      return { chatMath: next };
    }),
  chatHidden: new Set(),
  toggleChat: (paneId, shown) =>
    set((s) => {
      const next = new Set(s.chatHidden);
      const show = shown ?? next.has(paneId);
      if (show) next.delete(paneId);
      else next.add(paneId);
      return { chatHidden: next };
    }),
  pageEditorPaneId: null,
  setPageEditorPaneId: (paneId) => set({ pageEditorPaneId: paneId }),
  searchPaneId: null,
  setSearchPaneId: (paneId) => set({ searchPaneId: paneId }),
  navigateFn: null,
  controlSendFn: null,
  setSessions: (sessions) => set({ sessions }),
  setAllSessions: (allSessions) => set({ allSessions }),
  setConfig: (config) => {
    set({ config });
    cacheThemes(config.appearance, config.dark_theme, config.light_theme);
  },
  setConfigPreview: (configPreview) => set({ configPreview }),
  setSettingsOpen: (settingsOpen) => set({ settingsOpen, prefixActive: false }),
  setControlConnectionState: (controlConnectionState, controlOutage = null) =>
    set({ controlConnectionState, controlOutage }),
  registerTerminal: (paneId, term) => {
    const map = get().terminals;
    const previous = map.get(paneId);
    if (previous && previous !== term)
      replacedTerminals.set(paneId, [...(replacedTerminals.get(paneId) ?? []), previous]);
    map.set(paneId, term);
  },
  // A stale unmount mustn't clobber a remounted pane's entry; a second
  // terminal of a pane (the Tasks tab's) hands the entry back as it goes.
  unregisterTerminal: (paneId, term) => {
    const map = get().terminals;
    const replaced = (replacedTerminals.get(paneId) ?? []).filter((other) => other !== term);
    if (map.get(paneId) === term) {
      const previous = replaced.pop();
      if (previous) map.set(paneId, previous);
      else map.delete(paneId);
    }
    if (replaced.length) replacedTerminals.set(paneId, replaced);
    else replacedTerminals.delete(paneId);
  },
  setPrefixActive: (active) => set({ prefixActive: active }),
  setOverlay: (overlay) => set({ overlay }),
  setFileBrowserOpen: (open, cwd, paneId, initialMode = 'files', focusFile = null) =>
    set({
      fileBrowserOpen: open,
      fileBrowserCwd: cwd ?? null,
      fileBrowserInitialMode: open ? initialMode : 'files',
      fileBrowserFocusFile: open ? focusFile : null,
      fileBrowserPaneId: paneId ?? null,
    }),
  setRecentWindowsOpen: (open, target) =>
    set((state) =>
      state.recentWindowsOpen === open
        ? state
        : {
            recentWindowsOpen: open,
            recentWindowsMounted: state.recentWindowsMounted || open,
            recentWindowsTarget: target ?? null,
            // Its dialog would cover the recent windows view, hidden with the panes.
            ...(open && { fileBrowserOpen: false }),
          },
    ),
  setPanesHidden: (panesHidden) => set((state) => (state.panesHidden === panesHidden ? state : { panesHidden })),
  setAgentPanes: (paneIds) => set({ agentPanes: new Set(paneIds) }),
  setWidgets: (widgets) => set({ widgets }),
  setPopups: (popups) => set({ popups }),
  setPopupShown: (popupShown) => set({ popupShown }),
  setTailscale: (tailscale) => set({ tailscale }),
  setUpdateStatus: (updateStatus) => set({ updateStatus }),
  setSandboxHealth: (sandboxHealth) => set({ sandboxHealth }),
  setConnect: (connect) => set({ connect }),
  setPaneNumbersVisible: (visible) => set({ paneNumbersVisible: visible }),
  setSwitcherOpen: (open) => set({ switcherOpen: open }),
  setNewTaskRequested: (newTaskRequested) => set({ newTaskRequested }),
  setNewWorkspaceRequested: (newWorkspaceRequested) => set({ newWorkspaceRequested }),
  setNewEpicRequested: (newEpicRequested) => set({ newEpicRequested }),
  setMobileNavOpen: (open) => set({ mobileNavOpen: open }),
  // One surface per pane: opening one over another's pane closes the other.
  setNvimOpen: (open, paneId) =>
    set((s) => {
      const nvimPaneId = open && paneId !== undefined ? paneId : s.nvimPaneId;
      return { ...(open && surfacesOff(s, nvimPaneId)), nvimOpen: open, nvimPaneId };
    }),
  setNvimRect: (rect) => set((s) => (sameRect(s.nvimRect, rect) ? s : { nvimRect: rect })),
  setVscodeOpen: (open, paneId) => {
    if (open && unavailableOverRelay(get().config, 'VS Code')) return;
    set((s) => {
      const vscodePaneId = open && paneId !== undefined ? paneId : s.vscodePaneId;
      return {
        ...(open && surfacesOff(s, vscodePaneId)),
        vscodeOpen: open,
        vscodePaneId,
        vscodeShown: s.vscodeShown + (open ? 1 : 0),
      };
    });
  },
  setVscodeRect: (rect) => set((s) => (sameRect(s.vscodeRect, rect) ? s : { vscodeRect: rect })),
  setVscodeFolder: (vscodeFolder) => set({ vscodeFolder }),
  editorShutDown: (editor, id) => {
    if (editor === 'neovim') set({ nvimOpen: false });
    else if (editor === 'vscode') {
      if (id === get().vscodeShutdown) return false;
      set((s) => ({ vscodeOpen: false, vscodeEpoch: s.vscodeEpoch + 1, vscodeShutdown: id }));
    }
    return true;
  },
  setBrowserOpen: (open, paneId) => {
    if (open && unavailableOverRelay(get().config, 'The browser')) return;
    set((s) => {
      const browserPaneId = open && paneId !== undefined ? paneId : s.browserPaneId;
      return { ...(open && surfacesOff(s, browserPaneId)), browserOpen: open, browserPaneId };
    });
  },
  setBrowserRect: (rect) => set((s) => (sameRect(s.browserRect, rect) ? s : { browserRect: rect })),
  hideEditorSurfaces: (paneId) => set((s) => surfacesOff(s, paneId)),
  showToast: (message, level = 'info', opts) => showNotification({ message, level, ...opts }),
  // A chat shown over the pane renders math inline; a terminal gets the overlay.
  toggleLatex: (paneId) =>
    set((s) => {
      const key = chatOver(s, paneId) ? 'chatMath' : 'latexPanes';
      const next = new Set(s[key]);
      if (!next.delete(paneId)) next.add(paneId);
      return { [key]: next };
    }),
  setNavigateFn: (fn) => set({ navigateFn: fn }),
  setControlSendFn: (fn) => set({ controlSendFn: fn }),
  navigateToPane: (paneId) => {
    const { allSessions, navigateFn, controlSendFn } = get();
    if (!navigateFn || !controlSendFn) return;
    for (const session of allSessions) {
      for (const [windowIndex, win] of session.windows.entries()) {
        if (win.panes.some((p) => p.id === paneId)) {
          // select_pane targets the session's active window, so these commands
          // must stay ordered on the same control socket.
          controlSendFn({ type: 'switch_window', session_id: session.id, index: windowIndex });
          controlSendFn({ type: 'select_pane', session_id: session.id, pane_id: paneId });
          navigateFn(`/s/${encodeURIComponent(session.name)}/w/${encodeURIComponent(win.name)}`);
          // The recent windows view would cover the pane.
          get().setRecentWindowsOpen(false, win.id);
          return;
        }
      }
    }
  },
  navigateToTask: (taskId) => {
    const { navigateFn } = get();
    if (!navigateFn) return;
    set({
      overlay: null,
      settingsOpen: false,
      recentWindowsOpen: false,
      switcherOpen: false,
      mobileNavOpen: false,
      fileBrowserOpen: false,
      fileBrowserPaneId: null,
      prefixActive: false,
    });
    navigateFn(taskPath(taskId));
  },
  getSession: (sessionId) => {
    return get().allSessions.find((s) => s.id === sessionId) ?? null;
  },
  getActivePaneId: (sessionId) => {
    const session = get().allSessions.find((s) => s.id === sessionId);
    if (!session) return null;
    const window = session.windows[session.active_window];
    if (!window) return null;
    return window.panes[window.active_pane]?.id ?? null;
  },
}));
