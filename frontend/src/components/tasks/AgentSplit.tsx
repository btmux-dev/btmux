import type { HTMLAttributes, ReactNode } from 'react';
import clsx from 'clsx';

type DataAttributes = { [key: `data-${string}`]: string | number | boolean | undefined };

interface Props extends HTMLAttributes<HTMLDivElement>, DataAttributes {
  /** The agent's panel (`TaskAgent`); none, and the details fill the page. */
  agent: ReactNode;
  /**
   * Scrolling as a task's page has it (`data-agent-split`, which TaskAgent looks for): stacked, the focused
   * agent is kept in view as it resizes, with no scroll anchoring, and the wheel over an unfocused agent
   * scrolls the details. Without it, the page scrolls as any other.
   */
  scrollsToAgent?: boolean;
  /** Attributes for the details column. */
  details?: DataAttributes;
  /** The details: the stack's rows. `order-2` puts one after the agent while stacked. */
  children: ReactNode;
}

/**
 * A detail page with its agent, in a `@container/detail`. From 50rem (a 13" laptop's detail column with the
 * sidebar and list shown), the agent takes half, beside the details at full height, and only the details scroll;
 * narrower, it is a row of the one scrolling stack, after the details' unordered rows. One tree for both, so the
 * agent's terminal and socket stay. With `scrollsToAgent`, useFocusInView (TaskAgent) places the agent while
 * stacked, so no scroll anchoring: WebKit's would follow a node moving in it, as a terminal refits, and scroll it
 * out of view.
 */
export function AgentSplit({ agent, scrollsToAgent, details, children, className, ...rest }: Props) {
  const split = !!agent;
  return (
    <div
      data-agent-split={scrollsToAgent ? '' : undefined}
      {...rest}
      className={clsx(
        'grid min-h-0 min-w-0 flex-1 grid-cols-[minmax(0,1fr)] content-start gap-4 overflow-auto',
        split && scrollsToAgent && '[overflow-anchor:none]',
        split &&
          '@min-[50rem]/detail:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] @min-[50rem]/detail:grid-rows-[minmax(0,1fr)] @min-[50rem]/detail:content-stretch @min-[50rem]/detail:gap-6 @min-[50rem]/detail:overflow-hidden',
        className,
      )}
    >
      {/* Its children are the stack's rows until split, when it is the column that scrolls. */}
      <div
        {...details}
        className={clsx(
          'contents',
          split &&
            '@min-[50rem]/detail:grid @min-[50rem]/detail:min-h-0 @min-[50rem]/detail:grid-cols-[minmax(0,1fr)] @min-[50rem]/detail:content-start @min-[50rem]/detail:gap-4 @min-[50rem]/detail:overflow-auto',
        )}
      >
        {children}
      </div>
      {/* Under what it may be asking while stacked, so it has the width to draw. */}
      {split && <div className="order-1 flex min-w-0 flex-col">{agent}</div>}
    </div>
  );
}
