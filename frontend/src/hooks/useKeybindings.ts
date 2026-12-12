import { useEffect, useMemo, useRef } from 'react';
import {
  chatInput,
  chatOver,
  editorShown,
  findPaneState,
  nativeEditorInput,
  nativeEditorOver,
  useStore,
} from '../state/store';
import { dispatchKey } from '../lib/paneTerminal';
import { layerTakesEscape } from '../lib/layerEscape';
import { dismissAllNotifications } from '../lib/notifications';
import {
  EDITOR_COMMANDS,
  LSP_COMMANDS,
  QUICK_OPEN_NEEDS_FOLDER,
  runEditorCommand,
  runEditorCommandWhenShown,
} from '../lib/nativeEditor/registry';
import { findPane, vscodeFolderFor, workspaceFolder } from '../lib/vscodeFolder';
import { ClientMessage } from '../protocol/messages';
import type { Appearance } from '../state/types';
import type { AgentCli } from '../generated/protocol';
import { Overlay, PickerItem } from '../state/types';
import { paneIdsInOrder } from '../state/layout';
import { adjacentSession, SYSTEM_SESSION_TIP } from '../state/sessionNavigation';
import { sortWindows } from '../state/windowMru';
import {
  CONFIG_DEFAULTS,
  getFontWeightRange,
  getMacosEditKeys,
  getPrefix,
  getRepeatTime,
  getTerminalFontFamily,
  getTerminalFontWeight,
  getVscodeKeys,
  getWindowSort,
  FONT_WEIGHT_STEP,
} from '../state/configDefaults';

import { matchesPrefix, parsePrefix, prefixBytes, prefixNvimKeys, type ParsedKey } from '../lib/prefixKey';
import { resizeRatio, type ResizeDirection } from '../lib/resizePane';
import { openFileBrowserFiles } from '../lib/openFileBrowserFiles';
import { pasteImage } from '../lib/pasteImage';
import { inPaneTerminal, macEditKey } from '../lib/macEditKeys';
import { isTouchPrimary } from '../lib/touch';
import { sendToNvim } from '../components/NvimSurface';
import { sendPrefixToBrowser } from '../components/BrowserSurface';
import { sendPrefixToVscode } from '../components/VscodeSurface';
import { colorSchemeLabel, DEFAULT_COLOR_SCHEMES } from '../lib/colorSchemeLabel';
import { APPEARANCES } from '../lib/appearance';
import { worktreeLabel } from '../lib/gitIdentity';
import { actionLabel, popupIndex } from '../lib/actionLabel';
import { keyCaster } from '../lib/keyCast';
import { chatAgents, newChat, noChatAgents } from '../lib/chat/agents';
import { cliLabel } from '../lib/tasks';
import { OPEN_SETTINGS, workbenchKey, type WorkbenchKey } from '../lib/workbenchKeys';
import {
  agentsPagePath,
  agentsTabPath,
  isAgentsPath,
  lastAgentsPath,
  parseAgentsPath,
  showPanes,
  type AgentsTab,
} from '../lib/views';
import { agentsViewBinds, runsInAgents } from '../lib/viewKeys';
import { routeEpic } from '../lib/newItem';

/** How long the display-panes (prefix + q) number overlay stays up, in ms. */
const DISPLAY_PANES_MS = 1500;

/** Auto-hide timer for the display-panes overlay (module-scoped: one at a time). */
let paneNumbersTimer = 0;

/** Set while the prefix is forwarded as a synthetic keydown, which the handler lets through to its target. */
let forwarding = false;

/** Presses the prefix in `input`, a chat's or editor's, without arming it again. */
function forwardPrefix(input: Element, p: ParsedKey) {
  forwarding = true;
  try {
    dispatchKey(input, p.key, { ctrlKey: p.ctrl, altKey: p.alt });
  } finally {
    forwarding = false;
  }
}

function sendPrefix(sessionId: string, p: ParsedKey, send: (msg: ClientMessage) => void) {
  const popup = useStore.getState().popupShown;
  if (popup) {
    const text = prefixBytes(p);
    if (text) send({ type: 'write_pane_input', session_id: sessionId, pane_id: popup.id, text });
    return;
  }
  const keys = prefixNvimKeys(p);
  if (keys && useStore.getState().nvimOpen && sendToNvim(keys)) return;
  const state = useStore.getState();
  const { getActivePaneId, browserOpen, browserPaneId, vscodeOpen, vscodePaneId } = state;
  const paneId = getActivePaneId(sessionId);
  if (nativeEditorOver(state, paneId)) {
    const input = nativeEditorInput(paneId!);
    if (input) forwardPrefix(input, p);
    return;
  }
  // The terminal under a chat is its host's.
  if (chatOver(state, paneId)) {
    const input = chatInput(paneId!);
    if (input) forwardPrefix(input, p);
    return;
  }
  // The browser or VS Code covers this pane's terminal, which mustn't get its keys.
  if (browserOpen && paneId === browserPaneId) return sendPrefixToBrowser(p);
  if (vscodeOpen && paneId === vscodePaneId) return sendPrefixToVscode(p);
  const text = prefixBytes(p);
  if (paneId && text) send({ type: 'write_pane_input', session_id: sessionId, pane_id: paneId, text });
}

/** Sends the prefix to the Agents view's terminal, chat, or editor holding `target`, if one does. */
function sendPrefixToTaskAgent(target: EventTarget | null, p: ParsedKey, send: (msg: ClientMessage) => void) {
  // An epic's page's editor.
  const editor = target instanceof Element ? target.closest<HTMLElement>('[data-page-editor]') : null;
  if (editor?.dataset.pageEditor) {
    const input = nativeEditorInput(editor.dataset.pageEditor);
    if (input) forwardPrefix(input, p);
    return true;
  }
  const surface = target instanceof Element ? target.closest<HTMLElement>('[data-task-agent]') : null;
  const paneId = surface?.dataset.taskAgent;
  if (!surface || !paneId) return false;
  // The terminal under a chat is its host's, so it never gets the prefix.
  if (surface.querySelector('[data-chat-pane]')) {
    const input = surface.querySelector('[data-chat-pane] [contenteditable="true"], [data-chat-pane] textarea');
    if (input) forwardPrefix(input, p);
    return true;
  }
  const session = useStore
    .getState()
    .allSessions.find((s) => s.windows.some((w) => w.panes.some((pane) => pane.id === paneId)));
  const text = prefixBytes(p);
  if (session && text) send({ type: 'write_pane_input', session_id: session.id, pane_id: paneId, text });
  return true;
}

