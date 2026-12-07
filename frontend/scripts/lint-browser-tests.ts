/**
 * Browser tests wait on conditions, not time: fails on a sleep in a browser
 * test file without a comment on its line or the line above (say why, e.g.
 * `// absence: …` for a check that something doesn't happen). Polling loops
 * belong in `browser-test-utils.ts` (`poll`, `waitForAsync`), which is exempt.
 */
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';

const frontend = path.dirname(import.meta.dir);
const EXEMPT = new Set(['browser-test-utils.ts', 'browser-test-stack.ts', 'browser-test-summary.ts']);
const SLEEP = /\bwaitForTimeout\(|\bBun\.sleep\(|\bsetTimeout\(\s*(resolve|r)\s*,/;
const COMMENT = /\/\/|\/\*|\*\/|^\s*\*/;

const files = readdirSync(frontend).filter(
  (name) => /browser-test.*\.ts$|^reliability-test\.ts$|^browser-surface.*-test\.ts$/.test(name) && !EXEMPT.has(name),
);
const problems: string[] = [];
for (const name of files.sort()) {
  const lines = readFileSync(path.join(frontend, name), 'utf8').split('\n');
  lines.forEach((line, i) => {
    if (!SLEEP.test(line)) return;
    const code = line.replace(/(['"`]).*?\1/g, '');
    if (!SLEEP.test(code)) return;
    if (COMMENT.test(code) || COMMENT.test(lines[i - 1] ?? '')) return;
    problems.push(`frontend/${name}:${i + 1}: ${line.trim()}`);
  });
}
if (problems.length) {
  console.error(problems.join('\n'));
  console.error(
    `\n${problems.length} uncommented sleep(s) in browser tests. Wait on a condition (settled, command, poll, waitForAsync)` +
      ' or, for a check that something does not happen, comment why (// absence: …).',
  );
  process.exit(1);
}
