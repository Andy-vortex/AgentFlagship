import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { budgetPath, compareBudget, countWarnings } from './lint-budget.mjs';

const result = (...messages) => ({ messages });

test('lint budget counts warnings per rule and ignores errors', () => {
  const counts = countWarnings([
    result({ ruleId: 'a', severity: 1 }, { ruleId: 'a', severity: 1 }, { ruleId: 'b', severity: 2 }),
    result({ ruleId: 'c', severity: 1 }),
  ]);
  assert.deepEqual(counts, { a: 2, c: 1 });
});

test('lint budget fails when a rule goes over its recorded count or is not listed', () => {
  const { over, under } = compareBudget({ a: 3, b: 1, new: 1 }, { a: 2, b: 4 });
  assert.deepEqual(over, [
    { rule: 'a', actual: 3, allowed: 2 },
    { rule: 'new', actual: 1, allowed: 0 },
  ]);
  assert.deepEqual(under, [{ rule: 'b', actual: 1, allowed: 4 }]);
});

test('lint budget passes at or under the recorded counts', () => {
  assert.deepEqual(compareBudget({ a: 2 }, { a: 2, b: 1 }).over, []);
});

test('recorded lint budget only holds whole non-negative counts', () => {
  const budget = JSON.parse(readFileSync(budgetPath, 'utf8'));
  for (const [rule, count] of Object.entries(budget)) {
    assert.ok(Number.isInteger(count) && count >= 0, rule);
  }
});
