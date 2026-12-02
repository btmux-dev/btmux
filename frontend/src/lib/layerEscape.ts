/**
 * Whether Escape belongs to an open tooltip, such as a pinned info tip. Astryx's
 * layer stack, a listener on the document, closes only the top layer, so a
 * dialog's own key handler must neither close nor stop the key then.
 */
export const tooltipTakesEscape = (e: { key: string }) =>
  e.key === 'Escape' && document.querySelector('[role="tooltip"]:popover-open') !== null;