/** VS Code's key `e` presses where it applies; VS Code keeps its own while focused. */
function workbenchChord(e: KeyboardEvent): WorkbenchKey | undefined {
  if (!getVscodeKeys(useStore.getState().config)) return undefined;
  if (document.activeElement?.matches('iframe[title="VS Code"]')) return undefined;
  const key = workbenchKey(e);
  if (!key || (key.terminal && !inPaneTerminal(e.target))) return undefined;
  // Quick open is the native editor's, which runs its own for its pane while focused.
  if (
    key.action === 'editor-quick-open' &&
    ((useStore.getState().config?.editor ?? 'native') !== 'native' ||
      (e.target instanceof Element && e.target.closest('[data-native-editor]')))
  )
    return undefined;
  return key;
}

/** A `[root-keys]` bind, its key parsed. */
interface RootBind {
  action: string;
  key: ParsedKey;
}

/**
 * Whether root keys apply where `target` has focus: a pane's or popup's
 * terminal, a popup, or nothing. Everything else, such as editors and the
 * browser over a pane, their tabs and controls, menus, and text fields, keeps
 * them, as VS Code keeps its own. An open menu keeps them too, as does a task's
 * terminal in the Agents view, whose pane isn't in the session they act on.
 */
function takesRootKeys(target: EventTarget | null): boolean {
  // Astryx keeps closed menus mounted.
  if ([...document.querySelectorAll('[role="menu"]')].some((menu) => menu.checkVisibility())) return false;
  if (document.activeElement?.matches('iframe')) return false;
  if (!(target instanceof Element) || target === document.body || target === document.documentElement) return true;
  if (target.closest('[data-pane-widget], [data-task-agent], [data-page-editor]')) return false;
  return !!target.closest('[data-pane-terminal]') || target.matches('[data-popup]');
}

/** `e` presses `key` as `[keys]` tells keys apart: case (Shift) counts, and named keys take no Shift. */
function pressesRootKey(e: KeyboardEvent, key: ParsedKey): boolean {
  if (e.ctrlKey !== key.ctrl || e.altKey !== key.alt) return false;
  if (key.key === ' ') return !e.shiftKey && (e.key === ' ' || e.code === 'Space');
  if (key.key.length > 1) return !e.shiftKey && e.key === key.key;
  // A modified letter goes by Shift, not its case, which Caps Lock changes.
  if ((key.ctrl || key.alt) && /^[a-z]$/i.test(key.key) && e.key.toLowerCase() === key.key.toLowerCase())
    return e.shiftKey === (key.key !== key.key.toLowerCase());
  if (e.key === key.key) return true;
  // macOS Option composes characters (Option+x is "≈"); use the physical key.
  const physical = key.alt ? e.code.match(/^(?:Key([A-Z])|Digit(\d))$/) : null;
  if (!physical) return false;
  const letter = physical[1];
  if (letter) return key.key === (e.shiftKey ? letter : letter.toLowerCase());
  return !e.shiftKey && key.key === physical[2];
}

/** The root bind `e` presses where it applies. */
function rootBindFor(e: KeyboardEvent, binds: RootBind[]): RootBind | undefined {
  if (!binds.length || e.metaKey || e.isComposing || !takesRootKeys(e.target)) return undefined;
  return binds.find((bind) => pressesRootKey(e, bind.key));
}

/** In a modal dialog other than a popup, whose terminal takes root keys. */
function inModalDialog(e: KeyboardEvent): boolean {
  const target = e.target instanceof Element ? e.target : document.activeElement;
  return !!target?.closest('dialog[open]') && !target.closest('[data-popup]');
}

/** Where an action runs instead of the active pane: a terminal's own pane, or a popup's. */
export interface ActionTarget {
  paneId: string;
  /** The popup's id over its pane. */
  termId: string;
}

/** The pane or popup holding `target`, which the server may not have selected yet. */
function focusedTarget(target: EventTarget | null): ActionTarget | undefined {
  if (!(target instanceof Element)) return undefined;
  const popup = useStore.getState().popupShown;
  if (popup && target.closest('[data-popup]')?.getAttribute('data-popup') === popup.id)
    return { paneId: popup.pane_id, termId: popup.id };
  const paneId = target.closest('[data-pane-id]')?.getAttribute('data-pane-id');
  return paneId ? { paneId, termId: paneId } : undefined;
}

/** Actions that stay armed for `repeat-time` after the prefix (tmux `bind -r`). */
function isRepeatable(action: string): boolean {
  return action.startsWith('navigate-') || action.startsWith('resize-pane-') || action.startsWith('scroll-page-');
}

/** Resolve the second key, trying `C-`/`M-` modified names before the bare key. */
function bindFor(e: KeyboardEvent, binds: Map<string, string>): string | undefined {
  const mods = (e.ctrlKey ? 'C-' : '') + (e.altKey ? 'M-' : '');
  return (mods ? binds.get(mods + e.key) : undefined) ?? binds.get(e.key);
}

