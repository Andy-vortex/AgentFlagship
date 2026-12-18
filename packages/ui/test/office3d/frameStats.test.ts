import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { benchOverride, DEMO_TEAM_MAX } from '../../src/office3d/logic/demoTeam.ts';
import {
  BUDGET_KEYS, checkBudget, combinePasses, measuredValues, renderTargetBytes, settled, textureBytes,
  type Budget, type FrameStats,
} from '../../src/office3d/logic/frameStats.ts';

const frame = (over: Partial<FrameStats> = {}): FrameStats => ({
  ...combinePasses({ calls: 300, triangles: 20000, points: 0, lines: 0 }, { calls: 250, triangles: 15000 },
    { geometries: 90, textures: 12, programs: 14 }),
  ...over,
});

test('the benchmark switch is on only for the literal true on the page global', () => {
  assert.equal(benchOverride(undefined), false);
  assert.equal(benchOverride({}), false);
  assert.equal(benchOverride({ __AO_OFFICE3D_BENCH__: 'true' }), false, 'a string is not taken');
  assert.equal(benchOverride({ __AO_OFFICE3D_BENCH__: 1 }), false);
  assert.equal(benchOverride({ __AO_OFFICE3D_BENCH__: true }), true);
  assert.equal(DEMO_TEAM_MAX, 20, 'the stand-in team reaches the 20 people the budget is measured at');
});

test('the shadow pass and the main pass add up; memory numbers pass through', () => {
  const f = frame();
  assert.equal(f.mainCalls, 300);
  assert.equal(f.shadowCalls, 250);
  assert.equal(f.calls, 550);
  assert.equal(f.triangles, 35000);
  assert.deepEqual([f.geometries, f.textures, f.programs], [90, 12, 14]);
});

test('texture and shadow map bytes', () => {
  assert.equal(textureBytes(512, 512, false), 512 * 512 * 4);
  assert.equal(textureBytes(512, 512, true), Math.round((512 * 512 * 4 * 4) / 3), 'a mipmap chain adds a third');
  assert.equal(textureBytes(0, 512, true), 0);
  assert.equal(textureBytes(Number.NaN, 4, false), 0);
  assert.equal(renderTargetBytes(2048, 2048), 2048 * 2048 * 8);
  assert.equal(renderTargetBytes(-1, 4), 0);
});

test('the budget fails on any value above its limit and on a value that was not measured', () => {
  const budget: Budget = { limits: { mainCalls: 320, shadowCalls: 260, programs: 20 }, targets: { mainCalls: 160 } };
  const ok = checkBudget(measuredValues(frame(), { geometries: 0, textures: 1, renderTargets: 0, total: 1 }), budget);
  assert.deepEqual(ok.failures, []);
  assert.equal(ok.rows.length, BUDGET_KEYS.length);
  assert.deepEqual(ok.rows.find(r => r.key === 'mainCalls'), { key: 'mainCalls', actual: 300, limit: 320, target: 160, over: false });
  assert.equal(ok.rows.find(r => r.key === 'textureBytes')?.limit, null, 'a key without a limit is reported, not enforced');

  // The reverse check of the CI step: a hundred extra draw calls must turn it red.
  const more = checkBudget(measuredValues(frame({ mainCalls: 400 }), { geometries: 0, textures: 1, renderTargets: 0, total: 1 }), budget);
  assert.deepEqual(more.failures, ['mainCalls 400 > 320']);

  const missing = checkBudget({ shadowCalls: 1, programs: 1 }, budget);
  assert.deepEqual(missing.failures, ['mainCalls not measured (limit 320)']);
  assert.deepEqual(checkBudget({ mainCalls: Number.NaN, shadowCalls: 1, programs: 1 }, budget).failures, ['mainCalls not measured (limit 320)']);
});

test('the committed budget caps every key, names a target for each and keeps the recorded values under the caps', () => {
  const file = JSON.parse(readFileSync(new URL('../../../../scripts/office3d-budget.json', import.meta.url), 'utf8')) as Budget & {
    recorded: Record<string, number>;
  };
  for (const key of BUDGET_KEYS) {
    const limit = file.limits[key];
    const target = file.targets?.[key];
    const recorded = file.recorded[key];
    assert.equal(typeof limit, 'number', `${key} has a limit`);
    assert.equal(typeof target, 'number', `${key} has a target`);
    assert.equal(typeof recorded, 'number', `${key} has a recorded value`);
    assert.ok(recorded <= limit!, `${key}: recorded ${recorded} within the limit ${limit}`);
  }
  // The caps stay tight enough that a hundred extra draw calls in the main pass fail the check.
  assert.ok(file.recorded.mainCalls + 100 > file.limits.mainCalls!, 'main pass cap leaves less than 100 calls of slack');
  assert.ok(file.recorded.shadowCalls + 100 > file.limits.shadowCalls!, 'shadow pass cap leaves less than 100 calls of slack');
});

test('numbers count as settled only when the last samples agree', () => {
  assert.equal(settled([], 3), false);
  assert.equal(settled([frame(), frame()], 3), false);
  assert.equal(settled([frame({ mainCalls: 1 }), frame(), frame(), frame()], 3), true);
  assert.equal(settled([frame(), frame(), frame({ textures: 13 })], 3), false);
  assert.equal(settled([frame(), null, frame()], 3), false);
});
