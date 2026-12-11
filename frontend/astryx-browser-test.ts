/** Run with `just test-browser`, or against a running stack with OODI_TEST_URL and OODI_AUTH_TOKEN. */
import assert from 'node:assert/strict';
import { launchBrowser, poll, settled, waitForAsync } from './browser-test-utils';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createConnection, createServer, type AddressInfo, type Socket } from 'node:net';
import { createSocket } from 'node:dgram';
import { FALLBACK_DARK_THEME } from './src/state/startupTheme';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
// A throwaway repo with a staged change, independent of the user's Git config.
const repo = mkdtempSync(path.join(tmpdir(), 'oodi-git-'));
const git = (...args: string[]) =>
  execFileSync('git', ['-c', 'user.name=oodi', '-c', 'user.email=oodi@example.invalid', ...args], {
    cwd: repo,
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  });
git('init', '--initial-branch=main');
writeFileSync(path.join(repo, 'README'), 'one\n');
git('add', 'README');
git('commit', '-m', 'Initial');
writeFileSync(path.join(repo, 'README'), 'two\n');
git('add', 'README');
const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const response = await fetch(`${url}/api/sessions`, {
  method: 'POST',
  headers,
  body: JSON.stringify({ name: `astryx-${Date.now()}` }),
});
assert(response.ok);
const session = await response.json();
const snapshot = await (await fetch(`${url}/api/sessions/${session.id}`, { headers })).json();
const pane = snapshot.windows[0].panes[0].id;
const browser = await launchBrowser();
try {
  const startup = await browser.newContext();
  await startup.addInitScript(
    (theme) => {
      localStorage.setItem('oodi-appearance', 'dark');
      localStorage.setItem('oodi-theme-dark', JSON.stringify(theme));
    },
    {
      ...FALLBACK_DARK_THEME,
      background: '#273549',
    },
  );
  await startup.route('**/api/sessions', (route) => route.fulfill({ json: [] }));
  await startup.routeWebSocket(/\/ws\/control/, () => {});
  const loadingPage = await startup.newPage();
  await loadingPage.goto(url);
  await loadingPage.getByRole('progressbar', { name: 'Connecting to oodi' }).waitFor();
  assert.equal(
    await loadingPage.locator('.bg-body').evaluate((element) => getComputedStyle(element).backgroundColor),
    'rgb(39, 53, 73)',
  );
  assert.equal(await loadingPage.evaluate(() => getComputedStyle(document.body).backgroundColor), 'rgb(39, 53, 73)');
  await loadingPage.reload();
  await loadingPage.getByRole('progressbar', { name: 'Connecting to oodi' }).waitFor();
  assert.equal(
    await loadingPage.locator('.bg-body').evaluate((element) => getComputedStyle(element).backgroundColor),
    'rgb(39, 53, 73)',
  );
  await startup.close();
  console.log('PASS cached loading-screen palette before config arrives');

  const faviconContext = await browser.newContext({ colorScheme: 'light' });
  const faviconPage = await faviconContext.newPage();
  await faviconPage.goto(url);
  const icons = () =>
    faviconPage.evaluate(() =>
      [...document.querySelectorAll<HTMLLinkElement>('link[rel="icon"]')].map((link) => ({
        href: link.getAttribute('href'),
        sizes: link.getAttribute('sizes'),
        type: link.getAttribute('type'),
      })),
    );
  // Chrome keeps an SVG favicon's bitmap per URL, across visits: one per scheme.
  const svgLink = (href: string) =>
    faviconPage.locator(`link[type="image/svg+xml"][href="${href}"]`).waitFor({ state: 'attached' });
  await svgLink('/favicon.svg?light');
  // A sized .ico keeps Chrome from preferring it to the scheme-aware SVG.
  assert.deepEqual(await icons(), [
    { href: '/favicon.ico', sizes: '32x32', type: null },
    { href: '/favicon.svg?light', sizes: null, type: 'image/svg+xml' },
  ]);
  await faviconPage.emulateMedia({ colorScheme: 'dark' });
  await svgLink('/favicon.svg?dark');
  await faviconPage.emulateMedia({ colorScheme: 'light' });
  await svgLink('/favicon.svg?light');
  const svg = await faviconPage.request.get(`${url}/favicon.svg?light`);
  assert.equal(svg.headers()['content-type'], 'image/svg+xml');
  await faviconContext.close();
  console.log('PASS favicon prefers the SVG and follows the color scheme');

  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    permissions: ['clipboard-write'],
  });
  await context.addInitScript(() => {
    const Original = window.WebSocket;
    (window as any).processTestSockets = [];
    window.WebSocket = class extends Original {
      constructor(url: string | URL, protocols?: string | string[]) {
        super(url, protocols);
        if (this.url.endsWith('/ws/processes')) (window as any).processTestSockets.push(this);
      }
      send(data: string | ArrayBufferLike | Blob | ArrayBufferView) {
        if (this.url.includes('/ws/pane/') && typeof data !== 'string') {
          (window as any).paneTestInput = ((window as any).paneTestInput ?? '') + new TextDecoder().decode(data as any);
        }
        super.send(data);
      }
    };
  });
  const page = await context.newPage();
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error' && !message.text().includes('401')) errors.push(message.text());
  });
  await page.goto(url);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('#access-token'));
  await page.goto(`${url}/s/${encodeURIComponent(session.name)}`);
  await page.locator('.astryx-side-nav').waitFor();
  await waitForAsync(
    page,
    async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const term = useStore.getState().terminals.get(id);
      if (!term || !useStore.getState().config) return false;
      (window as any).astryxTestTerminal = term;
      return true;
    },
    pane,
  );
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // The nav mounts collapsed; its rail items still get tooltips.
  await page.getByRole('button', { name: 'Switch session', exact: true }).hover();
  await page.getByRole('tooltip').filter({ hasText: 'Switch session' }).waitFor();
  await page.mouse.move(0, 0);
  for (const [name, text] of [
    ['Memory', / used$/],
    ['Server home volume', / free of /],
  ] as const) {
    const meter = page.getByRole('meter', { name, exact: true });
    await meter.waitFor();
    const now = Number(await meter.getAttribute('aria-valuenow'));
    assert(now >= 0 && now <= 100, `${name} meter value ${now}`);
    assert.match((await meter.getAttribute('aria-valuetext')) ?? '', text);
  }
  console.log('PASS status bar memory and disk meters');
  for (const [target, tooltip] of [
    [page.getByRole('meter', { name: 'Memory', exact: true }), /^Memory: \d+%, .* used$/],
    [page.getByRole('meter', { name: 'Server home volume', exact: true }), /^Server home volume: \d+%, .* free of /],
    [page.getByRole('img', { name: /^CPU: \d+%/ }), /^CPU: \d+%/],
    [page.getByRole('img', { name: /^Network: / }), /^Network: ↓ .*\/s received, ↑ .*\/s sent$/],
  ] as const) {
    await target.hover();
    await page.getByRole('tooltip').filter({ hasText: tooltip }).waitFor();
  }
  await page.mouse.move(0, 0);

  // Stacks set OODI_NO_UPDATE_CHECK, so the server pushes `disabled`.
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().updateStatus?.state === 'disabled';
  });
  let apiUpdate: object = { state: 'disabled' };
  await page.route('**/api/update', (route) => route.fulfill({ json: apiUpdate }));
  const setUpdate = (status: object) =>
    page.evaluate(async (status) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setUpdateStatus(status);
    }, status);
  const about = page.getByRole('dialog');
  const closeAbout = async () => {
    await page.keyboard.press('Escape');
    await about.waitFor({ state: 'hidden' });
  };
  const dot = page.locator('[data-update-dot]');
  const versionIcon = about.locator('[data-update-state]');

  await page.getByRole('button', { name: 'About oodi', exact: true }).click();
  await about.getByText('Version', { exact: true }).waitFor();
  assert.equal(await dot.count(), 0, 'no dot while checks are off');
  assert.equal(await versionIcon.count(), 0, 'no version icon while checks are off');
  await closeAbout();

  const available = { state: 'available', latest: '99.0.0', url: 'https://example.invalid/' };
  const updateLabel = 'oodi 99.0.0 is available';
  apiUpdate = available;
  await setUpdate(available);
  await dot.waitFor();
  const aboutButton = page.getByRole('button', { name: `About oodi (${updateLabel})`, exact: true });
  await aboutButton.hover();
  await page
    .getByRole('tooltip')
    .filter({ hasText: `About oodi: ${updateLabel}` })
    .waitFor();
  await aboutButton.click();
  await about.locator('[data-update-state="available"]').waitFor();
  await about.getByText(updateLabel).waitFor();
  await closeAbout();

  const current = { state: 'current', latest: '0.0.1' };
  apiUpdate = current;
  await setUpdate(current);
  await dot.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: 'About oodi', exact: true }).click();
  await about.locator('[data-update-state="current"]').waitFor();
  await about.getByText('Up to date (latest release: 0.0.1)').waitFor();
  await closeAbout();
  await page.mouse.move(0, 0);
  await page.unroute('**/api/update');
  console.log('PASS status bar tooltips and update indicators');
  const theme = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const config = useStore.getState().config;
    const { getTerminalFontFamily } = await import('/src/state/configDefaults.ts' as string);
    const css = getComputedStyle(document.body);
    const mono = document.querySelector('.btm-mono');
    return {
      background: css.getPropertyValue('--color-background-body').trim(),
      palette: config.theme.background,
      font: css.fontFamily,
      monoFont: mono ? getComputedStyle(mono).fontFamily : '',
      terminalFont: getTerminalFontFamily(config),
    };
  });
  assert.equal(theme.background, theme.palette);
  assert(theme.font.includes('Geist Variable'));
  assert(theme.monoFont.includes(theme.terminalFont));

  const portListener = createServer();
  const udpSocket = createSocket('udp4');
  const portClients: Socket[] = [];
  await new Promise<void>((resolve) => portListener.listen(0, '127.0.0.1', resolve));
  await new Promise<void>((resolve) => udpSocket.bind(0, '127.0.0.1', resolve));
  try {
    const tcpPort = (portListener.address() as { port: number }).port;
    const udpPort = udpSocket.address().port;
    for (let i = 0; i < 2; i++) {
      await new Promise<void>((resolve) => {
        portClients.push(createConnection({ port: tcpPort, host: '127.0.0.1' }, resolve));
      });
    }
    await page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setFileBrowserOpen(true, null, pane, 'process');
    }, pane);
    const viewer = page.getByRole('dialog', { name: 'Processes', exact: true });
    await viewer.getByRole('list', { name: 'Processes', exact: true }).waitFor();
    await page.keyboard.press('p');
    await viewer.getByText('Ports', { exact: true }).waitFor();
    await waitForAsync(
      page,
      async ({ tcpPort, udpPort, pid }) => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        const ports = useProcessStore.getState().snapshot?.ports ?? [];
        return (
          ports.some((port) => port.pid === pid && port.local_port === tcpPort && port.protocol === 'TCP') &&
          ports.some((port) => port.pid === pid && port.local_port === udpPort && port.protocol === 'UDP')
        );
      },
      { tcpPort, udpPort, pid: process.pid },
    );
    await viewer.getByText('sort: listeners first', { exact: true }).waitFor();
    const assertListenersFirst = async () => {
      const states = await viewer.locator('tr[data-port-focused] > td:nth-child(4)').allTextContents();
      const firstOther = states.findIndex((state) => state !== 'LISTEN');
      assert(firstOther >= 0, 'UDP and connection-only groups remain visible');
      assert(states.slice(0, firstOther).length > 0, 'listeners are visible');
      assert(
        states.slice(firstOther).every((state) => state !== 'LISTEN'),
        'listeners precede other rows',
      );
    };
    await viewer.locator('tr[data-port-focused]').first().waitFor();
    await assertListenersFirst();
    // The filter also matches substrings of other processes' ports, PIDs, and commands.
    const ownPortRow = (port: number) =>
      viewer.locator('tr[data-port-focused]').filter({
        has: page.getByRole('button', { name: new RegExp(`connections for port ${port}, PID ${process.pid}$`) }),
      });
    await page.keyboard.press('/');
    await page.keyboard.type(String(tcpPort));
    const tcpRow = ownPortRow(tcpPort);
    await tcpRow.click();
    assert.equal(await tcpRow.count(), 1, 'listener and connections share one port/PID row');
    assert.equal(await tcpRow.locator('td').nth(3).innerText(), 'LISTEN');
    // Short columns fit their values; addresses and names truncate inside theirs.
    const clippedPorts = await viewer
      .locator('tr[data-port-focused] > td')
      .evaluateAll((cells) =>
        cells.filter((cell) => cell.scrollWidth > cell.clientWidth).map((cell) => cell.textContent),
      );
    assert.deepEqual(clippedPorts, []);
    const details = viewer.getByRole('table', { name: `Connections for port ${tcpPort}, PID ${process.pid}` });
    assert.equal(await details.count(), 0, 'connection details are collapsed initially');
    await viewer
      .getByRole('button', { name: `Show connections for port ${tcpPort}, PID ${process.pid}`, exact: true })
      .click();
    await details.waitFor();
    assert.equal(await details.getByRole('row').count(), 4, 'listener plus two accepted connections');
    assert.equal(
      await details
        .locator('td')
        .first()
        .evaluate((cell) => getComputedStyle(cell).whiteSpace),
      'normal',
      "an expanded row's sockets wrap",
    );
    assert.equal(await details.getByText('ESTABLISHED', { exact: true }).count(), 2);
    await page.keyboard.press('Escape');
    await page.keyboard.press('h');
    await details.waitFor({ state: 'detached' });
    await page.keyboard.press('Enter');
    await details.waitFor();
    await page.keyboard.press('h');
    await details.waitFor({ state: 'detached' });
    await page.keyboard.press('/');
    await page.keyboard.type(String(tcpPort));
    await page.keyboard.press('p');
    assert.equal(await viewer.getByText('Ports', { exact: true }).count(), 1, 'p is text while filtering');
    await page.keyboard.press('Escape');
    await page.keyboard.press('/');
    await page.keyboard.type(String(process.pid));
    await page.waitForFunction(() => document.querySelectorAll('tr[data-port-focused]').length >= 2);
    await page.keyboard.press('ArrowUp');
    const focusedKey = await page.evaluate(async () => {
      const { useProcessStore } = await import('/src/state/processStore.ts' as string);
      return useProcessStore.getState().focusedPort;
    });
    await page.keyboard.press('ArrowDown');
    const nextKey = await page.evaluate(async () => {
      const { useProcessStore } = await import('/src/state/processStore.ts' as string);
      return useProcessStore.getState().focusedPort;
    });
    assert.notEqual(nextKey, focusedKey, 'navigation distinguishes sockets owned by one process');
    await page.keyboard.press('Escape');
    await page.keyboard.press('s');
    await viewer.getByText('sort: port ▲', { exact: true }).waitFor();
    await page.keyboard.press('s');
    await viewer.getByText('sort: protocol ▲', { exact: true }).waitFor();
    // Leave the expand button, whose tooltip would cover the header.
    await page.mouse.move(0, 0);
    await viewer.getByRole('button', { name: 'Sort by port', exact: true }).click();
    await viewer.getByText('sort: port ▲', { exact: true }).waitFor();
    await viewer.getByRole('button', { name: 'Sort by listeners first', exact: true }).click();
    await viewer.getByText('sort: listeners first', { exact: true }).waitFor();
    await assertListenersFirst();
    // Not following, the selection stays at its place in the list, so a ports
    // sample would select whichever socket moved there.
    const following = (on: boolean) =>
      waitForAsync(
        page,
        async (on) => {
          const { useProcessStore } = await import('/src/state/processStore.ts' as string);
          return useProcessStore.getState().followFocus === on;
        },
        on,
      );
    await page.keyboard.press('F');
    await following(true);
    await page.keyboard.press('/');
    await page.keyboard.type(String(udpPort));
    await ownPortRow(udpPort).click();
    await page.keyboard.press('Escape');
    await page.keyboard.press('x');
    await viewer.getByText('Terminate', { exact: false }).waitFor();
    await page.keyboard.press('Escape');
    await page.keyboard.press('p');
    await viewer.getByRole('list', { name: 'Processes', exact: true }).waitFor();
    await page.keyboard.press('p');
    await viewer.locator('tr[data-port-focused]').first().waitFor();
    // A port list wider than its panel scrolls with the arrows; h and l still fold.
    await page.setViewportSize({ width: 800, height: 900 });
    const portList = viewer.locator('[data-port-list]');
    await waitForAsync(page, async () => {
      const list = document.querySelector<HTMLElement>('[data-port-list]');
      return !!list && list.scrollWidth > list.clientWidth;
    });
    const scrollLeft = () => portList.evaluate((list) => list.scrollLeft);
    const focusedExpanded = (expanded: boolean) =>
      viewer.locator(`tr[data-port-focused="true"][aria-expanded="${expanded}"]`).waitFor();
    await page.keyboard.press('ArrowRight');
    await waitForAsync(page, async () => document.querySelector('[data-port-list]')!.scrollLeft > 0);
    await focusedExpanded(false);
    await page.keyboard.press('l');
    await focusedExpanded(true);
    await page.keyboard.press('h');
    await focusedExpanded(false);
    for (let i = 0; i < 20 && (await scrollLeft()) > 0; i++) {
      const before = await scrollLeft();
      await page.keyboard.press('ArrowLeft');
      await page.waitForFunction((before) => document.querySelector('[data-port-list]')!.scrollLeft < before, before);
    }
    assert.equal(await scrollLeft(), 0, 'ArrowLeft scrolls back');
    await page.keyboard.press('F');
    await following(false);
    await page.setViewportSize({ width: 1440, height: 900 });

    const otherPage = await context.newPage();
    try {
      await otherPage.goto(`${url}/s/${encodeURIComponent(session.name)}`);
      await waitForAsync(
        otherPage,
        async (pane) => {
          const { useStore } = await import('/src/state/store.tsx' as string);
          return useStore.getState().terminals.has(pane);
        },
        pane,
      );
      await otherPage.evaluate(async (pane) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        useStore.getState().setFileBrowserOpen(true, null, pane, 'process');
      }, pane);
      const otherViewer = otherPage.getByRole('dialog', { name: 'Processes', exact: true });
      await otherViewer.getByRole('list', { name: 'Processes', exact: true }).waitFor();
      await page.evaluate(() => {
        const sockets = (window as any).processTestSockets;
        sockets.at(-1).close();
      });
      await waitForAsync(page, async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        const sockets = (window as any).processTestSockets;
        return sockets.length >= 2 && sockets.at(-1).readyState === 1 && useProcessStore.getState().snapshot?.ports;
      });
      await otherPage.keyboard.press('p');
      await otherViewer.locator('tr[data-port-focused]').first().waitFor();
      await otherPage.keyboard.press('p');
      await otherViewer.getByRole('list', { name: 'Processes', exact: true }).waitFor();
      const sample = await page.evaluate(async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        return useProcessStore.getState().snapshot;
      });
      await waitForAsync(
        page,
        async (previous) => {
          const { useProcessStore } = await import('/src/state/processStore.ts' as string);
          const current = useProcessStore.getState().snapshot;
          return current?.ports && JSON.stringify(current) !== JSON.stringify(previous);
        },
        sample,
      );
      console.log('PASS process socket reconnect resumes ports and viewers toggle independently');
    } finally {
      await otherPage.close();
    }
    await page.keyboard.press('q');
    await viewer.waitFor({ state: 'detached' });
    console.log('PASS grouped ports, connection expansion, process/port toggle, filtering, navigation and sorting');
  } finally {
    for (const client of portClients) client.destroy();
    portListener.close();
    udpSocket.close();
  }

  // A listener started in the pane appears under it in the usage half.
  const freePort = createServer();
  await new Promise<void>((resolve) => freePort.listen(0, '127.0.0.1', resolve));
  const usagePort = (freePort.address() as AddressInfo).port;
  await new Promise((resolve) => freePort.close(resolve));
  const paneInput = async (text: string) => {
    const sent = await fetch(`${url}/api/panes/${pane}/input`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ text }),
    });
    assert(sent.ok, `pane input: ${sent.status}`);
  };
  await paneInput(
    `${process.execPath} -e "require('net').createServer().listen(${usagePort},'127.0.0.1');setTimeout(process.exit,60000)" & USAGE_PID=$!\n`,
  );
  await page.evaluate(async (pane) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setFileBrowserOpen(true, null, pane, 'process');
  }, pane);
  {
    const viewer = page.getByRole('dialog', { name: 'Processes', exact: true });
    const usage = viewer.getByRole('treegrid', { name: 'Pane usage', exact: true });
    const portRow = usage.getByText(`TCP 127.0.0.1:${usagePort}`);
    // Sessions start folded.
    const unfoldSession = usage.getByRole('button', { name: `Unfold ${session.name}`, exact: true });
    await unfoldSession.waitFor();
    assert.equal(await usage.locator('[data-usage-kind="pane"]').count(), 0);
    await unfoldSession.click();
    await portRow.waitFor();
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'tab: panes', exact: true }).waitFor();
    const dialog = (await viewer.boundingBox())!;
    const divider = (await viewer.getByRole('separator', { name: 'Resize pane usage' }).boundingBox())!;
    const list = (await viewer.getByRole('list', { name: 'Processes', exact: true }).boundingBox())!;
    const tree = (await usage.boundingBox())!;
    assert(list.x < divider.x && divider.x + divider.width <= tree.x, 'the list is left of pane usage');
    const middle = dialog.x + dialog.width / 2;
    assert(Math.abs(divider.x - middle) < 16, `not split in half: ${divider.x} of ${dialog.width}`);
    await waitForAsync(
      page,
      async (pane) => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        const panes = useProcessStore.getState().processes.filter((process) => process.pane_id === pane);
        return panes.length >= 2 && panes.every((process) => process.disk_read >= 0 && process.disk_write >= 0);
      },
      pane,
    );
    const selectedKind = () => usage.locator('[aria-selected="true"]').getAttribute('data-usage-kind');
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'tab: processes', exact: true }).waitFor();
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'tab: panes', exact: true }).waitFor();
    // A click takes the keys; folding walks up from a leaf.
    await portRow.click();
    await viewer.getByRole('button', { name: 'tab: processes', exact: true }).waitFor();
    assert.equal(await selectedKind(), 'port');
    await page.keyboard.press('h');
    assert.equal(await selectedKind(), 'pane');
    await page.keyboard.press('h');
    await portRow.waitFor({ state: 'detached' });
    await usage
      .locator('[aria-selected="true"]')
      .getByRole('button', { name: /^Unfold / })
      .click();
    await portRow.waitFor();
    await page.keyboard.press('h');
    await portRow.waitFor({ state: 'detached' });
    await page.keyboard.press('h');
    assert.equal(await selectedKind(), 'window');
    const rowCount = () => usage.locator('[data-usage-kind]').count();
    const unfolded = await rowCount();
    await page.keyboard.press('Enter');
    await page.waitForFunction(
      (unfolded) => document.querySelectorAll('[data-usage-kind]').length < unfolded,
      unfolded,
    );
    await page.keyboard.press('h');
    assert.equal(await selectedKind(), 'session');
    await page.keyboard.press('j');
    await page.keyboard.press('l');
    await page.keyboard.press('j');
    assert.equal(await selectedKind(), 'pane');
    await page.keyboard.press('l');
    await portRow.waitFor();
    // Every column has room for its value.
    const clipped = await usage
      .locator('[data-usage-kind="session"] td')
      .evaluateAll((cells) =>
        cells.filter((cell) => cell.scrollWidth > cell.clientWidth).map((cell) => cell.textContent),
      );
    assert.deepEqual(clipped, []);
    // Snapshots leave the scroll position alone; moving focus reveals the row.
    const countReveals = () => page.evaluate(() => (window as unknown as { usageReveals: number }).usageReveals);
    await page.evaluate(() => {
      const state = window as unknown as { usageReveals: number };
      state.usageReveals = 0;
      const scrollIntoView = Element.prototype.scrollIntoView;
      Element.prototype.scrollIntoView = function (options) {
        if (this.hasAttribute('data-usage-kind')) state.usageReveals++;
        scrollIntoView.call(this, options);
      };
    });
    for (let snapshots = 0; snapshots < 2; snapshots++) {
      page.evaluate(async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        (window as unknown as { seenProcesses: unknown }).seenProcesses = useProcessStore.getState().processes;
      });
      await waitForAsync(page, async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        return useProcessStore.getState().processes !== (window as unknown as { seenProcesses: unknown }).seenProcesses;
      });
    }
    assert.equal(await countReveals(), 0, 'snapshots must not scroll the usage list');
    await page.keyboard.press('j');
    await page.waitForFunction(() => (window as unknown as { usageReveals: number }).usageReveals > 0);
    await page.keyboard.press('k');
    // List actions don't apply here.
    await page.keyboard.press('x');
    assert.equal(await viewer.getByRole('button', { name: 'y: confirm', exact: true }).count(), 0);
    await page.keyboard.press('/');
    await viewer.getByRole('button', { name: 'tab: panes', exact: true }).waitFor({ state: 'detached' });
    await page.keyboard.press('Escape');
    await viewer.getByRole('button', { name: 'tab: panes', exact: true }).waitFor();
    await usage.getByText(`TCP 127.0.0.1:${usagePort}`).click();
    await viewer.getByRole('button', { name: 'tab: processes', exact: true }).waitFor();
    // The list shows what the focused row covers, and stays so back on the list.
    const listedPanes = () =>
      page.evaluate(async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        const { processes } = useProcessStore.getState();
        return [...document.querySelectorAll<HTMLElement>('[data-process-pid]')].map(
          (row) => processes.find((process) => process.pid === Number(row.dataset.processPid))?.pane_id,
        );
      });
    const scopedRows = await listedPanes();
    assert(scopedRows.length > 0 && scopedRows.every((id) => id === pane), 'a port row scopes to its pane');
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'esc: show all', exact: true }).waitFor();
    assert(
      (await listedPanes()).every((id) => id === pane),
      'the scope survives leaving pane usage',
    );
    await page.keyboard.press('p');
    await viewer.getByText(String(usagePort), { exact: true }).first().waitFor();
    await page.keyboard.press('p');
    await page.keyboard.press('Escape');
    await viewer.getByRole('button', { name: 'esc: close', exact: true }).waitFor();
    await page.waitForFunction(
      (scoped) => document.querySelectorAll('[data-process-pid]').length > scoped,
      scopedRows.length,
    );
    // A closed port leaves the scope on its pane, not the pane after it.
    const focusedUsage = () =>
      page.evaluate(async () => {
        const { useProcessStore } = await import('/src/state/processStore.ts' as string);
        return useProcessStore.getState().focusedUsage;
      });
    const split = await fetch(`${url}/api/panes/${pane}/split`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ direction: 'right', select: false }),
    });
    assert(split.ok, `split pane: ${split.status}`);
    const otherPane = ((await split.json()) as { pane_id: string }).pane_id;
    const otherRow = usage.locator('[data-usage-kind="pane"]').nth(1);
    await otherRow.waitFor();
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'tab: processes', exact: true }).waitFor();
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'esc: show all', exact: true }).waitFor();
    await paneInput('kill $USAGE_PID\n');
    await portRow.waitFor({ state: 'detached' });
    assert.equal(await focusedUsage(), `pane:${pane}`);
    await viewer.getByRole('button', { name: 'esc: show all', exact: true }).waitFor();
    const keptRows = await listedPanes();
    assert(keptRows.length > 0 && keptRows.every((id) => id === pane), 'the scope outlives a closed port');
    // A closed pane ends the scope instead of moving it to a neighbor.
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'tab: processes', exact: true }).waitFor();
    await page.keyboard.press('j');
    assert.equal(await focusedUsage(), `pane:${otherPane}`);
    await page.keyboard.press('Tab');
    await viewer.getByRole('button', { name: 'esc: show all', exact: true }).waitFor();
    const closed = await fetch(`${url}/api/panes/${otherPane}`, { method: 'DELETE', headers });
    assert(closed.ok, `close pane: ${closed.status}`);
    await viewer.getByRole('button', { name: 'esc: close', exact: true }).waitFor();
    await page.keyboard.press('q');
    await viewer.waitFor({ state: 'detached' });
    console.log('PASS pane usage split, ports under panes, folding, scope, and panel keys');
  }

  const unavailablePage = await context.newPage();
  const unavailableCommands: Array<{ type: string }> = [];
  await unavailablePage.routeWebSocket(/\/ws\/processes$/, (socket) => {
    const port = {
      pid: null,
      protocol: 'TCP',
      local_address: '127.0.0.1',
      local_port: 62222,
      remote_address: null,
      state: 'LISTEN',
    };
    const snapshot = {
      type: 'snapshot',
      processes: [],
      ports: [
        port,
        { ...port, local_address: '::1' },
        { ...port, protocol: 'UDP', state: 'BOUND' },
        { ...port, pid: 99 },
      ],
      ports_error: null,
      cpu_count: 1,
      mem_used: 0,
      mem_total: 0,
      load_average: [0, 0, 0],
    };
    socket.send(JSON.stringify(snapshot));
    socket.onMessage((message) => unavailableCommands.push(JSON.parse(String(message))));
  });
  try {
    await unavailablePage.goto(`${url}/s/${encodeURIComponent(session.name)}`);
    await waitForAsync(
      unavailablePage,
      async (pane) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        return useStore.getState().terminals.has(pane);
      },
      pane,
    );
    await unavailablePage.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setFileBrowserOpen(true, null, pane, 'process');
    }, pane);
    const viewer = unavailablePage.getByRole('dialog', { name: 'Processes', exact: true });
    await viewer.getByText('No processes', { exact: true }).waitFor();
    // A failed sample is reported, rather than reading as no ports; the next
    // snapshot, which omits ports, keeps both.
    await unavailablePage.evaluate(async () => {
      const { useProcessStore } = await import('/src/state/processStore.ts' as string);
      const { setSnapshot, snapshot } = useProcessStore.getState();
      (window as unknown as { goodSnapshot: unknown }).goodSnapshot = snapshot;
      setSnapshot({ ...snapshot!, ports: null, ports_error: 'Could not read network ports: test' });
      const { ports: _ports, ports_error: _error, ...withoutPorts } = useProcessStore.getState().snapshot!;
      setSnapshot(withoutPorts);
    });
    const portsError = viewer.getByRole('alert').filter({ hasText: 'Could not read network ports: test' });
    await portsError.waitFor();
    await unavailablePage.evaluate(async () => {
      const { useProcessStore } = await import('/src/state/processStore.ts' as string);
      useProcessStore.getState().setSnapshot((window as unknown as { goodSnapshot: never }).goodSnapshot);
    });
    await portsError.waitFor({ state: 'detached' });
    await unavailablePage.keyboard.press('p');
    await viewer.locator('tr[data-port-focused]').first().waitFor();
    assert.equal(await viewer.locator('tr[data-port-focused]').count(), 4);
    assert.equal(await viewer.getByText('Unknown owner', { exact: true }).count(), 3);
    await viewer.getByText('4', { exact: true }).waitFor();
    for (const label of ['Unknown owner', 'Process unavailable']) {
      // Click its protocol cell: the feedback toasts stack over the right side.
      await viewer.locator('tr', { hasText: label }).first().locator('td').nth(1).click();
      for (const key of ['x', 'X']) {
        const toasts = unavailablePage.locator('.astryx-toast', {
          hasText: 'Cannot signal this socket: process information is unavailable',
        });
        const shown = await toasts.count();
        await unavailablePage.keyboard.press(key);
        await waitForAsync(
          unavailablePage,
          (shown) =>
            [...document.querySelectorAll('.astryx-toast')].filter((toast) =>
              toast.textContent?.includes('Cannot signal this socket: process information is unavailable'),
            ).length > shown,
          shown,
        );
      }
    }
    assert(
      unavailableCommands.every((command) => command.type !== 'kill'),
      'unavailable owners cannot be signaled',
    );
    console.log('PASS unknown endpoint grouping, header count and unavailable process signal feedback');
  } finally {
    await unavailablePage.close();
  }

  const toastIsOnTop = async (message: string) => {
    await page.waitForFunction((message) => {
      const toast = [...document.querySelectorAll('.astryx-toast')].find((toast) =>
        toast.textContent?.includes(message),
      );
      const button = toast?.querySelector('button[aria-label="Dismiss notification"]');
      if (!button) return false;
      const rect = button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
    }, message);
  };
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().showToast('Toast before settings', 'error');
  });
  await toastIsOnTop('Toast before settings');
  const settings = page.getByRole('button', { name: 'Settings', exact: true }).first();
  await settings.click();
  const dialog = page.locator('dialog[open]');
  await dialog.getByRole('heading', { name: 'Settings', exact: true }).waitFor();
  const spacing = await dialog.getByRole('tabpanel').evaluate((panel) => {
    const dialog = panel.closest('dialog')!;
    return panel.getBoundingClientRect().left - dialog.getBoundingClientRect().left;
  });
  assert(spacing >= 16, 'settings groups must retain Astryx container padding');
  await toastIsOnTop('Toast before settings');
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().showToast('Toast in settings');
  });
  await toastIsOnTop('Toast in settings');
  await page
    .locator('.astryx-toast')
    .filter({ hasText: 'Toast in settings' })
    .getByRole('button', { name: 'Dismiss notification' })
    .click();
  await page.locator('.astryx-toast').filter({ hasText: 'Toast in settings' }).waitFor({ state: 'detached' });
  await dialog.getByRole('heading', { name: 'Settings', exact: true }).focus();
  const settingsTab = () => dialog.locator('[role="tab"][aria-selected="true"]').innerText();
  const firstTab = await settingsTab();
  await page.keyboard.press('Tab');
  assert(await page.evaluate(() => document.activeElement?.closest('dialog')?.open));
  assert.notEqual(await settingsTab(), firstTab, 'Tab selects the next tab');
  await page.keyboard.press('Shift+Tab');
  assert.equal(await settingsTab(), firstTab, 'Shift+Tab selects the previous tab');
  await page.keyboard.press('Shift+Tab');
  assert.equal(await settingsTab(), 'Config file', 'Shift+Tab wraps to the last tab');
  await page.keyboard.press('Tab');
  // ArrowDown enters the panel, where Tab moves between its controls.
  await page.keyboard.press('ArrowDown');
  const inPanel = () => page.evaluate(() => !!document.activeElement?.closest('[role="tabpanel"]'));
  assert(await inPanel(), 'ArrowDown enters the panel');
  await page.keyboard.press('Tab');
  assert(await inPanel(), 'Tab stays in the panel');
  assert.equal(await settingsTab(), firstTab, 'Tab in a panel keeps the tab');
  await dialog.getByRole('tab', { name: firstTab, exact: true }).focus();
  await page.keyboard.press('Tab');
  const focusedTab = await page.evaluate(() => {
    const active = document.activeElement as HTMLElement;
    return active.getAttribute('role') === 'tab' ? active.innerText : null;
  });
  assert.equal(focusedTab, await settingsTab(), 'focus follows the selected tab');
  await page.keyboard.press('Shift+Tab');
  // Tab walks the footer up to Save instead of cycling tabs.
  await dialog.getByRole('tab', { name: 'Logging', exact: true }).click();
  const consoleLevel = dialog.getByRole('textbox', { name: 'Console level', exact: true });
  const consoleHelp = dialog.getByRole('button', { name: 'About Console level', exact: true });
  await page.keyboard.press('ArrowDown');
  assert(await consoleLevel.evaluate((input) => input === document.activeElement), 'ArrowDown enters the first field');
  await consoleLevel.fill('debug');
  // Help is behind info tips, not under the fields.
  assert.equal(
    await dialog.getByText('tracing directive').filter({ visible: true }).count(),
    0,
    'level help is hidden',
  );
  const logTip = page.getByRole('tooltip').filter({ hasText: 'What oodi writes to standard error' });
  await consoleHelp.hover();
  await logTip.waitFor();
  await page.mouse.move(0, 0);
  await dialog.getByLabel('File level', { exact: true }).focus();
  const footer: (string | undefined)[] = [];
  for (let i = 0; i < 4; i++) {
    await page.keyboard.press('Tab');
    footer.push(
      await page.evaluate(() => {
        const active = document.activeElement as HTMLInputElement;
        return active.labels?.[0]?.innerText ?? active.innerText;
      }),
    );
  }
  assert.deepEqual(footer, ['Reset', 'Close', 'Apply', 'Save']);
  assert.equal(await settingsTab(), 'Logging', 'Tab in the footer keeps the tab');
  // Typing outside a field searches every tab.
  const search = dialog.getByRole('textbox', { name: 'Search settings', exact: true });
  await dialog.getByRole('heading', { name: 'Settings', exact: true }).focus();
  await page.keyboard.type('toolbar');
  assert.equal(await search.inputValue(), 'toolbar', 'typing goes to the search');
  assert.equal(await dialog.getByRole('tablist').count(), 0, 'search results replace the tabs');
  const results = dialog.getByRole('region', { name: 'Search results', exact: true });
  assert.deepEqual(await results.getByRole('heading').allInnerTexts(), ['Effects']);
  await results.getByRole('slider', { name: 'Toolbar blur (px)' }).waitFor();
  await search.fill('status bar');
  await results.getByRole('slider', { name: 'Toolbar opacity' }).waitFor();
  for (const query of ['log levels', 'tracing directive']) {
    await search.fill(query);
    await results.getByRole('textbox', { name: 'Console level', exact: true }).waitFor();
    await results.getByRole('textbox', { name: 'File level', exact: true }).waitFor();
  }
  await search.fill('console level');
  assert.deepEqual(await results.getByRole('heading').allInnerTexts(), ['Logging']);
  await page.keyboard.press('ArrowDown');
  assert.equal(
    await page.evaluate(() => (document.activeElement as HTMLInputElement).labels?.[0]?.innerText),
    'Console level',
    'ArrowDown enters the results',
  );
  await page.keyboard.press('Shift+Tab');
  assert(await consoleHelp.evaluate((button) => button === document.activeElement), 'Tab navigation reaches help');
  await page.keyboard.press('Enter');
  await logTip.waitFor();
  assert.equal(await consoleHelp.getAttribute('aria-expanded'), 'true', 'Enter pins the tip');
  await page.keyboard.press('Escape');
  await logTip.waitFor({ state: 'hidden' });
  assert.equal(await search.inputValue(), 'console level', 'Escape closes the tip first');
  await page.keyboard.press('Tab');
  // Escape from a result clears the search, keeping Settings and the edit.
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('trace');
  await page.keyboard.press('Escape');
  assert.equal(await search.inputValue(), '', 'Escape in a result clears the search');
  assert(await dialog.isVisible(), 'Escape in a result keeps settings open');
  assert(await search.evaluate((input) => input === document.activeElement), 'focus returns to the search');
  assert.equal(await settingsTab(), 'Logging', 'clearing the search restores the tab');
  assert.equal(await dialog.getByLabel('Console level', { exact: true }).inputValue(), 'trace', 'the edit survives');
  // An open selector in the results takes its own Escape.
  await search.fill('minimum level');
  const level = results.locator('[aria-haspopup]').first();
  await level.click();
  await waitForAsync(page, async () => !!document.querySelector('[aria-haspopup][aria-expanded="true"]'));
  await page.keyboard.press('Escape');
  await waitForAsync(page, async () => !document.querySelector('[aria-haspopup][aria-expanded="true"]'));
  assert.equal(await search.inputValue(), 'minimum level', 'Escape closes the selector first');
  // Option names from config.toml find their settings.
  const status = dialog.locator('#settings-search-status');
  for (const [option, label] of [
    ['toolbar-opacity', 'Toolbar opacity'],
    ['toolbar-saturate', 'Toolbar saturation'],
    ['wallpaper-shader-follows-mouse-cursor', 'Follow mouse cursor'],
  ]) {
    await search.fill(option);
    await results.getByLabel(label).first().waitFor();
    assert.equal(await status.innerText(), '1 setting found', `${option} finds only its setting`);
  }
  await search.fill('no such setting');
  await dialog.getByText('No settings match “no such setting”.').first().waitFor();
  assert.equal(await status.innerText(), 'No settings match “no such setting”.', 'no matches are announced');
  await page.keyboard.press('Escape');
  assert.equal(await search.inputValue(), '', 'Escape clears the search');
  assert(await dialog.isVisible(), 'Escape with a search keeps settings open');
  assert.equal(await status.innerText(), '', 'the status empties with the search');
  // Recording a key binding keeps focus on its button, the list's first included.
  await dialog.getByRole('tab', { name: 'Key binds', exact: true }).click();
  const firstBind = dialog.getByRole('button', { name: /^Change key for / }).first();
  const bindLabel = await firstBind.getAttribute('aria-label');
  await firstBind.focus();
  await page.keyboard.press('Enter');
  await page.keyboard.press('F9');
  await dialog.getByRole('button', { name: bindLabel!, exact: true }).filter({ hasText: 'F9' }).waitFor();
  assert.equal(
    await page.evaluate(() => document.activeElement?.getAttribute('aria-label')),
    bindLabel,
    'the edited binding keeps focus',
  );
  // The config file is a tab, and the dialog keeps its size.
  const settingsBox = (await dialog.boundingBox())!;
  await dialog.getByRole('tab', { name: 'Config file', exact: true }).click();
  // ArrowDown stays in the generated TOML.
  await dialog.getByRole('textbox', { name: 'Generated TOML', exact: true }).focus();
  await page.keyboard.press('ArrowDown');
  assert.equal(await page.evaluate(() => document.activeElement?.tagName), 'TEXTAREA');
  // Home Manager users get what Save would write as Nix.
  await dialog.getByRole('radio', { name: 'Home Manager', exact: true }).click();
  const nix = dialog.getByRole('textbox', { name: 'Generated Nix', exact: true });
  await poll(async () => /"F9";$/m.test(await nix.inputValue()), {
    message: 'the Nix preview must show the edited binding',
  });
  const nixText = await nix.inputValue();
  assert(nixText.includes('\nprograms.oodi.settings = {\n'), nixText);
  assert.match(nixText.slice(nixText.indexOf('\n  keys = {\n')), /^ {4}[\w-]+ = "F9";$/m);
  await dialog.getByRole('radio', { name: 'config.toml', exact: true }).click();
  assert.deepEqual(await dialog.boundingBox(), settingsBox, 'the config file tab keeps the size');
  await page.keyboard.press('Escape');
  if (await dialog.count()) await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  await page.waitForFunction(
    () => document.activeElement !== document.body && !document.activeElement?.closest('dialog'),
  );
  assert(
    await page.evaluate(async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().terminals.get(id) === (window as any).astryxTestTerminal;
    }, pane),
    'opening settings must preserve the terminal',
  );
  await toastIsOnTop('Toast before settings');

  await settings.click();
  await dialog.getByRole('tab', { name: 'Wallpaper', exact: true }).click();
  const wallpaper = dialog.getByRole('textbox', { name: 'Wallpaper URL or path', exact: true });
  const wallpaperStatus = async (value: string, status: string, message?: string) => {
    await wallpaper.fill(value);
    await wallpaper.locator(`xpath=parent::*[@data-status="${status}"]`).waitFor();
    if (message) await dialog.locator('.astryx-field-status').getByText(message, { exact: true }).waitFor();
  };
  await wallpaperStatus(path.join(repo, 'missing.png'), 'error', 'File not found');
  await wallpaperStatus(path.join(repo, 'README'), 'error', 'Not an image file');
  writeFileSync(path.join(repo, 'bg.png'), 'PNG!');
  await wallpaperStatus(path.join(repo, 'bg.png'), 'success');
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  console.log('PASS debounced wallpaper validation');

  await settings.click();
  const shellField = dialog.getByRole('combobox', { name: 'Shell for new panes', exact: true });
  // The stack runs `oodi --shell /bin/sh`, which the setting can't change.
  await shellField.filter({ hasText: '/bin/sh' }).waitFor();
  assert.equal(await shellField.getAttribute('aria-disabled'), 'true');
  const setCliShell = (shell: string | null) =>
    page.evaluate(async (shell) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.setState((state: any) => ({ config: { ...state.config, cli_shell: shell } }));
    }, shell);
  await setCliShell(null);
  const shells = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.shells as { label: string; command: string }[];
  });
  assert(shells.length > 0, 'settings must list installed shells');
  await shellField.filter({ hasText: 'Default (' }).waitFor();
  const shellCommand = dialog.getByRole('textbox', { name: 'Shell command', exact: true });
  await shellField.click();
  await page.getByRole('option').filter({ hasText: shells[0].command }).first().click();
  await shellField.filter({ hasText: shells[0].label }).waitFor();
  assert.equal(await shellCommand.count(), 0, 'a listed shell needs no command field');
  await shellField.click();
  await page.getByRole('option', { name: 'Custom…', exact: true }).click();
  assert.equal(await shellCommand.inputValue(), shells[0].command);
  await shellCommand.fill('/bin/sh -l');
  await page.keyboard.press('Escape');
  if (await dialog.count()) await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  await setCliShell('/bin/sh');
  console.log('PASS shell selection');

  // Connect's relative times follow the clock, and a pushed time reads
  // against the current one, not the one the panel opened with.
  const clocked = await context.newPage();
  await clocked.clock.install();
  await clocked.goto(url);
  const clockedSettings = clocked.getByRole('button', { name: 'Settings', exact: true }).first();
  await clockedSettings.waitFor();
  const pushConnect = (lastUsed: number, renewsAt: number) =>
    clocked.evaluate(
      async ([lastUsed, renewsAt]) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        useStore.getState().setConnect({
          hostname: 'laptop.test',
          public_url: 'https://laptop.test',
          relay: 'relay.test',
          tunnel: { state: 'up' },
          certificate: { issuer: 'Test CA', self_signed: false, not_after: renewsAt + 86400 },
          acme: { directory: "Let's Encrypt", error: null, renews_at: renewsAt, stopped: false },
          passkeys: [{ id: 'phone', label: 'Phone', created: lastUsed, last_used: lastUsed }],
        });
      },
      [lastUsed, renewsAt],
    );
  const browserNow = () => clocked.evaluate(() => Math.floor(Date.now() / 1000));
  const until = (check: () => Promise<boolean>, message: string) => poll(check, { interval: 100, message });
  const opened = await browserNow();
  await pushConnect(opened, opened + 600);
  await clockedSettings.click();
  const connectPanel = clocked.getByRole('tabpanel', { name: 'Connect' });
  await clocked.getByRole('tab', { name: 'Connect', exact: true }).click();
  const renews = connectPanel.getByText(/^Renews /);
  const renewsBefore = await renews.innerText();
  assert.match(renewsBefore, /^Renews in \d+ minutes$/);
  await clocked.clock.fastForward('02:00');
  await until(async () => (await renews.innerText()) !== renewsBefore, 'the renewal time stayed put');
  const signedIn = await browserNow();
  await pushConnect(signedIn, opened + 600);
  const lastUsed = connectPanel.getByText(/last used/);
  await until(async () => /last used now/.test(await lastUsed.innerText()), 'a new sign-in read as not now');
  assert.doesNotMatch(await lastUsed.innerText(), /last used in /);
  await clocked.close();
  console.log('PASS connect times follow the clock');

  await page.getByRole('button', { name: 'Commands', exact: true }).click();
  await toastIsOnTop('Toast before settings');
  const confirmationLabel = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.commands.find((command: any) => command.confirm).label;
  });
  await page.locator('dialog[open] input').fill(confirmationLabel);
  await page.locator('dialog[open]').getByText(confirmationLabel, { exact: true }).waitFor();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: 'Confirm', exact: true }).waitFor();
  await toastIsOnTop('Toast before settings');
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  await page
    .locator('.astryx-toast')
    .filter({ hasText: 'Toast before settings' })
    .getByRole('button', { name: 'Dismiss notification' })
    .click();
  // A toast dismissed as a dialog opens moves with the toasts into it, which
  // cancels its collapse; it still goes.
  const noToastRows = () => waitForAsync(page, async () => document.querySelectorAll('[data-toast-id]').length === 0);
  await noToastRows();
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().showToast('Toast dismissed as a dialog opens', 'error');
  });
  await toastIsOnTop('Toast dismissed as a dialog opens');
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    document.querySelector<HTMLButtonElement>('.astryx-toast button[aria-label="Dismiss notification"]')!.click();
    useStore.getState().setSettingsOpen(true);
  });
  await page.locator('dialog[open]').waitFor();
  await noToastRows();
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  console.log('PASS toast stacking and interaction across modal transitions');

  // Typing that keeps the same results must keep the top one highlighted
  // ("ab" also matches "about: system info" and "about: health").
  await page.getByRole('button', { name: 'Commands', exact: true }).click();
  const aboutHighlighted = () =>
    page.waitForFunction(() => {
      const options = document.querySelectorAll('dialog[open] [role="option"]');
      const active = document.querySelector('dialog[open] input')?.getAttribute('aria-activedescendant');
      return options.length === 3 && options[0].getAttribute('data-value') === 'about' && options[0].id === active;
    });
  await page.keyboard.type('ab');
  await aboutHighlighted();
  await page.keyboard.type('o');
  await aboutHighlighted();
  await page.keyboard.press('Backspace');
  await aboutHighlighted();
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  console.log('PASS command palette keeps the top result highlighted');

  // The Health tab reports server programs and this browser. Chromium keeps the
  // clipboard API when the permission is denied.
  const clipboardPermission = async (setting: string) =>
    (await page.context().newCDPSession(page)).send('Browser.setPermission', {
      permission: { name: 'clipboard-read' },
      setting,
      origin: new URL(page.url()).origin,
    } as never);
  await clipboardPermission('denied');
  // Hold the fake agy's version, so its row is still checking while others finish.
  const agy = process.env.OODI_TEST_AGY;
  if (agy) {
    mkdirSync(agy, { recursive: true });
    writeFileSync(path.join(agy, 'hold'), '');
  }
  await page.getByRole('button', { name: 'Commands', exact: true }).click();
  await page.keyboard.type('about: health');
  await page.keyboard.press('Enter');
  const health = page.getByRole('tabpanel', { name: 'Health' });
  await health.getByText('Git mode, worktrees, and the branch names on sessions.').waitFor();
  if (agy) {
    const checking = health.getByRole('progressbar', { name: 'Checking Antigravity CLI' });
    assert(await checking.isVisible());
    // With animations off, spinners stay but don't turn.
    assert.equal(
      await checking.evaluate((el) => el.querySelector(':scope > span[aria-hidden="true"]')!.getAnimations().length),
      0,
    );
    rmSync(path.join(agy, 'hold'));
  }
  await health.getByText('Default shell', { exact: true }).waitFor();
  await health.getByText('Neovim', { exact: true }).waitFor();
  await health.getByText('Claude Code', { exact: true }).waitFor();
  await health.getByText('Antigravity CLI', { exact: true }).waitFor();
  await health.getByText('ripgrep', { exact: true }).waitFor();
  // Results stream in after the list of checks.
  await page.waitForFunction(() => !document.querySelector('[data-health-checking]'));
  await health
    .getByText('No problems found')
    .or(health.getByText(/^Needs attention/))
    .waitFor();
  await health.getByText('This browser', { exact: true }).waitFor();
  await health.getByText('WebGPU', { exact: true }).waitFor();
  await health.getByText("Allow clipboard access in the browser's site settings.").waitFor();
  // Tab wraps past the last tab, even after clicking text.
  await health.getByText('Default shell', { exact: true }).click();
  await page.keyboard.press('Tab');
  await page.getByRole('tabpanel', { name: 'About' }).waitFor();
  await page.keyboard.press('Shift+Tab');
  await health.waitFor();
  // Switching tabs keeps the dialog's height.
  const dialogHeight = () => page.locator('dialog[open]').evaluate((el) => el.getBoundingClientRect().height);
  const healthHeight = await dialogHeight();
  await page.getByRole('tab', { name: 'About', exact: true }).click();
  await page.getByRole('tabpanel', { name: 'About' }).waitFor();
  assert.equal(await dialogHeight(), healthHeight);
  await page.getByRole('tab', { name: 'Health', exact: true }).click();
  await health.waitFor();
  // ArrowDown enters a panel without controls, so the keyboard can scroll it.
  await page.setViewportSize({ width: 1440, height: 700 });
  await page.getByRole('tab', { name: 'System', exact: true }).click();
  const system = page.getByRole('tabpanel', { name: 'System' });
  await system.getByText('Shell', { exact: true }).waitFor();
  await page.keyboard.press('ArrowDown');
  assert.equal(await page.evaluate(() => document.activeElement?.id), 'info-system');
  await page.keyboard.press('PageDown');
  await page.waitForFunction(() => {
    let scroller = document.getElementById('info-system')?.parentElement;
    while (scroller && scroller.scrollHeight <= scroller.clientHeight) scroller = scroller.parentElement;
    return scroller && scroller.scrollTop > 0;
  });
  // Tab leaves it, with focus still in the dialog.
  await page.keyboard.press('Tab');
  await health.waitFor();
  assert(await page.evaluate(() => document.activeElement?.closest('dialog')?.open));
  await page.setViewportSize({ width: 1440, height: 900 });
  await clipboardPermission('prompt');
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  console.log('PASS health tab');

  // Ctrl-N/P cycle through the filtered results.
  await page.getByRole('button', { name: 'Commands', exact: true }).click();
  await page.keyboard.type('window');
  const waitForHighlight = (index: number) =>
    page.waitForFunction((index) => {
      const options = [...document.querySelectorAll('dialog[open] [role="option"]')];
      const active = document.querySelector('dialog[open] input')?.getAttribute('aria-activedescendant');
      return options.length > 1 && options.findIndex((option) => option.id === active) === index;
    }, index);
  await waitForHighlight(0);
  const windowCount = await page.locator('dialog[open] [role="option"]').count();
  await page.keyboard.press('Control+n');
  await waitForHighlight(1);
  await page.keyboard.press('Control+p');
  await waitForHighlight(0);
  await page.keyboard.press('Control+p');
  await waitForHighlight(windowCount - 1);
  await page.keyboard.press('Control+n');
  await waitForHighlight(0);
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  console.log('PASS command palette cycles results with Ctrl-N/P');

  // Cmd+Shift+P (Ctrl+Shift+P off macOS) opens it from a terminal, without the prefix.
  await page.locator('[data-pane-terminal]').first().click();
  await page.keyboard.press('ControlOrMeta+Shift+P');
  await page.locator('dialog[open] input').waitFor();
  assert.equal(await page.locator('dialog[open]').count(), 1);
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  // It ends an armed prefix, like a binding would.
  const shownPanes = () =>
    page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      return session.windows[session.active_window].panes.length as number;
    });
  const panesBefore = await shownPanes();
  await page.locator('[data-pane-terminal]').first().click();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('ControlOrMeta+Shift+P');
  await page.locator('dialog[open] input').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  await page.keyboard.press('%');
  // A split would be a control command, ahead of settled's ping.
  await settled(page);
  assert.equal(await shownPanes(), panesBefore, 'the prefix was disarmed');
  console.log('PASS Cmd+Shift+P opens the command palette');

  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.setOverlay({
      mode: 'picker',
      title: 'Test font picker',
      items: [
        { id: 'one', label: 'First font', active: true },
        { id: 'two', label: 'Second font' },
      ],
      onSelect: (id: string) => {
        (window as any).astryxPicked = id;
      },
    });
  });
  await page.getByRole('heading', { name: 'Test font picker' }).waitFor();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Space');
  assert.equal(await page.evaluate(() => (window as any).astryxPicked), 'two');
  assert.equal(await page.locator('dialog[open]').count(), 1);
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Enter');
  assert.equal(await page.evaluate(() => (window as any).astryxPicked), 'one');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });

  console.log('PASS Astryx forms, command confirmation, and picker');

  // Enter in the new-session prompt must not reach the pane it refocuses.
  await page.evaluate(() => ((window as any).paneTestInput = ''));
  await page.getByRole('button', { name: 'New session', exact: true }).first().click();
  await page.getByRole('textbox', { name: 'Name' }).fill(`prompt-${Date.now()}`);
  await page.keyboard.press('Enter');
  await page.locator('dialog[open]').waitFor({ state: 'hidden' });
  await settled(page);
  assert.equal(await page.evaluate(() => (window as any).paneTestInput), '');
  console.log('PASS prompt Enter stays out of the pane');
  await page
    .getByRole('navigation')
    .getByRole('button', { name: 'Recent windows', exact: true })
    .click();
  await page.locator('[data-recent-windows]').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('[data-recent-windows]').waitFor({ state: 'detached' });

  // Clicking a file focuses it, like moving to it with the keyboard.
  writeFileSync(path.join(repo, 'zz-clicked.txt'), 'clicked\n');
  await page.evaluate(
    async ({ id, path }) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setFileBrowserOpen(true, path, id, 'files');
    },
    { id: pane, path: repo },
  );
  const clicked = page.locator('[data-index]', { hasText: 'zz-clicked.txt' });
  assert.doesNotMatch((await clicked.getAttribute('class')) ?? '', /\bbg-accent-bg\b/);
  await clicked.click();
  await page.getByText('clicked', { exact: true }).waitFor();
  assert.match((await clicked.getAttribute('class')) ?? '', /\bbg-accent-bg\b/);
  // A selection ends with the browser.
  await page.keyboard.press(' ');
  await page.getByText('1 selected', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Close file browser' }).click();
  await page.getByRole('button', { name: 'Close file browser' }).waitFor({ state: 'hidden' });
  const selected = await page.evaluate(async () => {
    const { useFileStore } = await import('/src/state/fileStore.ts' as string);
    return useFileStore.getState().selectedPaths.size;
  });
  assert.equal(selected, 0);
  console.log('PASS file click moves focus; selection clears on close');

  await page.evaluate(
    async ({ id, path }) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setFileBrowserOpen(true, path, id, 'git');
    },
    { id: pane, path: repo },
  );
  await page.getByText('main', { exact: true }).first().waitFor();
  assert.equal(await page.getByText(/selected$/).count(), 0);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().showToast('Toast in Git browser', 'error');
  });
  await toastIsOnTop('Toast in Git browser');
  await page
    .getByRole('button', { name: 'Close file browser' })
    .evaluate((button) => (button.closest('[tabindex="-1"]') as HTMLElement).focus());
  await page.keyboard.press('c');
  await page.getByRole('heading', { name: 'Commit staged changes' }).waitFor();
  await toastIsOnTop('Toast in Git browser');
  await page.getByRole('textbox', { name: /^Subject/ }).pressSequentially('q rename c');
  await page.getByRole('textbox', { name: /^Body/ }).fill('Draft only.');
  assert.equal(await page.getByRole('textbox', { name: /^Subject/ }).inputValue(), 'q rename c');
  await page.keyboard.press('Escape');
  await page.getByRole('dialog', { name: 'Commit staged changes', exact: true }).waitFor({ state: 'hidden' });
  await toastIsOnTop('Toast in Git browser');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Close file browser' }).waitFor({ state: 'hidden' });
  await toastIsOnTop('Toast in Git browser');
  await page
    .locator('.astryx-toast')
    .filter({ hasText: 'Toast in Git browser' })
    .getByRole('button', { name: 'Dismiss notification' })
    .click();

  console.log('PASS Git commit dialog input isolation');
  // Live theme changes must update both terminal and UI, including light mode.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    (window as any).astryxOriginalConfig = state.config;
    state.setConfig({
      ...state.config,
      theme: { ...state.config.theme, background: '#f4f4f4', foreground: '#202020' },
      terminal: { ...state.config.terminal, fontFamily: 'Fira Code' },
    });
  });
  await page.waitForFunction(
    () =>
      document.documentElement.dataset.theme === 'light' &&
      getComputedStyle(document.querySelector('.btm-mono')!).fontFamily.includes('Fira Code') &&
      getComputedStyle(document.body).fontFamily.includes('Geist Variable'),
  );
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setConfig((window as any).astryxOriginalConfig);
  });
  await page.setViewportSize({ width: 390, height: 844 });
  assert(
    await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    'compact shell must not overflow horizontally',
  );
  // No top bar: the status bar's session button opens the drawer.
  await page.getByRole('toolbar', { name: 'Terminal controls' }).getByRole('button').first().click();
  await page.locator('dialog.btm-side-nav').getByRole('button', { name: 'Settings', exact: true }).click();
  const compact = await page.getByRole('dialog', { name: 'Settings', exact: true }).boundingBox();
  assert(compact && compact.x >= 0 && compact.width <= 390);
  await page.keyboard.press('Escape');
  assert.deepEqual(errors, []);
  console.log(
    'PASS Astryx colors, typography, modal focus, command confirmation, picker, recent windows, and compact layout',
  );
} finally {
  await browser.close();
  rmSync(repo, { recursive: true, force: true });
  const removed = await fetch(`${url}/api/sessions/${session.id}`, { method: 'DELETE', headers });
  assert(removed.ok);
}
