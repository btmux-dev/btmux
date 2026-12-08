import { expect, test } from 'bun:test';
import { apply, applySnapshot, emptyView, prompted, settle } from './src/lib/chat/model';
import { contextDetail, contextFull, contextText, shortCount } from './src/lib/chat/context';
import type { ChatSnapshot } from './src/generated/protocol';

const view = () => {
  const v = emptyView({ id: 'c', agent: 'claude', session_id: null, live: true } as ChatSnapshot);
  const permission = {
    type: 'permission' as const,
    request_id: 'r1',
    title: 'Run ls',
    detail: null,
    tool_call_id: null,
    options: [],
  };
  apply(v, [{ seq: 1, at: 0, ...permission }]);
  return v;
};
const outcome = (v: ReturnType<typeof view>) => {
  const row = v.rows.find((r) => r.kind === 'permission');
  return row?.kind === 'permission' ? { done: row.done, outcome: row.outcome } : null;
};

test("a request's own outcome replaces one guessed before it came", () => {
  const v = view();
  // The server says it was answered before the host's event arrives.
  expect(settle(v, 'r1', 'answered elsewhere', true)).toBe(true);
  expect(v.pending).toEqual([]);
  expect(settle(v, 'r1', 'answered elsewhere', true)).toBe(false);
  apply(v, [{ seq: 2, at: 0, type: 'request_done', request_id: 'r1', outcome: 'Allowed' }]);
  expect(outcome(v)).toEqual({ done: true, outcome: 'Allowed' });
  // Then nothing replaces it.
  expect(settle(v, 'r1', 'answered elsewhere', true)).toBe(false);
  expect(settle(v, 'r1', 'Denied')).toBe(false);
  expect(outcome(v)?.outcome).toBe('Allowed');
});

test('the context comes from events and then from snapshots', () => {
  const v = view();
  expect(v.context).toBeNull();
  apply(v, [{ seq: 2, at: 0, type: 'context', used: 42_000, size: null }]);
  expect(v.context).toEqual({ used: 42_000, size: null });
  apply(v, [{ seq: 3, at: 0, type: 'context', used: 43_000, size: 1_000_000 }]);
  expect(v.context).toEqual({ used: 43_000, size: 1_000_000 });
  // A snapshot's state holds the context its events may no longer reach.
  const state = { running: false, info: v.info, pending: [], last_turn: null, prompts: 0, context: { used: 9, size: 10 }, suggestion: null };
  applySnapshot(v, { id: 'c', agent: 'claude', session_id: null, live: true, last_seq: 3, state, events: [], partial: true });
  expect(v.context).toEqual({ used: 9, size: 10 });
});

test('context text', () => {
  expect(shortCount(950)).toBe('950');
  expect(shortCount(4_210)).toBe('4.2k');
  expect(shortCount(42_400)).toBe('42k');
  expect(shortCount(999_700)).toBe('1M');
  expect(shortCount(1_048_576)).toBe('1M');
  expect(shortCount(1_500_000)).toBe('1.5M');
  expect(contextText({ used: 42_000, size: 1_000_000 })).toBe('42k / 1M · 4%');
  expect(contextText({ used: 42_000, size: null })).toBe('42k');
  expect(contextText({ used: 18_067, size: 475_000 })).toBe('18k / 475k · 4%');
  expect(contextDetail({ used: 28_217, size: 1_000_000 })).toBe('28,217 of 1,000,000 tokens in context (3% used)');
  expect(contextFull({ used: 800_000, size: 1_000_000 })).toBe(true);
  expect(contextFull({ used: 790_000, size: 1_000_000 })).toBe(false);
  expect(contextFull({ used: 790_000, size: null })).toBe(false);
});

test('a context reset is a row, with the rows before it kept', () => {
  const v = emptyView({ id: 'c', agent: 'claude', session_id: null, live: true } as ChatSnapshot);
  apply(v, [
    { seq: 1, at: 0, type: 'user_message', text: 'hi', images: 0, queued: false, automated: false },
    { seq: 2, at: 0, type: 'context_reset', kind: 'cleared', trigger: 'clear' },
  ]);
  expect(v.rows.map((r) => r.kind)).toEqual(['user', 'reset']);
  expect(v.rows[1]).toMatchObject({ reset: 'cleared', trigger: 'clear' });
});

test('a suggestion lasts until something makes it stale', () => {
  const v = view();
  let seq = 1;
  const add = (event: Record<string, unknown>) => apply(v, [{ seq: ++seq, at: 0, ...event } as never]);
  const suggest = (text: string) => add({ type: 'prompt_suggestion', text });
  suggest('run the tests\n');
  expect(v.suggestion).toBe('run the tests');
  suggest(' ');
  expect(v.suggestion).toBeNull();
  for (const stale of [
    { type: 'user_message', text: 'hi', images: 0, queued: false, automated: false },
    { type: 'context_reset', kind: 'cleared', trigger: null },
    { type: 'turn_started' },
  ]) {
    suggest('next');
    add(stale);
    expect(v.suggestion).toBeNull();
  }
  // One arriving during a turn is for an earlier one.
  suggest('late');
  expect(v.suggestion).toBeNull();
  add({ type: 'turn_ended', reason: 'done', usage: null, message: null });
  suggest('next');
  expect(v.suggestion).toBe('next');
  // A snapshot's state is the truth.
  const state = { running: false, info: v.info, pending: [], last_turn: null, prompts: 1, context: null, suggestion: 'other' };
  applySnapshot(v, { id: 'c', agent: 'claude', session_id: null, live: true, last_seq: seq, state, events: [], partial: true });
  expect(v.suggestion).toBe('other');
});

test('a suggestion from before a prompt this tab sent never shows', () => {
  const v = view();
  let seq = 1;
  const add = (event: Record<string, unknown>) => apply(v, [{ seq: ++seq, at: 0, ...event } as never]);
  add({ type: 'prompt_suggestion', text: 'shown' });
  prompted(v);
  expect(v.suggestion).toBeNull();
  // The last turn's, arriving before the prompt's echo.
  add({ type: 'prompt_suggestion', text: 'late' });
  expect(v.suggestion).toBeNull();
  add({ type: 'user_message', text: 'hi', images: 0, queued: false, automated: false });
  add({ type: 'turn_started' });
  add({ type: 'turn_ended', reason: 'done', usage: null, message: null });
  add({ type: 'prompt_suggestion', text: 'next' });
  expect(v.suggestion).toBe('next');
  // A prompt lost in a reconnect leaves the snapshot's.
  prompted(v);
  const state = { running: false, info: v.info, pending: [], last_turn: null, prompts: 1, context: null, suggestion: 'kept' };
  applySnapshot(v, { id: 'c', agent: 'claude', session_id: null, live: true, last_seq: seq, state, events: [], partial: true });
  expect(v.suggestion).toBe('kept');
});
