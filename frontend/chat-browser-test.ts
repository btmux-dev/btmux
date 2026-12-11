/** Chats (`oodi agent-host` and the chat surface) against the fake agents on an isolated stack. */
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { devices, webkit, type Locator, type Page } from 'playwright';
import { launchBrowser, poll, settled, waitForAsync } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
const agents = process.env.OODI_TEST_AGENTS;
assert(agents, 'OODI_TEST_AGENTS is required');

const chatLog = (agent: string): Record<string, unknown>[] => {
  try {
    return readFileSync(join(agents, `chat-${agent}.log`), 'utf8')
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line));
  } catch {
    return [];
  }
};

async function signIn(page: Page) {
  await page.goto(url);
  await page.getByLabel('Access token').fill(token!);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.size > 0;
  });
}

const firstPane = (page: Page) =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return [...useStore.getState().terminals.keys()][0] as string;
  });

const surface = (page: Page, pane: string) => page.locator(`[data-chat-pane="${pane}"]`);
const composer = (page: Page, pane: string) =>
  surface(page, pane).getByRole('combobox', { name: 'Message', exact: true });

async function checkComposerDock(input: Locator, forcedColors = false) {
  // Guard the CSS selectors against changes to Astryx's dock markup.
  const dock = await input.evaluate((el) => {
    const container = el.closest('[data-chat-scroller]')?.lastElementChild;
    const blur = container?.lastElementChild?.previousElementSibling;
    const chat = el.closest('[data-chat-pane]');
    const blurStyle = blur && getComputedStyle(blur);
    const dockStyle = container && getComputedStyle(container);
    return {
      hasComposer: container?.lastElementChild?.contains(el),
      hasBlur: [blurStyle?.backdropFilter, blurStyle?.getPropertyValue('-webkit-backdrop-filter')].some((filter) =>
        filter?.includes('blur('),
      ),
      blurDisplay: blurStyle?.display,
      fade: dockStyle?.backgroundImage,
      dockBackground: dockStyle?.backgroundColor,
      chatBackground: chat && getComputedStyle(chat).backgroundColor,
    };
  });
  const details = JSON.stringify(dock);
  assert(dock.hasComposer && dock.hasBlur && dock.blurDisplay === 'none', details);
  assert(dock.chatBackground, details);
  if (forcedColors) {
    assert.equal(dock.dockBackground, dock.chatBackground, details);
  } else {
    assert(dock.fade?.startsWith('linear-gradient(') && dock.fade.includes(`${dock.chatBackground} 24px`), details);
  }
}

// Clicked where it shows. A locator click first scrolls its target into view,
// which for the docked composer can scroll a transcript still catching up with
// a reply up a little, as a reader would, so the chat stops following.
async function clickInPlace(target: Locator) {
  await target.waitFor();
  const box = (await target.boundingBox())!;
  await target.page().mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await until('the click focused it', () => target.evaluate((el) => el.contains(document.activeElement)));
}

async function say(page: Page, pane: string, text: string) {
  const input = composer(page, pane);
  await clickInPlace(input);
  await page.keyboard.type(text);
  await page.keyboard.press('Enter');
}

async function shows(page: Page, pane: string, text: string, timeout = 20_000) {
  await surface(page, pane).getByText(text, { exact: false }).first().waitFor({ timeout });
}

async function agentState(page: Page, pane: string): Promise<string | null> {
  const agents = (await (await page.request.get(`${url}/api/agents`)).json()) as {
    pane_id: string;
    status: { state: string };
  }[];
  return agents.find((a) => a.pane_id === pane)?.status.state ?? null;
}

/** `state`; `done` takes `idle` too, as the shown pane's turn end is seen at once. */
async function waitState(page: Page, pane: string, state: string) {
  let last: string | null = null;
  try {
    await poll(
      async () => {
        last = await agentState(page, pane);
        return last === state || (state === 'done' && last === 'idle');
      },
      { timeout: 20_000, interval: 100 },
    );
  } catch {
    const screen = await (await page.request.get(`${url}/api/panes/${pane}/capture`)).text();
    assert.fail(`agent state stayed ${last}, not ${state}:\n${screen}`);
  }
}

async function until(what: string, check: () => boolean | Promise<boolean>, timeout = 20_000) {
  await poll(check, { timeout, interval: 100, message: `timed out waiting for ${what}` });
}

async function createChat(page: Page, body: Record<string, unknown>): Promise<string> {
  const response = await page.request.post(`${url}/api/chats`, { data: body });
  assert(response.ok(), await response.text());
  const { pane_id } = (await response.json()) as { pane_id: string };
  await surface(page, pane_id).waitFor({ timeout: 20_000 });
  return pane_id;
}

