// Chrome rasterizes an SVG favicon in the browser's color scheme and keeps
// the bitmap per URL, across visits, so each scheme gets its own URL.
export function followColorSchemeInFavicon() {
  const dark = matchMedia('(prefers-color-scheme: dark)');
  const update = () => {
    const link = document.querySelector<HTMLLinkElement>('link[rel="icon"][type="image/svg+xml"]');
    if (link) link.href = `/favicon.svg?${dark.matches ? 'dark' : 'light'}`;
  };
  update();
  dark.addEventListener('change', update);
}
