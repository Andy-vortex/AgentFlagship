// Pure helpers for scripts/lint-budget.mjs, kept apart so tests can import them
// without running ESLint over the repository.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const repoRoot = fileURLToPath(new URL('../', import.meta.url));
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

// A budget is an object mapping rule names to whole, non-negative warning counts.
export function validateBudget(budget) {
  if (budget === null || typeof budget !== 'object' || Array.isArray(budget)) {
    return ['lint budget must be a JSON object of rule name to warning count'];
  }
  const problems = [];
  for (const [rule, count] of Object.entries(budget)) {
    if (!Number.isInteger(count) || count < 0) problems.push(`${rule}: count must be a whole number >= 0`);
  }
  return problems;
}

// Reads and checks the budget file. Throws with a readable message on any problem,
// so the command line fails instead of linting against a budget it could not read.
export function readBudget(file) {
  let text;
  try {
    text = readFileSync(file, 'utf8');
  } catch (error) {
    throw new Error(`cannot read ${file}: ${error.message}`, { cause: error });
  }
  let budget;
  try {
    budget = JSON.parse(text);
  } catch (error) {
    throw new Error(`${file} is not valid JSON: ${error.message}`, { cause: error });
  }
  const problems = validateBudget(budget);
  if (problems.length > 0) throw new Error(`${file}: ${problems.join('; ')}`);
  return budget;
}
