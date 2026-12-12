import { useStore } from '../state/store';

/**
 * The server's passkey sign-in page (`/connect/login`: oodi connect's, or
 * team mode's), returning to this page once signed in.
 */
export function signInPath(): string {
  const then = location.pathname + location.search + location.hash;
  return `/connect/login?then=${encodeURIComponent(then)}`;
}

/**
 * Ends this browser's team session on the server, then shows the sign-in
 * page. On failure it stays, so the session isn't left valid unnoticed.
 */
export async function signOut() {
  let error: string;
  try {
    const response = await fetch('/team/logout', { method: 'POST', cache: 'no-store' });
    if (response.ok) {
      location.assign('/connect/login');
      return;
    }
    error = (await response.text()) || `HTTP ${response.status}`;
  } catch {
    error = "Couldn't reach oodi";
  }
  useStore.getState().showToast("Couldn't sign out; try again", 'error', { body: error });
}
