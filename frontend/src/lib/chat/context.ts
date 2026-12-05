// How full a chat's context window is, as text.
import type { ContextUsage } from '../../generated/protocol';

/** Past this share of the window, the context shows as a warning. */
export const CONTEXT_WARNING = 0.8;

const trim = (n: string) => n.replace(/\.0$/, '');

/** A token count in short form: 950, 4.2k, 42k, 1M, 1.5M. */
export function shortCount(n: number): string {
  if (n < 1000) return String(n);
  if (n < 10_000) return `${trim((n / 1000).toFixed(1))}k`;
  if (n < 999_500) return `${Math.round(n / 1000)}k`;
  return `${trim((n / 1_000_000).toFixed(n < 9_950_000 ? 1 : 0))}M`;
}

/** The percent of the window used, if its size is known. */
export function contextPercent(context: ContextUsage): number | null {
  return context.size ? Math.round((context.used / context.size) * 100) : null;
}

/** "42k / 1M · 4%", or "42k" while the window's size is unknown. */
export function contextText(context: ContextUsage): string {
  const used = shortCount(context.used);
  const percent = contextPercent(context);
  return context.size && percent !== null ? `${used} / ${shortCount(context.size)} · ${percent}%` : used;
}

export function contextDetail(context: ContextUsage): string {
  const used = context.used.toLocaleString('en-US');
  const percent = contextPercent(context);
  return context.size && percent !== null
    ? `${used} of ${context.size.toLocaleString('en-US')} tokens in context (${percent}% used)`
    : `${used} tokens in context; the window's size isn't known yet`;
}

export const contextFull = (context: ContextUsage) => !!context.size && context.used >= context.size * CONTEXT_WARNING;
