// What scene/OfficeCanvas.tsx hands to the people it draws, and what scene/Person.tsx hands to the body, the hands and
// the folder: the real scene with a few people in it, mounted without a canvas. Every test here is about one line that
// passes something on; without that line it fails (block SW-FC-R).
import assert from 'node:assert/strict';
import test, { afterEach } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import type { WorldMemberProfile } from '@agent-office/shared';
import { mountScene, type MountedScene } from '../fixtures/mountScene.ts';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { notingContext } from './notingContext.ts';
import type { ScenePerson } from '../../src/office3d/scene/OfficeCanvas.tsx';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { playGesture } from '../../src/office3d/scene/gestures.ts';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');
const { setWorldLooks, clearWorldLooks } = await import('../../src/office3d/hooks/useMemberProfile.ts');

let mounted: MountedScene | null = null;
afterEach(async () => {
  await mounted?.unmount();
  mounted = null;
  clearWorldLooks();
});

const base = officeProps({ level: 1, full: false, there: 2 });
const [A, B] = base.people.map(p => p.id);
/** Facing the viewer already, so whoever is dressed stays where they are. */
const place = (x: number, pose: Spot['pose']): Spot => ({ x, z: 1, kind: 'waiting', rotationY: 0, pose, way: [] });

/** Two people beside each other, everything else as in an empty office. `looks`: what they wear and use. */
async function scene(looks: Record<string, Partial<WorldMemberProfile>> = {}) {
  setWorldLooks([A, B].map(id => ({ agentId: id, equipment: {}, ...looks[id] })) as unknown as WorldMemberProfile[]);
  const show = async (a: Partial<ScenePerson>, b: Partial<ScenePerson>, shownId: string | null = null) => {
    const people = base.people.map((p, i) => ({ ...p, working: false, carrying: false, spot: place(i * 1.5, 'stand'), ...[a, b][i] }));
    const element = createElement(SceneRoot, { ...base, people, desks: [], shownId, reducedMotion: false });
    if (mounted) await mounted.render(element);
    else mounted = await mountScene(element, { width: 800, height: 600, gl: canvas => new THREE.WebGLRenderer({ canvas, context: notingContext().context }) });
    // Characters come from files, over a few turns.
    for (let turns = 0; [A, B].some(id => !mounted!.scene.getObjectByName('person:' + id)?.getObjectByName('body-mesh')); turns++) {
      assert.ok(turns < 5000, 'the characters never came');
      await mounted.play(0.05);
      await new Promise(done => setImmediate(done));
    }
    await mounted.play(2);
  };
  const of = (id: string) => mounted!.scene.getObjectByName('person:' + id)!;
  const bone = (id: string, name: string) => of(id).getObjectByName(name)!;
  /** How far a bone turns within `seconds`, by a clock of the page that goes with the frames. */
  const moves = async (id: string, name: string, seconds: number) => {
    const real = performance.now.bind(performance);
    let t = real();
    performance.now = () => t;
    const first = bone(id, name).quaternion.clone();
    let most = 0;
    try {
      for (let s = 0; s < seconds; s += 0.05) {
        t += 50;
        await mounted!.play(0.05);
        most = Math.max(most, first.angleTo(bone(id, name).quaternion));
      }
    } finally {
      performance.now = real;
    }
    return most;
  };
  const has = (id: string, name: string) => { let n = 0; of(id).traverse(o => { if (o.name === name) n++; }); return n > 0; };
  return { show, of, bone, moves, has };
}