export function useKeybindings(
  sessionId: string,
  send: (msg: ClientMessage) => void,
  onSwitchToSession: (sessionName: string) => void,
) {
  const config = useStore((s) => s.config);
  const prefixActive = useStore((s) => s.prefixActive);
  const setPrefixActive = useStore((s) => s.setPrefixActive);
  const overlay = useStore((s) => s.overlay);
  const recentWindowsOpen = useStore((s) => s.recentWindowsOpen);
  const switcherOpen = useStore((s) => s.switcherOpen);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const searchOpen = useStore((s) => s.searchPaneId !== null);
  const paneNumbersVisible = useStore((s) => s.paneNumbersVisible);
  const timeoutRef = useRef<number>(0);
  const repeatActiveRef = useRef(false);
  const repeatTimerRef = useRef<number>(0);

  const prefix = useMemo(
    () => parsePrefix(getPrefix(config)) ?? parsePrefix(CONFIG_DEFAULTS.prefix)!,
    [config?.prefix],
  );
  const binds = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of config?.binds ?? []) map.set(b.key, b.action);
    return map;
  }, [config?.binds]);
  const agentsBinds = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of agentsViewBinds(config)) map.set(b.key, b.action);
    return map;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [config?.agents_binds]);
  const rootBinds = useMemo(
    () =>
      (config?.root_binds ?? []).flatMap(({ action, key }) => {
        const parsed = parsePrefix(key);
        return parsed ? [{ action, key: parsed }] : [];
      }),
    [config?.root_binds],
  );

  // Keep refs so the single stable listener always reads current values
  // without needing to re-register on every state change.
  const prefixActiveRef = useRef(prefixActive);
  const overlayRef = useRef(overlay);
  const recentWindowsOpenRef = useRef(recentWindowsOpen);
  const switcherOpenRef = useRef(switcherOpen);
  const settingsOpenRef = useRef(settingsOpen);
  const searchOpenRef = useRef(searchOpen);
  const paneNumbersVisibleRef = useRef(paneNumbersVisible);
  const prefixRef = useRef(prefix);
  const repeatTimeRef = useRef(getRepeatTime(config));
  const macosEditKeysRef = useRef(getMacosEditKeys(config));
  const bindsRef = useRef(binds);
  const agentsBindsRef = useRef(agentsBinds);
  const rootBindsRef = useRef(rootBinds);
  const sessionIdRef = useRef(sessionId);
  const sendRef = useRef(send);
  const onSwitchToSessionRef = useRef(onSwitchToSession);

  prefixActiveRef.current = prefixActive;
  overlayRef.current = overlay;
  recentWindowsOpenRef.current = recentWindowsOpen;
  switcherOpenRef.current = switcherOpen;
  settingsOpenRef.current = settingsOpen;
  searchOpenRef.current = searchOpen;
  paneNumbersVisibleRef.current = paneNumbersVisible;
  prefixRef.current = prefix;
  repeatTimeRef.current = getRepeatTime(config);
  macosEditKeysRef.current = getMacosEditKeys(config);
  bindsRef.current = binds;
  agentsBindsRef.current = agentsBinds;
  rootBindsRef.current = rootBinds;
  sessionIdRef.current = sessionId;
  sendRef.current = send;
  onSwitchToSessionRef.current = onSwitchToSession;

  useEffect(() => {
    const endRepeat = () => {
      clearTimeout(repeatTimerRef.current);
      repeatActiveRef.current = false;
    };
    const armRepeat = () => {
      clearTimeout(repeatTimerRef.current);
      if (repeatTimeRef.current <= 0) return;
      repeatActiveRef.current = true;
      repeatTimerRef.current = window.setTimeout(endRepeat, repeatTimeRef.current);
    };

    // The shown view's binds after the prefix, for a key aimed at `target`.
    const viewBinds = (target: EventTarget | null) =>
      isAgentsPath(window.location.pathname) ? agentsViewMap(target) : bindsRef.current;
    // An epic page's editor with focus also takes `[keys]`' editor commands, as a pane's does.
    const agentsViewMap = (target: EventTarget | null) => {
      if (!(target instanceof Element && target.closest('[data-page-editor]'))) return agentsBindsRef.current;
      const map = new Map(agentsBindsRef.current);
      for (const [key, action] of bindsRef.current)
        if (EDITOR_COMMANDS.includes(action) && !map.has(key)) map.set(key, action);
      return map;
    };

    const handler = (e: KeyboardEvent) => {
      if (forwarding) return;
      const isFKey = e.key.startsWith('F') && e.key.length >= 2 && e.key.length <= 3 && !isNaN(Number(e.key.slice(1)));
      // The built-in Neovim and the browser decide themselves which of these to keep.
      const dataset = (e.target as HTMLElement | null)?.dataset;
      const fromSurface =
        dataset?.nvimInput !== undefined || dataset?.browserInput !== undefined || dataset?.nativeEditor !== undefined;
      // The prefix, and a binding after it, outrank these keys; prefixes never take Cmd.
      // In Agents, an armed prefix takes any key: a miss must not run a chord that leaves for Panes.
      const prefixKey =
        matchesPrefix(e, prefixRef.current) ||
        (prefixActiveRef.current &&
          !e.metaKey &&
          (isAgentsPath(window.location.pathname) || bindFor(e, viewBinds(e.target)) !== undefined));
      // Like VS Code's keys, but they yield while a modal or overlay owns input,
      // and an armed prefix takes the next key, as in tmux.
      const root = prefixKey || prefixActiveRef.current ? undefined : rootBindFor(e, rootBindsRef.current);
      if (
        root &&
        !(
          overlayRef.current ||
          settingsOpenRef.current ||
          searchOpenRef.current ||
          recentWindowsOpenRef.current ||
          switcherOpenRef.current ||
          paneNumbersVisibleRef.current ||
          useStore.getState().fileBrowserOpen ||
          inModalDialog(e)
        )
      ) {
        e.preventDefault();
        e.stopPropagation();
        endRepeat();
        keyCaster.note(e, { kind: 'binding', label: castLabel(root.action) });
        runAction(
          root.action,
          sessionIdRef.current,
          sendRef.current,
          onSwitchToSessionRef.current,
          focusedTarget(e.target),
        );
        return;
      }
      const chord = prefixKey ? undefined : workbenchChord(e);
      if (chord) {
        e.preventDefault();
        e.stopPropagation();
        // Like a handled binding, it ends an armed prefix and repeat window.
        endRepeat();
        clearTimeout(timeoutRef.current);
        if (prefixActiveRef.current) {
          setPrefixActive(false);
          prefixActiveRef.current = false;
        }
        // Runs wherever a prefix binding would.
        const modal =
          overlayRef.current ||
          settingsOpenRef.current ||
          searchOpenRef.current ||
          recentWindowsOpenRef.current ||
          switcherOpenRef.current ||
          inAgentsDialog(e);
        if (!modal) {
          hidePaneNumbers();
          if (chord.action === OPEN_SETTINGS) {
            keyCaster.note(e, { kind: 'binding', label: 'Settings' });
            useStore.getState().setSettingsOpen(true);
          } else {
            keyCaster.note(e, { kind: 'binding', label: castLabel(chord.action) });
            runAction(
              chord.action,
              sessionIdRef.current,
              sendRef.current,
              onSwitchToSessionRef.current,
              focusedTarget(e.target),
            );
          }
        }
        return;
      }
      if ((e.metaKey || (isFKey && !prefixKey)) && !fromSurface) {
        // PaneTerminal translates Cmd editing chords; other surfaces never see them.
        if (macosEditKeysRef.current && macEditKey(e) !== null && inPaneTerminal(e.target)) return;
        e.stopPropagation();
        return;
      }

      if (overlayRef.current) return;
      if (settingsOpenRef.current) return;
      if (inAgentsDialog(e)) return;
      // The search bar owns the keyboard while open.
      if (searchOpenRef.current) return;
      // While the session switcher is open it owns the keyboard (arrows/enter/
      // esc/digits navigate it); don't let pane binds fire.
      if (switcherOpenRef.current) return;
      // So does the recent windows view, but the side nav and status bar stay usable: from
      // them, Esc closes it, and the prefix runs only its binding, as from it.
      if (recentWindowsOpenRef.current) {
        const target = e.target instanceof Element ? e.target : null;
        if (target?.closest('dialog[open]')) return;
        if (!prefixActiveRef.current) {
          if (e.key === 'Escape' && !target?.closest('[data-recent-windows]') && !layerTakesEscape(e)) {
            e.preventDefault();
            e.stopPropagation();
            useStore.getState().setRecentWindowsOpen(false);
            return;
          }
          if (!matchesPrefix(e, prefixRef.current)) return;
        } else if (!MODIFIER_KEYS.has(e.key) && bindFor(e, viewBinds(e.target)) !== 'recent-windows') {
          e.preventDefault();
          e.stopPropagation();
          clearTimeout(timeoutRef.current);
          setPrefixActive(false);
          prefixActiveRef.current = false;
          return;
        }
      }

      // While display-panes (prefix + q) numbers are showing, the keyboard is
      // captured: a digit selects the pane with that index, any other key just
      // dismisses the overlay. Either way, swallow the key so it doesn't reach
      // the terminal or fall through to the prefix logic below.
      if (paneNumbersVisibleRef.current) {
        e.preventDefault();
        e.stopPropagation();
        hidePaneNumbers();
        if (e.key >= '0' && e.key <= '9') {
          keyCaster.note(e, { kind: 'binding', label: `Select pane ${e.key}` });
          selectPaneByIndex(sessionIdRef.current, parseInt(e.key, 10), sendRef.current);
        }
        return;
      }

      if (!prefixActiveRef.current && matchesPrefix(e, prefixRef.current)) {
        endRepeat();
        e.preventDefault();
        e.stopPropagation();
        keyCaster.note(e, { kind: 'prefix' });
        setPrefixActive(true);
        prefixActiveRef.current = true;
        clearTimeout(timeoutRef.current);
        timeoutRef.current = window.setTimeout(() => {
          setPrefixActive(false);
          prefixActiveRef.current = false;
        }, 2000);
        return;
      }

      // Repeat window: a repeatable key runs without the prefix; anything else
      // ends the window and reaches the terminal as normal typing.
      if (repeatActiveRef.current && !prefixActiveRef.current) {
        if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Meta') return;
        const action = bindFor(e, viewBinds(e.target));
        if (action && isRepeatable(action)) {
          e.preventDefault();
          e.stopPropagation();
          keyCaster.note(e, { kind: 'repeat', label: castLabel(action) });
          runAction(action, sessionIdRef.current, sendRef.current, onSwitchToSessionRef.current);
          armRepeat();
          return;
        }
        endRepeat();
      }

      if (prefixActiveRef.current) {
        if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Meta') {
          return;
        }
        // On touch screens, text composed or sent without key events reaches the binding later (MobileKeyBar).
        if (isTouchPrimary() && (e.isComposing || e.key === 'Process' || e.key === 'Unidentified')) return;
        e.preventDefault();
        e.stopPropagation();
        clearTimeout(timeoutRef.current);
        setPrefixActive(false);
        prefixActiveRef.current = false;
        // prefix prefix → send the prefix key itself to the pane (tmux send-prefix).
        if (matchesPrefix(e, prefixRef.current)) {
          keyCaster.note(e, { kind: 'binding', label: 'Send prefix' });
          if (sendPrefixToTaskAgent(e.target, prefixRef.current, sendRef.current)) return;
          // The Agents view has no pane to send it to, and never leaves for Panes.
          if (isAgentsPath(window.location.pathname)) return;
          sendPrefix(sessionIdRef.current, prefixRef.current, sendRef.current);
          return;
        }
        const agents = isAgentsPath(window.location.pathname);
        const binds = agents ? agentsViewMap(e.target) : bindsRef.current;
        keyCaster.note(e, { kind: 'binding', label: bindingLabel(e, sessionIdRef.current, binds, agents) });
        const action = dispatch(e, sessionIdRef.current, binds, agents, sendRef.current, onSwitchToSessionRef.current);
        if (action && isRepeatable(action)) armRepeat();
        return;
      }
    };

    document.addEventListener('keydown', handler, true);
    return () => {
      document.removeEventListener('keydown', handler, true);
      clearTimeout(repeatTimerRef.current);
    };
    // Register once — all mutable values are read via refs above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [setPrefixActive]);
}

