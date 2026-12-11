// Chrome rasterizes an SVG favicon once, in the browser's color scheme, and
// redraws it only for a new URL: give it one when the scheme changes. It
// follows the browser's scheme, which the tab strip is drawn in, not the
// site's theme picker.
matchMedia("(prefers-color-scheme: dark)").addEventListener(
  "change",
  (event) => {
    const link = document.querySelector<HTMLLinkElement>(
      'link[rel~="icon"][type="image/svg+xml"]',
    );
    if (!link) return;
    const url = new URL(link.href);
    url.search = event.matches ? "dark" : "light";
    link.href = url.href;
  },
);
