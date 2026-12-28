// 「穿上整套」 is one action (logic/outfitChange.ts): everything goes on, or the member looks as before, whatever stops it.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { EquipmentSlot, WorldMemberProfile } from '@agent-office/shared';
import { createHttpWorldAdapter, describeWorldFailure, type WorldApiError } from '../../src/world/api.ts';
import type { EquipOutcome } from '../../src/world/store.ts';
import { outfitResult } from '../../src/office3d/logic/wardrobe.ts';
import { cancelOutfit, onOutfitChange, outfitUnderway, startOutfit, type After, type OutfitChange, type OutfitEnd, type OutfitPiece, type OutfitStore } from '../../src/office3d/logic/outfitChange.ts';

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
    /** Requests that never get an answer, by name; `takes`: they reach the kernel all the same. */
    silent: new Map<string, { takes: 'at once' | 'never' }>(),
    /** What the places were after every request that took effect. */
    history: [] as string[],
    /** Whether the kernel says what is worn when asked. */
    tells: true,
    given: [] as string[],
  };
  const put = (slot: EquipmentSlot, value: string | null) => {
    if (value) state.worn[slot] = value;
    else delete state.worn[slot];
    state.history.push(`${slot}:${value ?? '-'}`);
  };
  const ask = (slot: EquipmentSlot, value: string | null, signal: AbortSignal) => new Promise<EquipOutcome>(resolve => {
    const what = `${slot}:${value ?? '-'}`;
    state.asked.push(what);
    const silent = state.silent.get(what);
    if (silent) {
      if (silent.takes === 'at once') put(slot, value);
      signal.addEventListener('abort', () => state.given.push(what));
      return;
    }
    state.waiting.push(() => {
      const failure = state.fails.get(what);
      if (!failure || failure.done) put(slot, value);
      resolve(failure ? { ok: false, error: failure.error } : { ok: true, member: {} as WorldMemberProfile });
    });
  });
  const store: OutfitStore = {
    equip: (_, slot, id, signal) => ask(slot, id, signal), unequip: (_, slot, signal) => ask(slot, null, signal), worn: (_, slot) => state.worn[slot] ?? null,
    stored: () => (state.tells ? Promise.resolve({ ...state.worn }) : new Promise(() => {})),
  };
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

// ---- Requests without an answer ----------------------------------------------------------------------

/** A clock that stands still until a test moves it on. */
function clock() {
  let now = 0;
  let waits: Array<{ at: number; run: () => void }> = [];
  const after: After = (ms, run) => {
    const wait = { at: now + ms, run };
    waits.push(wait);
    return () => { waits = waits.filter(w => w !== wait); };
  };
  const pass = (ms: number) => {
    now += ms;
    const due = waits.filter(w => w.at <= now);
    waits = waits.filter(w => w.at > now);
    for (const w of due) w.run();
  };
  return { after, pass, waiting: () => waits.length };
}
const SAY = (e: WorldApiError) => describeWorldFailure('equipItem', e).headline;
const NAMES = PIECES.map(p => p.name);
const said = (end: OutfitEnd) => outfitResult('小林', { name: '海边' }, end, NAMES, []);
const TIMED = '换装失败：本地服务太久没有响应';

/** Answers what is answered and lets seconds go by until the change ends; at most `seconds` of them. */
async function endedWithin(seconds: number, change: OutfitChange, answer: (n?: number) => Promise<void>, pass: (ms: number) => void): Promise<{ end: OutfitEnd; after: number }> {
  let end: OutfitEnd | null = null;
  void change.end.then(e => { end = e; });
  for (let s = 0; s <= seconds; s++) {
    await answer(8);
    if (end) return { end, after: s };
    pass(1000);
  }
  assert.fail(`no end after ${seconds} seconds`);
}

const FORTH = PIECES.map(p => `${p.slot}:${p.ownedId}`);
const BACK = PIECES.map(p => `${p.slot}:${(BEFORE as Partial<Record<EquipmentSlot, string>>)[p.slot] ?? '-'}`);

for (const at of [0, 2, 4]) {
  for (const takes of ['never', 'at once'] as const) {
    test(`piece ${at + 1} of 5 never gets an answer (it reached the kernel: ${takes}): as before, and it is said why`, async () => {
      const { state, store, answer } = kernel();
      const { after, pass, waiting } = clock();
      state.silent.set(FORTH[at], { takes });
      const change = startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!;
      const { end, after: seconds } = await endedWithin(12, change, answer, pass);
      assert.deepEqual(end, { kind: 'restored', piece: NAMES[at], reason: TIMED });
      assert.equal(seconds, 10, 'waited for ten seconds, no longer');
      assert.deepEqual(state.worn, BEFORE);
      const forth = takes === 'at once' ? FORTH.slice(0, at + 1) : FORTH.slice(0, at);
      assert.deepEqual(state.history, [...forth, ...BACK.slice(0, at + 1).reverse()], 'what the kernel had, step by step');
      assert.deepEqual(state.given, [FORTH[at]], 'the request without an answer is given up');
      assert.deepEqual(said(end), { text: `「${NAMES[at]}」没换上：${TIMED}。小林没换成整套「海边」，已换回原来的样子。`, failed: true });
      assert.deepEqual([outfitUnderway('a'), waiting()], [null, 0]);
    });
  }
}

