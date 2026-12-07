/** Run with `bun browser-test-stack.ts task-dots-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, devices, type Page } from 'playwright';
import { waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const backend = process.env.BTMUX_TEST_BACKEND_URL;
const token = process.env.BTMUX_AUTH_TOKEN;
const agents = process.env.BTMUX_TEST_AGENTS;
assert(token, 'BTMUX_AUTH_TOKEN is required');
assert(backend && agents, 'run through browser-test-stack.ts');

const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-task-dots-')));
const repo = path.join(parent, 'dots-repo');
mkdirSync(repo);
mkdirSync(agents, { recursive: true });
const git = (...args: string[]) =>
  execFileSync('git', ['-C', repo, ...args], {
    encoding: 'utf8',
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  });
git('init', '-q', '-b', 'main');
git('config', 'user.name', 'Test');
git('config', 'user.email', 'test@example.com');
writeFileSync(path.join(repo, 'README.md'), '# Dots\n');
git('add', '.');
git('commit', '-qm', 'Initial');
// The planner works until this goes, and the reviewer then asks the user.
writeFileSync(path.join(agents, 'hold-plan'), '');
writeFileSync(path.join(agents, 'ask'), '');

const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const api = async (route: string, body: unknown) => {
  const response = await fetch(`${backend}${route}`, { method: 'POST', headers, body: JSON.stringify(body) });
  const text = await response.text();
  assert(response.ok, `${route}: ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
};
const claude = { cli: 'claude', model: null, effort: null };
const createTask = (title: string, options: { plan?: boolean; dependencies?: number[] } = {}) =>
  api('/api/tasks', {
    title,
    body: 'Dots.',
    repo,
    plan: options.plan ? { planner: claude, review: null } : null,
    implementer: claude,
    // The fake agent's holds and questions are a terminal agent's.
    interface: 'tui',
    stages: [{ reviewer: { cli: 'codex', model: null, effort: null }, fixer: 'implementer' }],
    dependencies: (options.dependencies ?? []).map((task) => ({ task, on_cancel: 'cancel' })),
  }) as Promise<{ id: number }>;

type Dot = {
  id: number;
  stage: string;
  moving: boolean;
  blocked: boolean;
  color: string;
  ring: string;
  animations: string[];
};
const dots = (page: Page) =>
  page.locator('[data-task-dots]').evaluateAll((grids) =>
    grids.flatMap((grid) =>
      [...grid.querySelectorAll<HTMLElement>('[data-task-dot]')].map((dot) => ({
        id: Number(dot.dataset.taskDot),
        stage: dot.dataset.taskStage!,
        moving: dot.dataset.taskMoving != null,
        blocked: dot.dataset.taskBlocked != null,
        color: getComputedStyle(dot).backgroundColor,
        ring: getComputedStyle(dot).boxShadow,
        animations: dot.getAnimations().map((a) => (a as CSSAnimation).animationName),
      })),
    ),
  ) as Promise<Dot[]>;
/** The color each stage's dot should be, resolved like a dot's. */
const stageColors = (page: Page) =>
  page.evaluate(() => {
    const probe = document.createElement('span');
    document.body.append(probe);
    const colors = Object.fromEntries(
      ['purple', 'blue', 'orange', 'teal'].map((hue) => {
        probe.style.background = `var(--color-icon-${hue})`;
        return [hue, getComputedStyle(probe).backgroundColor];
      }),
    );
    probe.remove();
    return colors;
  });
const agentsLabel = (page: Page) => page.locator('a[href^="/agents"]').first().getAttribute('aria-label');

