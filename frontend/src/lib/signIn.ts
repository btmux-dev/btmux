/**
 * The server's passkey sign-in page (`/connect/login`: oodi connect's, or
 * team mode's), returning to this page once signed in.
 */
export function signInPath(): string {
  const then = location.pathname + location.search + location.hash;
  return `/connect/login?then=${encodeURIComponent(then)}`;
}

/** Ends this browser's team session and shows the sign-in page. */
export async function signOut() {
  await fetch('/team/logout', { method: 'POST', cache: 'no-store' }).catch(() => {});
  location.assign('/connect/login');
}