const browser = await launchBrowser();
try {
  const context = await browser.newContext({ viewport: { width: 1300, height: 900 } });
  const page = await context.newPage();
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await signIn(page);
  const first = await firstPane(page);

  // Claude Code: a chat beside the first pane, with a first message.
  const claude = await createChat(page, { pane_id: first, agent: 'claude', prompt: 'hello there' });
  await shows(page, claude, 'You said: hello there');
  await waitState(page, claude, 'done');
  const args = chatLog('claude')[0].args as string[];
  assert(args.includes('--input-format') && args.includes('--session-id'), args.join(' '));
  assert.equal(args[args.indexOf('--permission-mode') + 1], 'auto', 'auto mode by default');

  // The context window's use is in the header, and on the chat's tile in the Agents view.
  const contextText = (scope: Locator) => scope.locator('[data-chat-context]').first();
  await until(
    'the context in the header',
    async () => (await contextText(surface(page, claude)).textContent()) === '42k / 1M · 4%',
  );
  await contextText(surface(page, claude)).hover();
  await page.getByText('42,000 of 1,000,000 tokens in context (4% used)', { exact: true }).waitFor();
  await page.mouse.move(0, 0);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn('/agents/live');
  });
  await page
    .locator(`[data-agent-row="${claude}"]`)
    .getByRole('button', { name: 'Show live pane', exact: true })
    .click();
  const tile = page.locator(`[data-agent-tile="${claude}"]`);
  await until('the context on the tile', async () => (await contextText(tile).textContent()) === '42k / 1M · 4%');
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { panesPath } = await import('/src/lib/views.ts' as string);
    useStore.getState().navigateFn(panesPath(useStore.getState().allSessions));
  });
  await page.locator('[data-agents-view]').waitFor({ state: 'detached' });

  // Its effort is in the header, with the efforts its model takes.
  await surface(page, claude).getByRole('button', { name: 'max effort', exact: true }).click();
  await page.getByRole('menuitem', { name: 'low', exact: true }).click();
  await surface(page, claude).getByRole('button', { name: 'low effort', exact: true }).waitFor();
  assert(
    chatLog('claude').some(
      (e) =>
        (e.control as { subtype?: string; settings?: { effortLevel?: string } } | undefined)?.settings?.effortLevel ===
        'low',
    ),
  );

  // REST and MCP read it without deltas.
  const read = (await (await page.request.get(`${url}/api/panes/${claude}/chat`)).json()) as {
    live: boolean;
    state: { context: { used: number; size: number | null } | null };
    events: { type: string; text?: string }[];
  };
  assert(read.live);
  assert.deepEqual(read.state.context, { used: 42_000, size: 1_000_000 });
  assert(read.events.some((e) => e.type === 'assistant_message' && e.text === 'You said: hello there'));
  assert(!read.events.some((e) => e.type === 'assistant_delta'));

  // The input keeps focus through a turn, so the next message needs no click.
  await say(page, claude, 'keep focus');
  await shows(page, claude, 'You said: keep focus');
  await waitState(page, claude, 'done');
  assert(await composer(page, claude).evaluate((input) => input === document.activeElement), 'the input lost focus');
  // So does a popup over the chat's pane, once it closes.
  const popup = await page.request.post(`${url}/api/panes/${claude}/popup`, {
    data: { command: { shell: 'sleep 1' } },
  });
  assert(popup.ok(), await popup.text());
  await page.waitForSelector('dialog[open] [data-popup]');
  await page.waitForSelector('dialog[open] [data-popup]', { state: 'detached' });
  await until('the input focused after the popup', () =>
    composer(page, claude).evaluate((input) => input === document.activeElement),
  );

  // Prompt suggestions: asked for, kept by the server, shown as ghost text
  // in the empty composer while idle; Tab takes one without sending it.
  assert.equal(args[args.indexOf('--prompt-suggestions') + 1], 'true', args.join(' '));
  const ghost = surface(page, claude).locator('[data-chat-suggestion]');
  const suggestion = async () =>
    (
      (await (await page.request.get(`${url}/api/panes/${claude}/chat`)).json()) as {
        state: { suggestion: string | null };
      }
    ).state.suggestion;
  await say(page, claude, 'suggest something');
  await shows(page, claude, 'You said: suggest something');
  await ghost.waitFor();
  assert.equal(await suggestion(), 'run the tests');
  await surface(page, claude)
    .locator('[data-chat-input][data-chat-ghost]')
    .getByText('run the tests', { exact: true })
    .waitFor();
  // Typing hides it; emptying the input brings it back.
  await page.keyboard.type('x');
  await ghost.waitFor({ state: 'detached' });
  await page.keyboard.press('Backspace');
  await ghost.waitFor();
  const prompts = () => chatLog('claude').filter((entry) => entry.prompt !== undefined).length;
  const sent = prompts();
  await page.keyboard.press('Tab');
  await until(
    'the suggestion in the input',
    async () => (await composer(page, claude).innerText()).trim() === 'run the tests',
  );
  await ghost.waitFor({ state: 'detached' });
  assert(await composer(page, claude).evaluate((input) => input === document.activeElement), 'Tab moved focus');
  assert.equal(prompts(), sent, 'Tab sent the suggestion');
  // Sending clears it, for every tab.
  await page.keyboard.press('Enter');
  await shows(page, claude, 'You said: run the tests');
  await waitState(page, claude, 'done');
  assert.equal(await suggestion(), null);
  assert.equal(await ghost.count(), 0);
  // A long one stays on the input's one line, and Tab takes it whole.
  await say(page, claude, 'suggest long');
  await shows(page, claude, 'You said: suggest long');
  await ghost.waitFor();
  const placeholder = surface(page, claude)
    .locator('[data-chat-input][data-chat-ghost] > [aria-hidden="true"]')
    .first();
  const box = await placeholder.evaluate((el) => ({
    height: el.getBoundingClientRect().height,
    clipped: el.scrollWidth > el.clientWidth,
  }));
  assert(box.clipped && box.height < 30, JSON.stringify(box));
  await page.keyboard.press('Tab');
  await until('the whole suggestion', async () =>
    (await composer(page, claude).innerText()).trim().endsWith('and report back'),
  );
  await page.keyboard.press('Control+c');
  await until('an empty input', async () => (await composer(page, claude).innerText()).trim() === '');
  // Sent before the host's echo arrives, a message hides it at once.
  await say(page, claude, 'suggest again');
  await shows(page, claude, 'You said: suggest again');
  await ghost.waitFor();
  const slow = await context.newPage();
  await slow.routeWebSocket(/\/ws\/chat\//, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((message) => setTimeout(() => server.send(message), 1000));
  });
  await slow.goto(page.url());
  const slowGhost = surface(slow, claude).locator('[data-chat-suggestion]');
  await slowGhost.waitFor();
  // The pane's terminal, under the chat, leaves focus in the input once
  // its replay shows.
  await waitForAsync(
    slow,
    async (pane) =>
      document.querySelector<HTMLElement>(`[data-pane-id="${pane}"] > div > .inset-3`)?.style.visibility === 'visible',
    claude,
  );
  await waitForAsync(slow, async (pane) => !!document.activeElement?.closest(`[data-chat-pane="${pane}"]`), claude);
  await composer(slow, claude).fill('my own next prompt');
  await composer(slow, claude).press('Enter');
  assert.equal(await slowGhost.count(), 0, 'the suggestion showed before the echo');
  await composer(slow, claude).press('Tab');
  assert.equal((await composer(slow, claude).innerText()).trim(), '');
  await shows(page, claude, 'You said: my own next prompt');
  await waitState(page, claude, 'done');
  await ghost.waitFor({ state: 'detached' });
  await slow.close();

  // A permission: the pane shows blocked until it's answered.
  await say(page, claude, 'ask permission');
  const card = surface(page, claude).locator('[data-chat-row="permission"]');
  await card.waitFor();
  await waitState(page, claude, 'blocked');
  // Another tab sees it too; the first answer wins.
  const other = await context.newPage();
  await other.goto(page.url());
  await surface(other, claude).locator('[data-chat-row="permission"]').waitFor();
  // Upgrade with a live permission request. The host and its protocol request survive.
  const info = await (await page.request.get(`${url}/api/info`)).json();
  const upgrade = await page.request.post(`${url}/api/server/upgrade`, { data: { executable: info.executable } });
  assert(upgrade.ok(), await upgrade.text());
  await until('the upgraded server', async () => {
    try {
      const current = await (await page.request.get(`${url}/api/info`)).json();
      return current.pid === info.pid && current.instance !== info.instance;
    } catch {
      return false;
    }
  });
  await waitState(page, claude, 'blocked');
  await surface(other, claude).getByRole('button', { name: 'Allow once', exact: true }).click();
  await shows(page, claude, 'There is hello.txt');
  assert.equal(chatLog('claude').filter((entry) => entry.args).length, 1, 'the same agent survived the upgrade');
  await surface(other, claude).locator('[data-chat-row="permission"]').waitFor({ state: 'detached' });
  await card.waitFor({ state: 'detached' });
  await other.close();
  // The tool call's row.
  const tools = surface(page, claude).locator('[data-chat-row="tools"]').first();
  await tools.waitFor();
  assert((await tools.innerText()).includes('ls'), await tools.innerText());

  // A question.
  await say(page, claude, 'a question');
  await surface(page, claude).getByRole('button', { name: 'Blue', exact: true }).click();
  await shows(page, claude, 'You picked Blue.');

  // A plan is pinned.
  await say(page, claude, 'make a plan');
  await surface(page, claude).locator('[data-chat-plan]').getByText('Plan · 1/3').waitFor();

  // Markdown renders without raw HTML or remote images; links open apart.
  await say(page, claude, 'markdown please');
  await surface(page, claude).getByRole('link', { name: 'link', exact: true }).waitFor();
  const markdown = await surface(page, claude).evaluate((root) => ({
    images: [...root.querySelectorAll('img')].map((img) => img.getAttribute('src')),
    bold: [...root.querySelectorAll('b')].length,
    link: root.querySelector<HTMLAnchorElement>('a[href^="https://example.com"]:not([href$=".png"])')?.rel ?? null,
    xss: (window as { __chatXss?: number }).__chatXss ?? null,
  }));
  assert(!markdown.images.some((src) => src?.startsWith('https://example.com')), JSON.stringify(markdown));
  assert.equal(markdown.bold, 0);
  assert.equal(markdown.xss, null);
  assert(markdown.link?.includes('noopener'), JSON.stringify(markdown));
  await waitState(page, claude, 'done');
  // Math renders only once toggled, from the header or the toggle-latex key.
  const katex = () => surface(page, claude).evaluate((root) => root.querySelectorAll('.katex').length);
  assert.equal(await katex(), 0);
  await shows(page, claude, 'Euler: $e^{i\\pi} + 1 = 0$');
  const mathToggle = surface(page, claude).getByRole('button', { name: 'Render LaTeX' });
  await mathToggle.click();
  await until('math rendered', async () => (await katex()) === 3);
  assert.equal(await surface(page, claude).locator('.katex-display').count(), 1);
  // A formula too wide for the pane scrolls within the message.
  const wide = await surface(page, claude).evaluate((root) => {
    const span = [...root.querySelectorAll<HTMLElement>('[data-chat-math-inline]')].find((s) =>
      s.textContent?.includes('a30'),
    )!;
    return {
      right: span.getBoundingClientRect().right,
      edge: root.getBoundingClientRect().right,
      scrolls: span.scrollWidth > span.clientWidth,
    };
  });
  assert(wide.right <= wide.edge && wide.scrolls, JSON.stringify(wide));
  // In narrow panes the header wraps, keeping its controls inside.
  const viewport = page.viewportSize()!;
  for (const width of [viewport.width, 320, 280]) {
    await page.setViewportSize({ width, height: viewport.height });
    // Its menus wrap rather than truncate.
    await until(`header menus untruncated at ${width}px`, () =>
      surface(page, claude).evaluate((root) =>
        [...root.querySelectorAll<HTMLElement>('[data-chat-header] button *')].every(
          (el) => el.scrollWidth <= el.clientWidth,
        ),
      ),
    );
    for (const name of ['Render LaTeX', 'Chat actions', 'low effort']) {
      const button = surface(page, claude).getByRole('button', { name, exact: true });
      await until(`${name} inside the pane at ${width}px`, () =>
        button.evaluate((button) => {
          const pane = button.closest('[data-chat-pane]')!.getBoundingClientRect();
          const rect = button.getBoundingClientRect();
          return rect.width > 0 && rect.left >= pane.left && rect.right <= pane.right;
        }),
      );
    }
    if (width < viewport.width)
      assert(!(await surface(page, claude).locator('[data-chat-context]').isVisible()), `context hidden at ${width}px`);
  }
  // There the effort is still picked from the header.
  await surface(page, claude).getByRole('button', { name: 'low effort', exact: true }).click();
  await page.getByRole('menuitem', { name: 'max', exact: true }).click();
  await until('max effort from a narrow header', () =>
    chatLog('claude').some(
      (e) => (e.control as { settings?: { effortLevel?: string } } | undefined)?.settings?.effortLevel === 'max',
    ),
  );
  await surface(page, claude).getByRole('button', { name: 'max effort', exact: true }).waitFor();
  await mathToggle.click();
  await until('math source shown', async () => (await katex()) === 0);
  await page.setViewportSize(viewport);
  // A failed KaTeX load turns math back off, and turning it on retries.
  const offline = await context.newPage();
  await offline.route('**/katexRender*', (route) => route.abort());
  await offline.goto(page.url());
  await shows(offline, claude, 'Euler: $e^{i\\pi} + 1 = 0$');
  const offlineToggle = surface(offline, claude).getByRole('button', { name: 'Render LaTeX' });
  await offlineToggle.click();
  await offline.getByText("Couldn't load the LaTeX renderer", { exact: true }).waitFor();
  await until('the toggle off', async () => (await offlineToggle.getAttribute('aria-pressed')) === 'false');
  await offline.unroute('**/katexRender*');
  // The toast covers the header's corner.
  await offline.getByRole('button', { name: 'Dismiss notification' }).click();
  await offline.locator('.astryx-toast').waitFor({ state: 'detached' });
  await offlineToggle.click();
  await until(
    'math rendered after a retry',
    async () => (await surface(offline, claude).evaluate((root) => root.querySelectorAll('.katex').length)) === 3,
  );
  await offline.close();

  // An edit's path opens in the native editor.
  await say(page, claude, 'edit it');
  await shows(page, claude, 'Edited hello.txt.');
  await surface(page, claude).locator('[data-chat-path$="hello.txt"]').first().click();
  const editor = page.locator(`[data-editor-pane="${claude}"]`);
  await editor.waitFor({ state: 'visible' });
  await editor.locator('.cm-content').waitFor();
  await editor.locator('.cm-content').click();
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await editor.waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: 'Show chat', exact: true }).first().click();
  await surface(page, claude).waitFor({ state: 'visible' });

  // Esc interrupts a turn.
  await say(page, claude, 'something slow');
  await surface(page, claude).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await composer(page, claude).press('Escape');
  await shows(page, claude, 'Interrupted');

  // A prompt during a turn goes to Claude at once, which runs it after an interrupt.
  await say(page, claude, 'something slow again');
  await surface(page, claude).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await surface(page, claude)
    .locator('[data-chat-input]')
    .getByText(/^Steer the turn, or (Ctrl|Cmd)\+Enter to send now…$/)
    .waitFor();
  await say(page, claude, 'and steer it');
  await shows(page, claude, 'Sent during a turn');
  await until('the steer written', () => chatLog('claude').some((e) => e.prompt === 'and steer it'));
  await surface(page, claude).getByRole('button', { name: 'Stop', exact: true }).first().click();
  await shows(page, claude, 'You said: and steer it');
  await waitState(page, claude, 'done');

  // Ctrl+Enter during a turn sends now: the turn ends, and the message is answered.
  await say(page, claude, 'something slow once more');
  await surface(page, claude).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await clickInPlace(composer(page, claude));
  // With a command picked in the `/` menu, which takes a plain Enter.
  await page.keyboard.type('answer this now /re');
  await page.getByRole('option', { name: /review/ }).first().waitFor();
  await surface(page, claude).getByRole('button', { name: 'Send now', exact: true }).waitFor();
  // An IME still using the key (key code 229) gets it: nothing is sent.
  await composer(page, claude).evaluate((input) =>
    input.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, keyCode: 229, bubbles: true, cancelable: true }),
    ),
  );
  await settled(page);
  // Sending would have emptied the box at once.
  assert.equal((await composer(page, claude).innerText()).trim(), 'answer this now /re');
  await page.keyboard.press('Control+Enter');
  await shows(page, claude, 'Sent now');
  await until('the prompt sent now', () =>
    chatLog('claude').some((e) => e.prompt === 'answer this now /re' && e.priority === 'now'),
  );
  await shows(page, claude, 'Stopped for the next message');
  await shows(page, claude, 'You said: answer this now /re');
  await waitState(page, claude, 'done');
  // With no turn running, it sends as Enter does.
  await clickInPlace(composer(page, claude));
  await page.keyboard.type('no turn now');
  await page.keyboard.press('Control+Enter');
  await shows(page, claude, 'You said: no turn now');
  assert(chatLog('claude').some((e) => e.prompt === 'no turn now' && !e.priority));
  await waitState(page, claude, 'done');

  // send_prompt goes to the chat, and waits for its reply.
  const prompt = await page.request.post(`${url}/api/panes/${claude}/prompt`, {
    data: { prompt: 'from automation', timeout_ms: 20_000 },
  });
  assert(prompt.ok(), await prompt.text());
  const outcome = (await prompt.json()) as { started: boolean; screen: string | null };
  assert(outcome.started, JSON.stringify(outcome));
  assert.equal(outcome.screen, 'You said: from automation');

  // Background work outlives its turn: the agent waits, then resumes by itself.
  await say(page, claude, 'start background work');
  const waiting = surface(page, claude).locator('[data-chat-waiting]');
  await waiting.waitFor();
  assert.equal(await waiting.innerText(), 'Waiting on 1 shell');
  await waitState(page, claude, 'waiting');
  const listed = (await (await page.request.get(`${url}/api/agents`)).json()) as {
    pane_id: string;
    status: { background: string | null };
  }[];
  assert.equal(listed.find((a) => a.pane_id === claude)?.status.background, '1 shell');
  // Its own resumption would look like a waited-for prompt's turn.
  const busy = await page.request.post(`${url}/api/panes/${claude}/prompt`, {
    data: { prompt: 'hi', timeout_ms: 1_000 },
  });
  assert.equal(busy.status(), 409, await busy.text());
  writeFileSync(join(agents, 'background-done'), '');
  await shows(page, claude, 'The background job finished.');
  await waitState(page, claude, 'done');
  await waiting.waitFor({ state: 'detached' });

  // The terminal under the chat shows the transcript too.
  await surface(page, claude).getByRole('button', { name: 'Show the terminal', exact: true }).click();
  await surface(page, claude).waitFor({ state: 'hidden' });
  const screen = await (await page.request.get(`${url}/api/panes/${claude}/capture`)).text();
  assert(screen.includes('from automation'), screen);
  assert(screen.includes('background: 1 shell'), screen);
  await page.getByRole('button', { name: 'Show chat', exact: true }).first().click();
  await surface(page, claude).waitFor({ state: 'visible' });

  // A reply while scrolled up shows New messages, which goes once scrolled back down.
  const scroller = surface(page, claude).locator('[data-chat-scroller]');
  const newMessages = surface(page, claude).getByRole('button', { name: 'New messages', exact: true });
  await until('a scrollable chat', () => scroller.evaluate((el) => el.scrollHeight > el.clientHeight + 200));
  // It starts out following the newest message.
  await until('following the newest', () =>
    scroller.evaluate(
      (el) => el.hasAttribute('data-astryx-scroll-anchoring') && el.scrollHeight - el.scrollTop - el.clientHeight < 10,
    ),
  );
  assert(!(await newMessages.isVisible()), 'New messages while following');
  // Scrolled directly: under the pointer, a code block or formula may take the wheel.
  const scrollTo = (top: 'top' | 'bottom') =>
    scroller.evaluate((el, top) => el.scrollTo({ top: top === 'top' ? 0 : el.scrollHeight, behavior: 'instant' }), top);
  // Both ChatLayout and the scroll button unlock in their (async) scroll listeners, which show the button.
  const unlocked = () =>
    surface(page, claude).evaluate((root) => {
      const button = root.querySelector('[aria-label="Scroll to bottom"]');
      const el = root.querySelector('[data-chat-scroller]')!;
      return !el.hasAttribute('data-astryx-scroll-anchoring') && !!button && !button.closest('[inert]');
    });
  await scrollTo('top');
  await until('scrolled up', () => scroller.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight > 200));
  await until('unlocked', unlocked);
  await checkComposerDock(composer(page, claude));
  await page.emulateMedia({ forcedColors: 'active' });
  await checkComposerDock(composer(page, claude), true);
  await page.emulateMedia({ forcedColors: null });
  const away = await page.request.post(`${url}/api/panes/${claude}/prompt`, {
    data: { prompt: 'while away', timeout_ms: 20_000 },
  });
  assert(away.ok(), await away.text());
  await newMessages.waitFor();
  await scrollTo('bottom');
  await newMessages.waitFor({ state: 'hidden' });
  const atBottom = () => scroller.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight < 10);
  await until('following again', atBottom);
  // Following again, the next reply stays in view without New messages.
  const next = await page.request.post(`${url}/api/panes/${claude}/prompt`, {
    data: { prompt: 'while following', timeout_ms: 20_000 },
  });
  assert(next.ok(), await next.text());
  await shows(page, claude, 'You said: while following');
  await settled(page);
  // absence: following, the reply must not raise New messages.
  await page.waitForTimeout(300);
  assert(!(await newMessages.isVisible()), 'New messages while following');
  await until('following the reply', atBottom);
  // Clicked while the reply streams, it reaches the bottom and follows it, as ChatLayout does.
  await scrollTo('top');
  await until('scrolled up again', () => scroller.evaluate((el) => el.scrollTop < 1));
  await until('unlocked again', unlocked);
  const long = page.request.post(`${url}/api/panes/${claude}/prompt`, {
    data: { prompt: 'a long reply', timeout_ms: 20_000 },
  });
  await newMessages.click();
  await until('following the stream', () =>
    scroller.evaluate(
      (el) => el.scrollHeight - el.scrollTop - el.clientHeight < 10 && el.hasAttribute('data-astryx-scroll-anchoring'),
    ),
  );
  assert((await long).ok());
  await shows(page, claude, 'Line 59 of a long reply.');
  await until('at the end of the stream', atBottom);
  assert(!(await newMessages.isVisible()), 'New messages after following the stream');

  // /compact and /clear divide the transcript; the rows above fade, as the agent no longer sees them.
  const slash = async (text: string) => {
    await say(page, claude, text);
    // Enter may first pick the command from its menu.
    await settled(page);
    if ((await composer(page, claude).innerText()).trim()) await composer(page, claude).press('Enter');
  };
  const reset = (text: string) => surface(page, claude).locator('[data-chat-row="reset"]', { hasText: text });
  await slash('/compact');
  await reset('Context compacted').waitFor({ timeout: 20_000 });
  await slash('/clear');
  await reset('Context cleared').waitFor({ timeout: 20_000 });
  await say(page, claude, 'after the clear');
  await shows(page, claude, 'You said: after the clear');
  const opacity = (text: string) =>
    surface(page, claude)
      .locator('[data-chat-row]', { hasText: text })
      .last()
      .evaluate((row) => getComputedStyle(row).opacity);
  assert.equal(await opacity('You said: from automation'), '0.6');
  assert.equal(await opacity('Context compacted'), '0.6');
  assert.equal(await opacity('Context cleared'), '1');
  assert.equal(await opacity('You said: after the clear'), '1');
  // The pane prints it too.
  const printed = await (await page.request.get(`${url}/api/panes/${claude}/capture`)).text();
  assert(printed.includes('── context cleared ──'), printed);
  // The cleared conversation is a new session, which Resume and the TUI continue.
  const cleared = (await (await page.request.get(`${url}/api/panes/${claude}/chat`)).json()) as {
    session_id: string;
    events: { type: string; kind?: string }[];
  };
  assert.notEqual(cleared.session_id, (read as unknown as { session_id: string }).session_id);
  assert(cleared.events.some((e) => e.type === 'context_reset' && e.kind === 'cleared'));

  // A draft survives reload in its own tab.
  await composer(page, claude).click();
  await page.keyboard.type('unsent draft');
  const secondTab = await context.newPage();
  await secondTab.goto(page.url());
  await composer(secondTab, claude).waitFor();
  assert(!(await composer(secondTab, claude).innerText()).includes('unsent draft'));
  await secondTab.close();
  await page.reload();
  await surface(page, claude).waitFor();
  await surface(page, claude).getByText('unsent draft').waitFor();
  await composer(page, claude).fill('');

  // A server restart restores the transcript read-only until Resume.
  const session = cleared;
  const shutdown = await page.request.post(`${url}/api/server/shutdown`);
  assert(shutdown.ok(), await shutdown.text());
  await until(
    'the restarted server',
    async () => {
      try {
        const current = await (await page.request.get(`${url}/api/info`)).json();
        return current.pid !== info.pid;
      } catch {
        return false;
      }
    },
    30_000,
  );
  await surface(page, claude).getByRole('button', { name: 'Resume', exact: true }).waitFor({ timeout: 20_000 });
  try {
    await shows(page, claude, 'You said: from automation');
    await reset('Context cleared').waitFor();
  } catch (error) {
    const restored = await (await page.request.get(`${url}/api/panes/${claude}/chat`)).json();
    assert.fail(
      `Missing restored history (${restored.events?.length} saved events): ${await surface(page, claude).innerText()}\n${error}`,
    );
  }
  await surface(page, claude).getByRole('button', { name: 'Resume', exact: true }).click();
  await surface(page, claude)
    .getByRole('button', { name: 'Resume', exact: true })
    .waitFor({ state: 'detached', timeout: 20_000 });
  const lastArgs = () =>
    chatLog('claude')
      .filter((entry) => entry.args)
      .at(-1)!.args as string[];
  await until('the resumed agent', () => lastArgs().includes('--resume'));
  const resumed = lastArgs();
  assert(resumed.includes('--resume'), resumed.join(' '));
  assert(session.session_id && resumed.includes(session.session_id), resumed.join(' '));
  await say(page, claude, 'back again');
  await shows(page, claude, 'You said: back again');
  await shows(page, claude, 'You said: hello there');

  // Continue in the TUI: the chat goes, the agent's TUI runs in the pane.
  await surface(page, claude).getByRole('button', { name: 'Chat actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Continue in the TUI', exact: true }).click();
  await surface(page, claude).waitFor({ state: 'detached', timeout: 20_000 });
  const tui = async () => (await page.request.get(`${url}/api/panes/${claude}/capture`)).text();
  await until('the TUI', async () => (await tui()).includes(`Resumed claude session ${session.session_id}`));

  // Codex: a prompt during a turn steers it.
  const codex = await createChat(page, { pane_id: first, agent: 'codex' });
  await say(page, codex, 'something slow');
  await surface(page, codex).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await say(page, codex, 'and also this');
  await shows(page, codex, 'Sent during a turn');
  await until('the steer', () => chatLog('codex').some((e) => e.steer === 'and also this'));
  await surface(page, codex).getByRole('button', { name: 'Stop', exact: true }).first().click();
  await shows(page, codex, 'Interrupted');
  // Send now, as touch screens do: Codex's turn is interrupted, then the message starts one.
  await say(page, codex, 'something slow');
  await surface(page, codex).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await clickInPlace(composer(page, codex));
  await page.keyboard.type('now please');
  await surface(page, codex).getByRole('button', { name: 'Send now', exact: true }).click();
  await shows(page, codex, 'Stopped for the next message');
  await shows(page, codex, 'You said: now please');
  await waitState(page, codex, 'done');
  await say(page, codex, 'ask permission');
  await surface(page, codex).getByRole('button', { name: 'Allow once', exact: true }).click();
  await shows(page, codex, 'There is **hello.txt**'.replace(/\*/g, ''));
  // Its mode changes with the next turn, keeping the sandbox Codex merged from the user's config.
  const codexMode = (name: string) => surface(page, codex).getByRole('button', { name, exact: true });
  await codexMode('Auto').click();
  await page.getByRole('menuitem', { name: 'Ask', exact: true }).click();
  await say(page, codex, 'hello codex');
  await codexMode('Ask').waitFor();
  const switched = chatLog('codex').findLast((e) => e.mode)?.mode as Record<string, unknown>;
  assert.equal(switched.approvalPolicy, 'untrusted');
  assert.equal(switched.approvalsReviewer, 'user');
  assert.deepEqual(switched.sandboxPolicy, {
    type: 'workspaceWrite',
    writableRoots: ['/fake-root'],
    networkAccess: true,
  });
  // A nearly full context shows as a warning.
  await say(page, codex, 'full context');
  const codexContext = surface(page, codex).locator('[data-chat-context]');
  await until('the full context', async () => (await codexContext.textContent()) === '850k / 1M · 85%');
  assert.match((await codexContext.getAttribute('class')) ?? '', /\btext-warning\b/);

  // A model without efforts, named as it resolves, offers none.
  const haiku = await createChat(page, {
    pane_id: first,
    agent: 'claude',
    model: 'fake-haiku-1',
    prompt: 'hello haiku',
  });
  await shows(page, haiku, 'You said: hello haiku');
  await until('the model read as taking no effort', async () => {
    const read = (await (await page.request.get(`${url}/api/panes/${haiku}/chat`)).json()) as {
      events: { type: string; info?: { efforts: string[] | null } }[];
    };
    return read.events.some((e) => e.type === 'session_info' && e.info?.efforts?.length === 0);
  });
  assert.equal(
    await surface(page, haiku)
      .getByRole('button', { name: /effort$/ })
      .count(),
    0,
  );
  await surface(page, haiku).getByRole('button', { name: 'Chat actions', exact: true }).click();
  assert.equal(await page.getByRole('menuitem', { name: /^Effort/ }).count(), 0);
  await page.getByRole('menuitem', { name: 'End the chat and close the pane', exact: true }).click();
  await page.locator(`[data-pane-id="${haiku}"]`).first().waitFor({ state: 'detached', timeout: 20_000 });

  // Ctrl+C stops a turn, else clears the input, else closes the pane when pressed twice.
  const keys = await createChat(page, { pane_id: first, agent: 'claude', prompt: 'hello keys' });
  await shows(page, keys, 'You said: hello keys');
  await waitState(page, keys, 'done');
  const keysInput = composer(page, keys);
  const hint = surface(page, keys).locator('[data-chat-hint]');
  const paneOf = (pane: string) => page.locator(`[data-pane-id="${pane}"]`).first();
  await say(page, keys, 'something slow');
  await surface(page, keys).getByRole('button', { name: 'Stop', exact: true }).waitFor();
  await keysInput.press('Control+c');
  await shows(page, keys, 'Interrupted');
  await waitState(page, keys, 'done');
  assert.equal(await hint.count(), 0, 'stopping a turn arms nothing');
  // The stop didn't count: the next press only arms, and the hint times out.
  await keysInput.press('Control+c');
  await hint.getByText('Press Ctrl+C again to close', { exact: true }).waitFor();
  await hint.waitFor({ state: 'detached', timeout: 5_000 });
  await keysInput.press('Control+c');
  await hint.getByText('Press Ctrl+C again to close', { exact: true }).waitFor();
  // Another key disarms.
  await keysInput.press('ArrowLeft');
  await hint.waitFor({ state: 'detached', timeout: 5_000 });
  // The empty hint's live region takes no room.
  const status = surface(page, keys).locator('[data-chat-status]');
  assert.equal(await status.evaluate((node) => node.getBoundingClientRect().height), 0);
  // A layout without Latin letters: Ctrl+C by its key's position.
  await keysInput.evaluate((input) =>
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'с', code: 'KeyC', ctrlKey: true, bubbles: true })),
  );
  await hint.getByText('Press Ctrl+C again to close', { exact: true }).waitFor();
  await keysInput.press('ArrowLeft');
  await hint.waitFor({ state: 'detached', timeout: 5_000 });
  // A held key is one press: its repeats only arm.
  await page.keyboard.down('Control');
  for (let i = 0; i < 3; i++) await page.keyboard.down('c');
  await page.keyboard.up('c');
  await page.keyboard.up('Control');
  await hint.getByText('Press Ctrl+C again to close', { exact: true }).waitFor();
  // Closing would be a control command, ahead of settled's ping.
  await settled(page);
  assert.equal(await paneOf(keys).count(), 1, 'a held Ctrl+C keeps the pane');
  await keysInput.press('ArrowLeft');
  await hint.waitFor({ state: 'detached', timeout: 5_000 });
  // Text is cleared.
  await page.keyboard.type('a draft');
  await keysInput.press('Control+c');
  await until('the input cleared', async () => (await keysInput.innerText()).trim() === '');
  assert.equal(await hint.count(), 0);
  // A selection, in the transcript or the input, leaves Ctrl+C to copying.
  await page.keyboard.type('keep me');
  for (const where of ['transcript', 'input']) {
    const focused = await keysInput.evaluate((input, where) => {
      const node =
        where === 'input'
          ? input
          : [...input.closest('[data-chat-pane]')!.querySelectorAll('*')].find(
              (el) => !el.children.length && el.textContent?.includes('You said: hello keys'),
            )!;
      document.getSelection()!.selectAllChildren(node);
      return document.activeElement === input;
    }, where);
    assert(focused, `the input kept focus with a selection in the ${where}`);
    await page.keyboard.press('Control+c');
    await page.keyboard.press('Control+c');
    assert.equal(await hint.count(), 0, `a selection in the ${where}`);
    assert((await keysInput.innerText()).includes('keep me'), where);
  }
  await keysInput.evaluate((input) => document.getSelection()!.collapse(input, 0));
  await keysInput.press('Control+c');
  await until('the input cleared', async () => (await keysInput.innerText()).trim() === '');
  // Idle and empty, a second press ends the chat and closes its pane.
  await keysInput.press('Control+c');
  await hint.getByText('Press Ctrl+C again to close', { exact: true }).waitFor();
  await keysInput.press('Control+c');
  await paneOf(keys).waitFor({ state: 'detached', timeout: 20_000 });

  // A task's chat doesn't close; Ctrl+D in an empty input closes others too.
  const owned = await createChat(page, { pane_id: first, agent: 'claude', prompt: 'hello task' });
  await shows(page, owned, 'You said: hello task');
  await waitState(page, owned, 'done');
  const setTasks = (pane: string | null) =>
    page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.setState({
        // Enough of a task for the status bar's task dots too.
        tasks: pane
          ? [
              {
                id: 999,
                phase: 'running',
                attention: null,
                steps: [{ kind: 'implement', launched: true }],
                planner_pane: null,
                implementer_pane: pane,
              },
            ]
          : [],
      });
    }, pane);
  await setTasks(owned);
  const ownedInput = composer(page, owned);
  const ownedHint = surface(page, owned).locator('[data-chat-hint]');
  await ownedInput.click();
  await ownedInput.press('Control+c');
  await ownedHint.getByText('This chat belongs to a task', { exact: true }).waitFor();
  await ownedInput.press('Control+c');
  // Closing would be a control command, ahead of settled's ping.
  await settled(page);
  await ownedHint.getByText('This chat belongs to a task', { exact: true }).waitFor();
  assert.equal(await paneOf(owned).count(), 1, "the task's chat stays");
  await setTasks(null);
  await ownedInput.press('Control+d');
  await ownedHint.getByText('Press Ctrl+D again to close', { exact: true }).waitFor();
  await ownedInput.press('Control+d');
  await paneOf(owned).waitFor({ state: 'detached', timeout: 20_000 });

  // An agent that died leaves an ended chat, which Ctrl+C still closes.
  const crashed = await createChat(page, { pane_id: first, agent: 'claude', prompt: 'hello ended' });
  await shows(page, crashed, 'You said: hello ended');
  await waitState(page, crashed, 'done');
  await say(page, crashed, 'crash now');
  await shows(page, crashed, "The agent isn't running");
  // As a restart mid-turn leaves it: a turn still running in the ended chat.
  await page.evaluate(async (pane) => {
    const { chatConnection } = await import('/src/lib/chat/connection.ts' as string);
    const connection = chatConnection(pane);
    connection.state.view.running = true;
    connection.state.view.version++;
    connection.emit({ view: connection.state.view });
  }, crashed);
  const crashedInput = composer(page, crashed);
  await crashedInput.focus();
  await page.keyboard.press('Control+c');
  await surface(page, crashed)
    .locator('[data-chat-hint]')
    .getByText('Press Ctrl+C again to close', { exact: true })
    .waitFor();
  await page.keyboard.press('Control+c');
  await paneOf(crashed).waitFor({ state: 'detached', timeout: 20_000 });

  // Antigravity CLI over ACP, ending the chat.
  const agy = await createChat(page, { pane_id: first, agent: 'agy', prompt: 'hello agy' });
  await shows(page, agy, 'You said: hello agy');
  await until(
    'the context over ACP',
    async () => (await surface(page, agy).locator('[data-chat-context]').textContent()) === '42k / 1M · 4%',
  );
  await surface(page, agy).getByRole('button', { name: 'Chat actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'End the chat and close the pane', exact: true }).click();
  await surface(page, agy).waitFor({ state: 'detached', timeout: 20_000 });
  await page.locator(`[data-pane-id="${agy}"]`).first().waitFor({ state: 'detached', timeout: 20_000 });

  // Grok Build over ACP: `grok agent stdio`, with auto mode asked for when the session opens.
  const grok = await createChat(page, { pane_id: first, agent: 'grok', prompt: 'hello grok' });
  await shows(page, grok, 'You said: hello grok');
  const grokSession = chatLog('grok').find((e) => e.session)?.session as Record<string, unknown>;
  assert.deepEqual(grokSession._meta, { autoMode: true });
  assert.deepEqual(chatLog('grok')[0].args, []);
  await surface(page, grok).getByRole('button', { name: 'Chat actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'End the chat', exact: true }).click();
  await surface(page, grok).waitFor({ state: 'detached', timeout: 20_000 });
  // Closed, so later steps' splits leave the first pane room.
  assert((await page.request.delete(`${url}/api/panes/${grok}`)).ok());
  await page.locator(`[data-pane-id="${grok}"]`).first().waitFor({ state: 'detached' });

  // New chat (prefix + A) lists the installed agents, the default first; Enter starts one beside the active pane.
  const started = (agent: string) => chatLog(agent).filter((entry) => entry.args).length;
  const picker = page.getByRole('dialog', { name: 'New chat', exact: true });
  const openNewChat = async (keys: () => Promise<void>) => {
    await page.locator(`[data-pane-terminal]`).first().click();
    await keys();
    await page.getByRole('heading', { name: 'New chat', exact: true }).waitFor();
  };
  const prefixA = async () => {
    await page.keyboard.press('Control+a');
    await page.keyboard.press('Shift+A');
  };
  await openNewChat(prefixA);
  const choices = picker.getByRole('list').getByRole('button');
  assert.deepEqual(
    await choices.evaluateAll((buttons) =>
      buttons.map((button) => button.getAttribute('aria-label') ?? button.textContent?.trim()),
    ),
    ['Codex', 'Claude Code', 'Antigravity CLI', 'Grok Build'],
  );
  await picker.getByRole('button', { name: 'Codex', exact: true }).and(picker.locator(':focus')).waitFor();
  // The selection shows focus, without a ring as well.
  const rings = await page.evaluate(() => {
    const out: string[] = [];
    for (let el = document.activeElement; el && el.tagName !== 'DIALOG'; el = el.parentElement)
      for (const pseudo of [null, '::before', '::after']) {
        const style = getComputedStyle(el, pseudo);
        if (style.outlineStyle !== 'none' && style.outlineWidth !== '0px') out.push(`${el.tagName}${pseudo ?? ''}`);
      }
    return out;
  });
  assert.deepEqual(rings, []);
  let before = started('codex');
  await page.keyboard.press('Enter');
  await picker.waitFor({ state: 'hidden' });
  await until('new-chat', () => started('codex') > before);

  // The palette's New chat opens the same menu; arrow keys pick another agent.
  await openNewChat(async () => {
    await page.keyboard.press('Control+a');
    await page.keyboard.press(':');
    await page.keyboard.type('New chat');
    await page.keyboard.press('Enter');
  });
  before = started('claude');
  await page.keyboard.press('ArrowDown');
  await picker.getByRole('button', { name: 'Claude Code', exact: true }).and(picker.locator(':focus')).waitFor();
  await page.keyboard.press('Enter');
  await until('new-chat claude', () => started('claude') > before);

  // The status bar's chat button hides and shows the active pane's chat, or starts one.
  const activeChat = () =>
    page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      const win = session.windows[session.active_window];
      const pane = win.panes[win.active_pane];
      return pane.chat ? (pane.id as string) : null;
    });
  await until('the new chat is active', async () => (await activeChat()) !== null);
  const activeChatPane = (await activeChat())!;
  await surface(page, activeChatPane).waitFor();
  const chatButton = page
    .getByRole('toolbar', { name: 'Terminal controls' })
    .getByRole('button', { name: 'Chat', exact: true });
  const chatMenu = async (item: string) => {
    await chatButton.click();
    await page.getByRole('menuitem', { name: item, exact: true }).click();
  };
  await chatMenu('Hide chat');
  await until(
    'the chat hidden',
    async () => (await surface(page, activeChatPane).getAttribute('aria-hidden')) === 'true',
  );
  await chatMenu('Show chat');
  await until(
    'the chat shown',
    async () => (await surface(page, activeChatPane).getAttribute('aria-hidden')) !== 'true',
  );
  before = started('agy');
  await chatMenu('Antigravity CLI');
  await until('a chat from the button', () => started('agy') > before);

  await page.setViewportSize({ width: 700, height: 900 });
  const narrowTools = page.getByRole('toolbar', { name: 'Terminal controls' }).getByRole('button', { name: 'Tools' });
  await narrowTools.click();
  await page.getByRole('menuitem', { name: 'Hide chat', exact: true }).waitFor();
  await page.getByRole('menuitem', { name: 'Codex', exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await page.setViewportSize({ width: 1300, height: 900 });

  // The no-agent config still offers the toggle over existing chats.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.setState((state: { config: object }) => ({ config: { ...state.config, chat_agents: [] } }));
  });
  await chatMenu('Hide chat');
  await page.locator(`[data-pane-id="${first}"] [data-pane-terminal]`).click();
  await chatButton.waitFor({ state: 'hidden' });
  await prefixA();
  await page
    .getByRole('region', { name: 'Notifications' })
    .getByText(/No chat agent is installed/)
    .waitFor();
  assert.equal(await picker.count(), 0);

  assert.deepEqual(errors, []);
  await context.close();
} finally {
  await browser.close();
}

// On a phone, the composer sits above the dock.
const phone = await launchBrowser(webkit);
try {
  const context = await phone.newContext({ ...devices['iPhone 15'] });
  const page = await context.newPage();
  await signIn(page);
  const pane = await firstPane(page);
  const response = await page.request.post(`${url}/api/chats`, {
    data: { session_id: null, pane_id: pane, window: true, agent: 'claude' },
  });
  assert(response.ok(), await response.text());
  const { pane_id } = (await response.json()) as { pane_id: string };
  await surface(page, pane_id).waitFor({ state: 'visible', timeout: 20_000 });
  const input = surface(page, pane_id).getByRole('textbox', { name: 'Message', exact: true });
  assert.equal(await input.evaluate((node) => node.tagName.toLowerCase()), 'textarea');
  await checkComposerDock(input);
  await input.tap();
  await page.keyboard.type('hi from a phone');
  await page.keyboard.press('Enter');
  await shows(page, pane_id, 'You said: hi from a phone');
  const inputBox = await input.boundingBox();
  const dock = await page.locator('[data-phone-dock]').boundingBox();
  assert(inputBox && dock && inputBox.y + inputBox.height <= dock.y + 1, JSON.stringify({ inputBox, dock }));
  const chatButton = page.getByRole('toolbar', { name: 'Quick actions' }).getByRole('button', { name: 'Chat' });
  const chatMenu = page.getByRole('dialog', { name: 'Chat', exact: true });
  // A tap while the last sheet still slides out can leave the new one off-screen.
  const openChatMenu = async () => {
    await chatMenu.waitFor({ state: 'detached' });
    await chatButton.tap();
  };
  await openChatMenu();
  await chatMenu.getByRole('button', { name: 'Hide chat', exact: true }).tap();
  await until(
    'the phone dock hid the chat',
    async () => (await surface(page, pane_id).getAttribute('aria-hidden')) === 'true',
  );
  await openChatMenu();
  await chatMenu.getByRole('button', { name: 'Show chat', exact: true }).tap();
  await until(
    'the phone dock showed the chat',
    async () => (await surface(page, pane_id).getAttribute('aria-hidden')) !== 'true',
  );
  await openChatMenu();
  const before = chatLog('codex').filter((entry) => entry.args).length;
  await chatMenu.getByRole('button', { name: 'Codex', exact: true }).tap();
  await until('a chat from the phone dock', () => chatLog('codex').filter((entry) => entry.args).length > before);
  await context.close();
} finally {
  await phone.close();
}
console.log('chat browser test passed');
