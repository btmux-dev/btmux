import { useEffect, useState, type RefObject } from 'react';
import { ChatLayoutScrollButton } from '@astryxdesign/core/Chat';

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

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const dist = () => el.scrollHeight - el.scrollTop - el.offsetHeight;
    let locked = true;
    let lastTop = el.scrollTop;
    const messages = el.getElementsByClassName('astryx-chat-message');
    let last: Element | undefined = messages[messages.length - 1];

    const onScroll = () => {
      setScrolledUp(dist() > BUTTON_THRESHOLD);
      const up = el.scrollTop < lastTop;
      lastTop = el.scrollTop;
      if (up && el.scrollHeight - el.scrollTop - el.clientHeight >= 1) locked = false;
    };
    const onScrollEnd = () => {
      if (dist() > LOCK_THRESHOLD) return;
      locked = true;
      setNewMessages(false);
    };
    // A new last message while the reader is scrolled away.
    const observer = new MutationObserver(() => {
      const now = messages[messages.length - 1];
      if (!now || now === last) return;
      last = now;
      if (!locked) setNewMessages(true);
    });
    observer.observe(el, { childList: true, subtree: true });
    el.addEventListener('scroll', onScroll, { passive: true });
    el.addEventListener('scrollend', onScrollEnd);
    return () => {
      observer.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('scrollend', onScrollEnd);
    };
  }, [scrollRef]);

  return (
    <ChatLayoutScrollButton
      isVisible={scrolledUp || newMessages}
      label={newMessages ? 'New messages' : undefined}
      onClick={() => {
        setNewMessages(false);
        const el = scrollRef.current;
        if (!el) return;
        const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
        // Its scrollend locks ChatLayout's scroll hook to the bottom again.
        el.scrollTo({ top: el.scrollHeight, behavior: reduce ? 'instant' : 'smooth' });
      }}
    />
  );
}
