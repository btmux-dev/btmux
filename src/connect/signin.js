// Passkey enrollment and sign-in for oodi connect (connect/passkeys.rs) and
// team mode (team/mod.rs), whose pages name their endpoints on <main>.
'use strict';

const endpoints = () => ({
  session: '/connect/session',
  loginStart: '/connect/passkeys/login/start',
  loginFinish: '/connect/passkeys/login/finish',
  ...document.querySelector('main')?.dataset,
});

const showStatus = (text) => {
  document.getElementById('status').textContent = text;
};

async function post(path, body) {
  const response = await fetch(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body ?? {}),
    cache: 'no-store',
  });
  if (!response.ok) throw new Error((await response.text()) || `HTTP ${response.status}`);
  return response.status === 204 ? null : response.json();
}

// The server speaks WebAuthn's JSON forms (base64url for binary fields).
const base64url = {
  decode(text) {
    const base64 = text.replace(/-/g, '+').replace(/_/g, '/');
    const binary = atob(base64 + '='.repeat((4 - (base64.length % 4)) % 4));
    return Uint8Array.from(binary, (c) => c.charCodeAt(0)).buffer;
  },
  encode(buffer) {
    let binary = '';
    for (const byte of new Uint8Array(buffer)) binary += String.fromCharCode(byte);
    return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  },
};

function creationOptions(json) {
  if (PublicKeyCredential.parseCreationOptionsFromJSON) return PublicKeyCredential.parseCreationOptionsFromJSON(json);
  return {
    ...json,
    challenge: base64url.decode(json.challenge),
    user: { ...json.user, id: base64url.decode(json.user.id) },
    excludeCredentials: (json.excludeCredentials ?? []).map((c) => ({ ...c, id: base64url.decode(c.id) })),
  };
}

function requestOptions(json) {
  if (PublicKeyCredential.parseRequestOptionsFromJSON) return PublicKeyCredential.parseRequestOptionsFromJSON(json);
  return {
    ...json,
    challenge: base64url.decode(json.challenge),
    allowCredentials: (json.allowCredentials ?? []).map((c) => ({ ...c, id: base64url.decode(c.id) })),
  };
}

function credentialJSON(credential) {
  if (credential.toJSON) return credential.toJSON();
  const response = {};
  for (const name of ['clientDataJSON', 'attestationObject', 'authenticatorData', 'signature', 'userHandle']) {
    if (credential.response[name]) response[name] = base64url.encode(credential.response[name]);
  }
  return {
    id: credential.id,
    rawId: base64url.encode(credential.rawId),
    type: credential.type,
    response,
    clientExtensionResults: credential.getClientExtensionResults(),
  };
}

function failed(error) {
  showStatus(error.name === 'NotAllowedError' ? 'The passkey prompt was dismissed. Try again.' : error.message);
}

async function enroll(button) {
  // The code arrives in the fragment, which never reaches a server or a log.
  const code = new URLSearchParams(location.hash.slice(1)).get('code');
  history.replaceState(null, '', location.pathname);
  if (!code) {
    showStatus('This link has no enrollment code. Ask for a new one.');
    button.disabled = true;
    return;
  }
  let started;
  button.addEventListener('click', async () => {
    button.disabled = true;
    showStatus('');
    try {
      // A dismissed prompt keeps the started enrollment for a retry.
      started ??= await post('/connect/passkeys/register/start', { code });
      const credential = await navigator.credentials.create({ publicKey: creationOptions(started.options.publicKey) });
      await post('/connect/passkeys/register/finish', { id: started.id, credential: credentialJSON(credential) });
      showStatus('Passkey added. Opening oodi…');
      location.replace('/');
    } catch (error) {
      failed(error);
      button.disabled = false;
    }
  });
}

// This page stands in for whatever URL asked for a sign-in, where a reload then
// opens it; at its own address, go where the app was (`?then=`), else home.
function proceed() {
  if (location.pathname !== '/connect/login') {
    location.reload();
    return;
  }
  location.replace(returnTo(new URLSearchParams(location.search).get('then')));
}

