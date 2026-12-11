// Chrome rasterizes an SVG favicon in the browser's color scheme and keeps
// the bitmap per URL, across visits, so each scheme gets its own URL. It
// follows the browser's scheme, which the tab strip is drawn in, not the
// site's theme picker.
const dark = matchMedia("(prefers-color-scheme: dark)");
const update = () => {
  const link = document.querySelector<HTMLLinkElement>(
    'link[rel~="icon"][type="image/svg+xml"]',
  );
  if (!link) return;
  const url = new URL(link.href);
  url.search = dark.matches ? "dark" : "light";
  link.href = url.href;
};
update();
dark.addEventListener("change", update);
