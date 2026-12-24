import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { ESLint } from 'eslint';
import { budgetPath, compareBudget, countWarnings, readBudget, validateBudget } from './lint-budget-lib.mjs';

const cli = fileURLToPath(new URL('./lint-budget.mjs', import.meta.url));
const result = (...messages) => ({ messages });

function tempDir(t) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'lint-budget-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function run(args, options = {}) {
  return spawnSync(process.execPath, args, { encoding: 'utf8', windowsHide: true, timeout: 60_000, ...options });
}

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
  assert.deepEqual(validateBudget(readBudget(budgetPath)), []);
});

test('lint budget rejects budgets that are not a map of whole non-negative counts', () => {
  assert.equal(validateBudget([1]).length, 1);
  assert.equal(validateBudget(null).length, 1);
  assert.equal(validateBudget({ a: -1, b: 1.5, c: '2', d: 0 }).length, 3);
});

test('lint budget command fails when the budget file cannot be read', (t) => {
  const missing = path.join(tempDir(t), 'missing.json');
  const child = run([cli, '--budget', missing]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /cannot read/);
});

test('lint budget command fails when the budget file is not JSON', (t) => {
  const file = path.join(tempDir(t), 'budget.json');
  writeFileSync(file, '{ "a": 1,');
  const child = run([cli, '--budget', file]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /not valid JSON/);
});

test('lint budget command fails when the budget holds bad counts', (t) => {
  const file = path.join(tempDir(t), 'budget.json');
  writeFileSync(file, JSON.stringify({ 'react-hooks/refs': -3 }));
  const child = run([cli, '--budget', file]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /whole number/);
});

test('lint budget command rejects unknown arguments', () => {
  const child = run([cli, '--budget']);
  assert.equal(child.status, 2, child.stderr);
});

test('lint budget command runs however its path is written', (t) => {
  const dir = tempDir(t);
  const missing = path.join(dir, 'missing.json');
  const root = path.dirname(path.dirname(cli));
  const expectFailure = (script, options) => {
    const child = run([script, '--budget', missing], options);
    assert.equal(child.status, 1, `${script}: ${child.stderr}`);
    assert.match(child.stderr, /cannot read/);
  };
  expectFailure(path.relative(root, cli), { cwd: root });
  // Through a directory link (a junction on Windows) the path differs from the module's
  // real path; the check must still run instead of exiting 0 without linting anything.
  const link = path.join(dir, 'scripts-link');
  symlinkSync(path.dirname(cli), link, process.platform === 'win32' ? 'junction' : 'dir');
  try {
    expectFailure(path.join(link, path.basename(cli)));
  } finally {
    unlinkSync(link);
  }
});

test('the lint configuration refuses dangerouslySetInnerHTML in the interface', async () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  const eslint = new ESLint({ cwd: root });
  const found = async (text) => {
    const [{ messages }] = await eslint.lintText(text, { filePath: path.join(root, 'packages', 'ui', 'src', 'main.tsx') });
    return messages.filter((m) => m.ruleId === 'no-restricted-syntax' && m.severity === 2).length;
  };
  assert.equal(await found('export const a = <p dangerouslySetInnerHTML={{ __html: "<b>x</b>" }} />;\n'), 1);
  assert.equal(await found('export const props = { dangerouslySetInnerHTML: { __html: "x" } };\n'), 1);
  assert.equal(await found('export const props = { "dangerouslySetInnerHTML": { __html: "x" } };\n'), 1);
  assert.equal(await found('export const a = <p title="x">x</p>;\n'), 0);
});
