// Block B16: coin floats over paid heads in the 3D office.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry } from '@agent-office/shared';
import { COIN_FLOAT_MS, addCoinFloats, liveCoinFloats, paidMembers } from '../../src/office3d/logic/coinFloat.ts';

function salary(id: number, agentId: string, memberDelta: number): LedgerEntry {
  return { id, kind: 'salary', createdAt: 0, agentId, gross: memberDelta + 10, memberDelta, treasuryDelta: 10 };
}

function player(drawn: readonly string[]) {
  const played: string[] = [];
  return { played, play: (id: string) => { played.push(id); return drawn.includes(id); } };
}

test('coin float: each paid member drawn in 3D nods and gets 「+share」 for 2 seconds', () => {
  const p = player(['a', 'b']);
  const floats = addCoinFloats([], [salary(1, 'a', 270), salary(2, 'b', 180)], 1000, { reduced: false, play: p.play });
  assert.deepEqual(p.played, ['a', 'b']);
  assert.deepEqual(floats.map((f) => [f.agentId, f.amount, f.until]), [['a', 270, 1000 + COIN_FLOAT_MS], ['b', 180, 1000 + COIN_FLOAT_MS]]);
  assert.deepEqual(liveCoinFloats(floats, 1000 + COIN_FLOAT_MS), []);
});

test('coin float: a member not drawn (or refused by the scene) gets no float, only the toast', () => {
  const p = player(['a']);
  const floats = addCoinFloats([], [salary(1, 'a', 90), salary(2, 'z', 90)], 0, { reduced: false, play: p.play });
  assert.deepEqual(floats.map((f) => f.agentId), ['a']);
  assert.deepEqual(p.played, ['a', 'z']);
});

test('coin float: reduced motion: no float, no emote', () => {
  const p = player(['a']);
  const floats = addCoinFloats([], [salary(1, 'a', 90)], 0, { reduced: true, play: p.play });
  assert.deepEqual(floats, []);
  assert.deepEqual(p.played, [], 'emote-yes is not even asked for');
});

test('coin float: the same member twice: one float, restarted with the shares added up for display', () => {
  const p = player(['a']);
  let floats = addCoinFloats([], [salary(1, 'a', 90), salary(2, 'a', 180)], 0, { reduced: false, play: p.play });
  assert.deepEqual(floats.map((f) => f.amount), [270]);
  assert.deepEqual(p.played, ['a'], 'one nod for one announcement');
  floats = addCoinFloats(floats, [salary(3, 'a', 90)], 1500, { reduced: false, play: p.play });
  assert.deepEqual(floats.map((f) => [f.amount, f.startedAt, f.until]), [[360, 1500, 1500 + COIN_FLOAT_MS]]);
  floats = addCoinFloats(floats, [salary(4, 'a', 90)], 1500 + COIN_FLOAT_MS, { reduced: false, play: p.play });
  assert.deepEqual(floats.map((f) => f.amount), [90], 'after it went, a new one starts from this salary');
});

test('coin float: purchases make no float', () => {
  const p = player(['a']);
  const buy: LedgerEntry = { id: 1, kind: 'purchase', createdAt: 0, agentId: 'a', gross: 60, memberDelta: -60, treasuryDelta: 0 };
  assert.deepEqual(addCoinFloats([], [buy], 0, { reduced: false, play: p.play }), []);
  assert.deepEqual(p.played, []);
});

test('N8: who nods is decided once, outside the state update; running the update twice nods nobody twice', () => {
  const p = player(['a', 'b']);
  const entries = [salary(1, 'a', 270), salary(2, 'b', 180), salary(3, 'a', 30)];
  assert.deepEqual(paidMembers(entries), ['a', 'b']);
  const nodded = new Set(paidMembers(entries).filter(p.play));
  // React may run an updater twice (strict mode): with a decided set, the side effect is not repeated.
  const update = (active: ReturnType<typeof liveCoinFloats>) => addCoinFloats(active, entries, 0, { reduced: false, play: (id) => nodded.has(id) });
  update([]); const floats = update([]);
  assert.deepEqual(p.played, ['a', 'b'], 'each nods once');
  assert.deepEqual(floats.map((f) => [f.agentId, f.amount]), [['a', 300], ['b', 180]]);
});
