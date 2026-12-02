/**
 * Whether Escape belongs to an open layer over a dialog: a pinned info tip, or
 * a menu such as a Selector's. Astryx's layer stack, a listener on the
 * document, closes only the top layer, so a dialog's own key handler must
 * neither close nor stop the key then.
 */
export const layerTakesEscape = (e: { key: string }) =>
  e.key === 'Escape' &&
  document.querySelector('[role="tooltip"]:popover-open, [aria-haspopup][aria-expanded="true"]') !== null;
