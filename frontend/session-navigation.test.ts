// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import { adjacentSession } from './src/state/sessionNavigation';

const sessions = [
  { id: 'one', name: 'One' },
  { id: 'two', name: 'Two' },
  { id: 'three', name: 'Three' },
];

test('next and previous sessions wrap in server order', () => {
  expect(adjacentSession(sessions, 'two', 1)?.id).toBe('three');
  expect(adjacentSession(sessions, 'two', -1)?.id).toBe('one');
  expect(adjacentSession(sessions, 'three', 1)?.id).toBe('one');
  expect(adjacentSession(sessions, 'one', -1)?.id).toBe('three');
});

test('session cycling is a no-op without a distinct current neighbor', () => {
  expect(adjacentSession(sessions.slice(0, 1), 'one', 1)).toBeNull();
  expect(adjacentSession(sessions, 'missing', 1)).toBeNull();
});

test('session cycling skips system sessions', () => {
  const epic = { type: 'epic' as const, id: 1 };
  const withSystem = [
    { id: 'one', name: 'One', owner: null },
    { id: 'epic', name: 'Epic #1', owner: epic },
    { id: 'two', name: 'Two', owner: null },
  ];
  expect(adjacentSession(withSystem, 'one', 1)?.id).toBe('two');
  expect(adjacentSession(withSystem, 'two', -1)?.id).toBe('one');
  // From a system session, to the user's around it.
  expect(adjacentSession(withSystem, 'epic', 1)?.id).toBe('two');
  expect(adjacentSession(withSystem, 'epic', -1)?.id).toBe('one');
  expect(adjacentSession(withSystem.slice(0, 2), 'one', 1)).toBeNull();
});
