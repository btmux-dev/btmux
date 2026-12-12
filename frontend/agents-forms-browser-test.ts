/** Run with `bun browser-test-stack.ts agents-forms-browser-test.ts`. */
// The Agents view's dialogs and forms, by keyboard alone.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Locator } from 'playwright';
import { launchBrowser, poll, settled, step } from './browser-test-utils';
import type { EpicView, TaskView, Workspace } from './src/generated/protocol';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');

// A repository for the workspace, with no remote.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'oodi-forms-test-')));
const repo = path.join(parent, 'proj');
mkdirSync(repo);
const git = (...args: string[]) =>
  execFileSync('git', ['-C', repo, ...args], {
    encoding: 'utf8',
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  }).trim();
git('init', '-q', '-b', 'main');
git('config', 'user.name', 'Test');
git('config', 'user.email', 'test@example.com');
writeFileSync(path.join(repo, 'README.md'), '# Proj\n');
git('add', '.');
git('commit', '-qm', 'Initial');
// Tasks here never get past setup, so no agent runs.
const missing = (name: string) => path.join(parent, `missing-${name}`);

const browser = await launchBrowser();
const context = await browser.newContext({ viewport: { width: 1400, height: 1000 } });
const page = await context.newPage();
const mod = process.platform === 'darwin' ? 'Meta' : 'Control';

const store = <K extends 'tasks' | 'epics' | 'workspaces'>(key: K) =>
  page.evaluate(async (key) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState()[key];
  }, key) as Promise<{ tasks: TaskView[]; epics: EpicView[]; workspaces: Workspace[] }[K]>;

/** Presses a key, then waits for the page to settle. */
const press = async (key: string) => {
  await page.keyboard.press(key);
  await settled(page);
};
const type = async (text: string) => {
  await page.keyboard.type(text);
  await settled(page);
};

const isFocused = (locator: Locator) =>
  locator.evaluate((el) => el === document.activeElement || el.contains(document.activeElement));
const focusName = () =>
  page.evaluate(() => {
    const el = document.activeElement as HTMLElement | null;
    return el ? `${el.tagName} ${el.getAttribute('aria-label') ?? el.textContent?.trim().slice(0, 40) ?? ''}` : 'none';
  });
const expectFocus = async (locator: Locator, what: string) =>
  assert(await isFocused(locator), `${what} has focus, not ${await focusName()}`);

/** Tabs to `locator`, forward or back, failing after `max` presses. */
const tabTo = async (locator: Locator, what: string, { back = false, max = 80 } = {}) => {
  for (let i = 0; i < max; i++) {
    if (await isFocused(locator)) return;
    await press(back ? 'Shift+Tab' : 'Tab');
  }
  assert.fail(`Tab never reached ${what}`);
};

/**
 * Checks Tab visits every control in `scope` after the focused one, in
 * document order, and Shift+Tab goes back: none is skipped or out of reach.
 */
const tabOrder = async (scope: Locator, what: string) => {
  const count = await scope.evaluate((root) => {
    const tabbable = [
      ...root.querySelectorAll<HTMLElement>('a[href], button, input:not([type="hidden"]), textarea, select, [tabindex]'),
    ].filter((el) => el.tabIndex >= 0 && !(el as HTMLButtonElement).disabled && el.checkVisibility());
    root.querySelectorAll('[data-tab-order]').forEach((el) => el.removeAttribute('data-tab-order'));
    tabbable.forEach((el, i) => el.setAttribute('data-tab-order', String(i)));
    return tabbable.length;
  });
  const order = async () =>
    Number(
      await page.evaluate(
        () => document.activeElement?.closest('[data-tab-order]')?.getAttribute('data-tab-order') ?? -1,
      ),
    );
  const start = await order();
  assert(start >= 0, `${what}: focus is on one of its controls, not ${await focusName()}`);
  // Only info tips and a dialog's close button come before the first field.
  const before = await scope.evaluate(
    (root, start) =>
      [...root.querySelectorAll('[data-tab-order]')]
        .slice(0, start)
        .map((el) => el.getAttribute('aria-label') ?? el.textContent ?? '')
        .filter((label) => !label.startsWith('About ') && label !== 'Close'),
    start,
  );
  assert.deepEqual(before, [], `${what}: focus starts at its first field`);
  for (let i = start + 1; i < count; i++) {
    await press('Tab');
    assert.equal(await order(), i, `${what}: Tab goes to control ${i}, not ${await focusName()}`);
  }
  for (let i = count - 2; i >= start; i--) {
    await press('Shift+Tab');
    assert.equal(await order(), i, `${what}: Shift+Tab goes back to control ${i}, not ${await focusName()}`);
  }
  return count;
};

