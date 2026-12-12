import type { KeyboardEvent } from 'react';
import { hintKey } from '../components/KeyHint';

/** What a confirmation says; `y` confirms, `n` and `esc` refuse, and refusing is the default. */
export interface ConfirmSpec {
  title: string;
  description: string;
  actionLabel: string;
  /** Destructive unless it says otherwise. */
  actionVariant?: 'primary' | 'destructive';
  /** A switch that changes the action, passed to `run`. */
  option?: { label: string; tip: string };
  /** What it acts on: the confirmation closes once the context names another. */
  subject: string;
}

/** One entry of a page's key table: its keys, its footer hint, and what it does. */
export interface PageKey<C> {
  /** A stable name, also the `data-agent-action` of its buttons. */
  action: string;
  /** The keys that run it, as `KeyHint` takes them (`j`, `down`, `shift+tab`, `D`). */
  keys: string[];
  /** The keys its hint shows; `keys` by default. */
  hintKeys?: string[];
  label: string | ((ctx: C) => string);
  /** Runs without a hint, as a hint's other half (`k` beside `j`). */
  hidden?: boolean;
  /** Whether it applies now, to the selected item in its state. */
  when?: (ctx: C) => boolean;
  /** Also runs from the page's filter field. */
  inFilter?: boolean;
  /** Also runs from any field (`run` returning `false` leaves the key to the next entry). */
  inFields?: boolean;
  /** Does it; `false` leaves the key to the browser. `option` is the confirmation's switch. */
  run: (ctx: C, e: KeyboardEvent<HTMLElement> | null, option: boolean) => void | false;
  confirm?: (ctx: C) => ConfirmSpec;
}

export type PageKeyTable<C> = readonly PageKey<C>[];

/** A footer hint. */
export interface PageHint {
  action: string;
  keys: string[];
  label: string;
}

/** What the test hook reports of the shown page's table. */
export interface PageKeyInfo {
  action: string;
  keys: string[];
  label: string;
  /** Whether it applies now. */
  applies: boolean;
}

// Controls that take keys themselves.
export const OWN_KEYS =
  'input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"], [role="menu"]';
/** A page's filter field, whose `inFilter` entries still run. */
export const FILTER_FIELD = '[data-agent-filter]';
/** Where keys belong to an agent's terminal or chat, or an editor. */
const OTHERS = '[data-task-agent], [data-page-editor]';
/** Dialogs a page renders inside itself (New doc, confirmations) keep their keys. */
const DIALOGS = 'dialog, [role="dialog"], [role="alertdialog"]';

/** Whether the event is the key `name` (`shift+tab`, `D`, `space`). */
export function matchesKey(e: KeyboardEvent<HTMLElement>, name: string): boolean {
  const { key, modifiers } = hintKey(name);
  if (e.ctrlKey !== modifiers.ctrlKey || e.altKey !== modifiers.altKey || e.metaKey) return false;
  // A letter's case says Shift; other keys name it.
  const letter = key.length === 1 && key.toLowerCase() !== key.toUpperCase();
  if (!letter && key.length === 1 && !modifiers.shiftKey) return e.key === key;
  if (!letter && e.shiftKey !== modifiers.shiftKey) return false;
  return e.key === key;
}

export const labelOf = <C>(entry: PageKey<C>, ctx: C) =>
  typeof entry.label === 'string' ? entry.label : entry.label(ctx);

export const applies = <C>(entry: PageKey<C>, ctx: C) => !entry.when || entry.when(ctx);

/** The entries the key may run, in order; a field keeps its keys but for entries that run there. */
export function entriesFor<C>(table: PageKeyTable<C>, ctx: C, e: KeyboardEvent<HTMLElement>): PageKey<C>[] {
  const target = e.target as Element;
  if (target.closest(OTHERS) || target.closest(DIALOGS)) return [];
  const field = target.closest(OWN_KEYS);
  const filter = !!field && !!target.closest(FILTER_FIELD);
  return table.filter(
    (entry) =>
      (!field || entry.inFields || (filter && entry.inFilter)) &&
      entry.keys.some((key) => matchesKey(e, key)) &&
      applies(entry, ctx),
  );
}