function castLabel(action: string): string {
  return actionLabel(action, useStore.getState().config?.popups);
}

/** What a key after the prefix does, for the key overlay. */
function bindingLabel(e: KeyboardEvent, sessionId: string, binds: Map<string, string>, agents: boolean): string | null {
  if (!agents && selectsWindow(e, binds))
    return windowIndexAtDisplayPos(sessionId, parseInt(e.key, 10)) === null ? null : `Select window ${e.key}`;
  const action = bindFor(e, binds);
  return action ? castLabel(action) : null;
}

/** An unbound digit after the prefix selects the window at that position. */
function selectsWindow(e: KeyboardEvent, binds: Map<string, string>): boolean {
  return !binds.has(e.key) && e.key >= '0' && e.key <= '9';
}

function dispatch(
  e: KeyboardEvent,
  sessionId: string,
  binds: Map<string, string>,
  agents: boolean,
  send: (msg: ClientMessage) => void,
  onSwitchToSession: (sessionName: string) => void,
): string | null {
  // Windows are the Panes view's.
  if (!agents && selectsWindow(e, binds)) {
    // The digit is a *display* position; map it to the backend window index so
    // the hotkey matches the (possibly sorted) status-bar numbering.
    const target = windowIndexAtDisplayPos(sessionId, parseInt(e.key, 10));
    if (target !== null) {
      leaveAgents();
      send({ type: 'switch_window', session_id: sessionId, index: target });
    }
    return null;
  }

  const action = bindFor(e, binds);
  if (!action) {
    // Esc just cancels the prefix.
    if (agents && e.key !== 'Escape') {
      const p = useStore.getState().config?.prefix ?? CONFIG_DEFAULTS.prefix;
      // In config notation, as bindings name keys.
      const key = (e.ctrlKey ? 'C-' : '') + (e.altKey ? 'M-' : '') + (e.key === ' ' ? 'Space' : e.key);
      useStore.getState().showToast(`${p} ${key} isn’t bound in the Agents view`, 'info');
    }
    return null;
  }
  runAction(action, sessionId, send, onSwitchToSession);
  return action;
}

