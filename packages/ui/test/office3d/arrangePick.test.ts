// Block ARR: clicking furniture in the picture while 「布置办公室」 is open. The rays and boxes (logic/arrangePick.ts), the rows'
// states (logic/arrangeRows.ts), and scene/ArrangePicker.tsx in a scene that hears the pointer as the page does.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { type TestContext } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import {
  PressWatch, arrangeSession, fixedBoxes, pickAlong, pieceBoxes, selectionMarks, setArrangeSession, theirsIs, through, type ArrangeSession, type PickBox, type Picked, type Ray,
} from '../../src/office3d/logic/arrangePick.ts';
import { ROW_STATE, rowState, whereText } from '../../src/office3d/logic/arrangeRows.ts';
import { gridPieces, companyFurniture, type FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { blockedCells, firstFreeCell, type GridPlacement } from '../../src/office3d/logic/furnitureGrid.ts';
import { MARKER_MODELS } from '../../src/office3d/logic/furniture.ts';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import { thumbUrl } from '../../src/office3d/logic/thumbs.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const SHELF = CATALOG.items.filter(i => i.category === 'furniture');
const { plan } = planOffice({ level: 3 }, [], { zoneOf: () => 'desks' });
const blocked = blockedCells(plan);
const NONE = new Map();

/** These items of the shelf bought, and put out one after another where there is room. */
function furnished(ids: readonly string[]): FurnitureRow[] {
  const inventory = ids.map((itemId, i) => ({ id: 'own' + i, itemId, owner: 'treasury', acquiredAt: 0 })) as unknown as Parameters<typeof companyFurniture>[0];
  const placements: GridPlacement[] = [];
  const out: Array<{ placement: GridPlacement; footprint: { w: number; d: number } }> = [];
  for (const [i, id] of ids.entries()) {
    const footprint = CATALOG.items.find(x => x.id === id)!.footprint!;
    const at = firstFreeCell(plan, blocked, out, 'own' + i, footprint);
    assert.ok(at, 'no room for ' + id);
    placements.push(at);
    out.push({ placement: at, footprint });
  }
  return companyFurniture(inventory, CATALOG, placements, plan, blocked);
}
const middle = (b: PickBox) => new THREE.Vector3(b.x, (b.bottom + b.top) / 2, b.z);
const FROM = new THREE.Vector3(6, 7, 8);
const towards = (to: THREE.Vector3, from = FROM): Ray => ({ origin: from, direction: to.clone().sub(from).normalize() });
const straightDown = (x: number, z: number): Ray => ({ origin: { x, y: 9, z }, direction: { x: 0, y: -1, z: 0 } });

test('a box is where three draws it, turned the way three turns it', () => {
  for (const turn of [0, 0.4, Math.PI / 2, -2]) {
    const b: PickBox = { what: { kind: 'empty' }, x: 1, z: -2, bottom: 0.1, top: 0.7, halfX: 0.6, halfZ: 0.15, turn };
    const mesh = new THREE.Mesh(new THREE.BoxGeometry(1.2, 0.6, 0.3));
    mesh.position.set(1, 0.4, -2);
    mesh.rotation.y = turn;
    mesh.updateMatrixWorld();
    let met = 0;
    for (let i = 0; i < 400; i++) {
      const to = new THREE.Vector3(1 + Math.sin(i * 7.1), 0.4 + 0.5 * Math.sin(i * 3.3), -2 + Math.cos(i * 5.7));
      const ray = towards(to);
      const theirs = new THREE.Raycaster(FROM, ray.direction as THREE.Vector3).intersectObject(mesh);
      const mine = through(ray, b);
      assert.equal(mine !== null, theirs.length > 0, `turn ${turn}, ray ${i}`);
      if (!mine) continue;
      met++;
      assert.ok(Math.abs(mine.enter - theirs[0].distance) < 1e-6);
    }
    assert.ok(met > 20 && met < 380, String(met));
  }
});

test('every kind of furniture of the shop can be clicked where it stands, and is the piece that was clicked', () => {
  for (const item of SHELF) {
    const rows = furnished([item.id]);
    const boxes = [...pieceBoxes(rows, plan), ...fixedBoxes(plan, NONE)];
    assert.ok(pieceBoxes(rows, plan).length >= 1, item.id);
    const own = pieceBoxes(rows, plan).at(-1)!;
    const hit = pickAlong({ origin: { x: own.x, y: 9, z: own.z }, direction: { x: 0, y: -1, z: 0 } }, boxes);
    assert.deepEqual(hit.what, { kind: 'piece', ownedId: 'own0' }, item.id);
  }
});

test('what stands in front is met first, a machine and the cabinet under it are one, and what is put away is not there', () => {
  const rows = furnished(['furniture.plant-small', 'furniture.plant-small', SHELF.find(i => gridPieces(furnished([i.id]), plan).length === 2)!.id]);
  const boxes = pieceBoxes(rows, plan);
  assert.equal(boxes.length, 4);
  assert.deepEqual(boxes.slice(2).map(b => (b.what as { ownedId: string }).ownedId), ['own2', 'own2']);
  // Along the floor through both plants, from either side.
  const [a, b] = boxes;
  const line = middle(b).sub(middle(a)).normalize();
  assert.deepEqual(pickAlong({ origin: middle(a).addScaledVector(line, -3), direction: line }, boxes.slice(0, 2)).what, a.what);
  assert.deepEqual(pickAlong({ origin: middle(b).addScaledVector(line, 3), direction: line.clone().negate() }, boxes.slice(0, 2)).what, b.what);
  assert.deepEqual(pieceBoxes(rows.map(r => ({ ...r, placement: null })), plan), []);
  assert.deepEqual(pieceBoxes(rows.map(r => ({ ...r, problem: 'overlap' as const })), plan), []);
  assert.deepEqual(pickAlong({ origin: { x: 0, y: 5, z: 0 }, direction: { x: 0, y: 1, z: 0 } }, boxes).what, { kind: 'empty' });
});

test('what the office comes with says why it stays, and a small thing says where it is moved', () => {
  const full = planOffice({ level: 6, facilities: new Set(FACILITY_IDS) }, [], { zoneOf: () => 'desks' }).plan;
  const boxes = fixedBoxes(full, new Map([['plant', { on: true, spot: 0 }], ['bear', { on: false, spot: 0 }]]));
  const why = (x: number, z: number) => { const { what } = pickAlong(straightDown(x, z), boxes); return what.kind === 'fixed' ? what.why : what.kind; };
  for (const d of full.desks) assert.match(why(d.x, d.z), /^工位是办公室自带的/);
  assert.match(why(full.sofa.x, full.sofa.z), /^沙发/);
  assert.match(why(full.floorLamp.x, full.floorLamp.z), /^落地灯/);
  assert.match(why(full.meetingRoom!.table.x, full.meetingRoom!.table.z), /^会议桌/);
  for (const f of full.facilities) for (const t of f.things) assert.match(why((t.minX + t.maxX) / 2, (t.minZ + t.maxZ) / 2), /^(设施|前台)/, f.id + ' ' + t.name);
  assert.match(why(full.anchors.frontRight.x, full.anchors.frontRight.z), /^绿植是自带小物件，.*换位置/);
  assert.ok(!boxes.some(b => b.what.kind === 'fixed' && b.what.why.startsWith('小熊')), 'not out');
  // Every cell the grid calls built-in furniture and that is not a wall is answered, and the open floor is not.
  for (const o of full.obstacles.filter(o => o.what !== 'wall' && o.what !== 'railing')) assert.notEqual(why((o.minX + o.maxX) / 2, (o.minZ + o.maxZ) / 2), 'empty', o.what);
  const free = firstFreeCell(full, blockedCells(full), [], 'x', { w: 1, d: 1 })!;
  assert.equal(why(full.origin.x + (free.col + 0.5) * full.cell, full.origin.z + (free.row + 0.5) * full.cell), 'empty');
});

test('somebody before a piece or on it keeps the click, somebody behind it does not', () => {
  const piece = { what: { kind: 'piece', ownedId: 'a' } as Picked, leave: 5 };
  assert.equal(theirsIs(piece, 4), true);
  assert.equal(theirsIs(piece, 5), true);
  assert.equal(theirsIs(piece, 5.1), false);
  assert.equal(theirsIs({ what: { kind: 'fixed', why: '' }, leave: 5 }, 9), true, 'an explanation never takes a click from anybody');
  assert.equal(theirsIs({ what: { kind: 'empty' }, leave: 5 }, 9), true);
});

test('a press is a click up to four pixels; a drag is one even when it comes back, or with a second finger', () => {
  const press = new PressWatch();
  press.down(1, 100, 100); press.move(1, 103, 102); press.up();
  assert.equal(press.wasClick, true);
  press.down(1, 100, 100); press.move(1, 105, 100); press.move(1, 100, 100); press.up();
  assert.equal(press.wasClick, false);
  press.down(1, 100, 100); press.up();
  assert.equal(press.wasClick, true, 'the next one begins anew');
  press.move(1, 300, 300);
  assert.equal(press.wasClick, true, 'the pointer going on after it is no drag');
  press.down(1, 100, 100); press.down(2, 200, 100); press.up();
  assert.equal(press.wasClick, false);
});

test('the marks: a bracket at each corner of the cells and an arrow over the top; none for what does not stand', () => {
  const [row] = furnished(['furniture.round-table']);
  const marks = selectionMarks(row, plan);
  assert.deepEqual(marks.map(m => m.model), [...Array(4).fill(MARKER_MODELS.corner), MARKER_MODELS.arrow]);
  const [box] = pieceBoxes([row], plan);
  assert.ok(marks[4].at.y > box.top && Math.abs(marks[4].at.x - box.x) < 1e-6);
  const wide = row.footprint.w * plan.cell;
  assert.ok(Math.abs(Math.max(...marks.slice(0, 4).map(m => m.at.x)) - Math.min(...marks.slice(0, 4).map(m => m.at.x)) - (wide - 0.16)) < 1e-6);
  for (const none of [undefined, { ...row, placement: null }, { ...row, problem: 'blocked' as const }, { ...row, model: null }]) assert.deepEqual(selectionMarks(none, plan), []);
});

test('a piece turned a quarter: its box and its marks turn with it', () => {
  const sofa = SHELF.find(i => (i.footprint?.w ?? 1) >= 2 && i.footprint?.d === 1)!;
  const [row] = furnished([sofa.id]);
  const turned = { ...row, placement: { ...row.placement!, turns: 1 } };
  /** How far the marks and the boxes reach, along x and z. */
  const reach = (r: FurnitureRow) => {
    const corners = selectionMarks(r, plan).slice(0, 4).map(m => m.at);
    const span = (of: (p: { x: number; z: number }) => number) => Math.max(...corners.map(of)) - Math.min(...corners.map(of));
    const b = pieceBoxes([r], plan)[0];
    const inBox = (dx: number, dz: number) => through(straightDown(b.x + dx, b.z + dz), b) !== null;
    const far = Math.max(b.halfX, b.halfZ) * 0.9;
    return { wide: span(p => p.x) > span(p => p.z), boxX: inBox(far, 0), boxZ: inBox(0, far) };
  };
  assert.deepEqual(reach(row), { wide: true, boxX: true, boxZ: false });
  assert.deepEqual(reach(turned), { wide: false, boxX: false, boxZ: true });
});

test('a young plant is as small to the click as in the picture', () => {
  const [row] = furnished(['furniture.plant-snake']);
  const day = 86_400_000;
  const height = (now: number) => pieceBoxes([{ ...row, since: 0 }], plan, now)[0].top;
  assert.ok(height(0) < height(365 * day), `${height(0)} ${height(365 * day)}`);
  const [drawn] = gridPieces([{ ...row, since: 0 }], plan, 0);
  const [grown] = gridPieces([{ ...row, since: 0 }], plan, 365 * day);
  assert.ok(Math.abs(height(0) / height(365 * day) - drawn.scale / grown.scale) < 1e-6);
});

test('the rows: every piece has the picture of the shop, and each state a word and an icon of its own', () => {
  for (const item of SHELF) assert.match(thumbUrl(item) ?? '', /^\/models\/thumbs\/.+\.png$/, item.id);
  const [row] = furnished(['furniture.plant-small']);
  const states = [row, { ...row, placement: null }, { ...row, problem: 'overlap' as const }, { ...row, model: null }];
  assert.deepEqual(states.map(rowState), ['placed', 'stored', 'misfit', 'undrawn']);
  assert.equal(new Set(Object.values(ROW_STATE).map(s => s.label)).size, 4);
  assert.equal(new Set(Object.values(ROW_STATE).map(s => s.Icon)).size, 4);
  assert.match(whereText(states[0]), /^摆在第 \d+ 列第 \d+ 排/);
  assert.match(whereText(states[2]), /放不下了（和别的家具重叠了）/);
});

test('only who spoke last can end the session', () => {
  const [a, b] = [{}, {}];
  const say = (n: number): ArrangeSession => ({ root: null, boxes: [], marks: [], onPick: () => n });
  setArrangeSession(a, say(1));
  setArrangeSession(b, say(2));
  setArrangeSession(a, null);
  assert.equal(arrangeSession()?.onPick({ kind: 'empty' }), 2);
  setArrangeSession(b, null);
  assert.ok(arrangeSession() === null);
});

// ---- In the scene ----

const body = { style: { cursor: '' } };
Object.assign(globalThis, { document: { body }, window: globalThis, HTMLElement: class {} });
const { ArrangePicker } = await import('../../src/office3d/scene/ArrangePicker.tsx');
const { act } = await import('@react-three/fiber');
const SIZE = { width: 800, height: 600 };

/** A room with these boxes, and somebody (as Person.tsx has them) at `person`; clicks and drags at a place of the room. */
async function room(t: TestContext, boxes: PickBox[], person?: [number, number, number]) {
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.copy(FROM);
  camera.lookAt(0, 0, 0);
  camera.updateMatrixWorld();
  const [picks, cards]: [Picked[], string[]] = [[], []];
  const me = {};
  const say = (next: ArrangeSession | null) => act(async () => { setArrangeSession(me, next); });
  const open = (more: Partial<ArrangeSession> = {}) => say({ root: null, boxes, marks: [], onPick: what => { picks.push(what); }, ...more });
  const somebody = person && createElement('mesh', {
    name: 'hit:claude', visible: false, position: person, onPointerOver: (e: { stopPropagation: () => void }) => { e.stopPropagation(); body.style.cursor = 'pointer'; },
    onClick: (e: { delta: number; stopPropagation: () => void }) => { if (e.delta > 4) return; e.stopPropagation(); cards.push('claude'); },
  } as never, createElement('cylinderGeometry', { args: [0.3, 0.3, 0.95, 12] } as never));
  const v = await mountScene(createElement('group', null, somebody, createElement(ArrangePicker)), { ...SIZE, camera, hears: true });
  v.scene.updateMatrixWorld(true); // nothing is rendered here, which would do it
  t.after(async () => { await say(null); await v.unmount(); });
  const px = (at: THREE.Vector3) => { const p = at.clone().project(camera); return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height }; };
  const send = (type: string, x: number, y: number) => v.send(type, { offsetX: x, offsetY: y, clientX: x, clientY: y, target: {} });
  const press = async (at: THREE.Vector3, way: Array<[number, number]> = []) => {
    const { x, y } = px(at);
    await send('pointerdown', x, y);
    for (const [dx, dy] of way) await send('pointermove', x + dx, y + dy);
    const [dx, dy] = way.at(-1) ?? [0, 0];
    await send('pointerup', x + dx, y + dy);
    await send('click', x + dx, y + dy);
  };
  return { v, picks, cards, open, shut: () => say(null), press, hover: async (at: THREE.Vector3) => { const { x, y } = px(at); await send('pointermove', x, y); return body.style.cursor; } };
}
const boxAt = (x: number, z: number, what: Picked = { kind: 'piece', ownedId: 'a' }): PickBox => ({ what, x, z, bottom: 0, top: 0.6, halfX: 0.2, halfZ: 0.2, turn: 0 });
const EMPTY = new THREE.Vector3(-1.5, 0, 1.5);

