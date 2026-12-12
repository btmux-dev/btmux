import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { dialogSize, useAlertWidth } from '../lib/dialogSize';
import { AlertDialog } from '@astryxdesign/core/AlertDialog';
import {
  CommandPalette,
  CommandPaletteFooter,
  CommandPaletteInput,
  useCommandPaletteContext,
} from '@astryxdesign/core/CommandPalette';
import { createStaticSource } from '@astryxdesign/core/Typeahead';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { List, ListItem } from '@astryxdesign/core/List';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack, Section } from '@astryxdesign/core/Layout';
import { InfoDialog } from './InfoDialog';
import { ConfigErrorDialog } from './ConfigErrorBanner';
import { useStore } from '../state/store';
import type { ClientMessage } from '../protocol/messages';
import type { ClientConfig, Command, NewSessionSandbox, Runtime } from '../state/types';
import { getPrefix, getVscodeKeys } from '../state/configDefaults';
import { KeyHint } from './KeyHint';
import { actionLabel } from '../lib/actionLabel';
import { runAction } from '../hooks/useKeybindings';
import { EDITOR_COMMANDS } from '../lib/nativeEditor/registry';
import { cmKeyCap, editorKeys, type EditorKey } from '../lib/nativeEditor/keyHelp';
import { OPEN_SETTINGS, workbenchKeysFor } from '../lib/workbenchKeys';
import { EditorKeys } from './EditorKeys';
import { KEY_SECTIONS, KeysDialog } from './KeysDialog';
import { usePressHint } from '../hooks/usePressHint';
import { smartCase } from '../lib/smartCase';
import { plainTextInput } from '../lib/touch';
import { isDesktopApp, openDesktopWindow, switchDesktopServer } from '../lib/desktopApp';

interface Props {
  sessionId: string;
  send: (message: ClientMessage) => void;
  config: ClientConfig | null;
}

const ACTION_ID_PREFIX = 'action:';

/** The active pane's worktree, else its directory (a sandbox's mount, as its cwd may be the guest's own). */
function defaultMount(sessionId: string): string {
  const session = useStore.getState().getSession(sessionId);
  const window = session?.windows[session.active_window];
  const pane = window?.panes[window.active_pane];
  if (pane?.git) return pane.git.worktree_root;
  if (session?.runtime.type === 'multipass') return session.runtime.mounts[0] ?? '';
  return pane?.cwd ?? '';
}

// Desktop app only, where just macOS has a menu for them.
const SWITCH_SERVER: Command = {
  id: 'switch-server',
  label: 'desktop: switch server',
  description: "Return to the desktop app's server picker.",
  confirm: null,
};
const NEW_WINDOW: Command = {
  id: 'new-desktop-window',
  label: 'desktop: new window',
  description: 'Open another desktop app window, on its server picker.',
  confirm: null,
};

/** Actions for surfaces the server can't run. */
const UNAVAILABLE_EDITOR: Record<string, (config: ClientConfig | null) => boolean> = {
  'editor-neovim': (config) => !config?.editors.includes('neovim'),
  'editor-vscode': (config) => !config?.editors.includes('vscode'),
  'shut-down-neovim': (config) => !config?.editors.includes('neovim'),
  'shut-down-vscode': (config) => !config?.editors.includes('vscode'),
  browser: (config) => !config?.browser,
  // Only members sign in; elsewhere the token does.
  'sign-out': (config) => !config?.team_url,
};

/** A palette entry, with the keys that run it without the prefix. */
type PaletteItem = Command & { editorKeys?: EditorKey[] };

/** An action's `[root-keys]`, as palette keys. */
function rootKeys(action: string, config: ClientConfig | null): EditorKey[] {
  return (config?.root_binds ?? []).filter((bind) => bind.action === action).map((bind) => ({ caps: [bind.key] }));
}