const MODIFIER_KEYS = new Set(['Shift', 'Control', 'Alt', 'Meta']);

/** Dialogs over the Agents view, such as the new task form, keep their keys. */
function inAgentsDialog(e: KeyboardEvent): boolean {
  return isAgentsPath(window.location.pathname) && e.target instanceof Element && !!e.target.closest('dialog[open]');
}

/** Says what editor command `action` needed. */
function editorCommandFailed(action: string) {
  useStore
    .getState()
    .showToast(
      LSP_COMMANDS.includes(action)
        ? 'Needs a file with a language server open in the editor'
        : 'Needs a file open in the editor',
      'info',
    );
}

/** Shows the Panes view if Agents is shown. */
function leaveAgents() {
  const { navigateFn, allSessions } = useStore.getState();
  showPanes(navigateFn, allSessions);
}

export function runAction(
  action: string,
  sessionId: string,
  send: (msg: ClientMessage) => void,
  onSwitchToSession: (sessionName: string) => void,
  target?: ActionTarget,
) {
  // An epic's page showing an editor keeps its commands, and the Agents view.
  const pageEditor = useStore.getState().pageEditorPaneId;
  if (pageEditor && EDITOR_COMMANDS.includes(action) && isAgentsPath(window.location.pathname)) {
    runEditorCommandWhenShown(pageEditor, action, () => editorCommandFailed(action));
    return;
  }
  if (!runsInAgents(action, useStore.getState().config)) leaveAgents();
  const store = useStore.getState();
  const paneId = target?.paneId ?? store.getActivePaneId(sessionId);
  // A shown popup's terminal gets what goes to a terminal; its pane, structural actions.
  const termId = target?.termId ?? store.popupShown?.id ?? paneId;
  const openOverlay = (o: Overlay) => store.setOverlay(o);
  const session = store.getSession(sessionId);

  switch (action) {
    case 'split-vertical':
      if (paneId)
        send({
          type: 'split',
          session_id: sessionId,
          pane_id: paneId,
          direction: 'v',
        });
      break;
    case 'split-horizontal':
      if (paneId)
        send({
          type: 'split',
          session_id: sessionId,
          pane_id: paneId,
          direction: 'h',
        });
      break;
    case 'navigate-left':
      send({ type: 'navigate', session_id: sessionId, direction: 'left' });
      break;
    case 'navigate-right':
      send({ type: 'navigate', session_id: sessionId, direction: 'right' });
      break;
    case 'navigate-up':
      send({ type: 'navigate', session_id: sessionId, direction: 'up' });
      break;
    case 'navigate-down':
      send({ type: 'navigate', session_id: sessionId, direction: 'down' });
      break;
    case 'kill-pane':
      confirmKill('pane', sessionId, send);
      break;
    case 'zoom-pane':
      if (paneId) send({ type: 'zoom_pane', session_id: sessionId, pane_id: paneId });
      break;
    case 'capture-pane': {
      // The emulator holds the de-escaped, wrapped text; the server saves it
      // and opens it over the pane, never typing into it. The screen is the
      // alternate one when a full-screen app runs, as in `tmux capture-pane`.
      if (!paneId) break;
      const term = store.terminals.get(paneId);
      if (!term) break;
      const content = term.readLines().join('\n').replace(/\n+$/, '') + '\n';
      const editor = store.config?.editor ?? 'native';
      // VS Code's window, as `openInEditor` picks it.
      const folder =
        editor === 'vscode' ? vscodeFolderFor(findPane(store.allSessions, paneId), store.vscodeFolder) : null;
      send({ type: 'capture_pane', pane_id: paneId, content, editor, folder });
      if (editor === 'native') store.hideEditorSurfaces(paneId);
      else if (editor === 'neovim') store.setNvimOpen(true, paneId);
      else if (editor === 'vscode') store.setVscodeOpen(true, paneId);
      break;
    }
    case 'scroll-page-up':
    case 'scroll-page-down': {
      const term = termId ? store.terminals.get(termId) : undefined;
      term?.scrollPages(action === 'scroll-page-up' ? -1 : 1);
      break;
    }
    case 'paste-clipboard': {
      const term = termId ? store.terminals.get(termId) : undefined;
      if (!term) break;
      const blocked = () => store.showToast('Clipboard access was blocked by the browser', 'error');
      if (!navigator.clipboard?.readText) {
        blocked();
        break;
      }
      // One read: WebKit rejects a second clipboard read after an await.
      const read = async (): Promise<Blob | string> => {
        if (!navigator.clipboard.read) return navigator.clipboard.readText();
        for (const item of await navigator.clipboard.read()) {
          if (item.types.includes('text/plain')) return (await item.getType('text/plain')).text();
          const type = item.types.find((t) => t.startsWith('image/'));
          if (type) return item.getType(type);
        }
        return '';
      };
      read()
        .catch(() => navigator.clipboard.readText())
        .then((data) => {
          if (typeof data !== 'string') return pasteImage(termId!, term, data);
          if (data) term.paste(data);
        })
        .catch(blocked);
      break;
    }
    case 'search-pane':
      if (termId) store.setSearchPaneId(termId);
      break;
    case 'toggle-latex':
      if (paneId) store.toggleLatex(paneId);
      break;
    case 'toggle-key-overlay':
      store.setKeyOverlay(!store.keyOverlay);
      break;
    case 'dismiss-notifications':
      dismissAllNotifications();
      break;
    case 'new-window':
      send({ type: 'create_window', session_id: sessionId });
      break;
    case 'next-window': {
      // Next in *display* order (wraps). Resolve to a backend index so the cycle
      // follows the status-bar order rather than the server's creation order.
      const target = windowIndexAtDisplayDelta(sessionId, 1);
      if (target !== null) send({ type: 'switch_window', session_id: sessionId, index: target });
      break;
    }
    case 'prev-window': {
      const target = windowIndexAtDisplayDelta(sessionId, -1);
      if (target !== null) send({ type: 'switch_window', session_id: sessionId, index: target });
      break;
    }
    case 'rename-window': {
      const win = session?.windows[session.active_window];
      openOverlay({
        mode: 'prompt',
        title: 'rename-window',
        value: win?.name ?? '',
        action: 'rename-window',
      });
      break;
    }
    case 'kill-window':
      confirmKill('window', sessionId, send);
      break;
    case 'new-worktree':
      if (paneId) {
        openOverlay({ mode: 'prompt', title: 'new-worktree', value: '', action: 'new-worktree', targetPaneId: paneId });
      }
      break;
    case 'remove-worktree':
      if (paneId) confirmRemoveWorktree(paneId, send);
      break;
    case 'new-session':
      openOverlay({
        mode: 'prompt',
        title: 'new-session',
        value: '',
        action: 'new-session',
      });
      break;
    case 'choose-session':
    case 'choose-tree':
      // Open the centered session/window switcher modal. It takes over the
      // keyboard while open (the hook early-returns on switcherOpen below).
      store.setSwitcherOpen(true);
      break;
    case 'recent-windows':
      // The recent windows view owns the keyboard while open (the hook early-returns below).
      store.setRecentWindowsOpen(!store.recentWindowsOpen);
      break;
    case 'agents':
      // Toggles between the Agents view and this tab's last Panes route.
      if (isAgentsPath(window.location.pathname)) leaveAgents();
      else store.navigateFn?.(lastAgentsPath());
      break;
    case 'panes':
      leaveAgents();
      break;
    case 'agents-needs-you':
    case 'agents-epics':
    case 'agents-tasks':
    case 'agents-workspaces':
    case 'agents-live':
    case 'agents-usage': {
      // A page's own key goes back to its list; another page's restores what that page showed.
      const tab = action.slice('agents-'.length) as AgentsTab;
      const route = parseAgentsPath(window.location.pathname);
      store.navigateFn?.(route?.tab === tab ? agentsTabPath(tab) : agentsPagePath(tab));
      break;
    }
    case 'new-task':
    case 'new-workspace':
    case 'new-epic': {
      // The New dialog opens over the Agents view once it shows; from Panes, on the kind's page.
      const route = parseAgentsPath(window.location.pathname);
      const pane = session?.windows.flatMap((w) => w.panes).find((p) => p.id === paneId);
      // The active pane's repository, for an epic's primary one or a workspace's.
      const repo =
        action === 'new-workspace'
          ? (pane?.git?.worktree_root ?? (pane?.cwd_remote ? '' : (pane?.cwd ?? '')))
          : (pane?.git?.worktree_root ?? '');
      if (!route) {
        if (!store.navigateFn) break;
        store.navigateFn(
          agentsTabPath(action === 'new-task' ? 'tasks' : action === 'new-epic' ? 'epics' : 'workspaces'),
        );
      }
      store.setNewRequested(
        action === 'new-task'
          ? { kind: 'task', epic: routeEpic(route, store.epics) }
          : { kind: action === 'new-epic' ? 'epic' : 'workspace', repo },
      );
      break;
    }
    case 'rename-session':
      if (session?.owner) {
        store.showToast(SYSTEM_SESSION_TIP, 'attention');
        break;
      }
      openOverlay({
        mode: 'prompt',
        title: 'rename-session',
        value: session?.name ?? '',
        action: 'rename-session',
      });
      break;
    case 'kill-session':
      send({ type: 'kill_session', id: sessionId });
      break;
    case 'last-window':
      send({ type: 'last_window', session_id: sessionId });
      break;
    case 'last-session': {
      // Mirror tmux's `switch-client -l`: toggle back to the previously-active
      // session for this tab. Session switching is URL-based (no server-side
      // "current session"), so resolve the remembered name and navigate to it
      // only if that session still exists.
      const prevName = sessionStorage.getItem('oodi-prev-session');
      if (prevName && prevName !== session?.name && store.allSessions.some((s) => s.name === prevName)) {
        onSwitchToSession(prevName);
      }
      break;
    }
    case 'next-session':
    case 'prev-session': {
      const delta = action === 'next-session' ? 1 : -1;
      const target = adjacentSession(store.allSessions, sessionId, delta);
      if (target) onSwitchToSession(target.name);
      break;
    }
    case 'next-pane':
      send({ type: 'cycle_pane', session_id: sessionId, delta: 1 });
      break;
    case 'swap-pane-back':
      send({ type: 'swap_pane', session_id: sessionId, delta: -1 });
      break;
    case 'swap-pane-forward':
      send({ type: 'swap_pane', session_id: sessionId, delta: 1 });
      break;
    case 'next-layout':
      send({ type: 'next_layout', session_id: sessionId });
      break;
    case 'display-panes':
      showPaneNumbers();
      break;
    case 'last-pane':
      send({ type: 'last_pane', session_id: sessionId });
      break;
    case 'list-keys': {
      const binds = store.config?.binds ?? [];
      openOverlay({ mode: 'keys', title: 'Key bindings', binds });
      break;
    }
    case 'command-palette':
      openOverlay({ mode: 'command', title: 'Commands', commands: store.config?.commands ?? [] });
      break;
    case 'choose-colors': {
      // Picks the scheme for the mode currently shown.
      const mode = store.config?.color_mode ?? 'dark';
      const schemes = store.config?.color_schemes ?? [];
      const active = store.config?.[`colors_${mode}`] || DEFAULT_COLOR_SCHEMES[mode];
      const items: PickerItem[] = schemes.map((s) => ({
        id: s,
        label: colorSchemeLabel(s),
        active: s === active,
      }));
      openOverlay({
        mode: 'picker',
        title: `Color scheme (${mode})`,
        items,
        onSelect: (id) => send({ type: 'update_config', update: { [`colors_${mode}`]: id } }),
      });
      break;
    }
    case 'choose-appearance': {
      const active = store.config?.appearance ?? 'auto';
      openOverlay({
        mode: 'picker',
        title: 'Appearance',
        items: APPEARANCES.map(({ value, label }) => ({ id: value, label, active: value === active })),
        onSelect: (id) => send({ type: 'update_config', update: { appearance: id as Appearance } }),
      });
      break;
    }
    case 'choose-font': {
      const fonts = store.config?.fonts ?? [];
      const currentFamily = getTerminalFontFamily(store.config);
      const currentWeight = getTerminalFontWeight(store.config);
      const items: PickerItem[] = fonts.map((f) => ({
        id: `${f.family}:${f.weight_min}`,
        label: `${f.family} (${f.weight_min}–${f.weight_max})`,
        active: f.family === currentFamily,
      }));
      openOverlay({
        mode: 'picker',
        title: `Font (current: ${currentFamily} @ ${currentWeight})`,
        items,
        onSelect: (id) => {
          const [family] = id.split(':');
          send({ type: 'update_config', update: { font_family: family } });
        },
      });
      break;
    }
    case 'choose-font-weight': {
      const fonts = store.config?.fonts ?? [];
      const currentFamily = getTerminalFontFamily(store.config);
      const currentWeight = getTerminalFontWeight(store.config);
      const { min, max } = getFontWeightRange(fonts, currentFamily);
      const weights: PickerItem[] = [];
      for (let w = min; w <= max; w += FONT_WEIGHT_STEP) {
        weights.push({ id: String(w), label: String(w), active: w === currentWeight });
      }
      openOverlay({
        mode: 'picker',
        title: `Font weight (${currentFamily})`,
        items: weights,
        onSelect: (id) => {
          send({ type: 'update_config', update: { font_weight: parseInt(id, 10) } });
        },
      });
      break;
    }
    case 'file-browser': {
      const win = session?.windows[session.active_window];
      const pane = (target && win?.panes.find((p) => p.id === target.paneId)) ?? win?.panes[win.active_pane];
      const cwd = pane?.cwd ?? null;
      void openFileBrowserFiles(pane?.id ?? null, cwd);
      break;
    }
    case 'git-view': {
      const win = session?.windows[session.active_window];
      const pane = (target && win?.panes.find((p) => p.id === target.paneId)) ?? win?.panes[win.active_pane];
      const cwd = pane?.cwd ?? null;
      store.setFileBrowserOpen(true, cwd, pane?.id ?? null, 'git');
      break;
    }
    case 'editor':
    case 'editor-native':
    case 'editor-neovim':
    case 'editor-vscode': {
      // Toggle the editor over the active pane, or move it there.
      const win = session?.windows[session.active_window];
      const paneId = win?.zoomed_pane ?? win?.panes[win.active_pane]?.id ?? null;
      if (!paneId) break;
      const editor = action === 'editor' ? store.config?.editor : action.slice('editor-'.length);
      if (editor === 'native') {
        if (nativeEditorOver(store, paneId)) {
          send({ type: 'editor_view', pane_id: paneId, op: { kind: 'hide' } });
        } else {
          // Shown already but under this tab's Neovim, VS Code, browser, or chat: uncover it.
          if (!editorShown(store, paneId)) send({ type: 'editor_view', pane_id: paneId, op: { kind: 'show' } });
          store.hideEditorSurfaces(paneId);
          if (chatOver(store, paneId)) store.toggleChat(paneId, false);
        }
      } else if (editor === 'pane') {
        store.hideEditorSurfaces(paneId);
        send({ type: 'open_file', pane_id: paneId, path: null, line: null });
      } else if (editor === 'vscode') {
        store.setVscodeOpen(!(store.vscodeOpen && store.vscodePaneId === paneId), paneId);
      } else if (editor === 'neovim') {
        store.setNvimOpen(!(store.nvimOpen && store.nvimPaneId === paneId), paneId);
      }
      break;
    }
    case 'editor-quick-open': {
      const win = session?.windows[session.active_window];
      const paneId = target?.paneId ?? win?.zoomed_pane ?? win?.panes[win.active_pane]?.id ?? null;
      if (!paneId) break;
      // Without a folder, don't show the editor for every tab only to say so.
      if (!workspaceFolder(findPaneState(store, paneId))) {
        store.showToast(QUICK_OPEN_NEEDS_FOLDER, 'info');
        break;
      }
      // Show the editor first if it isn't.
      if (!nativeEditorOver(store, paneId)) {
        if (!editorShown(store, paneId)) send({ type: 'editor_view', pane_id: paneId, op: { kind: 'show' } });
        store.hideEditorSurfaces(paneId);
      }
      runEditorCommandWhenShown(paneId, action, () =>
        useStore.getState().showToast('The editor did not open', 'error'),
      );
      break;
    }
    case 'shut-down-neovim':
    case 'shut-down-vscode':
      send({ type: 'shut_down_editor', editor: action === 'shut-down-neovim' ? 'neovim' : 'vscode' });
      break;
    case 'toggle-chat': {
      const win = session?.windows[session.active_window];
      const paneId = win?.zoomed_pane ?? win?.panes[win.active_pane]?.id ?? null;
      if (!paneId) break;
      if (!findPaneState(store, paneId)?.chat) {
        store.showToast('This pane has no chat; start one with New chat', 'info');
        break;
      }
      const over = chatOver(store, paneId);
      if (!over) store.hideEditorSurfaces(paneId);
      store.toggleChat(paneId, !over);
      break;
    }
    case 'new-chat': {
      const agents = chatAgents(store.config, session, store.sandboxHealth);
      if (!agents?.length) {
        store.showToast(noChatAgents(agents, session), 'info');
        break;
      }
      openOverlay({
        mode: 'picker',
        title: 'New chat',
        items: agents.map((agent) => ({ id: agent, label: cliLabel(agent) })),
        pickLabel: 'start',
        onSelect: (id) => {
          newChat(sessionId, id as AgentCli);
          // From Agents, it shows among the live panes.
          if (isAgentsPath(window.location.pathname)) store.navigateFn?.(agentsTabPath('live'));
        },
      });
      break;
    }
    case 'browser': {
      // Toggle the browser over the active pane, or move it there.
      const win = session?.windows[session.active_window];
      const paneId = win?.zoomed_pane ?? win?.panes[win.active_pane]?.id ?? null;
      if (paneId) store.setBrowserOpen(!(store.browserOpen && store.browserPaneId === paneId), paneId);
      break;
    }
    case 'process-view': {
      const win = session?.windows[session.active_window];
      const pane = win?.panes[win.active_pane];
      const cwd = pane?.cwd ?? null;
      store.setFileBrowserOpen(true, cwd, pane?.id ?? null, 'process');
      break;
    }
    default: {
      if (EDITOR_COMMANDS.includes(action)) {
        const win = session?.windows[session.active_window];
        const paneId = win?.zoomed_pane ?? win?.panes[win.active_pane]?.id ?? null;
        const failed = () => editorCommandFailed(action);
        if (!paneId || !nativeEditorOver(store, paneId)) failed();
        else runEditorCommand(paneId, action, failed);
        break;
      }
      const popup = popupIndex(action);
      if (popup !== null) {
        const binding = store.config?.popups[popup];
        if (paneId && binding)
          send({ type: 'open_popup', pane_id: paneId, command: binding.command, title: binding.title ?? null });
        break;
      }
      const m = action.match(/^resize-pane-(left|right|up|down)(?:-(\d+))?$/);
      if (m) resizePane(sessionId, m[1] as ResizeDirection, Number(m[2] ?? 1), send);
      break;
    }
  }
}

