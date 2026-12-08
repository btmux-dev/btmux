import { useEffect, type ReactNode } from 'react';
import { useToast } from '@astryxdesign/core/Toast';
import { Button } from '@astryxdesign/core/Button';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Text } from '@astryxdesign/core/Text';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Link } from '@astryxdesign/core/Link';
import { subscribeNotifications } from '../lib/notifications';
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
      .find((a) => a instanceof CSSTransition && a.transitionProperty === 'grid-template-rows');
    if (collapse && (await collapse.finished.then(() => true).catch(() => false))) continue;
    if (ours())
      row.dispatchEvent(new TransitionEvent('transitionend', { bubbles: true, propertyName: 'grid-template-rows' }));
  }
}

let toastKeys = 0;

export function NotificationToasts() {
  const toast = useToast();
  useEffect(() => {
    // Dismissers of shown toasts with an id; an overwrite replaces its entry.
    const byId = new Map<string, () => void>();
    return subscribeNotifications({
      dismiss: (id) => byId.get(id)?.(),
      show: ({ message, level, body, paneId, taskId, persistent, id, action }) => {
        const key = String(++toastKeys);
        const dismiss: () => void = toast({
          type: level === 'error' ? 'error' : 'info',
          ...(persistent && { isAutoHide: false }),
          ...(id && { uniqueID: id }),
          onHide: () => {
            if (id && byId.get(id) === dismiss) byId.delete(id);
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
        if (id) byId.set(id, dismiss);
      },
    });
  }, [toast]);
  return null;
}