/** On a focused picker: opens it, moves to the option named `option` with arrows, and picks it with `key`. */
const pick = async (picker: Locator, option: string | RegExp, key: 'Enter' | ' ' = 'Enter') => {
  await expectFocus(picker, `picker ${await picker.getAttribute('aria-label')}`);
  await press('ArrowDown');
  const listbox = page.getByRole('listbox');
  await listbox.waitFor();
  const target = listbox.getByRole('option', { name: option, exact: typeof option === 'string' });
  const id = await target.getAttribute('id');
  const ids = await listbox.getByRole('option').evaluateAll((options) => options.map((option) => option.id));
  // The highlight: the focused field's active descendant (a search), else the list's.
  const highlighted = () =>
    page.evaluate(
      () =>
        document.activeElement?.getAttribute('aria-activedescendant') ??
        document.querySelector('[role="listbox"][aria-activedescendant]')?.getAttribute('aria-activedescendant') ??
        null,
    );
  for (let i = 0; i < ids.length; i++) {
    const at = ids.indexOf((await highlighted()) ?? '');
    if (at === ids.indexOf(id!)) break;
    await press(at < ids.indexOf(id!) ? 'ArrowDown' : 'ArrowUp');
  }
  assert.equal(await highlighted(), id, `the highlight reached ${option}`);
  await press(key === ' ' ? 'Space' : key);
  await listbox.waitFor({ state: 'hidden' });
};

