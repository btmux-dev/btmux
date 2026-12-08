/** `[root-keys]`: keys without the prefix (`rootBindFor` in `useKeybindings.ts`). */
import assert from 'node:assert/strict';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { command, launchBrowser, poll, settled, step, waitForAsync, writeConfig } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
assert(token, 'BTMUX_AUTH_TOKEN is required');
const headers = { Authorization: `Bearer ${token}` };
const dir = realpathSync(mkdtempSync(join(tmpdir(), 'btmux-root-keys-')));
const file = join(dir, 'root.txt');
writeFileSync(file, 'root keys\n');

writeConfig(
  '[root-keys]\nnavigate-left = "C-h"\nnavigate-down = "C-j"\nnavigate-up = "C-k"\nnavigate-right = "C-l"\n',
);

const browser = await launchBrowser();
try {
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(url);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    return state.terminals.size > 0 && state.config?.root_binds.length === 4;
  });

  const ui = () =>
    page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      const window = session.windows[session.active_window];
      return {
        session: session.id as string,
        panes: window.panes.map((pane: { id: string }) => pane.id) as string[],
        pane: window.panes[window.active_pane].id as string,
      };
    });
  const terminal = (pane: string) => page.locator(`[data-pane-id="${pane}"] [data-pane-terminal]`).first();

  const start = await ui();
  const left = start.pane;
  await command(page, { type: 'split', session_id: start.session, pane_id: left, direction: 'v' });
  const split = await ui();
  const right = split.panes.find((pane) => pane !== left)!;
  assert.equal(split.pane, right);
  await terminal(right).waitFor();
  await settled(page);

  await step('a root key navigates without the prefix', async () => {
    await terminal(right).click();
    await page.keyboard.press('Control+h');
    await settled(page);
    assert.equal((await ui()).pane, left);
    await page.keyboard.press('Control+l');
    await settled(page);
    assert.equal((await ui()).pane, right);
  });

  await step('key help lists root keys', async () => {
    await page.keyboard.press('Control+a');
    await page.keyboard.type('?');
    const help = page.getByRole('dialog', { name: 'Key bindings' });
    await help.getByRole('tab', { name: 'No prefix' }).click();
    const panel = help.getByRole('tabpanel', { name: 'No prefix' });
    await panel.getByText('Navigate left', { exact: false }).waitFor();
    // A modal owns its keys: C-h doesn't navigate under it.
    await page.keyboard.press('Control+h');
    await settled(page);
    assert.equal((await ui()).pane, right);
    await page.keyboard.press('Escape');
    await help.waitFor({ state: 'detached' });
  });

  await step('an unbound Ctrl key reaches the shell', async () => {
    await terminal(right).click();
    await page.keyboard.type('cat -v');
    await page.keyboard.press('Enter');
    await page.keyboard.press('Control+b');
    await page.keyboard.press('Enter');
    await poll(async () => {
      const output = await (await fetch(`${url}/api/panes/${right}/output`, { headers })).text();
      return output.includes('^B');
    });
    await page.keyboard.press('Control+c');
    assert.equal((await ui()).pane, right);
  });

  await step('a focused native editor keeps a bound key', async () => {
    await command(page, { type: 'editor_view', pane_id: right, op: { kind: 'open', path: file, line: null } });
    const line = page.locator(`[data-native-editor][data-pane-id="${right}"] .cm-line`, { hasText: 'root keys' });
    await line.click();
    await page.keyboard.press('Control+h');
    // absence: the editor keeps it, so the selection doesn't move.
    await settled(page);
    assert.equal((await ui()).pane, right);
    await command(page, { type: 'editor_view', pane_id: right, op: { kind: 'hide' } });
    // In the terminal again, it navigates.
    await terminal(right).click();
    await page.keyboard.press('Control+h');
    await settled(page);
    assert.equal((await ui()).pane, left);
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(dir, { recursive: true, force: true });
}
