// Block K5: the interface's own view of the seasons and the sets. The kernel has the same rule in
// crates/kernel/src/world/catalog/season.rs; the days below are the ones its tests use.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { WorldCatalogItem } from '../src/world.ts';
import { isInSeason, itemsOfSet, localDay, seasonDates, seasonReturnText, seasonState, seasonText, setProgress } from '../src/world-season.ts';

const at = (month: number, day: number) => ({ month, day });
const summer = { availability: { from: '06-01', to: '08-31' } };
const winter = { availability: { from: '12-01', to: '02-15' } };

test('a season holds both its days and may run over the new year; an item without one is always on sale', () => {
  for (const [d, on] of [[at(5, 31), false], [at(6, 1), true], [at(7, 15), true], [at(8, 31), true], [at(9, 1), false], [at(1, 1), false]] as const) {
    assert.equal(isInSeason(summer, d), on, JSON.stringify(d));
  }
  for (const [d, on] of [[at(11, 30), false], [at(12, 1), true], [at(12, 31), true], [at(1, 1), true], [at(2, 15), true], [at(2, 16), false], [at(7, 1), false]] as const) {
    assert.equal(isInSeason(winter, d), on, JSON.stringify(d));
  }
  assert.equal(isInSeason({ availability: { from: '01-15', to: '03-05' } }, at(2, 29)), true, 'a leap day inside a season');
  assert.equal(isInSeason({ availability: { from: '13-01', to: '02-15' } }, at(1, 1)), false, 'a season that is not one never opens');
  assert.deepEqual(seasonState({}, at(1, 1)), { kind: 'always' });
  assert.deepEqual(seasonState(winter, at(7, 1)), { kind: 'out', from: at(12, 1), to: at(2, 15) });
});

test('today is the day of the clock on this computer, whatever its zone', () => {
  // Built from local parts: the same in every zone, also at the last moment of a year and on a day the clock changes.
  assert.deepEqual(localDay(new Date(2026, 11, 31, 23, 59, 59)), at(12, 31));
  assert.deepEqual(localDay(new Date(2027, 0, 1, 0, 0, 0)), at(1, 1));
  assert.deepEqual(localDay(new Date(2026, 10, 1, 23, 30)), at(11, 1));
});

test('the words: the days of the season, and when it comes back', () => {
  assert.equal(seasonDates(winter), '12 月 1 日—2 月 15 日');
  assert.equal(seasonText(winter), '12 月 1 日—2 月 15 日限定');
  assert.deepEqual([seasonDates({}), seasonText({}), seasonReturnText({}, at(1, 1))], [null, null, null]);
  assert.equal(seasonReturnText(winter, at(7, 1)), '12 月再来');
  assert.equal(seasonReturnText(winter, at(1, 1)), null, 'on sale');
  // Within the month it starts in, before and after.
  const autumn = { availability: { from: '10-10', to: '10-20' } };
  assert.equal(seasonReturnText(autumn, at(10, 3)), '10 月 10 日再来');
  assert.equal(seasonReturnText(autumn, at(10, 25)), '明年 10 月再来');
});

test('a set: whose things count, copies count once, what is no longer sold counts only for whoever has it', () => {
  const item = (id: string, payer: 'member' | 'treasury', more: Partial<WorldCatalogItem> = {}) => ({ id, payer, sets: ['s'], ...more }) as WorldCatalogItem;
  const catalog = { items: [item('hat', 'member'), item('tree', 'treasury'), item('old', 'treasury', { retired: true }), item('else', 'treasury', { sets: ['t'] }), item('mug', 'member')] };
  assert.deepEqual(itemsOfSet(catalog, 's').map(i => i.id), ['hat', 'tree', 'old', 'mug']);
  const has = [{ itemId: 'hat', owner: 'member:codex' }, { itemId: 'tree', owner: 'treasury' }, { itemId: 'tree', owner: 'treasury' }, { itemId: 'mug', owner: 'member:claude' }] as const;
  assert.deepEqual(setProgress(catalog, has, 's', 'codex'), { setId: 's', total: 3, owned: 2, missing: ['mug'], complete: false });
  assert.deepEqual(setProgress(catalog, has, 's', null), { setId: 's', total: 3, owned: 1, missing: ['hat', 'mug'], complete: false });
  assert.deepEqual(setProgress(catalog, [...has, { itemId: 'mug', owner: 'member:codex' }, { itemId: 'old', owner: 'treasury' }], 's', 'codex'),
    { setId: 's', total: 4, owned: 4, missing: [], complete: true });
  assert.equal(setProgress(catalog, has, 'nothing', 'codex').complete, false, 'an empty set is never complete');
});
