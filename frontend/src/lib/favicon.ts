// Chrome rasterizes an SVG favicon once, in the browser's color scheme, and
// redraws it only for a new URL: give it one when the scheme changes.
export function followColorSchemeInFavicon() {
  matchMedia('(prefers-color-scheme: dark)').addEventListener('change', (event) => {
    const link = document.querySelector<HTMLLinkElement>('link[rel="icon"][type="image/svg+xml"]');
    if (link) link.href = `/favicon.svg?${event.matches ? 'dark' : 'light'}`;
  });
}
