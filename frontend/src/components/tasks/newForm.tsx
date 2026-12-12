import type { KeyboardEvent } from 'react';
import { HStack } from '@astryxdesign/core/Layout';
import { KeyHint } from '../KeyHint';

/** What the New dialog gives each of its forms. */
export interface NewFormProps {
  /** The dialog is open; the form starts over each time it opens. */
  isOpen: boolean;
  /** The form is shown, so it takes focus as the dialog opens. */
  isActive: boolean;
  /** Cancel: the dialog closes unless a form is submitting. Success has callbacks of its own. */
  onClose: () => void;
  /** A submission is under way, which keeps the dialog open. */
  onBusyChange?: (busy: boolean) => void;
}

/** The key `submitKey` takes, as hints write it. */
export const SUBMIT_KEYS = 'mod+enter';

/**
 * Cmd+Enter (Ctrl+Enter) submits the form, from any field. A capture handler
 * (`onKeyDownCapture`), as pickers take Enter with any modifier. Keys typed in
 * a popover over the form (a menu's search, Save as profile) are its own.
 */
export const submitKey = (submit: () => void | Promise<void>) => (e: KeyboardEvent) => {
  if (
    e.key === 'Enter' &&
    (e.metaKey || e.ctrlKey) &&
    !e.defaultPrevented &&
    !e.nativeEvent.isComposing &&
    !(e.target instanceof Element && e.target.closest('[popover]'))
  ) {
    e.preventDefault();
    e.stopPropagation();
    void submit();
  }
};

/** The footer's hint for `submitKey`, naming what it does. */
export function SubmitHint({ label }: { label: string }) {
  return (
    // Touch screens type no chords.
    <HStack as="span" vAlign="center" data-submit-hint className="pointer-coarse:hidden">
      <KeyHint keys={[SUBMIT_KEYS]} label={label} />
    </HStack>
  );
}
