// 「穿上整套」 is one action (logic/outfitChange.ts): everything goes on, or the member looks as before, whatever stops it.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { EquipmentSlot, WorldMemberProfile } from '@agent-office/shared';
import type { WorldApiError } from '../../src/world/api.ts';
import type { EquipOutcome } from '../../src/world/store.ts';
import { cancelOutfit, onOutfitChange, outfitUnderway, startOutfit, type OutfitChange, type OutfitEnd, type OutfitPiece, type OutfitStore } from '../../src/office3d/logic/outfitChange.ts';

const REFUSED: WorldApiError = { kind: 'world', status: 409, code: 'NOT_OWNED' as never, message: '' };
const OFFLINE: WorldApiError = { kind: 'network', message: 'gone' };
const PIECES: OutfitPiece[] = [
  { slot: 'top', ownedId: 'top-new', name: '上衣' }, { slot: 'bottom', ownedId: 'bottom-new', name: '下装' },
  { slot: 'head', ownedId: 'head-new', name: '帽子' }, { slot: 'face', ownedId: 'face-new', name: '眼镜' }, { slot: 'hand', ownedId: 'hand-new', name: '奶茶' },
];
const BEFORE = { top: 'top-old', head: 'head-old' };

/** A member's places in the kernel; each request waits for `answer()`, so a test decides what happens in between. */
function kernel(worn: Partial<Record<EquipmentSlot, string>> = BEFORE) {
  const state = {
    worn: { ...worn } as Partial<Record<EquipmentSlot, string>>,
    asked: [] as string[],
    /** By request, e.g. `head:head-new`: how it fails. `done`: it took effect all the same. */
    fails: new Map<string, { error: WorldApiError; done?: boolean }>(),
    waiting: [] as Array<() => void>,
  };
  const ask = (slot: EquipmentSlot, value: string | null) => new Promise<EquipOutcome>(resolve => {
    const what = `${slot}:${value ?? '-'}`;
    state.asked.push(what);
    state.waiting.push(() => {
      const failure = state.fails.get(what);
      if (!failure || failure.done) {
        if (value) state.worn[slot] = value;
        else delete state.worn[slot];
      }
      resolve(failure ? { ok: false, error: failure.error } : { ok: true, member: {} as WorldMemberProfile });
    });
  });
  const store: OutfitStore = { equip: (_, slot, id) => ask(slot, id), unequip: (_, slot) => ask(slot, null), worn: (_, slot) => state.worn[slot] ?? null };
  const breath = () => new Promise<void>(r => { setImmediate(r); });
  const answer = async (n = 1) => {
    for (let i = 0; i < n; i++) {
      await breath();
      state.waiting.shift()?.();
      await breath();
    }
  };
  return { state, store, answer };
}
/** Answers whatever is still asked for until the change has ended; one that never ends fails here instead of hanging. */
async function ended(change: OutfitChange, answer: (n?: number) => Promise<void>): Promise<OutfitEnd> {
  let end: OutfitEnd | null = null;
  void change.end.then(e => { end = e; });
  for (let i = 0; i < 30 && !end; i++) await answer();
  assert.ok(end, 'the change came to an end');
  return end;
}
const start = (store: OutfitStore, who = 'a') => startOutfit(store, who, 'seaside', PIECES, e => e.kind);

test('all five go on, one after the other, and only then it is said to be done', async () => {
  const { state, store, answer } = kernel();
  const change = start(store)!;
  assert.equal(outfitUnderway('a'), 'seaside');
  assert.deepEqual(await ended(change, answer), { kind: 'worn' });
  assert.deepEqual(state.worn, { top: 'top-new', bottom: 'bottom-new', head: 'head-new', face: 'face-new', hand: 'hand-new' });
  assert.equal(state.asked.length, 5);
  assert.equal(outfitUnderway('a'), null);
});

test('called off after three of five (Esc): what was changed goes back, no further piece is asked for', async () => {
  const { state, store, answer } = kernel();
  const change = start(store)!;
  await answer(2);
  cancelOutfit('a'); // the third is on its way
  await answer(1);
  assert.equal(outfitUnderway('a'), 'seaside', 'still going back: nothing else may be changed yet');
  assert.deepEqual(await ended(change, answer), { kind: 'restored', piece: null, reason: null });
  assert.deepEqual(state.worn, BEFORE);
  assert.deepEqual(state.asked, ['top:top-new', 'bottom:bottom-new', 'head:head-new', 'head:head-old', 'bottom:-', 'top:top-old']);
});

test('called off before the first request: nothing is asked for at all', async () => {
  const { state, store, answer } = kernel();
  const change = start(store)!;
  change.cancel();
  assert.deepEqual(await ended(change, answer), { kind: 'restored', piece: null, reason: null });
  assert.deepEqual([state.asked, state.worn], [[], BEFORE]);
});

test('one piece is refused: the others go back, and what failed is known', async () => {
  const { state, store, answer } = kernel();
  state.fails.set('head:head-new', { error: REFUSED });
  const change = start(store)!;
  assert.deepEqual(await ended(change, answer), { kind: 'restored', piece: '帽子', reason: 'world' });
  assert.deepEqual(state.worn, BEFORE);
  assert.ok(!state.asked.includes('head:head-old'), 'a refused change changed nothing');
});

test('no answer to one piece, which was put on all the same: that place goes back as well', async () => {
  const { state, store, answer } = kernel();
  state.fails.set('head:head-new', { error: OFFLINE, done: true });
  const change = start(store)!;
  assert.deepEqual((await ended(change, answer)).kind, 'restored');
  assert.deepEqual(state.worn, BEFORE);
});

test('not even going back works: it is said which pieces may still be on', async () => {
  const { state, store, answer } = kernel();
  state.fails.set('head:head-new', { error: REFUSED });
  state.fails.set('bottom:-', { error: OFFLINE });
  const change = start(store)!;
  assert.deepEqual(await ended(change, answer), { kind: 'stuck', piece: '帽子', reason: 'world', left: ['下装'] });
  assert.equal(state.worn.top, 'top-old', 'the rest still went back');
});

test('a second click, before the panel has drawn anything, starts nothing; another member can change meanwhile', async () => {
  const { state, store, answer } = kernel();
  const heard: Array<string | null> = [];
  const off = onOutfitChange(() => heard.push(outfitUnderway('a')));
  const change = start(store)!;
  assert.equal(start(store), null);
  const other = kernel();
  const second = start(other.store, 'b')!;
  assert.deepEqual([(await ended(change, answer)).kind, (await ended(second, other.answer)).kind, state.asked.length], ['worn', 'worn', 5]);
  assert.ok(start(store), 'and again afterwards');
  cancelOutfit('a');
  off();
  assert.deepEqual([heard[0], heard.includes(null)], ['seaside', true]);
});

test('a place somebody has changed since is left as they want it', async () => {
  const { state, store, answer } = kernel();
  const change = start(store)!;
  await answer(2);
  state.worn.top = 'top-from-elsewhere';
  cancelOutfit('a');
  assert.equal((await ended(change, answer)).kind, 'restored');
  assert.deepEqual(state.worn, { top: 'top-from-elsewhere', head: 'head-old' });
});