// Where `?then=` leads, resolved as the browser would, if on this site;
// else home. Checking the parsed URL, not the text, is what catches values
// the parser rewrites (tabs and newlines dropped, backslashes as slashes).
function returnTo(then) {
  try {
    const target = new URL(then ?? '/', location.origin);
    if (target.origin === location.origin && /^https?:$/.test(target.protocol)) return target.href;
  } catch {}
  return new URL('/', location.origin).href;
}

async function login(button) {
  // `?reauth` asks for a fresh sign-in even with a session, as changes over
  // the relay require.
  const reauth = new URLSearchParams(location.search).has('reauth');
  // A Strict cookie stays home on cross-site navigations (a link from chat):
  // if this browser is signed in after all, a same-site reload sends it.
  const api = endpoints();
  if (!reauth && (await fetch(api.session, { cache: 'no-store' })).status === 204) {
    proceed();
    return;
  }
  button.addEventListener('click', async () => {
    button.disabled = true;
    showStatus('');
    try {
      const started = await post(api.loginStart);
      const credential = await navigator.credentials.get({ publicKey: requestOptions(started.options.publicKey) });
      await post(api.loginFinish, { ceremony: started.ceremony, credential: credentialJSON(credential) });
      proceed();
    } catch (error) {
      failed(error);
      button.disabled = false;
    }
  });
}

// Team mode's first admin: the access token (or a setup link from
// `oodi team-setup`, whose code is in the fragment), a name, and a passkey.
function bootstrap(form) {
  const api = endpoints();
  const button = form.querySelector('button');
  // Like enrollment codes, kept out of servers and logs, and the address bar.
  const setup = new URLSearchParams(location.hash.slice(1)).get('setup');
  if (location.hash) history.replaceState(null, '', location.pathname + location.search);
  const token = form.elements.namedItem('token');
  if (setup) {
    token.required = false;
    token.closest('label').hidden = true;
  }
  let started;
  let sent;
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    button.disabled = true;
    showStatus('');
    const fields = {
      ...(setup ? { setup } : { token: token.value.trim() }),
      name: form.elements.namedItem('display-name').value.trim(),
      email: form.elements.namedItem('email').value.trim(),
    };
    try {
      const key = JSON.stringify(fields);
      if (sent !== key) started = undefined;
      started ??= await post(api.bootstrapStart, fields);
      sent = key;
      let credential;
      try {
        credential = await navigator.credentials.create({ publicKey: creationOptions(started.options.publicKey) });
      } catch (error) {
        // Only a dismissed prompt keeps the enrollment for a retry.
        if (error.name !== 'NotAllowedError') started = undefined;
        throw error;
      }
      // Finishing spends it, whatever the answer: a retry starts afresh.
      const { ceremony } = started;
      started = undefined;
      await post(api.bootstrapFinish, { ceremony, credential: credentialJSON(credential) });
      showStatus('Passkey added. Opening oodi…');
      proceed();
    } catch (error) {
      failed(error);
      button.disabled = false;
    }
  });
}

document.addEventListener('DOMContentLoaded', () => {
  // Passkeys are bound to one address; elsewhere they can't work.
  const origin = document.querySelector('main')?.dataset.origin;
  if (origin && origin !== location.origin) {
    for (const control of document.querySelectorAll('button, input')) control.disabled = true;
    const link = document.createElement('a');
    link.href = origin + '/';
    link.textContent = origin;
    const status = document.getElementById('status');
    status.textContent = 'Sign in at ';
    status.append(link, '.');
    return;
  }
  if (!window.PublicKeyCredential) {
    showStatus('This browser has no passkey support.');
    return;
  }
  const enrollButton = document.getElementById('enroll');
  const loginButton = document.getElementById('login');
  const bootstrapForm = document.getElementById('bootstrap');
  if (enrollButton) enroll(enrollButton);
  if (loginButton) login(loginButton).catch(failed);
  if (bootstrapForm) bootstrap(bootstrapForm);
});
