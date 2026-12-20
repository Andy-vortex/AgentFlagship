import assert from 'node:assert/strict';
import test from 'node:test';
import {
  advisePlan,
  tally,
  usageBreakdown,
  type AgentInfo,
  type CallEntry,
  type ProposedTask,
  type UnitRate,
} from '../src/index.js';

test('AF19: final metering replaces estimates; missing data and subscription never imply zero price', () => {
  const rate: UnitRate = { asOf: '2025-12-01', currency: 'CNY', inputPerMillion: 2, outputPerMillion: 4 };
  const e: CallEntry = { id: 'one', attempt: 1, role: 'worker', channel: 'api', model: 'm', source: 'estimated', status: 'pending', input: 10 };
  const done: CallEntry = { ...e, status: 'completed', rate, input: 1000, output: 50, source: 'api' };
  const rollup = tally([
    e,
    done,
    { ...done, id: 'two', channel: 'cli', source: 'cli', role: 'review' },
    { ...e, id: 'three', role: 'planning', status: 'failed' },
  ]);
  assert.equal(rollup.rows.length, 3);
  assert.equal(rollup.input, 2010);
  assert.equal(rollup.output, 100);
  assert.deepEqual(rollup.amounts, { CNY: 0.0022 });
  assert.equal(rollup.unpriced, 2);
  assert.equal(rollup.missing, 1);
  assert.deepEqual(rollup.rows.map(r => r.amount), [0.0022, null, null]);
  assert.equal(tally([{ ...done, source: 'mixed' }]).unpriced, 1);
});

const member = (id: string) => ({ id, displayName: id, kind: 'cli', status: 'IDLE', installed: true, executablePath: '/test' }) as AgentInfo;
const task = (id: string, agentId: string, scope: string) => ({ id, agentId, writeScope: [scope], dependsOn: [] }) as ProposedTask;

test('AF21: advice respects locks, capability, quota, provider slots, dependencies and call budget', () => {
  const tasks = [task('a', 'claude', 'src'), task('b', 'codex', 'docs')];
  const agents = [member('claude'), member('codex'), member('goose')];
  const original = JSON.stringify([tasks, agents]);
  const result = advisePlan(tasks, agents, 3);
  assert.deepEqual(result.ids, ['claude', 'codex']);
  assert.match(result.declined[0], /goose/);
  assert.equal(advisePlan(tasks, agents, 3, { a: 'goose' }).mode, 'ask');
  assert.equal(advisePlan(tasks, agents, 3, { a: 'codex', b: 'codex' }).mode, 'single');
  assert.deepEqual(advisePlan(tasks, agents, 3, { a: 'codex' }).ids, ['codex', 'claude']);
  assert.equal(advisePlan(tasks, agents, 3, {}, 1).mode, 'ask');
  assert.equal(advisePlan(tasks, agents, 1).mode, 'single');
  assert.equal(advisePlan(tasks, agents.map(a => ({ ...a, providerId: 'same' })), 3).mode, 'single');
  assert.equal(advisePlan(tasks, agents.map(a => ({ ...a, quota: { remainingTokens: 0 } as any })), 3).mode, 'ask');
  assert.equal(advisePlan([tasks[0], task('b', 'codex', 'SRC/file')], agents, 3).mode, 'single');
  assert.equal(advisePlan([tasks[0], { ...tasks[1], dependsOn: ['a'] }], agents, 3).mode, 'single');
  assert.equal(JSON.stringify([tasks, agents]), original);
});

test('attempts split planning, worker, rework and review; unknown tokens are not zeros', () => {
  const base: CallEntry = { id: 'w', role: 'worker', model: 'irrelevant', attempt: 1, channel: 'cli', source: 'cli', status: 'completed', input: 3, output: 0 };
  const rows = tally([
    base,
    base,
    { ...base, id: 'retry', attempt: 2, source: 'estimated', output: 2 },
    { ...base, id: 'plan', role: 'planning', source: 'unknown', input: undefined, output: undefined },
    { ...base, id: 'r', role: 'review', source: 'mixed', output: undefined },
  ]).rows;
  const b = usageBreakdown(rows);
  assert.deepEqual(b.stages, { planning: 1, worker: 1, rework: 1, review: 1 });
  assert.deepEqual(b.sources, { reported: 1, estimated: 1, mixed: 1, unknown: 1 });
  assert.equal(b.missing, 2);
  assert.equal(b.output, 2);
  assert.equal(usageBreakdown([rows[2]]).input, null);
  assert.equal(usageBreakdown([base]).output, 0);
});
