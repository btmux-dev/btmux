import { useEffect, useRef, useState, type RefObject } from 'react';
import { ChatLayoutScrollButton } from '@astryxdesign/core/Chat';
import { useStore } from '../state/store';
import { getAnimations } from '../state/configDefaults';

// As ChatLayout's scroll hook (useChatStreamScroll): the button shows past
// 100px, and a scroll ending within 10px of the bottom follows the stream again.
const BUTTON_THRESHOLD = 100;
const LOCK_THRESHOLD = 10;

/**
 * ChatLayout's scroll button, whose "New messages" also goes once the reader
 * scrolls back to the bottom, not only on a click. It tracks the layout's
 * scroller by the same rules as ChatLayout's own scroll hook.
 */
export function ChatScrollButton({ scrollRef }: { scrollRef: RefObject<HTMLElement | null> }) {
  const [scrolledUp, setScrolledUp] = useState(false);
  const [newMessages, setNewMessages] = useState(false);
  // Scrolls to the bottom, following content that grows meanwhile.
  const chaseRef = useRef<() => void>(() => {});

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const dist = () => el.scrollHeight - el.scrollTop - el.offsetHeight;
    let locked = true;
    // Headed for the bottom after a click, until there or scrolled up.
    let chasing = false;
    let lastTop = el.scrollTop;
    const messages = el.getElementsByClassName('astryx-chat-message');
    let last: Element | undefined = messages[messages.length - 1];

    const lock = () => {
      locked = true;
      chasing = false;
      setNewMessages(false);
    };
    const onScroll = () => {
      setScrolledUp(dist() > BUTTON_THRESHOLD);
      const up = el.scrollTop < lastTop;
      lastTop = el.scrollTop;
      if (up && el.scrollHeight - el.scrollTop - el.clientHeight >= 1) {
        locked = false;
        chasing = false;
      } else if (!up && dist() <= LOCK_THRESHOLD) lock();
    };
    const onScrollEnd = () => {
      if (dist() <= LOCK_THRESHOLD) lock();
      // Content grew past the smooth scroll's target: this scroll's end locks ChatLayout's hook too.
      else if (chasing) el.scrollTo({ top: el.scrollHeight, behavior: 'instant' });
    };
    // A new last message while the reader is scrolled away.
    const observer = new MutationObserver(() => {
      const now = messages[messages.length - 1];
      if (!now || now === last) return;
      last = now;
      if (!locked && !chasing) setNewMessages(true);
    });
    observer.observe(el, { childList: true, subtree: true });
    el.addEventListener('scroll', onScroll, { passive: true });
    el.addEventListener('scrollend', onScrollEnd);
    chaseRef.current = () => {
      setNewMessages(false);
      // Already there, no scroll ends.
      if (dist() <= LOCK_THRESHOLD) return lock();
      chasing = true;
      const reduce =
        matchMedia('(prefers-reduced-motion: reduce)').matches || !getAnimations(useStore.getState().config);
      el.scrollTo({ top: el.scrollHeight, behavior: reduce ? 'instant' : 'smooth' });
    };
    return () => {
      observer.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('scrollend', onScrollEnd);
      chaseRef.current = () => {};
    };
  }, [scrollRef]);

  return (
    <ChatLayoutScrollButton
      isVisible={scrolledUp || newMessages}
      label={newMessages ? 'New messages' : undefined}
      onClick={() => chaseRef.current()}
    />
  );
}
