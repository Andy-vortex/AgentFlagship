// Review fix 4 of block B15: the kernel replaces the stored 3D settings as a whole, so nothing may be written
// before they have been read (or when reading failed): a write then would wipe everything stored. A change
// made shortly before the view goes away is sent, not dropped.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { Office3DDiyConfig } from '@agent-office/shared';
import { createArrangementSync } from '../../src/office3d/logic/arrangementSync.ts';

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

const tick = () => new Promise(r => setTimeout(r, 0));
const lightsOff = (c: Office3DDiyConfig): Office3DDiyConfig => ({ ...c, lightingMode: 'off' });

test('before the stored settings are read, a change is refused and nothing is sent', async () => {
  const gate = deferred<unknown>();
  const { saved, io: x } = io(() => gate.promise);
  const sync = createArrangementSync(x, { delayMs: 5 });
  sync.start();
  assert.equal(sync.state().phase, 'loading');
  assert.equal(sync.commit(lightsOff), false, 'refused while reading');
  await new Promise(r => setTimeout(r, 20));
  assert.equal(saved.length, 0);
  gate.resolve({ config: stored });
  await tick();
  assert.equal(sync.state().phase, 'ready');
  assert.equal(sync.state().config.items.length, 1, 'what is stored is on screen');
  assert.equal(sync.commit(lightsOff), true);
  await new Promise(r => setTimeout(r, 20));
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
  await new Promise(r => setTimeout(r, 20));
  assert.equal(saved.length, 0, 'nothing written over what is stored');
  fail = false;
  sync.retry();
  await tick();
  assert.equal(sync.state().phase, 'ready');
  assert.equal(sync.commit(lightsOff), true);
  sync.dispose();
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
  assert.equal(saved.length, 1, 'flushed at once');
  assert.equal(saved[0].lightingMode, 'auto', 'the latest change');
  await new Promise(r => setTimeout(r, 450));
  assert.equal(saved.length, 1, 'and only once');
});

test('a save that fails is reported; listeners hear every change', async () => {
  const seen: string[] = [];
  const sync = createArrangementSync({ load: async () => ({ config: stored }), save: async () => { throw new Error('x'); } }, { delayMs: 1 });
  const stop = sync.subscribe(() => seen.push(sync.state().phase + (sync.state().saveFailed ? ':saveFailed' : '')));
  sync.start();
  await tick();
  sync.commit(lightsOff);
  await new Promise(r => setTimeout(r, 15));
  assert.equal(sync.state().saveFailed, true);
  assert.ok(seen.includes('ready') && seen.includes('ready:saveFailed'), JSON.stringify(seen));
  stop();
  sync.dispose();
});
