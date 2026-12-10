import type { KeyboardEvent } from 'react';

/** What the New dialog gives each of its forms. */
export interface NewFormProps {
  /** The dialog is open; the form starts over each time it opens. */
  isOpen: boolean;
  /** The form is shown, so it takes focus as the dialog opens. */
  isActive: boolean;
  onClose: () => void;
  /** A submission is under way, which keeps the dialog open. */
  onBusyChange?: (busy: boolean) => void;
}

/** Cmd+Enter (Ctrl+Enter) submits the form. */
export const submitKey = (submit: () => void | Promise<void>) => (e: KeyboardEvent) => {
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
    e.preventDefault();
    void submit();
  }
};
