// Runs ESLint over the repository and fails on any error, or when the number of
// warnings for a rule goes above the count recorded in lint-budget.json.
// Warnings are only allowed for rules listed there (known UI debt).
//
//   node scripts/lint-budget.mjs           check (used by `pnpm lint` and CI)
//   node scripts/lint-budget.mjs --write   record the current counts after paying debt down
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const budgetPath = fileURLToPath(new URL('./lint-budget.json', import.meta.url));

export function countWarnings(results) {
  const counts = {};
  for (const result of results) {
    for (const message of result.messages) {
      if (message.severity !== 1) continue;
      const rule = message.ruleId ?? '(no rule)';
      counts[rule] = (counts[rule] ?? 0) + 1;
    }
  }
  return counts;
}

export function compareBudget(counts, budget) {
  const over = [];
  const under = [];
  for (const rule of new Set([...Object.keys(counts), ...Object.keys(budget)])) {
    const actual = counts[rule] ?? 0;
    const allowed = budget[rule] ?? 0;
    if (actual > allowed) over.push({ rule, actual, allowed });
    else if (actual < allowed) under.push({ rule, actual, allowed });
  }
  const sort = (list) => list.sort((a, b) => a.rule.localeCompare(b.rule));
  return { over: sort(over), under: sort(under) };
}

async function main() {
  const { ESLint } = await import('eslint');
  const root = path.dirname(path.dirname(budgetPath));
  const eslint = new ESLint({ cwd: root });
  const results = await eslint.lintFiles(['.']);
  const formatter = await eslint.loadFormatter('stylish');
  const errors = results.reduce((sum, r) => sum + r.errorCount + r.fatalErrorCount, 0);
  const counts = countWarnings(results);

  if (process.argv.includes('--write')) {
    if (errors > 0) {
      process.stdout.write(await formatter.format(results));
      console.error('lint budget: fix the errors before recording warning counts.');
      process.exit(1);
    }
    const sorted = Object.fromEntries(Object.entries(counts).sort(([a], [b]) => a.localeCompare(b)));
    writeFileSync(budgetPath, JSON.stringify(sorted, null, 2) + '\n');
    console.log('lint budget: recorded', sorted);
    return;
  }

  const budget = JSON.parse(readFileSync(budgetPath, 'utf8'));
  const { over, under } = compareBudget(counts, budget);
  const output = await formatter.format(errors > 0 || over.length > 0 ? results : results.filter((r) => r.errorCount > 0));
  if (output) process.stdout.write(output);
  for (const item of over) {
    console.error(`lint budget: ${item.rule} has ${item.actual} warnings, recorded limit is ${item.allowed}.`);
  }
  for (const item of under) {
    console.log(`lint budget: ${item.rule} dropped to ${item.actual} (limit ${item.allowed}); run node scripts/lint-budget.mjs --write to lock it in.`);
  }
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  if (errors > 0 || over.length > 0) {
    console.error(`lint budget: failed (${errors} errors, ${over.length} rules over budget).`);
    process.exit(1);
  }
  console.log(`lint budget: ok, 0 errors, ${total} known warnings within budget.`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
