import { Text } from '@astryxdesign/core/Text';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import type { ContextUsage } from '../generated/protocol';
import { contextDetail, contextFull, contextText } from '../lib/chat/context';

/** How full a chat's context window is: "42k / 1M · 4%", exact in a tooltip. */
export function ChatContext({
  context,
  supporting,
  className,
}: {
  context: ContextUsage;
  /** Supporting text, as on the Agents view's tiles. */
  supporting?: boolean;
  className?: string;
}) {
  const full = contextFull(context);
  const classes = [full && 'text-warning', className].filter(Boolean).join(' ');
  return (
    <Tooltip content={contextDetail(context)}>
      <Text
        {...(supporting ? { type: 'supporting' as const } : { size: 'sm' as const })}
        color={full ? 'inherit' : 'secondary'}
        hasTabularNumbers
        maxLines={1}
        // The tooltip above has the exact figures.
        hasTruncateTooltip={false}
        className={classes || undefined}
        data-chat-context
      >
        {contextText(context)}
      </Text>
    </Tooltip>
  );
}
