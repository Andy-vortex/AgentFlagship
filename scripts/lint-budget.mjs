// Runs ESLint over the repository and fails on any error, or when the number of
// warnings for a rule goes above the count recorded in lint-budget.json.
// Warnings are only allowed for rules listed there (known UI debt).
//
//   node scripts/lint-budget.mjs           check (used by `pnpm lint` and CI)
//   node scripts/lint-budget.mjs --write   record the current counts after paying debt down
//   --budget <file>                        use another budget file (tests)
//
// This file is only the command line: it always runs, however its path was written.
// The helpers live in lint-budget-lib.mjs.
import { writeFileSync } from 'node:fs';
import { budgetPath, compareBudget, countWarnings, readBudget, repoRoot } from './lint-budget-lib.mjs';

function parseArgs(argv) {
  const options = { write: false, budget: budgetPath };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--write') options.write = true;
    else if (arg === '--budget' && i + 1 < argv.length) options.budget = argv[++i];
    else throw new Error(`unknown argument ${arg}`);
  }
  return options;
}

async function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`lint budget: ${error.message}`);
    console.error('usage: node scripts/lint-budget.mjs [--write] [--budget <file>]');
    return 2;
  }

  let budget;
  if (!options.write) {
    // Read the budget before linting, so a broken budget fails fast and loudly.
    try {
      budget = readBudget(options.budget);
    } catch (error) {
      console.error(`lint budget: ${error.message}`);
      return 1;
    }
  }

  const { ESLint } = await import('eslint');
  const eslint = new ESLint({ cwd: repoRoot });
  const results = await eslint.lintFiles(['.']);
  const formatter = await eslint.loadFormatter('stylish');
  const errors = results.reduce((sum, r) => sum + r.errorCount + r.fatalErrorCount, 0);
  const counts = countWarnings(results);

  if (options.write) {
    if (errors > 0) {
      process.stdout.write(await formatter.format(results));
      console.error('lint budget: fix the errors before recording warning counts.');
      return 1;
    }
    const sorted = Object.fromEntries(Object.entries(counts).sort(([a], [b]) => a.localeCompare(b)));
    writeFileSync(options.budget, JSON.stringify(sorted, null, 2) + '\n');
    console.log('lint budget: recorded', sorted);
    return 0;
  }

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
    return 1;
  }
  console.log(`lint budget: ok, 0 errors, ${total} known warnings within budget.`);
  return 0;
}

process.exitCode = await main();
