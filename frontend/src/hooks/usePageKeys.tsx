import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from 'react';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { applies, entriesFor, hintsOf, infoOf, publishTable, type PageHint, type PageKeyTable } from '../lib/agentKeys';

/** A page's keys as the Agents view takes them: its handler and its footer hints. */
export interface ShownPageKeys {
  keyDown: (e: KeyboardEvent<HTMLElement>) => boolean;
  hints: PageHint[];
}

/** What the Agents view gives its pages. */
export interface PageKeysHost {
  /** Shows the page's hints in the footer and sends it the view's keys; null on unmount. */
  register: (keys: ShownPageKeys | null) => void;
  /** Goes to the next or previous page, as Tab from the view does. */
  cyclePage: (step: 1 | -1) => void;
  /** Gives the keyboard back to the view. */
  focusView: () => void;
}

export const PageKeysContext = createContext<PageKeysHost | null>(null);

export function usePageKeysHost(): PageKeysHost | null {
  return useContext(PageKeysContext);
}

interface Asking<C> {
  action: string;
  overrides: Partial<C> | undefined;
  subject: string;
}

export interface PageKeys<C> extends ShownPageKeys {
  /** Runs an action as its key would, confirming first if it asks; `overrides` replace parts of the context. */
  run: (action: string, overrides?: Partial<C>) => void;
  /** The confirmation, to render. */
  confirm: React.ReactNode;
}

/**
 * Runs a page's key table (`lib/agentKeys.ts`): its key handler, its hints
 * for the footer, and the shared confirmation. With `register`, the Agents
 * view's footer shows the hints and its keys reach the handler; `publish`
 * shows the table to browser tests.
 */
export function usePageKeys<C>(
  table: PageKeyTable<C>,
  ctx: C,
  {
    register = false,
    publish = register,
    host: given,
    refocus = 'restore',
    fallback,
  }: {
    register?: boolean;
    publish?: boolean;
    /** The view, where the hook runs outside its pages' context (Live). */
    host?: PageKeysHost;
    /** Where focus goes after a confirmation: back where it was (else `fallback`), or to the view. */
    refocus?: 'restore' | 'view';
    /** Where focus goes when what had it is gone; the view by default. */
    fallback?: () => void;
  } = {},
): PageKeys<C> {
  const context = usePageKeysHost();
  const host = given ?? context;
  const latest = useRef({ table, ctx });
  latest.current = { table, ctx };
  const [asking, setAsking] = useState<Asking<C> | null>(null);
  // What had focus when the confirmation opened.
  const opener = useRef<HTMLElement | null>(null);
  // Whether a confirmation is open and not yet closed.
  const asked = useRef(false);
  const fallbackRef = useRef(fallback);
  fallbackRef.current = fallback;

  const start = useCallback((action: string, overrides?: Partial<C>, e?: KeyboardEvent<HTMLElement>) => {
    const { table, ctx } = latest.current;
    const entry = table.find((item) => item.action === action);
    const scoped = { ...ctx, ...overrides } as C;
    if (!entry || !applies(entry, scoped)) return false;
    if (entry.confirm) {
      opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      asked.current = true;
      setAsking({ action, overrides, subject: entry.confirm(scoped).subject });
      return true;
    }
    return entry.run(scoped, e ?? null, false) !== false;
  }, []);

  const keyDown = useCallback(
    (e: KeyboardEvent<HTMLElement>) => {
      const { table, ctx } = latest.current;
      // The first that runs; one returning false leaves the key to the next.
      for (const entry of entriesFor(table, ctx, e)) {
        if (!start(entry.action, undefined, e)) continue;
        e.preventDefault();
        return true;
      }
      return false;
    },
    [start],
  );
  const run = useCallback((action: string, overrides?: Partial<C>) => void start(action, overrides), [start]);

  // The confirmation stays while its action applies to the same subject.
  const entry = asking && table.find((item) => item.action === asking.action);
  const scoped = asking && ({ ...ctx, ...asking.overrides } as C);
  const spec = entry?.confirm && scoped && applies(entry, scoped) ? entry.confirm(scoped) : null;
  const shownSpec = spec && spec.subject === asking?.subject ? spec : null;
  useEffect(() => {
    if (!asking || shownSpec) return;
    // Its subject went away.
    asked.current = false;
    setAsking(null);
  }, [asking, shownSpec]);
  const close = useCallback(() => {
    // Once: Escape may close it both by key and by the dialog's cancel.
    if (!asked.current) return;
    asked.current = false;
    setAsking(null);
    const was = opener.current;
    opener.current = null;
    // After the dialog returns focus to its trigger, so the view keeps its keys.
    requestAnimationFrame(() => {
      if (refocus === 'view') host?.focusView();
      else if (was?.isConnected && was.checkVisibility()) was.focus();
      else if (fallbackRef.current) fallbackRef.current();
      else host?.focusView();
    });
  }, [host, refocus]);
  const confirm = (
    <ConfirmDialog
      spec={shownSpec}
      onClose={close}
      onConfirm={(option) => {
        if (entry && scoped) entry.run(scoped, null, option);
        close();
      }}
    />
  );

  const hints = hintsOf(table, ctx);
  const signature = JSON.stringify(hints);
  // Stable while the hints are, so the view rerenders only when they change.
  const shown = useMemo<ShownPageKeys>(
    () => ({ keyDown, hints: JSON.parse(signature) as PageHint[] }),
    [keyDown, signature],
  );
  useEffect(() => {
    if (!register || !host) return;
    host.register(shown);
  }, [register, host, shown]);
  useEffect(() => {
    if (!register || !host) return;
    return () => host.register(null);
  }, [register, host]);
  useEffect(() => {
    if (!publish) return;
    publishTable(() => infoOf(latest.current.table, latest.current.ctx));
    return () => publishTable(null);
  }, [publish]);

  return { ...shown, run, confirm };
}