const browser = await chromium.launch({ headless: true, channel: process.env.BTMUX_TEST_BROWSER });
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().allSessions.length > 0;
  });
  assert.equal(await page.locator('[data-task-dot]').count(), 0, 'no tasks, no dots');

  // A planning task, then 16 blocked on it: 4 that plan first, 12 that implement first.
  const first = await createTask('Lead', { plan: true });
  const blocked: number[] = [];
  for (let i = 0; i < 16; i++)
    blocked.push((await createTask(`Follow ${i}`, { plan: i % 4 === 3, dependencies: [first.id] })).id);
  // A draft gets no dot.
  await api('/api/tasks', { title: 'Draft', body: '', repo, implementer: claude, draft: true });

  const colors = await stageColors(page);
  const planners = [first.id, ...blocked.filter((_, i) => i % 4 === 3)];
  await waitForAsync(
    page,
    () => document.querySelector('[data-task-dot][data-task-moving]') != null,
    undefined,
    60_000,
  );
  let shown = await dots(page);
  // The running task, then the blocked ones in pipeline order, capped at 16:
  // the planners, then the first implementers by number.
  assert.deepEqual(
    shown.map((dot) => dot.id),
    [...planners, ...blocked.filter((_, i) => i % 4 !== 3)].slice(0, 16),
  );
  for (const dot of shown) {
    const color = dot.stage === 'plan' ? colors.purple : colors.blue;
    assert.equal(dot.stage, planners.includes(dot.id) ? 'plan' : 'implement', `#${dot.id}'s stage`);
    assert.equal(dot.blocked, dot.id !== first.id, `#${dot.id} blocked`);
    if (dot.blocked) {
      // A hollow ring in the color of the stage it starts in.
      assert.equal(dot.color, 'rgba(0, 0, 0, 0)', `#${dot.id} is hollow`);
      assert(dot.ring.startsWith(color) && dot.ring.endsWith('0px 0px 0px 1px inset'), `#${dot.id}'s ring`);
    } else {
      assert.equal(dot.color, color, `#${dot.id}'s color`);
      assert.equal(dot.ring, 'none', `#${dot.id} has no ring`);
    }
    // The working planner pulses; blocked tasks are steady.
    assert.equal(dot.moving, dot.id === first.id, `#${dot.id} moving`);
    assert.equal(dot.animations.includes('btm-agent-breathe'), dot.id === first.id, `#${dot.id} pulsing`);
  }
  // At 4px, a blocked dot's ring still shows against the nav.
  await page.evaluate(
    (id) =>
      Promise.all(
        document
          .querySelector(`[data-task-dot="${id}"]`)!
          .getAnimations()
          .map((a) => a.finished),
      ),
    blocked[0],
  );
  const ringContrast = await page.evaluate(async (png) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
    const canvas = new OffscreenCanvas(image.width, image.height);
    const context = canvas.getContext('2d')!;
    context.drawImage(image, 0, 0);
    const { data } = context.getImageData(0, 0, image.width, image.height);
    // The corner is the nav behind it; the ring is the pixel furthest from it.
    let most = 0;
    for (let i = 0; i < data.length; i += 4)
      most = Math.max(most, Math.abs(data[i] - data[0]) + Math.abs(data[i + 1] - data[1]) + Math.abs(data[i + 2] - data[2]));
    return most;
  }, (await page.locator(`[data-task-dot="${blocked[0]}"]`).screenshot()).toString('base64'));
  assert(ringContrast > 60, `a blocked dot's ring barely shows (${ringContrast})`);
  // With reduced motion, the working planner's dot holds still.
  await page.emulateMedia({ reducedMotion: 'reduce' });
  for (const d of await dots(page)) assert.deepEqual(d.animations, [], `#${d.id} animates with reduced motion`);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  // Rows of four, below the rail's icon.
  // Layout sizes: the entrance scales dots.
  const [grid, dot] = await page.evaluate(() =>
    ['[data-task-dots]', '[data-task-dot]'].map((selector) => {
      const element = document.querySelector<HTMLElement>(selector)!;
      return { width: element.offsetWidth, height: element.offsetHeight };
    }),
  );
  assert.deepEqual(dot, { width: 4, height: 4 }, 'dots are 4px');
  assert(grid.height > dot.height * 3.5 && grid.width < dot.width * 6, 'a 4×4 grid');
  assert.equal(await agentsLabel(page), 'Agents, 17 tasks: 1 planning, 16 blocked');

  // With one blocked task fewer, all 16 show.
  await api(`/api/tasks/${blocked[0]}/action`, { type: 'cancel' });
  await waitForAsync(page, (id) => !document.querySelector(`[data-task-dot="${id}"]`), blocked[0]);

  // The planner reports; the reviewer then asks the user: orange, steady, and it needs you.
  rmSync(path.join(agents, 'hold-plan'));
  await waitForAsync(
    page,
    (id) => document.querySelector(`[data-task-dot="${id}"]`)?.getAttribute('data-task-stage') === 'review',
    first.id,
    60_000,
  );
  await waitForAsync(
    page,
    (id) => !document.querySelector(`[data-task-dot="${id}"]`)?.hasAttribute('data-task-moving'),
    first.id,
    60_000,
  );
  shown = await dots(page);
  const lead = shown.find((d) => d.id === first.id)!;
  assert.equal(lead.color, colors.orange);
  assert(!lead.animations.includes('btm-agent-breathe'), 'a task waiting on the user is steady');
  // Running, it still comes before the blocked tasks.
  assert.equal(shown.length, 16);
  assert.equal(shown[0].id, first.id);
  await waitForAsync(page, () => document.querySelector('[data-needs-you]') != null);
  // The rail's badge isn't squeezed to its icon's width.
  assert.equal(await page.locator('[data-needs-you]').innerText(), '1');
  assert((await page.locator('[data-needs-you] > *').boundingBox())!.width > 0, 'the badge shows its count');
  assert.equal(
    await agentsLabel(page),
    'Agents, 16 tasks: 1 in review, 15 blocked; 1 needs you',
  );
  // The rail's badge stays within the item, clear of Panes above.
  const badge = (await page.locator('[data-needs-you]').boundingBox())!;
  const agentsItem = (await page.locator('a[href^="/agents"]').first().boundingBox())!;
  assert(badge.y >= agentsItem.y - 0.5, `the badge pokes ${agentsItem.y - badge.y}px above the item`);

  // Expanded, the dots sit inline before the badge.
  await page.evaluate(() => localStorage.setItem('btmux-nav-collapsed', 'false'));
  await page.reload();
  await page.locator('[data-task-dots] + [data-needs-you]').waitFor();
  assert.equal((await dots(page)).length, 16);

  // A phone's drawer shows them inline too, within the item.
  const phoneContext = await browser.newContext({ ...devices['iPhone 15'], defaultBrowserType: undefined });
  await phoneContext.addCookies(await context.cookies());
  const phone = await phoneContext.newPage();
  await phone.goto(`${url}/s/0`);
  await waitForAsync(phone, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setMobileNavOpen(true);
    return document.querySelectorAll('[data-task-dot]').length === 16;
  });
  const item = await phone.locator('a[href^="/agents"]').first().boundingBox();
  const phoneGrid = await phone.locator('[data-task-dots]').boundingBox();
  assert(
    item && phoneGrid && phoneGrid.y >= item.y && phoneGrid.y + phoneGrid.height <= item.y + item.height,
    'the drawer item holds its dots',
  );
  await phoneContext.close();

  // Answered, the review's fix ends the steps: with no remote, it waits on the user to clean up, teal and steady.
  rmSync(path.join(agents, 'ask'));
  await waitForAsync(
    page,
    (id) => document.querySelector(`[data-task-dot="${id}"]`)?.getAttribute('data-task-stage') === 'merge',
    first.id,
    60_000,
  );
  const ready = (await dots(page)).find((d) => d.id === first.id)!;
  assert.equal(ready.color, colors.teal);
  assert(!ready.moving && !ready.animations.includes('btm-agent-breathe'), 'a task past its steps is steady');
  await page.locator('[data-needs-you]').waitFor({ state: 'detached' });
  assert.equal(await agentsLabel(page), 'Agents, 16 tasks: 1 at the pull request, 15 blocked');

  // No pulse without animations.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const config = useStore.getState().config;
    useStore.setState({ config: { ...config, animations: false } });
  });
  for (const d of await dots(page)) assert.deepEqual(d.animations, [], `#${d.id} still animates`);

  // Canceling the lead cancels those blocked on it: no dots.
  await api(`/api/tasks/${first.id}/action`, { type: 'cancel' });
  await page.locator('[data-task-dot]').first().waitFor({ state: 'detached', timeout: 30_000 });
  assert.deepEqual(errors, []);
  console.log('Task dots browser test passed');
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