/**
 * Confirm, then kill. The server cascades pane → window → session when the
 * target is the last of its parent; the prompt only names what will go.
 */
function confirmKill(target: 'pane' | 'window', sessionId: string, send: (msg: ClientMessage) => void) {
  const store = useStore.getState();
  const session = store.getSession(sessionId);
  const win = session?.windows[session.active_window];
  if (!session || !win) return;
  const ask = (title: string, onConfirm: () => void) => store.setOverlay({ mode: 'confirm', title, onConfirm });

  if (target === 'pane' && win.panes.length > 1) {
    const paneId = store.getActivePaneId(sessionId);
    if (paneId) ask('Kill pane?', () => send({ type: 'kill_pane', session_id: sessionId, pane_id: paneId }));
    return;
  }
  const msg = (): ClientMessage => {
    const paneId = store.getActivePaneId(sessionId);
    return target === 'pane' && paneId
      ? { type: 'kill_pane', session_id: sessionId, pane_id: paneId }
      : { type: 'close_window', session_id: sessionId };
  };
  if (session.windows.length > 1) {
    const what = target === 'pane' ? 'last pane and window' : 'window';
    ask(`Kill ${what} "${win.name}"?`, () => send(msg()));
  } else if (store.allSessions.length > 1) {
    ask(`Kill last ${target} and session "${session.name}"?`, () => send(msg()));
  } else {
    store.showToast('Cannot kill the last session', 'error');
  }
}

