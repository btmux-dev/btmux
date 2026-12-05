import { expect, test } from 'bun:test';
import { apply, emptyView, settle } from './src/lib/chat/model';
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

test('a context reset is a row, with the rows before it kept', () => {
  const v = emptyView({ id: 'c', agent: 'claude', session_id: null, live: true } as ChatSnapshot);
  apply(v, [
    { seq: 1, at: 0, type: 'user_message', text: 'hi', images: 0, queued: false, automated: false },
    { seq: 2, at: 0, type: 'context_reset', kind: 'cleared', trigger: 'clear' },
  ]);
  expect(v.rows.map((r) => r.kind)).toEqual(['user', 'reset']);
  expect(v.rows[1]).toMatchObject({ reset: 'cleared', trigger: 'clear' });
});
