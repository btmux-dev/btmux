// browser-test-stack: team bootstrap
/**
 * Team mode in Chromium with virtual authenticators: setting up the first
 * admin with the access token or a setup link, members signing in and out
 * with passkeys, and
 * what the token and members may no longer do.
 */
import assert from 'node:assert/strict';
import type { Page } from 'playwright';
import { addAuthenticator, launchBrowser, signInAs, step, teamMembers } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
const { Ada, Bob } = teamMembers();

type Init = { method?: string; headers?: Record<string, string>; body?: string };
/** A request from the page, with its cookies. */
const status = (page: Page, path: string, init: Init = {}) =>
  page.evaluate(
    ([path, init]) => fetch(path, { cache: 'no-store', ...init }).then((r) => r.status),
    [path, init] as const,
  );
const me = (page: Page) =>
  page.evaluate(() => fetch('/api/team/me', { cache: 'no-store' }).then((r) => r.json())) as Promise<{
    name: string;
    role: string;
  }>;
const terminal = (page: Page) => page.getByLabel('Terminal').first().waitFor({ state: 'attached', timeout: 15_000 });
const signInButton = (page: Page) => page.getByRole('button', { name: 'Sign in with a passkey' });
const json = { 'Content-Type': 'application/json' };

const browser = await launchBrowser();
try {
  const context = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const admin = await context.newPage();
  await addAuthenticator(admin);

  await step('with no admin, the token or a setup link sets up the first one', async () => {
    await admin.goto(`${url}/s/0`);
    await admin.waitForURL(/\/connect\/login\?then=/);
    const form = admin.locator('#bootstrap');
    await form.getByLabel('Access token').fill('not-the-token');
    await form.getByLabel('Your name').fill('Root');
    await form.getByRole('button', { name: "Create the admin's passkey" }).click();
    await admin.getByText('The access token is incorrect.').waitFor();

    // A setup link stands in for the token, which a relay refuses.
    const link = await fetch(`${url}/api/team/setup`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${token}` },
    });
    assert.equal(link.status, 200);
    const { url: setupUrl } = (await link.json()) as { url: string };
    assert(setupUrl.startsWith(`${url}/connect/login#setup=`), setupUrl);
    await admin.goto(setupUrl);
    await form.getByLabel('Your name').waitFor();
    assert(!(await form.getByLabel('Access token').isVisible()), 'the token is still asked for');
    assert.equal(new URL(admin.url()).hash, '', 'the code stayed in the address');

    // A failed finish is retried from the start, without editing the form.
    let starts = 0;
    let finishes = 0;
    admin.on('request', (r) => {
      if (r.url().endsWith('/team/bootstrap/start')) starts++;
    });
    await admin.route('**/team/bootstrap/finish', (route) => {
      finishes++;
      return finishes === 1
        ? route.fulfill({ status: 503, contentType: 'text/plain', body: 'Try again later.' })
        : route.continue();
    });
    await form.getByLabel('Your name').fill('Root');
    await form.getByLabel('Email (optional)').fill('root@example.com');
    await form.getByRole('button', { name: "Create the admin's passkey" }).click();
    await admin.getByText('Try again later.').waitFor();
    await form.getByRole('button', { name: "Create the admin's passkey" }).click();
    await admin.waitForURL(`${url}/`);
    await terminal(admin);
    assert.deepEqual({ starts, finishes }, { starts: 2, finishes: 2 });
    await admin.unroute('**/team/bootstrap/finish');
    const { name, email, role } = (await me(admin)) as { name: string; email: string; role: string };
    assert.deepEqual({ name, email, role }, { name: 'Root', email: 'root@example.com', role: 'admin' });
    const cookies = await context.cookies();
    assert(
      cookies.some((c) => c.name === '__Host-oodi_member' && c.httpOnly && c.secure && c.sameSite === 'Strict'),
      'expected a Strict, HttpOnly, Secure member session cookie',
    );
    assert(!cookies.some((c) => c.name.startsWith('oodi_auth_')), 'the token became a cookie');
    // The code was spent.
    const spent = await fetch(`${url}/team/bootstrap/start`, {
      method: 'POST',
      headers: { ...json, Origin: url },
      body: JSON.stringify({ setup: new URL(setupUrl).hash.slice('#setup='.length), name: 'Mallory' }),
    });
    assert.equal(spent.status, 401);
  });

  await step('once an admin can sign in, the token sets up no other', async () => {
    const response = await fetch(`${url}/team/bootstrap/start`, {
      method: 'POST',
      headers: { ...json, Origin: url },
      body: JSON.stringify({ token, name: 'Mallory' }),
    });
    assert.equal(response.status, 409);
    const fresh = await browser.newPage();
    await fresh.goto(url);
    await signInButton(fresh).waitFor();
    assert.equal(await fresh.locator('#bootstrap').count(), 0, 'the setup form is still offered');
    await fresh.close();
  });

  await step('the token signs no browser in, but works as Bearer', async () => {
    const basic = `Basic ${Buffer.from(`oodi:${token}`).toString('base64')}`;
    for (const headers of [{ Authorization: basic }, { Cookie: `oodi_auth_0=${token}` }, {}]) {
      const response = await fetch(`${url}/api/sessions`, { headers });
      assert.equal(response.status, 401, JSON.stringify(headers));
      assert.equal(response.headers.get('x-oodi-login'), 'passkey');
      assert.equal(response.headers.get('www-authenticate'), null);
    }
    const bearer = await fetch(`${url}/api/sessions`, { headers: { Authorization: `Bearer ${token}` } });
    assert.equal(bearer.status, 200);
    assert.equal(bearer.headers.get('set-cookie'), null);
    // Pairing links would sign in with the token.
    for (const [method, path] of [
      ['POST', '/api/pair'],
      ['GET', '/pair?code=x'],
    ]) {
      const response = await fetch(`${url}${path}`, { method, headers: { Authorization: `Bearer ${token}` } });
      assert.equal(response.status, 403, `${method} ${path}`);
    }
  });

  let ada: Page;
  let bob: Page;
  await step('members sign in with their passkeys', async () => {
    ada = await signInAs(browser, url, Ada);
    bob = await signInAs(browser, url, Bob);
    assert.equal((await me(ada)).name, 'Ada');
    assert.equal((await me(bob)).name, 'Bob');
    assert.equal((await me(bob)).role, 'member');
  });

  await step('signing in returns only to this origin', async () => {
    const login = (then: string) => `${url}/connect/login?then=${encodeURIComponent(then)}`;
    // Signed in already, so the page goes on by itself.
    await bob.goto(login('/s/0?x=1#frag'));
    await bob.waitForURL(`${url}/s/0?x=1#frag`, { waitUntil: 'commit' });
    for (const then of ['/\t/example.com/', '//example.com/', 'https://example.com/', 'javascript:alert(1)']) {
      await bob.goto(login(then));
      await bob.waitForURL(`${url}/`, { waitUntil: 'commit' });
    }
    await terminal(bob);
  });

  await step('only admins upgrade or shut down the server', async () => {
    const upgrade = { method: 'POST', headers: json, body: JSON.stringify({ executable: '/nonexistent/oodi' }) };
    assert.equal(await status(ada, '/api/server/upgrade', upgrade), 403);
    assert.equal(await status(ada, '/api/server/shutdown', { method: 'POST' }), 403);
    // Past the check, the bogus binary is refused.
    assert.equal(await status(admin, '/api/server/upgrade', upgrade), 409);
    const bearer = await fetch(`${url}/api/server/upgrade`, {
      method: 'POST',
      headers: { ...json, Authorization: `Bearer ${token}` },
      body: upgrade.body,
    });
    assert.equal(bearer.status, 409);
  });

  await step('signing out revokes only that member’s session', async () => {
    const signOut = async () => {
      await ada.locator('[data-pane-terminal]').first().click();
      await ada.keyboard.press('Control+a');
      await ada.keyboard.type(':');
      const palette = ada.getByRole('dialog');
      await palette.getByRole('combobox').first().fill('sign out');
      await palette.getByRole('option').first().filter({ hasText: 'Sign out' }).waitFor();
      await ada.keyboard.press('Enter');
    };
    // A failed sign-out says so and stays signed in.
    await ada.route('**/team/logout', (route) => route.fulfill({ status: 503, body: 'Unavailable' }));
    await signOut();
    await ada.getByText("Couldn't sign out; try again", { exact: true }).waitFor();
    assert.equal(await status(ada, '/api/sessions'), 200);
    await ada.unroute('**/team/logout');

    const cookie = (await ada.context().cookies()).find((c) => c.name === '__Host-oodi_member');
    assert(cookie, 'no member cookie');
    const replay = () => fetch(`${url}/api/sessions`, { headers: { Cookie: `${cookie.name}=${cookie.value}` } });
    assert.equal((await replay()).status, 200);
    await signOut();
    await signInButton(ada).waitFor();
    assert.equal(await status(ada, '/api/sessions'), 401);
    // The cookie it had is no good anywhere now.
    assert.equal((await replay()).status, 401);
    assert.equal(await status(bob, '/api/sessions'), 200);
    // And back in.
    await signInButton(ada).click();
    await ada.waitForURL(`${url}/`);
    await terminal(ada);
    assert.equal((await me(ada)).name, 'Ada');
  });

  await step('team mode turns off oodi connect’s owner passkeys', async () => {
    assert.equal(await status(admin, '/api/connect/passkeys'), 409);
  });

  await step('a passkey of no member signs nobody in', async () => {
    const stranger = await browser.newPage();
    await addAuthenticator(stranger, { ...Ada, credentialId: Buffer.from('stranger').toString('base64') });
    await stranger.goto(url);
    await signInButton(stranger).click();
    await stranger.getByText("This passkey isn't enrolled for a member here.").waitFor();
    assert.equal(await status(stranger, '/api/sessions'), 401);
    await stranger.close();
  });
} finally {
  await browser.close();
}