function confirmRemoveWorktree(paneId: string, send: (msg: ClientMessage) => void) {
  const store = useStore.getState();
  const panes = store.allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes));
  const git = panes.find((p) => p.id === paneId)?.git;
  if (!git) {
    store.showToast("The pane isn't in a git worktree", 'error');
    return;
  }
  if (git.main_worktree) {
    store.showToast(`Can't remove the main worktree of ${git.repo_name}`, 'error');
    return;
  }
  const count = panes.filter((p) => p.git?.repo_id === git.repo_id && p.git.worktree_root === git.worktree_root).length;
  store.setOverlay({
    mode: 'confirm',
    title: `Remove worktree "${worktreeLabel(git)}" and close its ${count === 1 ? 'pane' : `${count} panes`}?`,
    onConfirm: () => send({ type: 'remove_worktree', pane_id: paneId }),
  });
}

/** Ratios sent by resize-pane that the server may not have echoed yet. */
const PENDING_RESIZE_MS = 300;
const pendingResizes = new Map<string, { ratio: number; at: number }>();

/** tmux resize-pane: move the active pane's edge by `cells` via its split ratio. */
function resizePane(sessionId: string, direction: ResizeDirection, cells: number, send: (msg: ClientMessage) => void) {
  const store = useStore.getState();
  const session = store.getSession(sessionId);
  const win = session?.windows[session.active_window];
  const paneId = store.getActivePaneId(sessionId);
  const term = paneId ? store.terminals.get(paneId) : undefined;
  if (!win || !paneId || !term || win.zoomed_pane) return;
  const now = performance.now();
  const pending = new Map<string, number>();
  for (const [id, p] of pendingResizes) {
    if (now - p.at < PENDING_RESIZE_MS) pending.set(id, p.ratio);
    else pendingResizes.delete(id);
  }
  const r = resizeRatio(win.layout, paneId, direction, cells, { cols: term.cols, rows: term.rows }, pending);
  if (r) pendingResizes.set(r.splitId, { ratio: r.ratio, at: now });
  if (r) send({ type: 'resize_split', session_id: sessionId, split_id: r.splitId, ratio: r.ratio });
}