/** An action's root keys, then VS Code's if they're on, as palette keys. */
function chordKeys(action: string, config: ClientConfig | null): EditorKey[] {
  const root = rootKeys(action, config);
  if (!getVscodeKeys(config)) return root;
  return [...root, ...workbenchKeysFor(action).map((key) => ({ caps: [cmKeyCap(key)] }))];
}

/** Keybinding actions as palette entries, after the server's own commands. */
function actionCommands(commands: Command[], config: ClientConfig | null): PaletteItem[] {
  const keys = new Map<string, string[]>();
  for (const bind of config?.binds ?? []) keys.set(bind.action, [...(keys.get(bind.action) ?? []), bind.key]);
  const actions = new Set([...KEY_SECTIONS.flatMap((section) => section.actions), ...keys.keys()]);
  const prefix = getPrefix(config);
  const vim = config?.vim_mode ? { binds: config.vim_binds } : null;
  return [...actions]
    .filter((action) => action !== 'command-palette' && !commands.some((command) => command.id === action))
    .filter((action) => !UNAVAILABLE_EDITOR[action]?.(config))
    .map((action) => {
      const bound = keys.get(action);
      return {
        id: `${ACTION_ID_PREFIX}${action}`,
        label: actionLabel(action, config?.popups),
        description: bound ? `${prefix}, then ${bound.join(' or ')}` : '',
        confirm: null,
        editorKeys: EDITOR_COMMANDS.includes(action)
          ? [...rootKeys(action, config), ...editorKeys(action, vim)]
          : chordKeys(action, config),
      };
    });
}

/**
 * Palette input that keeps the first result highlighted whenever the query or results change,
 * and cycles through the results with Ctrl-N/P.
 */
function TopHighlightedInput() {
  const palette = useCommandPaletteContext();
  // The palette clears its highlight on every keystroke, even if the results stay the same.
  const search = palette?.search;
  const resultsKey = palette?.selectableItems.map((item) => item.value).join('\n') ?? '';
  const count = palette?.selectableItems.length ?? 0;
  const setHighlightedIndex = palette?.setHighlightedIndex;
  useEffect(() => {
    setHighlightedIndex?.(count > 0 ? 0 : -1);
  }, [search, resultsKey, count, setHighlightedIndex]);
  return (
    <CommandPaletteInput
      ref={plainTextInput}
      onKeyDown={(event) => {
        if (!palette || !count || !event.ctrlKey || (event.key !== 'n' && event.key !== 'p')) return;
        event.preventDefault();
        const step = event.key === 'n' ? 1 : -1;
        setHighlightedIndex?.((Math.max(palette.highlightedIndex, step > 0 ? -1 : 0) + step + count) % count);
      }}
    />
  );
}

