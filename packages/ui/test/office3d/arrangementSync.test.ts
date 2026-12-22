// Review fix 4 of block B15: the kernel replaces the stored 3D settings as a whole, so nothing may be written
// before they have been read (or when reading failed): a write then would wipe everything stored. A change
// made shortly before the view goes away is sent, not dropped.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import type { Office3DDiyConfig } from '@agent-office/shared';
import { createArrangementSync } from '../../src/office3d/logic/arrangementSync.ts';
import { PLACE_REFUSAL_TEXT, placeGridItem, readGridPlacements } from '../../src/office3d/logic/furnitureGrid.ts';

const stored: Office3DDiyConfig = {
  lightingMode: 'on',
  items: [{ id: 'af-office:plant', name: '绿植', shape: 'glb', glbUrl: '/models/furniture/plantSmall2.glb', x: 11, y: 0, z: 4, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#ffffff', material: 'matte', animation: 'none', visible: true }],
};

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function io(load: () => Promise<unknown>) {
  const saved: Office3DDiyConfig[] = [];
  return { saved, io: { load, save: async (c: Office3DDiyConfig) => { saved.push(c); } } };
}

// Every timer in this file runs on a clock that only the test moves, so a busy machine cannot change the order.
mock.timers.enable({ apis: ['setTimeout'] });
/** Lets everything that is ready run (setImmediate is real; it comes after all pending promise jobs). */
const tick = () => new Promise(r => setImmediate(r));
/** Moves the clock on by `ms`, one millisecond at a time, letting what each one started run before the next. */
const wait = async (ms: number) => {
  await tick();
  for (let i = 0; i < ms; i++) { mock.timers.tick(1); await tick(); }
};
const lightsOff = (c: Office3DDiyConfig): Office3DDiyConfig => ({ ...c, lightingMode: 'off' });

test('before the stored settings are read, a change is refused and nothing is sent', async () => {
  const gate = deferred<unknown>();
  const { saved, io: x } = io(() => gate.promise);
  const sync = createArrangementSync(x, { delayMs: 5 });
  sync.start();
  assert.equal(sync.state().phase, 'loading');
  assert.equal(sync.commit(lightsOff), false, 'refused while reading');
  await wait(20);
  assert.equal(saved.length, 0);
  gate.resolve({ config: stored });
  await tick();
  assert.equal(sync.state().phase, 'ready');
  assert.equal(sync.state().config.items.length, 1, 'what is stored is on screen');
  assert.equal(sync.commit(lightsOff), true);
  await wait(20);
  assert.equal(saved.length, 1);
  assert.equal(saved[0].items.length, 1, 'the stored items go back with the change');
  assert.equal(saved[0].lightingMode, 'off');
  sync.dispose();
});

test('when reading fails, changes stay refused (no PUT) until a retry reads them', async () => {
  let fail = true;
  const { saved, io: x } = io(async () => { if (fail) throw new Error('offline'); return { config: stored }; });
  const sync = createArrangementSync(x, { delayMs: 5 });
  sync.start();
  await tick();
  assert.equal(sync.state().phase, 'failed');
  assert.equal(sync.commit(lightsOff), false);
  await wait(20);
  assert.equal(saved.length, 0, 'nothing written over what is stored');
  fail = false;
  sync.retry();
  await tick();
  assert.equal(sync.state().phase, 'ready');
  assert.equal(sync.commit(lightsOff), true);
  sync.dispose();
  await tick(); // a save reads what is stored first, then writes (review round 3, N4)
  assert.equal(saved.length, 1);
});

test('the last change within the save delay is sent when the view goes away, not dropped', async () => {
  const { saved, io: x } = io(async () => ({ config: stored }));
  const sync = createArrangementSync(x, { delayMs: 400 });
  sync.start();
  await tick();
  sync.commit(lightsOff);
  sync.commit(c => ({ ...c, lightingMode: 'auto' }));
  assert.equal(saved.length, 0, 'still waiting for the delay');
  sync.dispose();
  await tick(); // sent right away: read what is stored, then write (review round 3, N4)
  assert.equal(saved.length, 1, 'flushed when the view goes away');
  assert.equal(saved[0].lightingMode, 'auto', 'the latest change');
  await wait(450);
  assert.equal(saved.length, 1, 'and only once');
});

test('a save that fails is reported; listeners hear every change', async () => {
  const seen: string[] = [];
  const sync = createArrangementSync({ load: async () => ({ config: stored }), save: async () => { throw new Error('x'); } }, { delayMs: 1 });
  const stop = sync.subscribe(() => seen.push(sync.state().phase + (sync.state().saveFailed ? ':saveFailed' : '')));
  sync.start();
  await tick();
  sync.commit(lightsOff);
  await wait(15);
  assert.equal(sync.state().saveFailed, true);
  assert.ok(seen.includes('ready') && seen.includes('ready:saveFailed'), JSON.stringify(seen));
  stop();
  sync.dispose();
});

// ---- Review round 3, N4: reads and writes must not overwrite each other ----

/** A fake kernel route: GET answers a copy; PUT stores after `saveMs` (the answer is the stored copy). */
function slowKernel(saveMs: number) {
  let stored: Office3DDiyConfig = { lightingMode: 'auto', items: [] };
  let puts = 0;
  const copy = (c: Office3DDiyConfig) => JSON.parse(JSON.stringify(c)) as Office3DDiyConfig;
  return {
    get stored() { return stored; },
    get puts() { return puts; },
    io: {
      load: async () => ({ config: copy(stored) }),
      save: (c: Office3DDiyConfig) => new Promise(r => setTimeout(() => { puts += 1; stored = { ...copy(c), updatedAt: puts }; r({ config: copy(stored) }); }, saveMs)),
    },
  };
}

const piece = (id: string) => (c: Office3DDiyConfig): Office3DDiyConfig => ({
  ...c, items: [...c.items, { id, name: id, shape: 'glb', glbUrl: '/models/furniture/books.glb', x: 1, y: 0, z: 1, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#ffffff', material: 'matte', animation: 'none', visible: true }],
});
const ids = (c: Office3DDiyConfig) => c.items.map(i => i.id);

test('N4 same page: a view opened while the closing view\'s save is on its way reads after it lands', async () => {
  const k = slowKernel(30);
  const sync = createArrangementSync(k.io, { delayMs: 400 });
  sync.start();                 // view A
  await tick();
  sync.commit(piece('a'));
  sync.dispose();               // A closes: the save goes out (lands in 30 ms)
  sync.start();                 // view B opens at once, on the same shared state
  await tick();
  assert.equal(sync.state().phase, 'loading', 'B waits for A\'s save before reading');
  assert.equal(sync.commit(piece('b')), false);
  await wait(60);
  assert.equal(sync.state().phase, 'ready');
  assert.deepEqual(ids(sync.state().config), ['a']);
  sync.commit(c => ({ ...c, lightingMode: 'on' }));
  sync.dispose();
  await wait(60);
  assert.deepEqual(ids(k.stored), ['a'], 'A\'s piece survives B\'s change');
  assert.equal(k.stored.lightingMode, 'on');
});

test('N4 same page: two views share one state; a write never overtakes an earlier one', async () => {
  const k = slowKernel(20);
  const sync = createArrangementSync(k.io, { delayMs: 1 });
  sync.start(); sync.start();   // two views mounted
  await tick();
  sync.commit(piece('a'));
  await wait(5);
  sync.commit(piece('b'));      // while the first save is on its way
  await wait(80);
  assert.deepEqual(ids(k.stored), ['a', 'b']);
  sync.dispose();
  assert.equal(sync.state().phase, 'ready', 'one view still open');
  sync.dispose();
});

test('N4 two tabs: a stale tab replays its own change onto what is stored now instead of overwriting it', async () => {
  const k = slowKernel(10);
  const tabA = createArrangementSync(k.io, { delayMs: 1 });
  const tabB = createArrangementSync(k.io, { delayMs: 1 });
  tabA.start(); tabB.start();
  await tick();
  tabA.commit(piece('a'));
  await wait(40);
  assert.deepEqual(ids(k.stored), ['a']);
  assert.deepEqual(ids(tabB.state().config), [], 'tab B still shows what it read');
  tabB.commit(c => ({ ...c, lightingMode: 'off' }));
  await wait(40);
  assert.deepEqual(ids(k.stored), ['a'], 'A\'s piece is kept');
  assert.equal(k.stored.lightingMode, 'off', 'B\'s change is there');
  assert.deepEqual(ids(tabB.state().config), ['a'], 'tab B now shows what is stored');
  tabA.dispose(); tabB.dispose();
});

// ---- Review round 4 (P3a 12, 13): a change refused on replay is reported; failed saves retry, bounded ----

const box = (id: string) => ({ id, name: 'x', shape: 'box' as const, x: 1, y: 0, z: 1, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#ffffff', material: 'matte' as const, animation: 'none' as const, visible: true });
function memoryKernel(start: Office3DDiyConfig, failFirst = 0) {
  let stored = start;
  let fails = failFirst;
  let saves = 0;
  const copy = (c: Office3DDiyConfig) => JSON.parse(JSON.stringify(c)) as Office3DDiyConfig;
  return {
    get stored() { return stored; },
    set stored(c: Office3DDiyConfig) { stored = c; },
    get saves() { return saves; },
    failMore(n: number) { fails = n; },
    io: {
      load: async () => ({ config: copy(stored) }),
      save: async (c: Office3DDiyConfig) => {
        saves += 1;
        if (fails-- > 0) throw new Error('offline');
        stored = copy(c);
        return { config: copy(stored) };
      },
    },
  };
}
/** The hook's grid change: refused when the stored list is full, with the reason in words. */
const placeAt = (ownedId: string) => (c: Office3DDiyConfig) => {
  const r = placeGridItem(c, ownedId, { ownedId, col: 1, row: 10, turns: 0 }, { name: '小盆栽', model: '/m.glb' });
  return r.written ? r.config : { config: r.config, written: false, reason: r.reason ? PLACE_REFUSAL_TEXT[r.reason] : undefined };
};

test('Q5: a placement accepted on screen but refused when replayed onto a fuller stored list is reported, not dropped silently', async () => {
  const k = memoryKernel({ lightingMode: 'auto', items: Array.from({ length: 58 }, (_, i) => box('diy_' + i)) });
  const s = createArrangementSync(k.io, { delayMs: 5 });
  s.start(); await wait(5);
  assert.equal(s.commit(placeAt('own_1'), { what: '小盆栽' }), true);
  assert.equal(readGridPlacements(s.state().config).length, 1, 'on screen at once');
  // Another tab fills the stored list to 60 before this page's save runs.
  k.stored = { ...k.stored, items: [...k.stored.items, box('other_1'), box('other_2')] };
  await wait(40);
  assert.equal(readGridPlacements(k.stored).length, 0, 'the kernel could not take it');
  assert.equal(readGridPlacements(s.state().config).length, 0, 'the screen shows what is stored');
  assert.equal(s.state().saveFailed, false);
  assert.deepEqual(s.state().notStored, [{ what: '小盆栽', reason: PLACE_REFUSAL_TEXT.kernel }], 'and says which change did not make it, and why');
  // The next change the user makes starts afresh.
  s.commit(lightsOff);
  assert.deepEqual(s.state().notStored, []);
  s.dispose();
});

test('Q5b: a failed save is tried again by itself, a few times with growing pauses, then waits for 再试一次', async () => {
  const k = memoryKernel({ lightingMode: 'auto', items: [] }, 100);
  const s = createArrangementSync(k.io, { delayMs: 1, retryMs: [10, 20] });
  s.start(); await wait(5);
  s.commit(lightsOff);
  await wait(8);
  assert.equal(s.state().saveFailed, true);
  assert.equal(k.saves, 1);
  await wait(15);
  assert.equal(k.saves, 2, 'first retry after the first pause');
  await wait(60);
  assert.equal(k.saves, 3, 'second retry after a longer pause, then no more on its own');
  assert.equal(s.state().saveFailed, true);
  assert.equal(s.state().retrying, false, 'automatic retries are over');
  k.failMore(0);
  s.retrySave();
  await wait(10);
  assert.equal(k.stored.lightingMode, 'off', 'the button stores it');
  assert.equal(s.state().saveFailed, false);
  s.dispose();
});

test('Q5b: changes left unsaved when the last view closed are saved when a view opens again, without another change', async () => {
  const k = memoryKernel({ lightingMode: 'auto', items: [] }, 2);
  const s = createArrangementSync(k.io, { delayMs: 5, retryMs: [1000] });
  s.start(); await wait(5);
  s.commit(lightsOff);
  await wait(15);
  s.dispose(); await wait(15); // the flush fails too
  assert.equal(k.stored.lightingMode, 'auto');
  s.start(); await wait(20);
  assert.equal(k.stored.lightingMode, 'off', 'opening again stores what was left');
  assert.equal(s.state().saveFailed, false);
  s.dispose();
});

test('another world (a reset, another kernel) drops the changes this page could not store for the old one', async () => {
  const k = memoryKernel({ lightingMode: 'auto', items: [] }, 100);
  const s = createArrangementSync(k.io, { delayMs: 1, retryMs: [5, 5, 5] });
  s.setScope('world-1');
  s.start(); await wait(5);
  s.commit(lightsOff);
  await wait(4);
  assert.equal(s.state().saveFailed, true);
  s.setScope('world-1');
  assert.equal(s.state().saveFailed, true, 'the same world keeps them');
  k.failMore(0);
  k.stored = { lightingMode: 'on', items: [box('new-world')] };
  s.setScope('world-2');
  await wait(30);
  assert.deepEqual(k.stored, { lightingMode: 'on', items: [box('new-world')] }, 'nothing of the old world is written into the new one');
  assert.equal(s.state().saveFailed, false);
  assert.equal(s.state().config.lightingMode, 'on', 'the new world is read');
  s.dispose();
});
