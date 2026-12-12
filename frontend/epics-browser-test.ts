/** Run with `bun browser-test-stack.ts epics-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Page } from 'playwright';
import { expectActionKeys, launchBrowser, poll, settled, step, waitForAsync, writeConfig } from './browser-test-utils';
import type { EpicView, SessionSnapshot, TaskView } from './src/generated/protocol';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
const agents = process.env.OODI_TEST_AGENTS;
assert(token, 'OODI_AUTH_TOKEN is required');
assert(agents, 'OODI_TEST_AGENTS is required (run through browser-test-stack.ts)');
const headers = { Authorization: `Bearer ${token}` };

// A repository with no remote, so tasks open no pull request.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'oodi-epic-test-')));
const repo = path.join(parent, 'proj');
mkdirSync(repo);
mkdirSync(agents, { recursive: true });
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
// The implementer holds before it reports, so its task stays unfinished.
writeFileSync(path.join(agents, 'hold-implementer'), '');
// Its prompt is its last argument.
// An editor command bound to a key.
writeConfig('[tasks]\ninterface = "tui"\n\n[keys]\neditor-quick-open = "P"\n');

const DECISION = 'Decided: keep the docs in SQLite.';
const LONG = `# design\n\n${'A long story of how we got here. '.repeat(60)}\n\n${DECISION}\n`;
const COMPACTED = '# design\n\nCompacted.\n';
const MEANWHILE = '\nAdded while it compacted.\n';

const store = <T>(page: Page, pick: 'epics' | 'tasks') =>
  page.evaluate(async (pick) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState()[pick];
  }, pick) as Promise<T>;
const epic = async (page: Page) => (await store<EpicView[]>(page, 'epics')).find((e) => e.id === 1);
const history = async () => {
  const response = await fetch(`${url}/api/epics/1/history`, { headers });
  assert.equal(response.status, 200);
  return ((await response.json()) as { commits: { id: string; summary: string }[] }).commits;
};
/** The prompts fake agents were started with. */
const prompts = () =>
  readdirSync(agents)
    .filter((file) => file.endsWith('.args'))
    .map((file) => readFileSync(path.join(agents, file), 'utf8'));
const go = (page: Page, route: string) =>
  page.evaluate(async (route) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn(route);
  }, route);