try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/agents/tasks`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await page.locator('[data-agents-view]').waitFor();
  await settled(page);
  const dialog = page.locator('[data-new-dialog]');
  const taskForm = page.locator('[data-new-form="task"]');

  const upstream = await step('a task, created by keyboard', async () => {
    // The new-task binding opens the dialog on its Task form, focused on the title.
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    await expectFocus(taskForm.getByRole('textbox', { name: 'Title' }), 'the title');
    await type('Upstream');
    // Past the description's info tip.
    await tabTo(taskForm.getByRole('textbox', { name: 'Description' }), 'the description');
    await type('First.');
    await tabTo(taskForm.getByRole('textbox', { name: 'Repository' }), 'the repository');
    await type(missing('upstream'));
    // The submit key is shown by the buttons.
    await taskForm.locator('[data-submit-hint]').getByText('create task').waitFor();
    await press(`${mod}+Enter`);
    await dialog.waitFor({ state: 'hidden' });
    const task = (await poll(async () => (await store('tasks')).find((t) => t.title === 'Upstream')))!;
    assert.equal(task.body, 'First.');
    return task.id;
  });

  await step('the task form: every control by Tab, pickers by arrows, a dependency and a stage', async () => {
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    const title = taskForm.getByRole('textbox', { name: 'Title' });
    await expectFocus(title, 'the title');
    const controls = await tabOrder(taskForm, 'the task form');
    assert(controls > 20, `the task form has its controls (${controls})`);
    await type('Downstream');
    await tabTo(taskForm.getByRole('textbox', { name: 'Repository' }), 'the repository');
    await type(missing('downstream'));

    // Pickers: arrows and Enter, or Space.
    const runAs = taskForm.getByRole('combobox', { name: 'Agents run as' });
    await tabTo(runAs, 'Agents run as');
    await pick(runAs, 'Terminals', ' ');
    await runAs.getByText('Terminals').waitFor();

    // The dependency picker filters as you type.
    // A search field's button, else a combobox.
    const waitFor = taskForm.locator('[data-dependency-add] [aria-haspopup]');
    await tabTo(waitFor, 'the dependency picker');
    await type('upstr');
    const options = page.getByRole('listbox').getByRole('option');
    await options.first().waitFor();
    assert.deepEqual(await options.allInnerTexts(), [`#${upstream} Upstream`]);
    await press('ArrowDown');
    await press('Enter');
    await taskForm.locator(`[data-task-dependency="${upstream}"]`).waitFor();
    // Focus stays on the picker, now with the row before it.
    await expectFocus(waitFor, 'the dependency picker');
    // The row's rule is a picker too, before it.
    const rule = taskForm.getByRole('combobox', { name: `If #${upstream} is canceled` });
    await tabTo(rule, "the dependency's rule", { back: true, max: 4 });
    await pick(rule, 'start anyway');
    await rule.getByText('start anyway').waitFor();

    // A stage added and set by keyboard.
    const stages = taskForm.locator('[data-task-form-stage="review"]');
    const before = await stages.getByRole('combobox', { name: /^Stage \d+ reviewer agent$/ }).count();
    const addStage = taskForm.getByRole('button', { name: 'Add stage' });
    await tabTo(addStage, 'Add stage');
    await press('Enter');
    const stage = before + 1;
    const reviewer = taskForm.getByRole('combobox', { name: `Stage ${stage} reviewer agent` });
    await reviewer.waitFor();
    // Removing a stage leaves focus on Add stage.
    await tabTo(taskForm.getByRole('button', { name: `Remove stage ${stage}` }), `stage ${stage}'s remove`);
    await press('Enter');
    await reviewer.waitFor({ state: 'detached' });
    await expectFocus(addStage, 'Add stage');
    await press('Enter');
    await tabTo(reviewer, `stage ${stage}'s reviewer`);
    await pick(reviewer, 'Claude Code');
    await reviewer.getByText('Claude Code').waitFor();
    const fixes = taskForm.getByRole('combobox', { name: 'Fixes' }).nth(stage - 1);
    await tabTo(fixes, `stage ${stage}'s fixer`);
    await pick(fixes, 'Implementer fixes');
    await fixes.getByText('Implementer fixes').waitFor();

    // Mod+Enter submits from a picker too, which takes Enter otherwise.
    await expectFocus(fixes, 'the fixer');
    await press(`${mod}+Enter`);
    await dialog.waitFor({ state: 'hidden' });
    const task = (await poll(async () => (await store('tasks')).find((t) => t.title === 'Downstream')))!;
    assert.deepEqual(task.dependencies, [{ task: upstream, on_cancel: 'unblock' }]);
    assert.equal(task.stages.length, stage);
    assert.equal(task.stages[stage - 1].reviewer?.cli, 'claude');
    assert.equal(task.stages[stage - 1].fixer, 'implementer');
    assert.equal(task.interface, 'tui');
  });

  await step('Esc closes the form; a reopened form starts over', async () => {
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    await type('Never created');
    await press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    assert.equal(await taskForm.getByRole('textbox', { name: 'Title' }).inputValue(), '');
    await press('Escape');
    await dialog.waitFor({ state: 'hidden' });
  });

  await step('an epic: the dialog’s tabs switch by keyboard', async () => {
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    // Back from the title to the tab strip: the close button, then the tabs.
    const tabs = dialog.getByRole('tablist');
    await press('Shift+Tab');
    for (let i = 0; i < 4 && !(await isFocused(tabs)); i++) await press('Shift+Tab');
    await expectFocus(dialog.getByRole('tab', { name: 'Task' }), 'the Task tab');
    await press('ArrowRight');
    await press('Enter');
    const epicForm = page.locator('[data-new-form="epic"]');
    await epicForm.waitFor();
    assert.equal(await dialog.getAttribute('data-new-dialog'), 'epic');
    await press('Tab');
    const title = epicForm.getByRole('textbox', { name: 'Title' });
    // The first field, or its label's tip.
    await tabTo(title, "the epic's title");
    await tabOrder(epicForm, 'the epic form');
    await type('Keyboard epic');
    await press('Tab');
    await type('All by keys.');
    await epicForm.locator('[data-submit-hint]').getByText('create epic').waitFor();
    await press(`${mod}+Enter`);
    await dialog.waitFor({ state: 'hidden' });
    const epic = await poll(async () => (await store('epics')).find((e) => e.title === 'Keyboard epic'));
    assert(epic, 'the epic was created');
  });

  await step('a workspace, with no agent, by keyboard', async () => {
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    await press('Shift+Tab');
    for (let i = 0; i < 4 && !(await isFocused(dialog.getByRole('tablist'))); i++) await press('Shift+Tab');
    await press('End');
    await press('Enter');
    const form = page.locator('[data-new-form="workspace"]');
    await form.waitFor();
    await press('Tab');
    const repoField = form.getByRole('textbox', { name: 'Repository' });
    await tabTo(repoField, "the workspace's repository");
    await type(repo);
    const start = form.getByRole('combobox', { name: 'Start' });
    await tabTo(start, 'Start');
    await pick(start, 'No agent');
    await tabTo(form.getByRole('textbox', { name: 'Title' }), "the workspace's title");
    await type('Keyboard workspace');
    await form.locator('[data-submit-hint]').getByText('create workspace').waitFor();
    await press(`${mod}+Enter`);
    await dialog.waitFor({ state: 'hidden' });
    const ws = (await poll(async () => (await store('workspaces')).find((w) => w.title === 'Keyboard workspace')))!;
    assert.equal(ws.repo, repo);
    assert.equal(ws.agent, null);
  });

  await step('the workspace form starts in its first empty field', async () => {
    await page.evaluate(() => localStorage.removeItem('oodi-workspace-defaults'));
    await press('Control+a');
    await press('T');
    await dialog.waitFor();
    await press('Shift+Tab');
    for (let i = 0; i < 4 && !(await isFocused(dialog.getByRole('tablist'))); i++) await press('Shift+Tab');
    await press('End');
    await press('Enter');
    await press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    // Opened on it, it focuses the repository, empty here.
    await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setNewRequested({ kind: 'workspace', repo: '' });
    });
    await dialog.waitFor();
    await settled(page);
    const form = page.locator('[data-new-form="workspace"]');
    await expectFocus(form.getByRole('textbox', { name: 'Repository' }), 'the repository');
    await tabOrder(form, 'the workspace form');
    await press('Escape');
    await dialog.waitFor({ state: 'hidden' });
  });

  await step('add review, by keyboard', async () => {
    // Its repository is missing, so it waits for the user, where stages can still be added.
    await poll(async () => (await store('tasks')).find((t) => t.id === upstream)?.attention, {
      timeout: 30_000,
      message: 'the upstream task never failed its setup',
    });
    await page.evaluate(async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const { taskPath } = await import('/src/lib/views.ts' as string);
      useStore.getState().navigateFn(taskPath(id));
    }, upstream);
    const detail = page.locator(`[data-task-detail="${upstream}"]`);
    const add = detail.getByRole('button', { name: 'Add review' });
    await add.waitFor();
    // The detail's keys are task 45's; here, the button by focus.
    await add.focus();
    await press('Enter');
    const review = page.getByRole('dialog', { name: `Add a review stage to task #${upstream}` });
    await review.waitFor();
    await settled(page);
    const reviewer = review.getByRole('combobox', { name: /reviewer agent$/ });
    await expectFocus(reviewer, "the stage's reviewer");
    await tabOrder(review, 'the add review dialog');
    await review.locator('[data-submit-hint]').getByText('add stage').waitFor();
    const stages = (await store('tasks')).find((t) => t.id === upstream)!.stages.length;
    await pick(reviewer, 'Codex');
    await tabTo(review.getByRole('combobox', { name: 'Fixes' }), 'Fixes');
    await pick(review.getByRole('combobox', { name: 'Fixes' }), 'Reviewer fixes', ' ');
    await press(`${mod}+Enter`);
    await review.waitFor({ state: 'hidden' });
    const task = (await poll(async () => {
      const task = (await store('tasks')).find((t) => t.id === upstream);
      return task?.stages.length === stages + 1 ? task : null;
    }))!;
    assert.equal(task.stages[stages].reviewer?.cli, 'codex');
    assert.equal(task.stages[stages].fixer, 'reviewer');
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Agents forms browser tests passed.');
process.exit(0);