test('in the picture: a click finds the piece, the fixed thing or nothing; shut, it finds nothing at all', async t => {
  const boxes = [boxAt(0, 0), boxAt(1.5, 0, { kind: 'fixed', why: '沙发' })];
  const r = await room(t, boxes);
  await r.press(middle(boxes[0]));
  assert.deepEqual(r.picks, [], 'the panel is not open');
  await r.open();
  for (const at of [middle(boxes[0]), middle(boxes[1]), EMPTY, new THREE.Vector3(0, 40, -90)]) await r.press(at);
  assert.deepEqual(r.picks, [boxes[0].what, boxes[1].what, { kind: 'empty' }, { kind: 'empty' }]);
  assert.equal(await r.hover(middle(boxes[0])), 'pointer');
  assert.equal(await r.hover(EMPTY), '');
  await r.hover(middle(boxes[0]));
  await r.shut();
  assert.equal(body.style.cursor, '', 'the hand goes with the panel');
  await r.press(middle(boxes[0]));
  assert.equal(r.picks.length, 4);
});

test('in the picture: a drag is the camera\'s, also when it ends where it began', async t => {
  const r = await room(t, [boxAt(0, 0)]);
  await r.open();
  await r.press(middle(boxAt(0, 0)), [[2, 1], [40, 0]]);
  await r.press(middle(boxAt(0, 0)), [[40, 0], [0, 0]]);
  await r.press(EMPTY, [[0, 30], [1, 1]]);
  assert.deepEqual(r.picks, []);
  await r.press(middle(boxAt(0, 0)), [[2, 1]]);
  assert.equal(r.picks.length, 1);
});

