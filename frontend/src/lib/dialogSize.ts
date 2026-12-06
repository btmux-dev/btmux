import { useMediaQuery } from '@astryxdesign/core/hooks';
import { TOUCH_QUERY } from './touch';

/**
 * Fixed dialog size classes, so no dialog fills a desktop viewport:
 * S for prompts, M for small forms and info, L for lists and settings,
 * XL for the file browser, process viewer, and popups.
 */
export type DialogSize = 'S' | 'M' | 'L' | 'XL';

const WIDTHS: Record<DialogSize, string> = {
  S: '420px',
  M: '640px',
  L: '960px',
  XL: 'min(1440px, 94vw)',
};

/** Heights of dialogs whose content changes (tabs, lists), so it never resizes them. */
const FIXED_HEIGHTS: Record<DialogSize, string> = {
  S: 'min(320px, 88dvh)',
  M: 'min(560px, 88dvh)',
  L: 'min(720px, 88dvh)',
  XL: '88dvh',
};

export const DIALOG_MAX_HEIGHT = '88dvh';

export interface DialogSizeOptions {
  /** Keep the class's fixed height rather than the content's; XL always has it. */
  fixed?: boolean;
  /** Fill the visual viewport instead (phones). */
  fullscreen?: boolean;
}

/** Astryx `Dialog` props for a size class. */
export function dialogSize(size: DialogSize, { fixed = false, fullscreen = false }: DialogSizeOptions = {}) {
  if (fullscreen) {
    return {
      variant: 'fullscreen',
      style: {
        // Fullscreen's 100dvh ignores the iOS keyboard; useVisualViewport tracks it.
        height: 'var(--btm-viewport-height, 100dvh)',
        // XL dialogs set padding={0}, which drops Dialog's safe-area padding.
        ...(size === 'XL' && {
          padding:
            'env(safe-area-inset-top, 0px) env(safe-area-inset-right, 0px) var(--btm-safe-bottom, env(safe-area-inset-bottom, 0px)) env(safe-area-inset-left, 0px)',
        }),
      },
    } as const;
  }
  return {
    width: WIDTHS[size],
    maxHeight: DIALOG_MAX_HEIGHT,
    ...((fixed || size === 'XL') && { style: { height: FIXED_HEIGHTS[size] } }),
  } as const;
}

/** Where `AlertDialog` takes iOS's 320px alert width, as Astryx decides. */
const COMPACT_TOUCH_QUERY = `${TOUCH_QUERY} and (max-width: 640px)`;

/** `AlertDialog`'s width: S, but its own on touch phones. */
export function useAlertWidth(): string | undefined {
  return useMediaQuery(COMPACT_TOUCH_QUERY) ? undefined : WIDTHS.S;
}
