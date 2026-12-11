import { describe, expect, test } from 'bun:test';
import {
  compactionTotals,
  docName,
  epicProgress,
  epicStatus,
  formatTokens,
  matchesEpicFilter,
  progressKind,
  progressText,
  type ProgressKind,
  sortEpics,
  tokenLevel,
} from './src/lib/epics';
import type { Readiness, TaskView } from './src/generated/protocol';

const task = (phase: TaskView['phase'], pr: 'merged' | null = null) =>
  ({ phase, pr: pr && { status: pr } }) as unknown as TaskView;

describe('epics', () => {
  test('compactions total their docs, added and removed ones counting 0 on their missing side', () => {
    expect(
      compactionTotals([
        { path: 'design.md', before: 900, after: 300 },
        { path: 'log.md', before: 500, after: null },
        { path: 'summary.md', before: null, after: 100 },
      ]),
    ).toEqual({ before: 1400, after: 400 });
    expect(compactionTotals([])).toEqual({ before: 0, after: 0 });
  });

  test('progress counts tasks by phase, merged apart from done', () => {
    const tasks = [
      task('merged'),
      task('done', 'merged'),
      task('done'),
      task('running'),
      task('setup'),
      task('draft'),
      task('canceled'),
    ];
    expect(progressText(epicProgress(tasks))).toBe('2 merged, 1 done, 2 running, 1 draft, 1 canceled');
    expect(progressText(epicProgress([]))).toBe('No tasks yet');
  });

  test('progress counts a ready task as ready only once mergeable or merging', () => {
    const ready = (readiness: Readiness) => ({ phase: 'ready', pr: null, readiness }) as unknown as TaskView;
    const counted: [Readiness, ProgressKind][] = [
      ['no_pr', 'ready'],
      ['merged', 'ready'],
      ['merging', 'ready'],
      ['mergeable', 'ready'],
      ['closed', 'running'],
      ['conflicts', 'running'],
      ['checks_failed', 'running'],
      ['checks_stopped', 'running'],
      ['checks_running', 'running'],
      ['checks_waiting', 'running'],
      ['draft', 'running'],
      ['merge_failed', 'running'],
      ['unreachable', 'running'],
    ];
    for (const [readiness, kind] of counted)
      expect([readiness, progressKind(ready(readiness))]).toEqual([readiness, kind]);
    expect(progressText(epicProgress([ready('mergeable'), ready('checks_running'), ready('checks_waiting')]))).toBe(
      '1 ready, 2 running',
    );
  });

  test('an epic is open while a task is unfinished, else idle', () => {
    expect(epicStatus({ state: 'open' }, [task('merged'), task('ready')])).toBe('open');
    expect(epicStatus({ state: 'open' }, [task('merged'), task('canceled')])).toBe('idle');
    expect(epicStatus({ state: 'open' }, [])).toBe('idle');
    expect(epicStatus({ state: 'closed' }, [task('draft')])).toBe('closed');
  });

  test('tokens warn past the threshold, critical past twice it', () => {
    expect(tokenLevel(40_000, 40_000)).toBe('normal');
    expect(tokenLevel(40_001, 40_000)).toBe('warning');
    expect(tokenLevel(80_001, 40_000)).toBe('critical');
    expect(tokenLevel(1_000_000, 0)).toBe('normal');
    expect(formatTokens(850)).toBe('~850 tokens');
    expect(formatTokens(1_000)).toBe('~1k tokens');
    expect(formatTokens(2_450)).toBe('~2.5k tokens');
    expect(formatTokens(18_400)).toBe('~18k tokens');
  });

  test('filters name epics by title or number, and closed ones sort last', () => {
    expect(matchesEpicFilter({ id: 3, title: 'Search' }, 'sear')).toBe(true);
    expect(matchesEpicFilter({ id: 3, title: 'Search' }, 'E3')).toBe(true);
    expect(matchesEpicFilter({ id: 3, title: 'Search' }, 'E33')).toBe(false);
    const epics = [
      { id: 1, state: 'closed', closed_at: 10 },
      { id: 2, state: 'open', closed_at: null },
      { id: 3, state: 'closed', closed_at: 20 },
      { id: 4, state: 'open', closed_at: null },
    ] as const;
    expect(sortEpics([...epics]).map((e) => e.id)).toEqual([4, 2, 3, 1]);
  });

  test('names new docs as the server does', () => {
    expect(docName('notes\\design')).toBe('notes/design.md');
    expect(docName(' ./specs/api.md ')).toBe('specs/api.md');
    expect(docName('.\\a\\b')).toBe('a/b.md');
    expect(docName('  ')).toBe('');
  });
});