const browser = await launchBrowser();
const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
const page = await context.newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { config, allSessions } = useStore.getState();
    return config?.task_interface === 'tui' && allSessions.length > 0;
  });
  const dir = () => epic(page).then((e) => e!.dir!);
  const page1 = page.locator('[data-epic-page="1"]');
  /** The epic's system session, where compaction agents run and its docs window is. */
  const systemSession = async () => {
    const sessions = await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().allSessions;
    });
    const epicId: EpicView['id'] = 1;
    return (sessions as SessionSnapshot[]).find((s) => s.owner?.type === 'epic' && s.owner.id === epicId) ?? null;
  };
  const docsWindow = async () => (await systemSession())?.windows.find((w) => w.tag === 'docs');
  const pageEditor = page1.locator('[data-page-editor] .cm-content[data-native-editor]');
  /** Kills the docs window's pane, which closes it, and its session with it if it's the last. */
  const killDocsWindow = async () => {
    const pane = (await docsWindow())!.panes[0].id;
    const killed = await fetch(`${url}/api/panes/${pane}`, { method: 'DELETE', headers });
    assert.equal(killed.status, 204, await killed.text());
  };
  /** Closes the editor on the epic's page. */
  const closeEditor = async () => {
    await page1.locator('[data-epic-editor-close]').click();
    await page1.locator('[data-page-editor]').waitFor({ state: 'detached' });
  };

  await step('new-epic creates an epic with the active pane’s repository', async () => {
    await page.locator('[data-pane-terminal]').first().click();
    await page.keyboard.type(`cd ${repo}\n`);
    await waitForAsync(
      page,
      async (repo) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const state = useStore.getState();
        const pane = state.getActivePaneId(state.allSessions[0].id);
        return state.allSessions[0].windows.some(
          (w: { panes: { id: string; git: { worktree_root: string } | null }[] }) =>
            w.panes.some((p) => p.id === pane && p.git?.worktree_root === repo),
        );
      },
      repo,
    );
    // Unbound: the palette runs it.
    await page.keyboard.press('Control+a');
    await page.keyboard.press(':');
    await page.keyboard.type('New epic');
    await page.keyboard.press('Enter');
    const form = page.getByRole('dialog', { name: 'New epic' });
    await form.waitFor();
    assert.match(page.url(), /\/agents\/epics$/);
    assert.equal(await form.getByRole('textbox', { name: 'Primary repository' }).inputValue(), repo);
    await form.getByRole('textbox', { name: 'Title' }).fill('Storage');
    await form.getByRole('textbox', { name: 'Goal' }).fill('Move the docs to [the design](design.md).');
    await form.getByRole('button', { name: 'Create epic' }).click();
    await form.waitFor({ state: 'hidden' });
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    assert.equal((await epic(page))?.repo, repo);
    await page1.locator('[data-epic-progress]').getByText('No tasks yet').waitFor();
    // The Epics page lists it, selected, and the nav keeps it as recent.
    await page.locator('[data-epic-list] [data-epic-row="1"] [aria-current="true"]').waitFor();
    await page.locator('[data-epic-row="1"]').getByText('Storage').waitFor();
    assert.equal(
      await page.locator('[data-agents-page][aria-current="page"]').getAttribute('data-agents-page'),
      'epics',
    );
    assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('oodi-recent-agents') ?? '[]')[0]), {
      kind: 'epic',
      id: 1,
    });
  });

  await step('a new doc opens in the native editor on the epic page, whose edits reach the folder', async () => {
    await page1.getByRole('tab', { name: /Docs/ }).click();
    await page1.getByRole('button', { name: 'New doc' }).click();
    const form = page.getByRole('dialog', { name: 'New doc' });
    await form.getByRole('textbox', { name: 'Path' }).fill('design');
    await form.getByRole('button', { name: 'Create and edit' }).click();
    // On the page, over the epic's docs window, in its folder.
    const editor = pageEditor;
    await editor.getByText('# design').waitFor();
    assert.match(new URL(page.url()).pathname, /^\/agents\/epics\/1$/);
    const docs = (await docsWindow())!;
    assert.equal(docs.name, 'docs');
    assert.equal(docs.panes.length, 1);
    assert.equal(docs.panes[0].cwd, await dir());
    assert.equal(await page1.locator('[data-page-editor]').getAttribute('data-page-editor'), docs.panes[0].id);
    // The tab's one editor of the pane is the page's.
    assert.equal(await page.locator('[data-native-editor][data-pane-id]').count(), 1);
    await editor.click();
    await page.keyboard.press('ControlOrMeta+End');
    await page.keyboard.type(`\n${DECISION}\n`);
    await page.keyboard.press('ControlOrMeta+s');
    const file = path.join(await dir(), 'design.md');
    await poll(() => readFileSync(file, 'utf8').includes(DECISION), { message: 'design.md was never saved' });
    assert.deepEqual(
      (await history()).map((c) => c.summary),
      ['Add design.md', 'Create the epic'],
    );
    // Committed once the folder is quiet, and recounted.
    await poll(async () => (await history())[0].summary === 'Edit design.md', {
      timeout: 30_000,
      message: 'the edit was never committed',
    });
    await poll(async () => (await epic(page))!.docs.find((d) => d.path === 'design.md')!.tokens > 3, {
      message: 'design.md was never recounted',
    });
    assert.match(new URL(page.url()).pathname, /^\/agents\/epics\/1$/);
  });

  await step("quick open lists the epic's docs", async () => {
    await pageEditor.click();
    await page.keyboard.press('ControlOrMeta+p');
    const editorPanel = page1.locator('[data-page-editor]');
    const goToFile = editorPanel.getByRole('combobox', { name: 'Go to file' });
    await goToFile.waitFor();
    await page.keyboard.type('.md');
    // Searched in the epic's folder, the pane's workspace folder.
    await editorPanel.getByRole('option', { name: /^index\.md/ }).waitFor();
    await editorPanel.getByRole('option', { name: /^log\.md/ }).waitFor();
    assert.equal(await editorPanel.getByRole('option', { name: /README/ }).count(), 0);
    await page.keyboard.press('Escape');
    await goToFile.waitFor({ state: 'detached' });
    // Esc twice hides the editor, which closes it on the page.
    await pageEditor.click();
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await page1.locator('[data-page-editor]').waitFor({ state: 'detached' });
    await page1.locator('[data-epic-docs]').waitFor();
  });

  await step('a split left in the docs window never takes over its editor', async () => {
    await page1.locator('[data-epic-doc="index.md"]').click();
    await pageEditor.getByText('# Storage').waitFor();
    const docs = (await docsWindow())!;
    const first = docs.panes[0].id;
    // The user splits it, in another folder, and closes the docs pane.
    const split = await fetch(`${url}/api/panes/${first}/split`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ direction: 'right', cwd: repo, select: false }),
    });
    assert.equal(split.status, 200, await split.text());
    const kept = (await docsWindow())!.panes.find((p) => p.id !== first)!.id;
    const killed = await fetch(`${url}/api/panes/${first}`, { method: 'DELETE', headers });
    assert.equal(killed.status, 204, await killed.text());
    await page1.locator('[data-page-editor]').waitFor({ state: 'detached' });
    // A new docs pane joins the split in its window.
    await page1.locator('[data-epic-doc="index.md"]').click();
    await pageEditor.getByText('# Storage').waitFor();
    const after = (await docsWindow())!;
    assert.equal(after.id, docs.id);
    const replaced = after.panes.find((p) => p.tag === 'docs')!;
    assert(replaced && replaced.id !== first && replaced.id !== kept, JSON.stringify(after.panes));
    assert.equal(await page1.locator('[data-page-editor]').getAttribute('data-page-editor'), replaced.id);
    const editorPanel = page1.locator('[data-page-editor]');
    const goToFile = editorPanel.getByRole('combobox', { name: 'Go to file' });
    /** Quick open searches the epic's folder, never the split's. */
    const searchesTheFolder = async () => {
      await goToFile.waitFor();
      await page.keyboard.type('.md');
      await editorPanel.getByRole('option', { name: /^index\.md/ }).waitFor();
      assert.equal(await editorPanel.getByRole('option', { name: /README/ }).count(), 0);
      assert.match(new URL(page.url()).pathname, /^\/agents\/epics\/1$/);
      await page.keyboard.press('Escape');
      await goToFile.waitFor({ state: 'detached' });
    };
    // From the command palette, it runs in the page's editor, staying in the Agents view.
    await pageEditor.click();
    await page.keyboard.press('Control+a');
    await page.keyboard.press(':');
    await page.keyboard.type('editor quick open');
    await page.keyboard.press('Enter');
    await searchesTheFolder();
    // And from its key binding.
    await pageEditor.click();
    await page.keyboard.press('Control+a');
    await page.keyboard.press('Shift+P');
    await searchesTheFolder();
    await closeEditor();
    const gone = await fetch(`${url}/api/panes/${kept}`, { method: 'DELETE', headers });
    assert.equal(gone.status, 204, await gone.text());
  });

  await step('a closed docs window is made again', async () => {
    const before = (await docsWindow())!;
    await killDocsWindow();
    await poll(async () => !(await docsWindow()), { message: 'the docs window stayed' });
    await page1.locator('[data-epic-doc="index.md"]').click();
    await pageEditor.getByText('# Storage').waitFor();
    const after = (await docsWindow())!;
    assert.notEqual(after.id, before.id);
    assert.equal(await page1.locator('[data-page-editor]').getAttribute('data-page-editor'), after.panes[0].id);
    // Shown over the docs window in the Panes view, with the same files.
    await page1.locator('[data-epic-docs-window]').click();
    await page.waitForURL(/\/s\//);
    const editor = page.locator(`[data-editor-pane="${after.panes[0].id}"] .cm-content[data-native-editor]`);
    await editor.getByText('# Storage').waitFor();
    // Leaves things as compactions expect: no system session until they make one.
    await killDocsWindow();
    await poll(async () => !(await systemSession()), { message: 'the system session stayed' });
    await go(page, '/agents/epics/1');
    await page1.waitFor();
  });

  await step('the included switch changes the count', async () => {
    await page1.getByRole('tab', { name: /Docs/ }).click();
    const design = (await epic(page))!.docs.find((d) => d.path === 'design.md')!;
    const total = (await epic(page))!.tokens;
    const tokens = page1.locator('[data-epic-tokens]').first();
    assert.equal(Number(await tokens.getAttribute('data-epic-tokens')), total);
    // Included docs come in link order: the index first, then what it links to.
    const included = page1.locator('[data-epic-docs-included] [data-epic-doc]');
    assert.deepEqual(await included.evaluateAll((rows) => rows.map((r) => r.getAttribute('data-epic-doc'))), [
      'index.md',
      'design.md',
    ]);
    // New epics list the log by reference, described by its entries.
    await page1
      .locator('[data-epic-docs-referenced] [data-epic-doc="log.md"]')
      .getByText(/^what finished tasks did and reported, /)
      .waitFor();
    const row = page1.locator('[data-epic-doc="design.md"]');
    await row.getByRole('switch', { name: 'Included' }).click();
    await page1.locator('[data-epic-docs-referenced] [data-epic-doc="design.md"]').waitFor();
    await page1
      .locator(`[data-epic-tokens="${total - design.tokens}"]`)
      .first()
      .waitFor();
    await settled(page);
    await page1.locator('[data-epic-doc="design.md"]').getByRole('switch', { name: 'Included' }).click();
    await page1.locator('[data-epic-docs-included] [data-epic-doc="design.md"]').waitFor();
    await page1.locator(`[data-epic-tokens="${total}"]`).first().waitFor();
  });

  await step('a doc named with backslashes opens at the path the server created', async () => {
    await page1.getByRole('button', { name: 'New doc' }).click();
    const form = page.getByRole('dialog', { name: 'New doc' });
    await form.getByRole('textbox', { name: 'Path' }).fill('notes\\plan');
    await form.getByRole('textbox', { name: 'Path' }).press('Enter');
    const file = path.join(await dir(), 'notes', 'plan.md');
    await pageEditor.getByText('# plan').waitFor();
    // The editor names files with symlinks resolved.
    await waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore
        .getState()
        .allSessions.some((s: { windows: { panes: { editor: { active: string | null } }[] }[] }) =>
          s.windows.some((w) => w.panes.some((p) => p.editor.active?.endsWith('/notes/plan.md'))),
        );
    });
    assert.equal(readFileSync(file, 'utf8'), '# plan\n');
    await closeEditor();
    // Again with no system session for compactions.
    await killDocsWindow();
    await poll(async () => !(await systemSession()), { message: 'the system session stayed' });
  });

  await step('only the epic page’s New task presets the epic', async () => {
    // The Tasks tab's header has New task, not New epic.
    await go(page, '/agents/tasks');
    await page.locator('[data-agents-view]').getByRole('button', { name: 'New task', exact: true }).first().waitFor();
    assert.equal(await page.getByRole('button', { name: 'New epic' }).count(), 0);
    // The header's comes before the empty list's.
    await page.getByRole('button', { name: 'New task', exact: true }).first().click();
    let form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('None').waitFor();
    await form.getByRole('textbox', { name: 'Title' }).fill('Left behind');
    await page.keyboard.press('Escape');
    await form.waitFor({ state: 'hidden' });
    // The Epics nav item returns to the epic it showed last.
    await page.locator('a[data-agents-page="epics"]').click();
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.getByRole('tab', { name: /Tasks/ }).click();
    await page1.getByRole('button', { name: 'New task' }).click();
    form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    // A new opening starts over, in the page's epic.
    await form.getByRole('combobox', { name: 'Epic' }).getByText('E1 Storage').waitFor();
    assert.equal(await form.getByRole('textbox', { name: 'Title' }).inputValue(), '');
    await page.keyboard.press('Escape');
    await form.waitFor({ state: 'hidden' });
    // So does the nav's +, which opens a new epic on the Epics page without one.
    const nav = page.getByRole('navigation', { name: 'Navigation' });
    await nav.getByRole('button', { name: 'New task', exact: true }).click();
    await form.getByRole('tab', { name: 'Task', selected: true }).waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('E1 Storage').waitFor();
    await page.keyboard.press('Escape');
    await form.waitFor({ state: 'hidden' });
    await go(page, '/agents/epics');
    await nav.getByRole('button', { name: 'New epic', exact: true }).click();
    await page.getByRole('dialog', { name: 'New epic' }).getByRole('tab', { name: 'Epic', selected: true }).waitFor();
    await page.keyboard.press('Escape');
    await page.getByRole('dialog', { name: 'New epic' }).waitFor({ state: 'hidden' });
  });

  await step('a task in the epic quotes the edited doc', async () => {
    await page1.getByRole('button', { name: 'New task' }).click();
    const form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('E1 Storage').waitFor();
    await form.getByRole('textbox', { name: 'Title' }).fill('Write the schema');
    await form.getByRole('textbox', { name: 'Repository' }).fill(repo);
    await form.getByRole('button', { name: 'Create task' }).click();
    await form.waitFor({ state: 'hidden' });
    const prompt = await poll(() => prompts().find((text) => text.includes('Write the schema')), {
      timeout: 60_000,
      message: 'the implementer never started',
    });
    assert(prompt.includes('This task is part of epic E1: Storage.'), prompt);
    assert(prompt.includes('<doc path="design.md">'), prompt);
    assert(prompt.includes(DECISION), prompt);
    const task = (await store<TaskView[]>(page, 'tasks')).find((t) => t.title === 'Write the schema')!;
    assert.equal(task.epic, 1);
    // The epic's row counts it; its page's row opens it in the Tasks tab.
    await page.locator('[data-epic-row="1"] [data-epic-row-progress]').getByText('1 running').waitFor();
    await page1.locator(`[data-task-row="${task.id}"]`).getByText('Write the schema').click();
    await page.waitForURL(new RegExp(`/agents/tasks/${task.id}$`));
    // The Tasks tab lists it in its group, with its epic's badge.
    const row = page.locator(`[data-task-group] [data-task-row="${task.id}"]`);
    await row.locator('[data-task-epic-badge="1"]').getByText('E1').waitFor();
    // The filter matches its epic.
    const filter = page.getByRole('searchbox', { name: 'Filter tasks' });
    await filter.fill('E1');
    await row.waitFor();
    await filter.fill('E2');
    await row.waitFor({ state: 'detached' });
    await page.getByText('No tasks match the filter.').waitFor();
    await filter.fill('');
    await row.waitFor();
    // The badge opens the epic in the Epics tab.
    await row.locator('[data-task-epic-badge="1"]').click();
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    // The timeline's row has it too.
    await go(page, '/agents/tasks');
    await page.getByRole('radio', { name: 'Timeline', exact: true }).click();
    await page.locator(`[data-timeline-row="${task.id}"] [data-task-epic-badge="1"]`).click();
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    await go(page, '/agents/tasks');
    await page.getByRole('radio', { name: 'List', exact: true }).click();
    await go(page, `/agents/tasks/${task.id}`);
    // Its detail links its epic and the tokens its step launched with.
    const detail = page.locator(`[data-task-detail="${task.id}"]`);
    await detail.locator('[data-task-step-tokens]').waitFor();
    const launched = (await store<TaskView[]>(page, 'tasks')).find((t) => t.id === task.id)!;
    const quoted = launched.steps.find((s) => s.launched)!.quoted!;
    assert.equal(quoted.tokens, (await epic(page))!.tokens);
    await detail.locator('[data-task-epic-link]').click();
    await page.waitForURL(/\/agents\/epics\/1$/);
  });

  await step('a revert from history undoes an edit', async () => {
    await page1.getByRole('tab', { name: 'History' }).click();
    const edit = (await history()).find((c) => c.summary === 'Edit design.md')!;
    const row = page1.locator(`[data-epic-commit="${edit.id}"]`);
    await row.click();
    await page1.locator(`[data-epic-diff="${edit.id}"]`).getByText(DECISION).waitFor();
    await row.getByRole('button', { name: 'Revert' }).click();
    const confirm = page.getByRole('alertdialog', { name: /Revert/ });
    await confirm.getByRole('button', { name: 'Revert' }).click();
    await poll(async () => (await history())[0].summary === 'Revert "Edit design.md"', {
      message: 'no revert commit',
    });
    assert.equal(readFileSync(path.join(await dir(), 'design.md'), 'utf8'), '# design\n');
    await page1.locator('[data-epic-commit]').first().getByText('Revert "Edit design.md"').waitFor();
  });

  const compactionWindows = async () => (await systemSession())?.windows.map((w) => w.name) ?? [];
  let compactCommit = '';

  await step('compacting a doc shows its diff and counts, and accepting keeps edits made meanwhile', async () => {
    const design = path.join(await dir(), 'design.md');
    const index = path.join(await dir(), 'index.md');
    writeFileSync(design, LONG);
    await page1.getByRole('tab', { name: /Docs/ }).click();
    await page1.locator('[data-epic-doc="design.md"]').getByRole('button', { name: 'Compact', exact: true }).click();
    // It starts from the edit, committed first, and the page shows it in History.
    const card = page1.locator('[data-epic-compaction="1"]');
    await card.waitFor();
    await page1.locator('[data-epic-compaction-link]').waitFor();
    const started = (await epic(page))!.compaction!;
    assert.deepEqual(started.docs, ['design.md']);
    assert.equal((await history())[0].summary, 'Edit design.md');
    // Edited while it compacts.
    writeFileSync(index, readFileSync(index, 'utf8') + MEANWHILE);
    await page1.locator('[data-epic-compaction="1"][data-compaction-phase="review"]').waitFor({ timeout: 60_000 });
    assert.deepEqual(await compactionWindows(), ['E1 compact-1']);
    const review = (await epic(page))!.compaction!;
    const counted = review.counts.find((d) => d.path === 'design.md')!;
    assert(counted.after! < counted.before!, JSON.stringify(review.counts));
    const totals = card.locator('[data-compaction-total-before]');
    assert.equal(Number(await totals.getAttribute('data-compaction-total-before')), counted.before);
    assert.equal(Number(await totals.getAttribute('data-compaction-total-after')), counted.after);
    await card.locator('[data-compaction-doc="design.md"]').waitFor();
    await card.locator('[data-epic-diff="compact-1"]').getByText('Compacted.').waitFor();
    // Nothing reaches the folder, or a prompt, before it's accepted.
    assert.equal(readFileSync(design, 'utf8'), LONG);
    await card.getByRole('button', { name: 'Accept' }).click();
    await poll(async () => (await epic(page))!.compaction === null, { message: 'never accepted' });
    assert.equal(readFileSync(design, 'utf8'), COMPACTED);
    assert(readFileSync(index, 'utf8').endsWith(MEANWHILE), 'the edit made meanwhile was lost');
    const top = (await history())[0];
    assert.equal(top.summary, 'Compact design.md (compact-1)');
    compactCommit = top.id;
    assert(!existsSync(review.worktree), 'the worktree stayed');
    assert.equal(git('-C', await dir(), 'branch', '--list', 'compact-1'), '');
    await poll(async () => (await compactionWindows()).length === 0, { message: 'its window stayed' });
    await page1.locator('[data-epic-compaction-link]').waitFor({ state: 'detached' });
    await page1
      .locator(`[data-epic-tokens="${(await epic(page))!.tokens}"]`)
      .first()
      .waitFor();
  });

  await step('a revert from history undoes the compaction', async () => {
    const row = page1.locator(`[data-epic-commit="${compactCommit}"]`);
    await row.getByRole('button', { name: 'Revert' }).click();
    const confirm = page.getByRole('alertdialog', { name: /Revert/ });
    await confirm.getByRole('button', { name: 'Revert' }).click();
    await poll(async () => (await history())[0].summary === 'Revert "Compact design.md (compact-1)"', {
      message: 'no revert commit',
    });
    assert.equal(readFileSync(path.join(await dir(), 'design.md'), 'utf8'), LONG);
    assert(readFileSync(path.join(await dir(), 'index.md'), 'utf8').endsWith(MEANWHILE));
  });

  let head = '';
  await step("a compaction runs in the epic's system session, grouped apart and skipped by cycling", async () => {
    // A user session with its name is never the epic's.
    const created = await fetch(`${url}/api/sessions`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ name: 'Epic #1' }),
    });
    assert.equal(created.status, 200, await created.text());
    head = (await history())[0].id;
    await page1.getByRole('tab', { name: /Docs/ }).click();
    await page1.getByRole('button', { name: 'Compact all' }).click();
    const confirm = page.getByRole('alertdialog', { name: "Compact E1's docs?" });
    await confirm.getByText('docs people wrote too').waitFor();
    await confirm.getByRole('button', { name: 'Compact' }).click();
    const card = page1.locator('[data-epic-compaction="2"][data-compaction-phase="review"]');
    await card.waitFor({ timeout: 60_000 });
    const compaction = (await epic(page))!.compaction!;
    assert.deepEqual(compaction.docs, ['index.md', 'design.md', 'notes/plan.md']);
    // One at a time.
    await page1.getByRole('tab', { name: /Docs/ }).click();
    assert(await page1.getByRole('button', { name: 'Compact all' }).isDisabled());
    const system = (await systemSession())!;
    assert.equal(system.name, 'Epic #1-2');
    assert.deepEqual(
      system.windows.map((w) => w.name),
      ['E1 compact-2'],
    );

    await go(page, '/s/0');
    await settled(page);
    await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setSwitcherOpen(true);
    });
    const switcher = page.getByRole('dialog', { name: 'Sessions', exact: true });
    const lists = switcher.getByRole('list');
    await switcher.getByText('System', { exact: true }).waitFor();
    assert.equal(await lists.count(), 2);
    // The user's sessions, then the system group, with its token.
    await lists.first().getByText('Epic #1', { exact: true }).waitFor();
    assert.equal(await lists.first().getByText('system', { exact: true }).count(), 0);
    const row = lists.last().getByRole('listitem').filter({ hasText: 'Epic #1-2' });
    await row.getByText('system', { exact: true }).waitFor();
    // Its rename isn't offered.
    await switcher.getByText('rename', { exact: true }).waitFor();
    await row.click();
    await switcher.getByText('rename', { exact: true }).waitFor({ state: 'detached' });
    await page.keyboard.press('Escape');
    await switcher.waitFor({ state: 'hidden' });

    // Cycling passes every user session, never the system one.
    const users = await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const sessions: { name: string; owner: unknown }[] = useStore.getState().allSessions;
      return sessions.filter((s) => !s.owner).map((s) => s.name);
    });
    assert(users.includes('Epic #1') && users.length >= 2, JSON.stringify(users));
    const at = (name: string) =>
      page.waitForURL((u) => {
        const route = `/s/${encodeURIComponent(name)}`;
        return u.pathname === route || u.pathname.startsWith(`${route}/`);
      });
    const start = users.indexOf('0');
    for (let i = 1; i <= users.length; i++) {
      await page.keyboard.press('Control+a');
      await page.keyboard.press(')');
      await at(users[(start + i) % users.length]);
    }
    await page.keyboard.press('Control+a');
    await page.keyboard.press('(');
    await at(users[(start - 1 + users.length) % users.length]);
    // Navigating to it works as for any session, and the status bar marks it.
    await go(page, `/s/${encodeURIComponent(system.name)}`);
    const toolbar = page.getByRole('toolbar', { name: 'Terminal controls' });
    await toolbar.getByText('system', { exact: true }).waitFor();
    // Narrow, it stays, as an icon.
    await page.setViewportSize({ width: 700, height: 900 });
    await waitForAsync(page, async () => {
      const token = document.querySelector('[role="toolbar"] .astryx-token[aria-label="system"]');
      const label = token?.querySelector('span');
      return !!token?.querySelector('svg') && !!label && label.getBoundingClientRect().width <= 1;
    });
    await page.setViewportSize({ width: 1400, height: 900 });
    await go(page, '/agents/epics/1');
    await page1.waitFor();
  });

  await step('discarding a compaction leaves the docs as they were', async () => {
    const card = page1.locator('[data-epic-compaction="2"][data-compaction-phase="review"]');
    const compaction = (await epic(page))!.compaction!;
    await page1.getByRole('tab', { name: /Docs/ }).click();
    await page1.locator('[data-epic-compaction-link]').click();
    await card.getByRole('button', { name: 'Discard' }).click();
    await page.getByRole('alertdialog', { name: 'Discard compact-2?' }).getByRole('button', { name: 'Discard' }).click();
    await poll(async () => (await epic(page))!.compaction === null, { message: 'never discarded' });
    assert.equal((await history())[0].id, head);
    assert.equal(readFileSync(path.join(await dir(), 'design.md'), 'utf8'), LONG);
    assert(!existsSync(compaction.worktree), 'the worktree stayed');
    await poll(async () => (await compactionWindows()).length === 0, { message: 'its window stayed' });
  });

  /** The ids of the epic page's tasks in `group`, in the order shown, and its count. */
  const epicGroup = async (group: string) => {
    const list = page1.locator(`[data-epic-tasks] [data-task-group="${group}"]`);
    const ids = await list
      .locator('[data-task-row]')
      .evaluateAll((rows) => rows.map((row) => Number(row.getAttribute('data-task-row'))));
    const count = await page1.locator(`[data-epic-tasks] [data-task-group-count="${group}"]`).textContent();
    return { ids, count: Number(count) };
  };
  const drafts: number[] = [];

  await step("the epic page groups its tasks by status, in plan order within a group", async () => {
    for (const title of ['Draft one', 'Draft two']) {
      const response = await fetch(`${url}/api/tasks`, {
        method: 'POST',
        headers: { ...headers, 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title,
          body: '',
          repo,
          implementer: { cli: 'claude', model: null, effort: null },
          draft: true,
          epic: 1,
        }),
      });
      const text = await response.text();
      assert(response.ok, text);
      drafts.push((JSON.parse(text) as { id: number }).id);
    }
    const running = (await store<TaskView[]>(page, 'tasks')).find((t) => t.title === 'Write the schema')!;
    await page1.getByRole('tab', { name: /Tasks/ }).click();
    await page1.locator(`[data-epic-tasks] [data-task-group="draft"] [data-task-row="${drafts[1]}"]`).waitFor();
    // Groups in the Tasks page's order.
    const groups = await page1
      .locator('[data-epic-tasks] [data-task-group]')
      .evaluateAll((lists) => lists.map((list) => list.getAttribute('data-task-group')));
    assert.deepEqual(groups, ['draft', 'running']);
    assert.deepEqual(await epicGroup('draft'), { ids: drafts, count: 2 });
    assert.deepEqual(await epicGroup('running'), { ids: [running.id], count: 1 });
    // Closing below expects only the running task.
    for (const id of drafts) {
      const response = await fetch(`${url}/api/tasks/${id}/action`, {
        method: 'POST',
        headers: { ...headers, 'Content-Type': 'application/json' },
        body: JSON.stringify({ type: 'delete' }),
      });
      assert(response.ok, await response.text());
    }
    await page1.locator('[data-epic-tasks] [data-task-group="draft"]').waitFor({ state: 'detached' });
  });

  await step('closing with unfinished tasks is refused, and cancels them when asked', async () => {
    const actions = page1.locator('[data-epic-actions]');
    await actions.getByRole('button', { name: 'Close', exact: true }).click();
    let confirm = page.getByRole('alertdialog', { name: 'Close E1?' });
    await confirm.getByRole('button', { name: 'Close epic' }).click();
    await page1
      .locator('[data-epic-error]')
      .getByText(/unfinished tasks/)
      .waitFor();
    assert.equal((await epic(page))!.state, 'open');
    // Its toast would cover the list's controls until it hides.
    const refusal = page.locator('.astryx-toast').filter({ hasText: /unfinished tasks/ });
    await refusal.getByRole('button', { name: 'Dismiss notification' }).click();
    await refusal.waitFor({ state: 'detached' });
    await actions.getByRole('button', { name: 'Close', exact: true }).click();
    confirm = page.getByRole('alertdialog', { name: 'Close E1?' });
    await confirm.getByRole('switch', { name: 'Cancel its unfinished tasks' }).click();
    await confirm.getByRole('button', { name: 'Close epic' }).click();
    await poll(async () => (await epic(page))!.state === 'closed', { message: 'never closed' });
    await page1.locator('[data-epic-progress]').getByText('1 canceled').waitFor();
    // The canceled task moves to Finished.
    const canceled = (await store<TaskView[]>(page, 'tasks')).find((t) => t.title === 'Write the schema')!;
    await page1.locator(`[data-epic-tasks] [data-task-group="finished"] [data-task-row="${canceled.id}"]`).waitFor();
    assert.deepEqual(await epicGroup('finished'), { ids: [canceled.id], count: 1 });
    assert.equal(await page1.locator('[data-epic-tasks] [data-task-group="running"]').count(), 0);
    await actions.getByRole('button', { name: 'Reopen' }).waitFor();
    // No toast left to cover the view's controls.
    await settled(page);
    await page.evaluate(() => {
      for (const button of document.querySelectorAll<HTMLButtonElement>(
        '.astryx-toast button[aria-label="Dismiss notification"]',
      ))
        button.click();
    });
    await page.waitForFunction(() => !document.querySelector('.astryx-toast'));
  });

  await step('the Epics tab lists Open and Closed sections, Closed collapsible, and keys move through both', async () => {
    const created = await fetch(`${url}/api/epics`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ title: 'Search' }),
    });
    assert.equal(created.status, 200, await created.text());
    await go(page, '/agents/epics');
    const open = page.locator('[data-epic-list="open"]');
    const closed = page.locator('[data-epic-list="closed"]');
    const section = page.locator('[data-epic-section="closed"]');
    const toggle = section.locator('button[aria-expanded]');
    // The first open epic shows until one is selected.
    await page.locator('[data-epic-page="2"]').waitFor();
    // Closed starts expanded.
    await open.locator('[data-epic-row="2"]').waitFor();
    await closed.locator('[data-epic-row="1"]').waitFor();
    assert.equal(await open.locator('[data-epic-row="1"]').count(), 0);
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true');
    // Collapsed, it keeps its count, and the choice outlives a reload.
    await toggle.click();
    await page.locator('[data-epic-row="1"]').waitFor({ state: 'hidden' });
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert.equal(await section.locator('[data-epic-section-count]').textContent(), '1');
    await page.reload();
    await page.locator('[data-epic-page="2"]').waitFor();
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert.equal(await page.locator('[data-epic-row="1"]').isVisible(), false);
    // The choice is this tab's: another keeps its own, across reloads.
    const other = await context.newPage();
    await other.goto(`${url}/agents/epics`);
    const otherToggle = other.locator('[data-epic-section="closed"] button[aria-expanded]');
    await other.locator('[data-epic-list="closed"] [data-epic-row="1"]').waitFor();
    assert.equal(await otherToggle.getAttribute('aria-expanded'), 'true');
    await other.reload();
    await other.locator('[data-epic-list="closed"] [data-epic-row="1"]').waitFor();
    assert.equal(await otherToggle.getAttribute('aria-expanded'), 'true');
    await other.close();
    // A filter expands it.
    const filter = page.getByRole('searchbox', { name: 'Filter epics' });
    await filter.fill('stor');
    await closed.locator('[data-epic-row="1"]').waitFor();
    assert.equal(await toggle.isDisabled(), true);
    await filter.fill('');
    await page.locator('[data-epic-row="1"]').waitFor({ state: 'hidden' });
    // So does a selected closed epic, which stays selected and listed.
    await go(page, '/agents/epics/1');
    await page1.waitFor();
    await closed.locator('[data-epic-row="1"]').waitFor();
    assert.equal(await toggle.isDisabled(), true);
    await toggle.click({ force: true });
    await settled(page);
    assert.match(page.url(), /\/agents\/epics\/1$/);
    await page1.waitFor();
    assert.equal(await closed.locator('[data-epic-row="1"]').isVisible(), true);
    // Selecting an open epic collapses it again, and keys skip its epics.
    await open.locator('[data-epic-row="2"]').getByText('Search').click();
    await page.waitForURL(/\/agents\/epics\/2$/);
    await page.locator('[data-epic-row="1"]').waitFor({ state: 'hidden' });
    await page.keyboard.press('ArrowDown');
    await settled(page);
    assert.match(page.url(), /\/agents\/epics\/2$/);
    await page.locator('[data-epic-page="2"]').waitFor();
    // Expanded again, keys walk open epics, then closed ones.
    await toggle.click();
    await closed.locator('[data-epic-row="1"]').waitFor();
    await page.keyboard.press('ArrowDown');
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    await page.keyboard.press('k');
    await page.waitForURL(/\/agents\/epics\/2$/);
    await page.locator('[data-epic-page="2"]').waitFor();
    await page.keyboard.press('ArrowDown');
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    // The filter matches titles and numbers.
    await filter.fill('E2');
    await page.locator('[data-epic-row="1"]').waitFor({ state: 'detached' });
    await open.locator('[data-epic-row="2"]').waitFor();
    assert.equal(await section.count(), 0);
    await filter.fill('stor');
    await closed.locator('[data-epic-row="1"]').waitFor();
    await page.locator('[data-epic-row="2"]').waitFor({ state: 'detached' });
    await filter.fill('');
  });

  await step('keys run the Epics list and the selected epic, as its buttons do', async () => {
    const created = await fetch(`${url}/api/epics`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ title: 'Keys' }),
    });
    assert.equal(created.status, 200, await created.text());
    const draft = async (title: string) => {
      const response = await fetch(`${url}/api/tasks`, {
        method: 'POST',
        headers: { ...headers, 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title,
          body: '',
          repo,
          implementer: { cli: 'claude', model: null, effort: null },
          draft: true,
          epic: 3,
        }),
      });
      assert(response.ok, await response.text());
    };
    await draft('Key one');
    await draft('Key two');
    await go(page, '/agents/epics/2');
    await page.locator('[data-epic-page="2"]').waitFor();
    await page.locator('[data-agents-view]').focus();
    const press = async (key: string) => {
      await page.keyboard.press(key);
      await settled(page);
    };
    const page3 = page.locator('[data-epic-page="3"]');
    const hints = page.locator('[data-agents-view] [data-agents-hints]');
    const hinted = () =>
      hints.locator('button').evaluateAll((keys) => keys.map((key) => key.getAttribute('aria-label')));
    const focused = (selector: string) =>
      page.evaluate((selector) => !!document.activeElement?.matches(selector), selector);
    const epic3 = async () => (await store<EpicView[]>(page, 'epics')).find((e) => e.id === 3);
    const epic3Tasks = async () => (await store<TaskView[]>(page, 'tasks')).filter((t) => t.epic === 3);
    // Not keyed until their tasks: the epic page's sections, docs, history, and its rows' buttons.
    const notYet = {
      exempt: [
        '[data-epic-page] [role="tab"]',
        '[data-epic-page] [role="tabpanel"] button',
        '[data-epic-compaction-link]',
      ],
    };
    const confirm = page.getByRole('alertdialog');

    // Up selects the newest open epic, with focus on its row.
    await press('k');
    await page.waitForURL(/\/agents\/epics\/3$/);
    await page3.waitFor();
    assert(await focused('[data-epic-row="3"] button'), 'focus follows the selection');
    // Drafts: start all and cancel all, not delete.
    let keys = await hinted();
    for (const key of [
      'up: select epic',
      'enter: open',
      'n: new epic',
      '/: filter',
      'v: hide closed',
      's: start all',
      'c: cancel all',
      'x: close',
    ])
      assert(keys.includes(key), `${key} in ${keys}`);
    assert(!keys.some((key) => key?.startsWith('d:')), `no delete with drafts: ${keys}`);
    assert.deepEqual((await expectActionKeys(page, notYet)).sort(), [
      'epic-cancel-all',
      'epic-close',
      'epic-open',
      'epic-start-all',
      'epic-start-planner',
      'epics-toggle-closed',
    ]);

    // Tab goes from the list to the detail, Shift+Tab back to the row.
    await press('Tab');
    assert(await focused('[data-agent-section="detail"]:focus-visible'), 'Tab focuses the detail, visibly');
    assert((await hinted()).includes('tab: next control'));
    await press('Shift+Tab');
    assert(await focused('[data-epic-row="3"] button'), 'Shift+Tab goes back to the row');
    assert((await hinted()).includes('tab: next section'));
    // Tapping the Tab hint does the same, from the section that has focus, and then moves between the detail's controls.
    await hints.getByRole('button', { name: 'tab: next section' }).click();
    await settled(page);
    assert(await focused('[data-agent-section="detail"]'), 'the hint moves to the detail');
    assert.match(page.url(), /\/agents\/epics\/3$/);
    await hints.getByRole('button', { name: 'tab: next control' }).click();
    await settled(page);
    assert(await focused('[data-agent-section="detail"] button'), 'the hint moves to the detail’s first control');
    await press('Shift+Tab');
    assert(await focused('[data-epic-row="3"] button'), 'Shift+Tab from the first control goes to the row');

    // s starts every draft.
    await press('s');
    await poll(async () => (await epic3Tasks()).every((t) => t.phase !== 'draft'), {
      timeout: 30_000,
      message: 'start all',
    });
    // c asks first; n and Escape refuse, as does Enter, on the safe choice.
    for (const refuse of ['n', 'Escape', 'Enter']) {
      await press('c');
      await confirm.getByText("Cancel E3's tasks?").waitFor();
      // Its explanation is its description.
      assert.match(
        await confirm.evaluate((dialog) => {
          const id = dialog.getAttribute('aria-describedby');
          return (id && document.getElementById(id)?.textContent) ?? '';
        }),
        /^Cancels its 2 unfinished tasks/,
      );
      await press(refuse);
      await confirm.waitFor({ state: 'hidden' });
      assert(await focused('[data-epic-row="3"] button'), `${refuse} gives focus back to the row`);
    }
    assert(
      (await epic3Tasks()).every((t) => t.phase !== 'canceled'),
      'nothing canceled',
    );
    await press('c');
    await confirm.waitFor();
    await press('y');
    await poll(async () => (await epic3Tasks()).every((t) => t.phase === 'canceled'), {
      timeout: 30_000,
      message: 'cancel all',
    });
    await settled(page);
    keys = await hinted();
    assert(keys.includes('d: delete') && !keys.includes('s: start all') && !keys.includes('c: cancel all'), `${keys}`);

    // p asks for the planner's repository, and Escape leaves the field for the detail.
    await press('p');
    assert(await focused('[data-epic-planner] input'), 'p focuses the repository');
    await page.keyboard.type(repo);
    await press('Escape');
    assert(await focused('[data-agent-section="detail"]'));
    assert((await hinted()).includes('p: start planner'));

    // x closes (after asking) and reopens. Refused, focus goes back to the detail it came from.
    await press('x');
    await confirm.getByText('Close E3?').waitFor();
    await press('Escape');
    await confirm.waitFor({ state: 'hidden' });
    assert(await focused('[data-agent-section="detail"]'), 'Escape gives focus back to the detail');
    await press('x');
    await confirm.getByText('Close E3?').waitFor();
    await press('y');
    await poll(async () => (await epic3())?.state === 'closed', { message: 'never closed' });
    await settled(page);
    assert((await hinted()).includes('x: reopen'));
    await expectActionKeys(page, notYet);
    await press('x');
    await poll(async () => (await epic3())?.state === 'open', { message: 'never reopened' });
    await settled(page);

    // v shows and hides closed epics.
    const toggle = page.locator('[data-epic-section="closed"] button[aria-expanded]');
    await press('v');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert((await hinted()).includes('v: show closed'));
    await press('v');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true');

    // / filters; Down goes into the results with the query kept, and Enter opens the match.
    const search = page.getByRole('searchbox', { name: 'Filter epics' });
    await press('/');
    assert(await focused('[data-agent-filter] input'));
    await page.keyboard.type('E2');
    await settled(page);
    await page.locator('[data-epic-row="3"]').waitFor({ state: 'detached' });
    assert((await hinted()).includes('down: results'));
    await expectActionKeys(page, notYet);
    await press('ArrowDown');
    await page.waitForURL(/\/agents\/epics\/2$/);
    assert(await focused('[data-epic-row="2"] button'), 'Down goes to the match');
    assert.equal(await search.inputValue(), 'E2');
    await press('Enter');
    assert(await focused('[data-agent-section="detail"]'), 'Enter opens the match');
    assert.equal(await search.inputValue(), 'E2');
    // Tab, too, goes from the filter to the results; Escape clears it from there.
    await press('/');
    await press('Tab');
    assert(await focused('[data-epic-row="2"] button'), 'Tab goes to the match');
    assert((await hinted()).includes('esc: clear filter'));
    await press('Escape');
    await page.locator('[data-epic-row="3"]').waitFor();
    // In the filter, Escape clears it, then goes to the list.
    await press('/');
    await page.keyboard.type('Keys');
    await press('Escape');
    assert.equal(await search.inputValue(), '');
    await press('Escape');
    assert(await focused('[data-epic-row="2"] button'), 'Escape goes from the empty filter to the list');

    // Enter opens the selected epic: its detail takes the keys.
    await press('Enter');
    assert(await focused('[data-agent-section="detail"]'));
    await press('Shift+Tab');
    assert(await focused('[data-epic-row="2"] button'));
    // Shift+Tab from the list, and Tab from the view, move between pages.
    await press('Shift+Tab');
    await page.waitForURL(/\/agents\/needs-you$/);
    await press('Tab');
    await page.waitForURL(/\/agents\/epics\/2$/);

    // n opens the New dialog on an epic.
    await press('n');
    const form = page.getByRole('dialog', { name: 'New epic' });
    await form.waitFor();
    await press('Escape');
    await form.waitFor({ state: 'hidden' });

    // d deletes after asking; selection and focus go to the neighbor.
    await press('k');
    await page.waitForURL(/\/agents\/epics\/3$/);
    await press('d');
    await confirm.getByText('Delete E3?').waitFor();
    await press('y');
    await poll(async () => !(await epic3()), { message: 'never deleted' });
    await page.waitForURL(/\/agents\/epics\/2$/);
    await settled(page);
    await page.locator('[data-epic-page="2"]').waitFor();
    assert(await focused('[data-epic-row="2"] button'), 'focus goes to the neighbor');
    await expectActionKeys(page, notYet);

    // p starts the planner once it has a repository, and g goes to its pane.
    const planned = await fetch(`${url}/api/epics`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({ title: 'Planned' }),
    });
    assert.equal(planned.status, 200, await planned.text());
    const page4 = page.locator('[data-epic-page="4"]');
    await page.locator('[data-epic-row="4"]').waitFor();
    await press('k');
    await page.waitForURL(/\/agents\/epics\/4$/);
    await page4.waitFor();
    assert((await hinted()).includes("p: planner's repository"));
    await press('p');
    assert(await focused('[data-epic-planner] input'), 'p focuses the repository');
    await page.keyboard.type(repo);
    await press('Escape');
    assert((await hinted()).includes('p: start planner'));
    await press('p');
    await page4.locator('[data-epic-planner="running"]').waitFor({ timeout: 60_000 });
    await settled(page);
    assert((await hinted()).includes("g: planner's pane"));
    assert((await expectActionKeys(page, notYet)).includes('epic-planner-pane'));
    const plannerPane = await page4.locator('[data-epic-planner-pane]').getAttribute('data-epic-planner-pane');
    await press('g');
    await page.waitForURL(/\/s\//);
    await waitForAsync(
      page,
      async (pane) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const state = useStore.getState();
        return state.allSessions.some((s: SessionSnapshot) => state.getActivePaneId(s.id) === pane);
      },
      plannerPane,
    );
  });

  await step('an epic route naming no epic says so', async () => {
    await go(page, '/agents/epics/99');
    await page.locator('[data-epic-missing]').getByText('No epic E99').waitFor();
    assert.equal(await page.locator('[data-epic-page]').count(), 0);
    await page.locator('[data-epic-missing]').getByRole('button', { name: 'All epics' }).click();
    await page.waitForURL(/\/agents\/epics$/);
  });

  await step('a listed doc opens at its exact path', async () => {
    const epic2 = async () => (await store<EpicView[]>(page, 'epics')).find((e) => e.id === 2)!;
    const folder = (await epic2()).dir!;
    writeFileSync(path.join(folder, ' leading-space.md'), '# Leading\n');
    writeFileSync(path.join(folder, 'leading-space.md'), '# Decoy\n');
    // Listed once the folder is quiet and committed.
    await poll(async () => (await epic2()).docs.some((d) => d.path === ' leading-space.md'), {
      timeout: 30_000,
      message: 'the doc was never listed',
    });
    await go(page, '/agents/epics/2');
    const page2 = page.locator('[data-epic-page="2"]');
    await page2.getByRole('tab', { name: /Docs/ }).click();
    await page2.locator('[data-epic-doc=" leading-space.md"]').click();
    await page2.locator('[data-page-editor] .cm-content[data-native-editor]').getByText('# Leading').waitFor();
    await waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore
        .getState()
        .allSessions.some((s: SessionSnapshot) =>
          s.windows.some((w) => w.panes.some((p) => p.editor.active?.endsWith('/ leading-space.md'))),
        );
    });
  });

  assert.deepEqual(errors, []);
  console.log('PASS epics');
} finally {
  await browser.close();
}