test('at the mirror nobody goes on with what they were at: the hands are free, and the thing in them is put down', async () => {
  const s = await scene();
  await s.show({ act: 'read', prop: 'book' }, { act: 'read', prop: 'book' });
  const reading = [A, B].map(id => s.bone(id, 'arm-left').quaternion.clone());
  assert.ok(s.has(A, 'ao-routine-prop') && s.has(B, 'ao-routine-prop'), 'both have a book');
  await s.show({ act: 'read', prop: 'book' }, { act: 'read', prop: 'book' }, A);
  assert.equal(s.has(A, 'ao-routine-prop'), false, 'no book at the mirror');
  assert.equal(s.has(B, 'ao-routine-prop'), true, 'the other one keeps it');
  assert.ok(s.bone(A, 'arm-left').quaternion.angleTo(reading[0]) > 0.6, 'the arms hang down again');
  assert.ok(s.bone(B, 'arm-left').quaternion.angleTo(reading[1]) < 0.2, 'the other one reads on');
});

test('at the mirror nobody types, not even who comes there sitting', async () => {
  const s = await scene();
  const at = { working: true, spot: place(0, 'sit') };
  await s.show(at, { ...at, spot: place(1.5, 'sit') }, A);
  // Seated people move their arms for nothing else.
  assert.equal(await s.moves(A, 'arm-left', 4), 0);
  assert.ok(await s.moves(B, 'arm-left', 4) > 0.05, 'the other one types');
});

test('whose seat is fixed is told so: a cheer lifts everybody else, not them', async () => {
  const s = await scene();
  await s.show({ seatFixed: true, spot: place(0, 'sit') }, { spot: place(1.5, 'sit') });
  const rest = [A, B].map(id => s.of(id).position.y);
  const most = [0, 0];
  for (const id of [A, B]) assert.ok(playGesture(id, { gesture: 'cheer', at: 'user' }));
  for (let t = 0; t < 2; t += 0.05) {
    await mounted!.play(0.05);
    [A, B].forEach((id, i) => { most[i] = Math.max(most[i], Math.abs(s.of(id).position.y - rest[i])); });
  }
  assert.equal(most[0], 0);
  assert.ok(most[1] > 0.02, String(most[1]));
});

test('whose task is halted is told so: nobody rolls their sleeves up for it', async () => {
  const s = await scene();
  await s.show({ halted: true }, {});
  for (const id of [A, B]) playGesture(id, { gesture: 'sleeves', at: 'user' });
  const halted = await s.moves(A, 'arm-right', 0.8);
  assert.ok(halted < 0.35, `breathes, no more: ${halted}`);
  assert.ok(s.bone(B, 'arm-right').quaternion.angleTo(s.bone(A, 'arm-right').quaternion) > 0.6, 'the other one does');
});

test('a cup in the right hand and a cane in the left: the folder takes the place of the cup; without a cane it goes to the left', async () => {
  const cup = { hand: { ownedId: 'own-cup', itemId: 'apparel.hand.cup', assetKey: 'hand.mug.coffee' } } as unknown as WorldMemberProfile['equipment'];
  const s = await scene({ [A]: { equipment: cup, aid: 'cane' }, [B]: { equipment: cup } });
  await s.show({}, {});
  const mug = (id: string) => s.of(id).getObjectByName('ao-held')!;
  assert.deepEqual([mug(A).visible, mug(B).visible], [true, true]);
  await s.show({ carrying: true }, { carrying: true });
  assert.deepEqual([mug(A).visible, mug(B).visible], [false, true], 'one hand holds one thing');
  const folders = mounted!.scene.getObjectByName('ao-folder') as THREE.InstancedMesh;
  assert.equal(folders.count, 2);
  mounted!.scene.updateMatrixWorld();
  const where = [0, 1].map(i => { const m = new THREE.Matrix4(); folders.getMatrixAt(i, m); return new THREE.Vector3().setFromMatrixPosition(m); });
  // A person's left is at a larger x: they face the viewer.
  const side = (id: string) => { const p = s.of(id).position; const own = where.reduce((a, b) => (Math.abs(a.x - p.x) < Math.abs(b.x - p.x) ? a : b)); return Math.sign(own.x - p.x); };
  assert.deepEqual([side(A), side(B)], [-1, 1]);
});
