// Block ARR: the words at the foot of 「布置办公室」, without a page (in the page: arrangePanel.test.ts).
import assert from 'node:assert/strict';
import test from 'node:test';
import type { FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { NOT_COUNTED, earlierSaid, saidText, savingOf, settledSaid, unknownText, verbOf, type Said } from '../../src/office3d/logic/arrangeSaid.ts';
import { OnePress } from '../../src/office3d/logic/onePress.ts';
import { refusalLines } from '../../src/office3d/logic/layoutShown.ts';
import type { LayoutChange, LayoutRefusal } from '../../src/world/layoutQueue.ts';

const place = (ownedId: string, col = 1, rotation: 0 | 90 = 0): LayoutChange => ({ kind: 'place', ownedId, itemId: 'i.' + ownedId, col, row: 2, rotation });
const away = (ownedId: string): LayoutChange => ({ kind: 'putAway', ownedId, itemId: 'i.' + ownedId } as LayoutChange);
const wall: LayoutChange = { kind: 'chooseDecor', slot: 'wall', ownedId: 'w', itemId: 'i.w', assetKey: 'k' };
const stored = { placements: [{ ownedId: 'a', itemId: 'i.a', col: 1, row: 2, rotation: 0 as const }] };
const act: Said & { kind: 'act' } = { kind: 'act', target: 'a', doing: '正在挪…', done: at => `挪好了${at ? `，现在${at}` : ''}。`, state: 'sending' };

test('the line claims it only when stored; refused, unanswered or let go of, it claims nothing', () => {
  const text = (said: Said, save = { changes: [] as LayoutChange[], failed: false }) => saidText(said, [], savingOf(save));
  assert.equal(text(act, { changes: [place('a')], failed: false }), '正在挪…');
  assert.equal(text(act, { changes: [place('a')], failed: true }), '', 'nobody knows: the line above says so');
  assert.equal(text(act, { changes: [place('b'), place('a')], failed: true }), '正在挪…', 'not even sent yet');
  assert.equal(text(act), '', 'taken out of the queue, its answer not heard yet');
  assert.equal(text(settledSaid(act, { ok: true }, '')), '挪好了。');
  assert.equal(text(settledSaid({ ...act, extra: true }, { ok: true }, '')), '挪好了。' + NOT_COUNTED);
  const error = { kind: 'network', message: '' } as const;
  assert.equal(text(settledSaid(act, { ok: false, reason: 'refused', error, conflict: false }, '没挪成：满了')), '没挪成：满了');
  assert.equal(text(settledSaid(act, { ok: false, reason: 'dropped' }, '')), '没有存上：小世界已经换过了。');
  assert.equal(text(settledSaid(act, { ok: false, reason: 'replaced' }, '')), '');
  const other: Said = { kind: 'text', text: '工位' };
  assert.equal(settledSaid(other, { ok: true }, ''), other, 'something else has been said since');
});

test('where it stands is read when it is said: moved again elsewhere, the line follows; on its way, no place is claimed', () => {
  const row = (col: number) => ({ ownedId: 'a', item: { name: '圆桌' }, placement: { ownedId: 'a', col, row: 2, turns: 0 } }) as unknown as FurnitureRow;
  const done = settledSaid(act, { ok: true }, '');
  assert.deepEqual([4, 9].map(col => saidText(done, [row(col)], new Map())), ['挪好了，现在第 5 列第 3 排。', '挪好了，现在第 10 列第 3 排。']);
  assert.equal(saidText(done, [row(4)], new Map([['a', 'sending']])), '挪好了。');
  assert.equal(saidText(done, [], new Map()), '挪好了。');
});

test('two presses on one piece: how the first ended is said where the second one alone would mislead', () => {
  const row = { ownedId: 'a', item: { name: '圆桌' }, placement: { ownedId: 'a', col: 4, row: 2, turns: 0 } } as unknown as FurnitureRow;
  const error = { kind: 'network', message: '' } as const;
  const ok = { ok: true } as const, no = { ok: false, reason: 'refused', error, conflict: false } as const;
  const say = (said: Said, save: 'sending' | 'unknown' | null = null) => saidText(said, [row], new Map(save ? [['a', save]] : []));
  const [kept, lost] = [earlierSaid(act, 'a', ok), earlierSaid(act, 'a', no)];
  assert.equal(say(kept, 'sending'), '正在挪…');
  assert.equal(say(kept, 'unknown'), '前一下存上了。');
  assert.equal(say(settledSaid(kept, no, '')), '前一下存上了。');
  assert.equal(say(settledSaid(kept, ok, '')), '挪好了，现在第 5 列第 3 排。');
  assert.equal(say(lost, 'unknown'), '');
  assert.equal(say(settledSaid(lost, no, '')), '');
  assert.equal(say(settledSaid(lost, ok, '')), '后一下存上了：按最后的样子摆好了，现在第 5 列第 3 排。');
  for (const [target, outcome] of [['b', ok], ['a', { ok: false, reason: 'replaced' }]] as const) assert.equal(earlierSaid(act, target, outcome), act);
});

test('a picked piece: its place is read when it is said, and left out while it is on its way', () => {
  const row = { ownedId: 'a', item: { name: '圆桌' }, placement: { ownedId: 'a', col: 4, row: 2, turns: 0 } } as unknown as FurnitureRow;
  const said: Said = { kind: 'picked', ownedId: 'a' };
  assert.equal(saidText(said, [row], new Map()), '选中了圆桌，第 5 列第 3 排。用清单里的方向按钮挪动。');
  assert.equal(saidText(said, [row], new Map([['a', 'sending']])), '选中了圆桌。用清单里的方向按钮挪动。');
  assert.equal(saidText(said, [{ ...row, placement: null }], new Map()), '');
});

test('without an answer: which change it is, what reading again said, what waits, and whether it goes on by itself', () => {
  assert.deepEqual([place('a', 5), place('a', 1, 90), place('b'), away('a'), wall].map(c => verbOf(c, stored)), ['挪成', '转成', '摆上', '收回仓库', '换上']);
  const save = { changes: [place('a', 5)], failed: true, retrying: true, refused: [] };
  const say = (more: object) => unknownText({ ...save, ...more }, stored, id => id.toUpperCase());
  assert.equal(say({}), '不知道「I.A」有没有挪成：没收到本地服务的回答。现在也读不到最新的布置。过一会儿会自动再试。');
  assert.equal(say({ checked: true, retrying: false, changes: [place('a', 5), wall] }), '不知道「I.A」有没有挪成：没收到本地服务的回答。重新读过一次，还没有挪成。后面还有 1 处改动没送出去。自动重试也没成功。');
  assert.equal(say({ failed: false }), '');
});

test('overtaken: a piece that is gone is said to be gone, and the newest office is claimed only once it was read', () => {
  const refused = ['a', 'b'].map((id): LayoutRefusal => ({ change: place(id), conflict: true, moving: true, error: { kind: 'world', status: 409, code: 'LAYOUT_CONFLICT', message: '' } }));
  const say = (reading: 'read' | 'reading' | 'failed') => refusalLines(refused, String, String, { reading, stands: id => id === 'a' });
  assert.deepEqual(say('read'), ['布置刚在别处改过，已换成最新的样子；「i.a」没挪成，「i.b」已经不在办公室里了，没挪成，看一眼再摆。']);
  assert.match(say('reading')[0], /^布置刚在别处改过，正在读最新的样子；/);
  assert.match(say('failed')[0], /^布置刚在别处改过，最新的样子还没读到；/);
  const conflict = { kind: 'world', status: 409, code: 'LAYOUT_CONFLICT', message: '' } as const;
  const nonPlace: LayoutRefusal[] = [
    { change: away('a'), conflict: true, error: conflict },
    { change: wall, conflict: true, error: conflict },
    { change: { kind: 'clearDecor', slot: 'floor' }, conflict: true, error: conflict },
  ];
  assert.deepEqual(refusalLines(nonPlace, String, String, { reading: 'read', stands: () => true }), [
    '布置刚在别处改过，已换成最新的样子；「i.a」没收回，「i.w」「默认装修」没换上，看一眼再改。',
  ]);
});

test('one press does one thing: a second one on what slid under it does not count, on the same button it does', () => {
  const at = (key: string, detail = 1, x = 10) => ({ key, detail, x, y: 10 });
  const one = new OnePress();
  assert.equal(one.counts(at('away a'), true), true);
  assert.deepEqual([one.counts(at('away b', 2), true), one.counts(at('away c', 3), true)], [false, false], 'the rest of the burst');
  assert.equal(one.counts(at('away b'), true), true, 'settled: a new press, even there');
  assert.equal(one.counts(at('away c', 1, 13), false), false, 'the same spot before the list has settled');
  assert.equal(one.counts(at('away c', 1, 30), false), true, 'somewhere else was meant');
  assert.equal(one.counts(at('', 1), true), true);
  assert.equal(one.counts(at('', 2), true), true, 'an arrow twice is two cells');
  assert.equal(one.counts(at('away a'), true), true);
  assert.equal(one.counts(at('out a', 0), false), true, 'the keyboard');
});