test('in the picture: members keep their clicks, before a piece, on it and over the open floor; behind it the piece has it', async t => {
  const at = middle(boxAt(0, 0));
  const back = at.clone().sub(FROM).normalize();
  for (const [where, person, theirs] of [
    ['before', at.clone().addScaledVector(back, -1.2), true], ['on it', at.clone(), true], ['behind', at.clone().addScaledVector(back, 1.4), false],
  ] as const) {
    const r = await room(t, [boxAt(0, 0)], person.toArray());
    await r.open();
    await r.press(at);
    assert.deepEqual([r.cards.length, r.picks.length], theirs ? [1, 0] : [0, 1], where);
    await r.shut();
    await r.press(at);
    assert.equal(r.cards.length, theirs ? 2 : 1, where + ', shut: as ever');
  }
  const r = await room(t, [boxAt(0, 0), boxAt(2, 0, { kind: 'fixed', why: '工位' })], [2, 0.45, -0.3]);
  await r.open();
  await r.press(new THREE.Vector3(2, 0.4, 0));
  assert.deepEqual([r.cards, r.picks], [['claude'], []], 'at their desk');
});

test('in the picture: the marks are one mesh for one draw call, without a shadow; a panel of another view is not for this one', async t => {
  const [row] = furnished(['furniture.round-table']);
  const r = await room(t, pieceBoxes([row], plan));
  const drawn = () => { const out: THREE.Mesh[] = []; r.v.scene.traverseVisible(o => { if ((o as THREE.Mesh).isMesh) out.push(o as THREE.Mesh); }); return out; };
  await r.open();
  assert.equal(drawn().length, 0, 'nothing is drawn to be clicked');
  await r.open({ marks: selectionMarks(row, plan) });
  assert.equal(drawn().length, 1);
  assert.equal(drawn()[0].castShadow, false);
  assert.ok(drawn()[0].geometry.index!.count / 3 <= 114, String(drawn()[0].geometry.index!.count / 3));
  await r.open({ root: { contains: () => false }, marks: selectionMarks(row, plan) });
  assert.equal(drawn().length, 0);
  await r.press(middle(pieceBoxes([row], plan)[0]));
  assert.deepEqual(r.picks, []);
});
