import { useEffect, useLayoutEffect, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useToast } from '@astryxdesign/core/Toast';
import { Button } from '@astryxdesign/core/Button';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Text } from '@astryxdesign/core/Text';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Link } from '@astryxdesign/core/Link';
import { dismissAllNotifications, subscribeNotifications } from '../lib/notifications';
import { findUrls } from '../lib/urlDetect';
import { useStore } from '../state/store';

/** Text with its HTTP(S) URLs as links. */
function linkify(text: string): ReactNode {
  const urls = findUrls(text);
  if (urls.length === 0) return text;
  const parts: ReactNode[] = [];
  let at = 0;
  for (const { url, start, end } of urls) {
    parts.push(
      text.slice(at, start),
      <Link key={start} href={url} target="_blank" className="break-all">
        {url}
      </Link>,
    );
    at = end;
  }
  parts.push(text.slice(at));
  return parts;
}

/**
 * Astryx removes a dismissed toast once its row's collapse transition ends.
 * A dialog opening or closing meanwhile moves the toasts to another outlet,
 * which cancels the collapse or keeps it from starting, and the row would
 * stay for good, invisible. End it for Astryx then.
 */
async function finishExit(key: string) {
  const body = document.querySelector(`[data-btm-toast="${key}"]`);
  const row = body?.closest<HTMLElement>('[data-toast-id]');
  // An overwrite in place hands the row to its replacement: leave that be.
  const ours = () =>
    !!body?.isConnected && body.getAttribute('data-btm-toast') === key && !!row?.isConnected && row.contains(body);
  for (let tries = 0; row && ours() && tries < 30; tries++) {
    // Until React renders the row as exiting and its collapse starts.
    await new Promise((resolve) => setTimeout(resolve, 100));
    const collapse = row
      .getAnimations()
      .find((a) => 'transitionProperty' in a && a.transitionProperty === 'grid-template-rows');
    if (collapse && (await collapse.finished.then(() => true).catch(() => false))) continue;
    if (ours())
      row.dispatchEvent(new TransitionEvent('transitionend', { bubbles: true, propertyName: 'grid-template-rows' }));
  }
}

let toastKeys = 0;

/** The toast viewport, which holds the toast rows. */
function toastViewport(): HTMLElement | null {
  return document.querySelector('[data-btm-toast]')?.closest('[data-toast-id]')?.parentElement ?? null;
}

// Where focus was before it entered the toasts, for Dismiss all to give it
// back: Astryx hands focus off only from a dismissed toast's own row.
let focusBefore: HTMLElement | null = null;

function noteFocusEntry(event: FocusEvent) {
  const viewport = toastViewport();
  const from = event.relatedTarget;
  if (!viewport || !(event.target instanceof Node) || !viewport.contains(event.target)) return;
  if (from instanceof Node && viewport.contains(from)) return;
  // Entered from nowhere (the body, another window): an older entry is stale.
  focusBefore = from instanceof HTMLElement ? from : null;
}

export function NotificationToasts() {
  const toast = useToast();
  // Toasts shown or queued past `maxVisible`, oldest first.
  const [count, setCount] = useState(0);
  useEffect(() => {
    document.addEventListener('focusin', noteFocusEntry);
    return () => document.removeEventListener('focusin', noteFocusEntry);
  }, []);
  useEffect(() => {
    // Dismissers of every shown toast, by key, and keys of those with an id.
    const shown = new Map<string, () => void>();
    const byId = new Map<string, string>();
    const changed = () => setCount(shown.size);
    return subscribeNotifications({
      dismiss: (id) => {
        const key = byId.get(id);
        if (key) shown.get(key)?.();
      },
      // Oldest first, so queued toasts go before they could surface.
      dismissAll: () => {
        for (const dismiss of [...shown.values()]) dismiss();
      },
      show: ({ message, level, body, paneId, taskId, persistent, id, action }) => {
        const key = String(++toastKeys);
        // An overwrite replaces its namesake's row without hiding it.
        const replaced = id && byId.get(id);
        if (replaced) shown.delete(replaced);
        const dismiss: () => void = toast({
          type: level === 'error' ? 'error' : 'info',
          ...(persistent && { isAutoHide: false }),
          ...(id && { uniqueID: id }),
          onHide: () => {
            if (id && byId.get(id) === key) byId.delete(id);
            if (shown.delete(key)) changed();
            void finishExit(key);
          },
          body: (
            <VStack gap={1} data-btm-toast={key}>
              <HStack gap={2} align="start">
                {/* Center the dot on the first title line. */}
                <HStack align="center" className="h-lh shrink-0">
                  <StatusDot
                    label={level}
                    variant={level === 'attention' ? 'warning' : level === 'info' ? 'accent' : level}
                  />
                </HStack>
                <Text weight="semibold">{linkify(message)}</Text>
              </HStack>
              {/* Agent reports can run long; the task or pane has the rest. */}
              {body && <Text maxLines={6}>{linkify(body)}</Text>}
            </VStack>
          ),
          endContent: action ? (
            <Button label={action.label} variant="ghost" onClick={() => action.run(dismiss)} />
          ) : taskId != null ? (
            <Button
              label="View task"
              variant="ghost"
              onClick={() => {
                dismiss();
                useStore.getState().navigateToTask(taskId);
              }}
            />
          ) : paneId ? (
            <Button
              label="View pane"
              variant="ghost"
              onClick={() => {
                dismiss();
                useStore.getState().navigateToPane(paneId);
              }}
            />
          ) : undefined,
        });
        shown.set(key, dismiss);
        if (id) byId.set(id, key);
        changed();
      },
    });
  }, [toast]);
  return count >= 2 ? <DismissAll count={count} /> : null;
}

/**
 * Astryx has no control for all toasts, so this goes into its viewport,
 * which keeps it above modals and inside the safe area. Above the stack,
 * it stays on screen however tall the stack grows.
 */
function DismissAll({ count }: { count: number }) {
  const [viewport, setViewport] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (viewport?.isConnected) return;
    const found = toastViewport();
    if (found) {
      setViewport(found);
      return;
    }
    // Rows render after the toast is added.
    const frame = requestAnimationFrame(() => setViewport(toastViewport()));
    return () => cancelAnimationFrame(frame);
  }, [viewport, count]);
  if (!viewport) return null;
  return createPortal(
    // The viewport stacks top toasts in reverse; order 1 puts this first.
    <HStack justify="end" className="order-1 mb-2 w-full max-w-[400px]" data-btm-dismiss-all>
      <Button
        label={`Dismiss all (${count})`}
        className="pointer-events-auto"
        size="sm"
        elevation="med"
        onClick={() => {
          // The button goes too: give focus back rather than drop it to the body.
          const inside = viewport.contains(document.activeElement);
          const back = focusBefore;
          dismissAllNotifications();
          if (inside && back?.isConnected) back.focus({ preventScroll: true });
        }}
      />
    </HStack>,
    viewport,
  );
}
