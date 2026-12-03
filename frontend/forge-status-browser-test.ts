/** Run with `bun browser-test-stack.ts forge-status-browser-test.ts`. */
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
const glabDir = process.env.BTMUX_TEST_GLAB;
const gtDir = process.env.BTMUX_TEST_GT;
const configHome = process.env.BTMUX_TEST_CONFIG_HOME;
assert(token && glabDir && gtDir && configHome, 'run through browser-test-stack.ts');
mkdirSync(glabDir, { recursive: true });
mkdirSync(gtDir, { recursive: true });

/** A repo on `branch`, pushed to `remote`. */
function repo(name: string, remote: string, branch: string) {
  const dir = path.join(realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-forge-'))), name);
  const git = (...args: string[]) =>
    execFileSync('git', ['-c', 'user.name=btmux', '-c', 'user.email=btmux@example.invalid', ...args], {
      cwd: dir,
      env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
    });
  execFileSync('git', ['init', `--initial-branch=${branch}`, dir]);
  git('commit', '--allow-empty', '-m', 'Initial');
  git('remote', 'add', 'origin', remote);
  git('config', `branch.${branch}.remote`, 'origin');
  git('config', `branch.${branch}.merge`, `refs/heads/${branch}`);
  // As a push leaves it.
  git('update-ref', `refs/remotes/origin/${branch}`, 'HEAD');
  return { dir, head: git('rev-parse', 'HEAD').toString().trim() };
}

const gitlab = repo('proj', 'git@gitlab.com:btmux-test/group/proj.git', 'feat');
const gitea = repo('tool', 'https://gitea.com/btmux-test/tool.git', 'fix');

const pipeline = (status: string, sha: string) => ({
  status,
  sha,
  jobs: { count: 3 },
  failedJobs: {
    nodes:
      status === 'FAILED' ? [{ name: 'test', allowFailure: false, webPath: '/btmux-test/group/proj/-/jobs/2' }] : [],
  },
  pendingJobs: status === 'RUNNING' ? { count: 1, nodes: [{ name: 'e2e' }] } : { count: 0, nodes: [] },
});
const gitlabReply = (status: string) =>
  writeFileSync(
    path.join(glabDir, 'reply.json'),
    JSON.stringify({
      data: {
        project: {
          webUrl: 'https://gitlab.com/btmux-test/group/proj',
          b0: {
            nodes: [
              {
                iid: '12',
                title: 'Add the thing',
                webUrl: 'https://gitlab.com/btmux-test/group/proj/-/merge_requests/12',
                state: 'opened',
                draft: false,
                approvalsLeft: 1,
                approvedBy: { nodes: [] },
                detailedMergeStatus: 'NOT_APPROVED',
                conflicts: false,
                diffHeadSha: gitlab.head,
                targetBranch: 'main',
                autoMergeEnabled: false,
                sourceProject: { fullPath: 'btmux-test/group/proj' },
                headPipeline: pipeline(status, 'synthetic-merge-commit'),
              },
            ],
          },
          c0: { nodes: [] },
        },
      },
    }),
  );
gitlabReply('RUNNING');

// As Gitea's API returns them, trimmed.
writeFileSync(
  path.join(gtDir, 'pulls.json'),
  JSON.stringify([
    {
      number: 4,
      title: 'Fix it',
      state: 'open',
      merged: false,
      draft: false,
      mergeable: true,
      html_url: 'https://gitea.com/btmux-test/tool/pulls/4',
      head: { ref: 'fix', sha: gitea.head, repo: { full_name: 'btmux-test/tool' } },
      base: { ref: 'main' },
    },
  ]),
);
writeFileSync(
  path.join(gtDir, 'status.json'),
  JSON.stringify([
    { state: 'success', total_count: 1, statuses: [{ context: 'CI / lint', status: 'success', target_url: '' }] },
    {
      state: 'failure',
      total_count: 1,
      statuses: [{ context: 'CI / test', status: 'failure', target_url: '/btmux-test/tool/actions/runs/1/jobs/1' }],
    },
  ]),
);

const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const health = await fetch(`${url}/api/health`, { headers });
assert(health.ok);
const { groups } = (await health.json()) as import('./src/generated/protocol').HealthReport;
const checks = groups.flatMap((group) => group.checks);
for (const name of ['GitLab CLI', 'Gitea CLI']) {
  const check = checks.find((check) => check.name === name);
  assert.equal(check?.status, 'ok', name);
  assert.equal(check.value, '0.0.0');
}
const stamp = Date.now();
for (const [name, cwd] of [
  [`gitlab-${stamp}`, gitlab.dir],
  [`gitea-${stamp}`, gitea.dir],
]) {
  const created = await fetch(`${url}/api/sessions`, { method: 'POST', headers, body: JSON.stringify({ name, cwd }) });
  assert(created.ok);
}

const browser = await chromium.launch({ headless: true, channel: process.env.BTMUX_TEST_BROWSER });
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/${encodeURIComponent(`gitlab-${stamp}`)}`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return !!useStore.getState().config;
  });

  const mr = page.locator('.astryx-token', { hasText: '!12' });
  await mr.waitFor({ timeout: 20_000 });
  assert.equal(await mr.getAttribute('data-color'), 'yellow');
  assert.equal(await mr.getAttribute('aria-description'), 'Open, 1 of 3 jobs pending');
  assert.equal(await mr.getAttribute('href'), 'https://gitlab.com/btmux-test/group/proj/-/merge_requests/12');
  assert.equal(await mr.getByRole('img', { name: 'GitLab' }).count(), 1);
  const log = readFileSync(path.join(glabDir, 'log'), 'utf8');
  assert.match(log, /^api graphql --hostname gitlab\.com /m);
  assert.match(log, / -f path=btmux-test\/group\/proj( |$)/m);
  assert.match(log, / -F b0=\["feat"\]/);
  console.log('PASS a GitLab branch shows its merge request and pipeline');

  // Pending jobs poll sooner.
  gitlabReply('FAILED');
  const failed = page.locator('.astryx-token[data-color="red"]', { hasText: '!12' });
  await failed.waitFor({ timeout: 25_000 });
  await failed.hover();
  await page.getByText('Failed: test', { exact: true }).waitFor();
  await page.getByText('!12 Add the thing', { exact: true }).waitFor();
  await page.getByText('Open · review required', { exact: true }).waitFor();
  console.log('PASS failed jobs and required approvals show in the tooltip');

  await page.goto(`${url}/s/${encodeURIComponent(`gitea-${stamp}`)}`);
  const pr = page.locator('.astryx-token', { hasText: '#4 · approved' });
  await pr.waitFor({ timeout: 20_000 });
  assert.equal(await pr.getAttribute('data-color'), 'red');
  assert.equal(await pr.getAttribute('aria-description'), 'Open, 1 of 2 checks failed');
  assert.equal(await pr.getAttribute('href'), 'https://gitea.com/btmux-test/tool/pulls/4');
  assert.equal(await pr.getByRole('img', { name: 'Gitea' }).count(), 1);
  const gtLog = readFileSync(path.join(gtDir, 'log'), 'utf8');
  assert.match(gtLog, /^api --host https:\/\/gitea\.com -X GET --no-input repos\/btmux-test\/tool\/pulls\?/m);
  assert.match(gtLog, new RegExp(`repos/btmux-test/tool/commits/${gitea.head}/status$`, 'm'));
  await page.screenshot({ path: path.join(tmpdir(), 'btmux-forge-status.png') });
  console.log('PASS a Gitea branch shows its pull request, review, and checks from both pages');

  mkdirSync(path.join(configHome, 'btmux'), { recursive: true });
  writeFileSync(path.join(configHome, 'btmux', 'config.toml'), '[gitea]\nenabled = false\n');
  await page.locator('.astryx-token', { hasText: '#4' }).waitFor({ state: 'detached', timeout: 15_000 });
  console.log('PASS [gitea] enabled = false hides it');

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