test('Esc, the panel closed, another member picked while a piece gets no answer: back within seconds, as they asked', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('head:head-new', { takes: 'at once' });
  const change = startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!;
  await answer(4);
  assert.deepEqual(state.asked, FORTH.slice(0, 3));
  cancelOutfit('a');
  cancelOutfit('a');
  const { end, after: seconds } = await endedWithin(12, change, answer, pass);
  assert.equal(seconds, 2, 'not the ten seconds of somebody who is still looking on');
  assert.deepEqual([end, state.worn], [{ kind: 'restored', piece: null, reason: null }, BEFORE]);
  assert.deepEqual(said(end), { text: '小林没换成整套「海边」，已换回原来的样子。', failed: false });
});

test('going back gets no answer either: it is not said that everything is as before, and it does end', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('head:head-new', { takes: 'at once' });
  for (const what of ['head:head-old', 'bottom:-']) state.silent.set(what, { takes: 'never' });
  state.tells = false;
  const change = startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!;
  const { end, after: seconds } = await endedWithin(30, change, answer, pass);
  assert.equal(seconds, 20, 'ten for the piece, five to go back, five to look');
  assert.deepEqual(end, { kind: 'stuck', piece: '帽子', reason: TIMED, left: ['帽子', '下装'], unanswered: true });
  assert.equal(state.worn.top, 'top-old', 'what can go back does, without waiting for the others');
  const { text, failed } = said(end);
  assert.equal(text, `「帽子」没换上：${TIMED}。小林没换成整套「海边」。没能确认已经换回原来的样子，「帽子」「下装」可能还穿着；过一会儿请再点一次。`);
  assert.ok(failed && !text.includes('已换回'));
  assert.ok(startOutfit(store, 'a', 'seaside', [], SAY, after), 'and it can be tried again');
});

test('put back, but the kernel does not say what is on: only the piece nobody heard of is in doubt', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('face:face-new', { takes: 'never' });
  state.tells = false;
  const { end } = await endedWithin(30, startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!, answer, pass);
  assert.deepEqual(end, { kind: 'stuck', piece: '眼镜', reason: TIMED, left: ['眼镜'], unanswered: true });
});

test('going back was not answered but did happen: the kernel is asked, and it is as before', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('head:head-new', { takes: 'at once' });
  state.silent.set('head:head-old', { takes: 'at once' });
  const { end } = await endedWithin(30, startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!, answer, pass);
  assert.deepEqual([end.kind, state.worn], ['restored', BEFORE]);
});

test('the late piece comes through after its place was put back: it is noticed and put back once more', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('head:head-new', { takes: 'never' });
  const look = store.stored;
  let looks = 0;
  store.stored = (who, signal) => {
    if (looks++ === 0) state.worn.head = 'head-new';
    return look(who, signal);
  };
  const { end } = await endedWithin(30, startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!, answer, pass);
  assert.deepEqual([end.kind, state.worn, looks], ['restored', BEFORE, 2]);
  assert.equal(state.asked.filter(w => w === 'head:head-old').length, 2);
});

test('a late piece that stays on whatever is done is named', async () => {
  const { state, store, answer } = kernel();
  const { after, pass } = clock();
  state.silent.set('head:head-new', { takes: 'never' });
  store.stored = () => Promise.resolve({ ...BEFORE, head: 'head-new' } as Partial<Record<EquipmentSlot, string>>);
  const { end } = await endedWithin(30, startOutfit(store, 'a', 'seaside', PIECES, SAY, after)!, answer, pass);
  assert.deepEqual(end, { kind: 'stuck', piece: '帽子', reason: TIMED, left: ['帽子'] });
  assert.match(said(end).text, /「帽子」也没能换回去，可能还穿着/);
});

test('giving a request up reaches the browser: the fetch is aborted and that ends the request', async () => {
  const signals: Array<AbortSignal | null | undefined> = [];
  const api = createHttpWorldAdapter((_, init) => new Promise((_resolve, reject) => {
    signals.push(init?.signal);
    init?.signal?.addEventListener('abort', () => reject(new DOMException('given up', 'AbortError')));
  }));
  for (const ask of [(s: AbortSignal) => api.equip('a', 'top', 'x', s), (s: AbortSignal) => api.unequip('a', 'top', s), (s: AbortSignal) => api.getWorld(s)]) {
    const abort = new AbortController();
    const answer = ask(abort.signal);
    abort.abort();
    const got = await answer;
    assert.ok(!got.ok && got.error.kind === 'network');
    assert.equal(signals.pop(), abort.signal);
  }
});