export function hintsOf<C>(table: PageKeyTable<C>, ctx: C): PageHint[] {
  return table
    .filter((entry) => !entry.hidden && applies(entry, ctx))
    .map((entry) => ({ action: entry.action, keys: entry.hintKeys ?? entry.keys, label: labelOf(entry, ctx) }));
}

export function infoOf<C>(table: PageKeyTable<C>, ctx: C): PageKeyInfo[] {
  return table.map((entry) => ({
    action: entry.action,
    keys: entry.keys,
    label: labelOf(entry, ctx),
    applies: applies(entry, ctx),
  }));
}

const TABBABLE = 'a[href], button, input, select, textarea, [tabindex]:not([tabindex="-1"])';

/** A section's focusable controls in Tab order, without an agent's terminal or chat. */
function tabbables(section: HTMLElement): HTMLElement[] {
  return [...section.querySelectorAll<HTMLElement>(TABBABLE)].filter(
    (el) => !el.matches(':disabled') && !el.closest(OTHERS) && el.tabIndex >= 0 && el.checkVisibility(),
  );
}

/**
 * Where Tab or Shift+Tab goes among a page's sections (`[data-agent-section]`
 * in `root`): a section marked `data-agent-section-tabs` keeps Tab between its
 * own controls up to its ends; any other is left whole. Returns the section
 * to focus, `'page'` past either end, or null to leave the key to the browser.
 */
export function sectionStep(root: HTMLElement, from: Element, back: boolean): HTMLElement | 'page' | null {
  const sections = [...root.querySelectorAll<HTMLElement>('[data-agent-section]')].filter((s) => s.checkVisibility());
  const index = sections.findIndex((s) => s.contains(from));
  if (index < 0) return null;
  const section = sections[index];
  if (section.hasAttribute('data-agent-section-tabs')) {
    const inner = tabbables(section);
    const at = inner.indexOf(from as HTMLElement);
    const atEnd = back ? from === section || at === 0 : inner.length === 0 || at === inner.length - 1;
    // Within, the browser moves on; from the section itself, too, unless it has nothing to move to.
    if (!atEnd && (at >= 0 || (from === section && !back))) return null;
  }
  return sections[index + (back ? -1 : 1)] ?? 'page';
}

/**
 * The control Tab or Shift+Tab reaches within `from`'s section, where
 * `sectionStep` leaves the key to the browser: a synthetic Tab (a tapped
 * hint) moves no focus, so it moves there itself.
 */
export function controlStep(root: HTMLElement, from: Element, back: boolean): HTMLElement | null {
  const section = [...root.querySelectorAll<HTMLElement>('[data-agent-section]')].find((s) => s.contains(from));
  if (!section) return null;
  const inner = tabbables(section);
  if (from === section) return back ? null : (inner[0] ?? null);
  const at = inner.indexOf(from as HTMLElement);
  return at < 0 ? null : (inner[at + (back ? -1 : 1)] ?? null);
}

/** Focuses a section: its `data-agent-section-focus` element (the selected row) or the control in it, else the section. */
export function focusSection(section: HTMLElement) {
  const marked = section.querySelector<HTMLElement>('[data-agent-section-focus]');
  const target = (marked?.matches(TABBABLE) ? marked : marked?.querySelector<HTMLElement>(TABBABLE)) ?? section;
  target.focus();
  target.scrollIntoView({ block: 'nearest' });
}

// The shown page's table, for browser tests (`expectActionKeys`).
let shownTable: (() => PageKeyInfo[]) | null = null;

/** Publishes the shown page's table to the test hook; null clears it. */
export function publishTable(read: (() => PageKeyInfo[]) | null) {
  shownTable = read;
}

if (import.meta.env.VITE_OODI_TEST)
  (window as { __oodiPageKeys?: () => PageKeyInfo[] | null }).__oodiPageKeys = () => shownTable?.() ?? null;