/** Show the display-panes number overlay and arm its auto-hide timer. */
function showPaneNumbers() {
  const store = useStore.getState();
  store.setPaneNumbersVisible(true);
  clearTimeout(paneNumbersTimer);
  paneNumbersTimer = window.setTimeout(() => {
    useStore.getState().setPaneNumbersVisible(false);
  }, DISPLAY_PANES_MS);
}

/** Hide the display-panes overlay and cancel its auto-hide timer. */
function hidePaneNumbers() {
  clearTimeout(paneNumbersTimer);
  useStore.getState().setPaneNumbersVisible(false);
}

/**
 * Resolve a *display* window position (the number shown in the status bar,
 * which follows `window_sort`) to the backend window index used by
 * `switch_window`. Returns null when the position is out of range.
 */
function windowIndexAtDisplayPos(sessionId: string, displayPos: number): number | null {
  const store = useStore.getState();
  const session = store.getSession(sessionId);
  if (!session) return null;
  const ordered = sortWindows(session.windows, getWindowSort(store.config));
  return ordered[displayPos]?.index ?? null;
}

/**
 * Resolve the backend window index `delta` steps from the active window in
 * *display* order, wrapping around. Used by next/prev-window so cycling follows
 * the status-bar order rather than the server's creation order. Returns null if
 * the session has no windows.
 */
function windowIndexAtDisplayDelta(sessionId: string, delta: number): number | null {
  const store = useStore.getState();
  const session = store.getSession(sessionId);
  if (!session) return null;
  const ordered = sortWindows(session.windows, getWindowSort(store.config));
  const n = ordered.length;
  if (n === 0) return null;
  // Find where the active window currently sits in the display order.
  const activePos = ordered.findIndex((o) => o.index === session.active_window);
  const from = activePos === -1 ? 0 : activePos;
  const nextPos = (((from + delta) % n) + n) % n;
  return ordered[nextPos]?.index ?? null;
}

/**
 * Select the active window's pane at layout index `idx` (0-based, matching the
 * numbers display-panes shows). The index is into `paneIdsInOrder` — the same
 * depth-first order the backend and the number overlay use — so it stays correct
 * regardless of how the panes are split.
 */
function selectPaneByIndex(sessionId: string, idx: number, send: (msg: ClientMessage) => void) {
  const session = useStore.getState().getSession(sessionId);
  const window = session?.windows[session.active_window];
  if (!window) return;
  const paneId = paneIdsInOrder(window.layout)[idx];
  if (paneId) send({ type: 'select_pane', session_id: sessionId, pane_id: paneId });
}
