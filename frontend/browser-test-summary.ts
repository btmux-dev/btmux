/**
 * Merge `browser-test-stack.ts --results` files (one per shard) into a
 * Markdown summary of how often each file failed, and at which steps.
 *
 * Usage: bun browser-test-summary.ts <results.json>...
 */
import { readFileSync } from 'node:fs';

type Result = { file: string; run: number; ok: boolean; seconds: number; step?: string };

const files = new Map<string, Result[]>();
for (const name of process.argv.slice(2)) {
  for (const result of (JSON.parse(readFileSync(name, 'utf8')) as { results: Result[] }).results) {
    files.set(result.file, [...(files.get(result.file) ?? []), result]);
  }
}
const rows = [...files].map(([file, runs]) => ({
  file,
  runs: runs.length,
  failed: runs.filter((run) => !run.ok).sort((a, b) => a.run - b.run),
  seconds: Math.round(runs.reduce((sum, run) => sum + run.seconds, 0) / runs.length),
}));
rows.sort((a, b) => b.failed.length / b.runs - a.failed.length / a.runs || a.file.localeCompare(b.file));

const failures = rows.reduce((sum, row) => sum + row.failed.length, 0);
const total = rows.reduce((sum, row) => sum + row.runs, 0);
console.log('## Browser test repeats\n');
console.log(
  failures
    ? `${failures} of ${total} runs failed, in ${rows.filter((row) => row.failed.length).length} of ${rows.length} files.\n`
    : `All ${total} runs of ${rows.length} files passed.\n`,
);
console.log('| File | Failed | Runs | Avg. time | Failed steps |');
console.log('| --- | ---: | ---: | ---: | --- |');
const cell = (text: string) => text.replaceAll('|', '\\|').replaceAll('\n', ' ');
for (const row of rows) {
  const steps = row.failed.map((run) => `run ${run.run} ${run.step ?? ''}`.trim());
  console.log(
    `| ${cell(row.file)} | ${row.failed.length} | ${row.runs} | ${row.seconds}s | ${cell(steps.join('; ')) || ''} |`,
  );
}