export function Overlay({ sessionId, send, config }: Props) {
  const alertWidth = useAlertWidth();
  const overlay = useStore((state) => state.overlay);
  const setOverlay = useStore((state) => state.setOverlay);
  const navigate = useNavigate();
  const [pickerIndex, setPickerIndex] = useState(0);
  const [applied, setApplied] = useState<string | null>(null);
  const pickerRef = useRef<HTMLDivElement>(null);
  // The palette or picker dialog, for hint taps.
  const dialogRef = useRef<HTMLDialogElement>(null);
  const pressHint = usePressHint(dialogRef);
  const commands = useMemo<PaletteItem[]>(
    () =>
      overlay?.mode === 'command'
        ? [
            ...overlay.commands.map((command) =>
              command.id === 'open-config' ? { ...command, editorKeys: chordKeys(OPEN_SETTINGS, config) } : command,
            ),
            ...(isDesktopApp() ? [SWITCH_SERVER, NEW_WINDOW] : []),
            ...actionCommands(overlay.commands, config),
          ]
        : [],
    [overlay, config],
  );
  const source = useMemo(() => {
    const base = createStaticSource(commands);
    return {
      ...base,
      // Smart case, unlike `createStaticSource`.
      search: (query: string) => {
        const q = query.trim();
        if (!q) return commands;
        const matches = smartCase(q);
        return commands.filter((command) => matches(command.label));
      },
    };
  }, [commands]);
  useEffect(() => {
    if (overlay?.mode !== 'picker') return;
    setPickerIndex(
      Math.max(
        0,
        overlay.items.findIndex((item) => item.active),
      ),
    );
    setApplied(null);
  }, [overlay?.mode, overlay?.title]);
  useEffect(() => {
    if (overlay?.mode === 'picker') {
      const selected = overlay.pickLabel ? 'button[aria-current="true"]' : '[aria-selected="true"] button';
      pickerRef.current?.querySelector<HTMLElement>(selected)?.focus();
    }
  }, [pickerIndex, overlay?.mode, config]);
  if (!overlay) return null;
  const close = () => setOverlay(overlay.mode === 'confirm' ? (overlay.returnTo ?? null) : null);
  const changeOpen = (open: boolean) => {
    if (!open) close();
  };
  if (overlay.mode === 'info') return <InfoDialog initialTab={overlay.tab} onClose={close} />;
  if (overlay.mode === 'config-error') return <ConfigErrorDialog onClose={close} />;
  if (overlay.mode === 'confirm')
    return (
      <AlertDialog
        isOpen
        onOpenChange={changeOpen}
        width={alertWidth}
        title="Confirm action"
        description={overlay.title}
        actionLabel="Confirm"
        onAction={() => {
          overlay.onConfirm();
          close();
        }}
        onKeyDown={(event) => {
          if (event.key === 'y') {
            event.preventDefault();
            overlay.onConfirm();
            close();
          }
          if (event.key === 'n') {
            event.preventDefault();
            close();
          }
          event.stopPropagation();
        }}
      />
    );
  if (overlay.mode === 'command')
    return (
      <CommandPalette
        ref={dialogRef}
        isOpen
        label={overlay.title}
        // Fixed height keeps the input still while results change.
        className="h-120"
        searchSource={source}
        input={<TopHighlightedInput />}
        footer={
          <CommandPaletteFooter>
            <KeyHint keys={['up', 'down']} label="navigate" onPress={pressHint} />
            <KeyHint keys={['ctrl+n', 'ctrl+p']} label="cycle" onPress={pressHint} />
            <KeyHint keys={['enter']} label="run" onPress={pressHint} />
            <KeyHint keys={['esc']} label="close" onPress={pressHint} />
          </CommandPaletteFooter>
        }
        onOpenChange={(open) => {
          if (!open && useStore.getState().overlay === overlay) setOverlay(null);
        }}
        onValueChange={(id) => {
          const command = commands.find((item) => item.id === id);
          if (!command) return;
          const state = useStore.getState();
          if (id.startsWith(ACTION_ID_PREFIX)) {
            // Close first: actions may open their own overlay.
            setOverlay(null);
            runAction(id.slice(ACTION_ID_PREFIX.length), sessionId, send, (name) =>
              navigate(`/s/${encodeURIComponent(name)}`),
            );
            return;
          }
          if (id === 'open-config') {
            setOverlay(null);
            state.setSettingsOpen(true);
            return;
          }
          if (id === SWITCH_SERVER.id) {
            setOverlay(null);
            switchDesktopServer();
            return;
          }
          if (id === NEW_WINDOW.id) {
            setOverlay(null);
            openDesktopWindow();
            return;
          }
          if (id === 'about') {
            setOverlay({ mode: 'info', title: 'About oodi' });
            return;
          }
          if (id === 'system-info') {
            setOverlay({ mode: 'info', title: 'About oodi', tab: 'system' });
            return;
          }
          if (id === 'health') {
            setOverlay({ mode: 'info', title: 'About oodi', tab: 'health' });
            return;
          }
          if (id === 'toggle-latex') {
            const pane = state.getActivePaneId(sessionId);
            if (pane) state.toggleLatex(pane);
            setOverlay(null);
            return;
          }
          const run = () => send({ type: 'run_command', command: id, session_id: sessionId });
          if (command.confirm) setOverlay({ mode: 'confirm', title: command.confirm, onConfirm: run });
          else {
            run();
            setOverlay(null);
          }
        }}
        renderItem={(item) => (
          <HStack gap={2} vAlign="center" className="w-full">
            <VStack gap={0.5} className="min-w-0 flex-1">
              <Text className="btm-mono">{item.label}</Text>
              {item.description && <Text color="secondary">{item.description}</Text>}
            </VStack>
            {!!item.editorKeys?.length && (
              <span className="flex-none">
                <EditorKeys keys={item.editorKeys} />
              </span>
            )}
          </HStack>
        )}
      />
    );
  if (overlay.mode === 'prompt') {
    const newSession = overlay.action === 'new-session';
    const canSandbox = newSession && !!config?.multipass;
    const sandbox: NewSessionSandbox = overlay.sandbox ?? {
      enabled: false,
      mount: '',
      shell: config?.multipass_shell ?? 'bash',
    };
    const setSandbox = (change: Partial<NewSessionSandbox>) =>
      setOverlay({ ...overlay, sandbox: { ...sandbox, ...change } });
    const submit = () => {
      const name = overlay.value.trim();
      const target = overlay.targetSessionId ?? sessionId;
      if (newSession) {
        const runtime: Runtime =
          canSandbox && sandbox.enabled
            ? { type: 'multipass', mounts: [sandbox.mount.trim()], shell: sandbox.shell }
            : { type: 'local' };
        send({ type: 'create_session', name: name || null, runtime });
      } else if (overlay.action === 'new-worktree') {
        if (name && overlay.targetPaneId)
          send({ type: 'create_worktree', pane_id: overlay.targetPaneId, branch: name });
      } else if (name && overlay.action === 'rename-window') send({ type: 'rename_window', session_id: target, name });
      else if (name) {
        send({ type: 'rename_session', session_id: target, name });
        if (target === sessionId) navigate(`/s/${encodeURIComponent(name)}`, { replace: true });
      }
      close();
    };
    // Closing refocuses the pane before Enter's default action,
    // which would then type a newline into it.
    const keepEnter = (event: KeyboardEvent) => {
      if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.preventDefault();
    };
    return (
      <Dialog isOpen onOpenChange={changeOpen} purpose="form" {...dialogSize('S')}>
        <Layout
          header={<DialogHeader title={overlay.title} onOpenChange={changeOpen} />}
          content={
            <LayoutContent padding={4}>
              <VStack gap={3}>
                <TextInput
                  label={overlay.action === 'new-worktree' ? 'Branch' : 'Name'}
                  value={overlay.value}
                  hasAutoFocus
                  onChange={(value) => setOverlay({ ...overlay, value })}
                  onEnter={submit}
                  onKeyDown={keepEnter}
                />
                {canSandbox && (
                  <Selector
                    label="Runs on"
                    value={sandbox.enabled ? 'multipass' : 'local'}
                    options={[
                      { value: 'local', label: 'This machine' },
                      {
                        value: 'multipass',
                        label: 'Multipass sandbox',
                        description: 'A shared Ubuntu VM that sees only the directory you mount',
                      },
                    ]}
                    onChange={(value) =>
                      setSandbox({
                        enabled: value === 'multipass',
                        mount: sandbox.mount || defaultMount(sessionId),
                      })
                    }
                    presentation="adaptive"
                  />
                )}
                {canSandbox && sandbox.enabled && (
                  <>
                    <TextInput
                      label="Mount"
                      description="The sandbox can change files in this directory on the host."
                      labelTooltip="Choose a project directory. It mounts at the same path, along with the repository's .git directory for a linked worktree. Your home directory and its parents are excluded."
                      value={sandbox.mount}
                      onChange={(mount) => setSandbox({ mount })}
                      onEnter={submit}
                      onKeyDown={keepEnter}
                    />
                    <Selector
                      label="Shell"
                      value={sandbox.shell}
                      options={[
                        { value: 'bash', label: 'bash' },
                        { value: 'zsh', label: 'zsh' },
                        { value: 'fish', label: 'fish' },
                      ]}
                      onChange={(shell) => setSandbox({ shell: shell as NewSessionSandbox['shell'] })}
                      presentation="adaptive"
                    />
                  </>
                )}
              </VStack>
            </LayoutContent>
          }
          footer={
            <LayoutFooter hasDivider>
              <HStack gap={2} hAlign="end">
                <Button label="Cancel" onClick={close} />
                <Button
                  label={newSession ? 'Create' : 'Save'}
                  variant="primary"
                  isDisabled={canSandbox && sandbox.enabled && !sandbox.mount.trim()}
                  onClick={submit}
                />
              </HStack>
            </LayoutFooter>
          }
        />
      </Dialog>
    );
  }
  if (overlay.mode === 'picker') {
    const select = (index: number, finish = false) => {
      const item = overlay.items[index];
      if (!item) return;
      setPickerIndex(index);
      overlay.onSelect(item.id);
      setApplied(item.id);
      if (finish) close();
    };
    return (
      <Dialog
        ref={dialogRef}
        isOpen
        onOpenChange={changeOpen}
        {...dialogSize('M')}
        onKeyDown={(event) => {
          event.stopPropagation();
          const count = overlay.items.length;
          if (!count) return;
          const direction =
            event.key === 'ArrowDown' || event.key === 'j' || (event.ctrlKey && event.key === 'n')
              ? 1
              : event.key === 'ArrowUp' || event.key === 'k' || (event.ctrlKey && event.key === 'p')
                ? -1
                : 0;
          if (direction) {
            event.preventDefault();
            setPickerIndex((pickerIndex + direction + count) % count);
          }
          if (event.key === ' ' && !overlay.pickLabel) {
            event.preventDefault();
            select(pickerIndex);
          }
          if (event.key === 'Enter' && (!overlay.pickLabel || !(event.target instanceof HTMLButtonElement))) {
            event.preventDefault();
            select(pickerIndex, true);
          }
        }}
      >
        <Layout
          header={<DialogHeader title={overlay.title} onOpenChange={changeOpen} />}
          content={
            <LayoutContent ref={pickerRef} padding={0}>
              {/* Focus follows the selection there, which already shows it. */}
              <List density="compact" className={overlay.pickLabel ? '[--focus-outline-style:none]' : undefined}>
                {overlay.items.map((item, index) => (
                  <ListItem
                    key={item.id}
                    label={item.label}
                    isSelected={index === pickerIndex}
                    onFocus={overlay.pickLabel ? () => setPickerIndex(index) : undefined}
                    endContent={
                      (applied === null ? item.active : applied === item.id) ? (
                        <Text color="secondary">Applied</Text>
                      ) : undefined
                    }
                    onClick={() => select(index, !!overlay.pickLabel)}
                  />
                ))}
              </List>
              {!overlay.items.length && (
                <Section variant="transparent">
                  <Text color="secondary">No items available.</Text>
                </Section>
              )}
            </LayoutContent>
          }
          footer={
            <LayoutFooter hasDivider>
              <HStack gap={4} vAlign="center">
                <KeyHint keys={['up', 'down']} label="navigate" onPress={pressHint} />
                {overlay.pickLabel ? (
                  <KeyHint keys={['enter']} label={overlay.pickLabel} onPress={() => select(pickerIndex, true)} />
                ) : (
                  <>
                    <KeyHint keys={['space']} label="apply" onPress={pressHint} />
                    <KeyHint keys={['enter']} label="confirm" onPress={pressHint} />
                    <Button label="Done" onClick={close} className="ms-auto" />
                  </>
                )}
              </HStack>
            </LayoutFooter>
          }
        />
      </Dialog>
    );
  }
  return <KeysDialog title={overlay.title} binds={overlay.binds} config={config} onClose={close} />;
}
