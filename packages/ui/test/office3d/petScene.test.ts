// Block U9: the parts of the 3D view that hand things to the pets, run as the page runs them (test/fixtures/mountScene.ts):
// scene/Pets.tsx tells them where people are at every moment, hooks/usePets.ts who is mad about pets, and
// hooks/usePetRoster.ts when a new day begins.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { type TestContext } from 'node:test';
import { createElement, type ReactNode } from 'react';
import * as THREE from 'three';
import type { LedgerEntry, OwnedItem, WorldCatalog } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { habitOf } from '../../src/office3d/logic/habits.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import type { FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { createOfficePlanner, planOffice } from '../../src/office3d/logic/officePlan.ts';
import { petLovers } from '../../src/office3d/logic/petLovers.ts';
import { localDay } from '../../src/office3d/logic/petRoster.ts';
import { PAYDAY_MS, PET_REGISTRY, onFloor, petCorner, petFloor, petGoals, petHomes, type Pet, type PetGoal, type PetKind, type PetPerson } from '../../src/office3d/logic/pets.ts';
import { onStroke } from '../../src/office3d/logic/petStroke.ts';
import { FRAME_ORDER } from '../../src/office3d/scene/frameOrder.ts';
import type { PetAnchor, PetsProps } from '../../src/office3d/scene/Pets.tsx';

const { useFrame } = await import('@react-three/fiber');
const { Pets } = await import('../../src/office3d/scene/Pets.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');
const { goalsKey, usePets } = await import('../../src/office3d/hooks/usePets.ts');
const { usePetRoster } = await import('../../src/office3d/hooks/usePetRoster.ts');
const { usePetsOut } = await import('../../src/office3d/hooks/usePetsOut.ts');
const { useWorldStore } = await import('../../src/world/store.ts');

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const T0 = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS);
/** What a test set up is taken down again last thing first: the components before the page they ran in. */
const undo = new WeakMap<TestContext, Array<() => unknown>>();
function after(t: TestContext, step: () => unknown): void {
  const steps = undo.get(t);
  if (steps) return void steps.push(step);
  const all = [step];
  undo.set(t, all);
  t.after(async () => { for (const s of all.reverse()) await s(); });
}
const far = (a: { x: number; z: number }, b: { x: number; z: number }) => Math.hypot(a.x - b.x, a.z - b.z);

const layout = planOffice({ level: 3 }, Array.from({ length: 8 }, (_, i) => ({ id: 'm' + i, activity: (i % 3 ? 'resting' : 'working') as 'resting' | 'working' })), { zoneOf: m => (m.activity === 'resting' ? 'lounge' : 'desks') });
const people: PetPerson[] = [...layout.spots].map(([id, spot]) => ({ id, spot }));
const floor = petFloor(layout.plan);

/** The pets in a scene with these people; `at` is where their bodies are and may be changed between frames. */
async function scene(t: TestContext, props: Partial<PetsProps> & Pick<PetsProps, 'pets' | 'goals'>, beside: (runtime: InstanceType<typeof SceneRuntime>) => ReactNode = () => null) {
  const runtime = new SceneRuntime(null as never, false);
  const at = new Map(people.map(p => {
    const group = new THREE.Group();
    group.position.set(p.spot.x, 0, p.spot.z);
    runtime.people.set(p.id, { group, anchorHeight: () => 0.8 });
    return [p.id, group.position];
  }));
  const camera = new THREE.PerspectiveCamera(60, 4 / 3, 0.1, 80);
  camera.position.set(6, 9, 10);
  camera.lookAt(0, 0, 0);
  camera.updateMatrixWorld();
  let anchors: readonly PetAnchor[] = [];
  const all: PetsProps = { homes: new Map(), floor, people, lovers: new Set(), still: false, onHover: () => {}, onAnchors: a => { anchors = a; }, ...props };
  const element = (p: PetsProps) => createElement(SceneContext.Provider, { value: runtime }, createElement(Pets, p), beside(runtime));
  const mounted = await mountScene(element(all), { width: 800, height: 600, camera });
  after(t, () => mounted.unmount());
  return {
    at, play: mounted.play, anchors: () => anchors, show: (more: Partial<PetsProps>) => mounted.render(element(Object.assign(all, more))),
    /** Where a pet is now (what the camera's level of detail goes by). */
    pet: (id: string) => ({ ...runtime.ornaments.get('pet:' + id)! }),
  };
}

test('in the scene a follower goes by where its person is at this moment, not by where they will be', async t => {
  const pets: Pet[] = [{ id: 'dog', kind: 'shiba' }];
  const person = people.find(p => p.spot.kind === 'lounge')!;
  const k = layout.plan.corridor;
  const [from, to] = [{ x: k.x, z: k.fromZ + 0.4 }, { x: k.x, z: k.toZ - 0.4 }];
  const goal = (x: number, z: number, lead: { x: number; z: number }): PetGoal => ({ x, y: 0, z, heading: 0, act: 'sit', why: 'follow', person: person.id, lead, name: 'follow' });
  const s = await scene(t, { pets, goals: new Map([['dog', goal(from.x + 0.4, from.z, from)]]) });
  s.at.get(person.id)!.set(from.x, 0, from.z);
  await s.play(0.5);
  // Their new place is at the other end, but they go only a third of the way and stop there to talk.
  await s.show({ goals: new Map([['dog', goal(to.x + 0.4, to.z, to)]]) });
  const talk = from.z + (to.z - from.z) / 3;
  for (let z = from.z; Math.abs(z - talk) > 0.05; z += Math.sign(talk - from.z) * 0.045) {
    s.at.get(person.id)!.setZ(z);
    await s.play(0.05);
  }
  await s.play(12);
  assert.ok(far(s.pet('dog'), s.at.get(person.id)!) < 0.9, `it waits beside them, ${far(s.pet('dog'), s.at.get(person.id)!)}`);
  assert.ok(far(s.pet('dog'), to) > 2, 'and has not run on to their place');
});

test('a pet that is new or goes home at once is there before it is decided who is near in that frame', async t => {
  const pets: Pet[] = [{ id: 'dog', kind: 'shiba' }];
  const { x, fromZ, toZ } = layout.plan.corridor;
  const goal = (z: number, name: string): PetGoal => ({ x, y: 0, z, heading: 0, act: 'sit', why: 'stroll', name });
  /** Where it is when it is decided who is near, and where it is drawn. */
  const seen: Array<{ x: number; z: number }> = [];
  const Decides = ({ runtime }: { runtime: InstanceType<typeof SceneRuntime> }) => {
    useFrame(() => { seen.push({ ...runtime.ornaments.get('pet:dog')! }); }, FRAME_ORDER.detail);
    return null;
  };
  const s = await scene(t, { pets, goals: new Map([['dog', goal(fromZ + 0.4, 'here')]]) }, runtime => createElement(Decides, { runtime }));
  seen.length = 0;
  await s.play(0.05, 0.05);
  assert.ok(seen.length > 0 && far(seen[0], s.pet('dog')) < 1e-6, 'new');
  await s.show({ goals: new Map([['dog', goal(toZ - 0.4, 'there')]]) });
  await s.play(1);
  assert.ok(far(s.pet('dog'), { x, z: toZ - 0.4 }) > 0.5, 'still on its way');
  await s.show({ goals: new Map([['dog', goal(fromZ + 0.4, 'home')]]), still: true });
  seen.length = 0;
  await s.play(0.05, 0.05);
  assert.ok(far(s.pet('dog'), { x, z: fromZ + 0.4 }) < 1e-6, 'home');
  assert.ok(far(seen[0], s.pet('dog')) < 1e-6, `it is ${far(seen[0], s.pet('dog'))} away from where it is drawn`);
});

test('in the scene a member who is mad about pets strokes one when it comes, and again only after it was away', async t => {
  const pets: Pet[] = [{ id: 'dog', kind: 'corgi' }];
  const lover = people.find(p => p.spot.kind === 'lounge')!;
  const beside = petGoals({ now: T0, plan: layout.plan, floor, pets, people, lovers: new Set([lover.id]), enabled: true }).get('dog')!;
  assert.equal(beside.person, lover.id);
  const home = petHomes(layout.plan, floor, pets).get('dog')!;
  const away: PetGoal = { ...home, y: 0, act: 'lie', why: 'home', name: 'home:lie' };
  const strokes: Array<string | undefined> = [];
  after(t, onStroke((_, by) => strokes.push(by)));
  const s = await scene(t, { pets, goals: new Map([['dog', beside]]), lovers: new Set([lover.id]) });
  await s.play(2);
  assert.deepEqual(strokes, [lover.id]);
  // A new turn, still with them: no new visit.
  await s.show({ goals: new Map([['dog', { ...beside, name: beside.name + '+' }]]) });
  await s.play(2);
  assert.equal(strokes.length, 1);
  // The member gets up for a moment while it waits: not stroked from afar.
  await s.show({ goals: new Map([['dog', away]]) });
  await s.play(20);
  s.at.get(lover.id)!.x += 3;
  await s.show({ goals: new Map([['dog', { ...beside, why: 'company' as const }]]) });
  await s.play(20);
  assert.equal(strokes.length, 1);
  s.at.get(lover.id)!.x -= 3;
  await s.play(1);
  assert.equal(strokes.length, 2, 'it came again');
});

test('in the scene a pet that is with somebody, the tank and the parrot ask the name tags for room; one that strolls does not', async t => {
  const pets: Pet[] = [{ id: 'dog', kind: 'shiba' }, { id: 'cat', kind: 'orange-cat' }, { id: 'fish', kind: 'goldfish' }, { id: 'bird', kind: 'parrot' }];
  const m1 = people.find(p => p.id === 'm1')!.spot;
  const place = (x: number, z: number, more: Partial<PetGoal>): PetGoal => ({ x, y: 0, z, heading: 0, act: 'sit', why: 'stroll', name: 'n', ...more });
  const s = await scene(t, { pets, goals: new Map([['dog', place(m1.x + 0.5, m1.z, { why: 'company', person: 'm1', lead: { x: m1.x, z: m1.z } })], ['cat', place(1, 1, {})], ['fish', place(-1, 0, { why: 'home', act: 'stand' })], ['bird', place(0, 0, { why: 'home', act: 'stand' })]]) });
  await s.play(0.2);
  const of = (id: string) => s.anchors().find(a => a.id === id)!;
  assert.equal(of('cat').keepClear, undefined);
  for (const id of ['dog', 'fish', 'bird']) {
    const { keepClear: box, x, y } = of(id);
    assert.ok(box, id);
    assert.ok(box.left < x && box.right > x && box.bottom > box.top && box.bottom > y && box.right - box.left > 8, `${id}: ${JSON.stringify(box)}`);
  }
  // On its way to somebody at the other end it is only a pet on the floor, until it is there.
  const far1 = people.filter(p => p.spot.kind === 'lounge').sort((a, b) => far(b.spot, m1) - far(a.spot, m1))[0];
  const goal = petGoals({ now: T0, plan: layout.plan, floor, pets: pets.slice(0, 1), people, lovers: new Set([far1.id]), enabled: true }).get('dog')!;
  assert.equal(goal.person, far1.id);
  await s.show({ goals: new Map([['dog', { ...goal, why: 'company' as const }]]) });
  await s.play(0.3);
  assert.equal(of('dog').keepClear, undefined);
  await s.play(20);
  assert.ok(of('dog').keepClear);
});

/** A company that owns these pets, in the store as a page has it. */
function owns(t: TestContext, kinds: readonly PetKind[], acquiredAt: number): void {
  const before = useWorldStore.getState();
  const inventory: OwnedItem[] = kinds.map((kind, i) => ({ id: `own-${i}-${kind}`, itemId: CATALOG.items.find(c => c.assetKey === PET_REGISTRY[kind].key)!.id, owner: 'treasury', acquiredAt: acquiredAt + i, ledgerId: i + 1 }));
  useWorldStore.setState({ status: 'ready', catalog: CATALOG, inventory });
  after(t, () => useWorldStore.setState({ status: before.status, catalog: before.catalog, inventory: before.inventory }));
}

/** Timers and clock of the page, held by the test. */
function pageAt(t: TestContext, now: number): void {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now });
  const g = globalThis as { window?: unknown };
  g.window = globalThis;
  after(t, () => { delete g.window; });
}

test('the hook hands on who is mad about pets: pets go to them first', async t => {
  pageAt(t, T0 + 1000);
  owns(t, ['orange-cat', 'tuxedo-cat', 'shiba', 'corgi'], T0 - 40 * 86_400_000);
  const lover = people.filter(p => p.spot.kind === 'lounge').at(-1)!.id;
  const lovers = new Set([lover]);
  let goals: PetGoal[] = [];
  const Probe = ({ who }: { who: ReadonlySet<string> }) => {
    goals = [...usePets(layout.plan, [], people, true, who).goals.values()];
    return null;
  };
  const mounted = await mountScene(createElement(Probe, { who: lovers }));
  after(t, () => mounted.unmount());
  assert.ok(goals.some(g => g.person === lover && g.why === 'follow' && g.loved), JSON.stringify(goals.map(g => g.name)));
  await mounted.render(createElement(Probe, { who: new Set<string>() }));
  assert.ok(goals.length === 4 && goals.every(g => !g.loved));
});

test('the hook hears of a salary: a pet runs its lap round whoever was paid, until the news is old', async t => {
  pageAt(t, T0 + 1000);
  owns(t, ['orange-cat', 'corgi'], T0 - 40 * 86_400_000);
  let goals: PetGoal[] = [];
  const Probe = () => {
    goals = [...usePets(layout.plan, [], people, true).goals.values()];
    return null;
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  const { act } = await import('@react-three/fiber');
  const laps = () => goals.filter(g => g.why === 'payday').map(g => ({ who: g.person, lap: !!g.round }));
  const news = (id: number, kind: LedgerEntry['kind'], agentId: string) => act(async () => useWorldStore.getState().receiveEvent({
    type: 'LEDGER_APPENDED', entries: [{ id, kind, createdAt: T0, agentId, memberDelta: 10, treasuryDelta: 0 } as LedgerEntry], balances: { treasury: 0, members: {} },
  }));
  assert.deepEqual(laps(), []);
  await news(900_001, 'purchase', 'm3');
  assert.deepEqual(laps(), [], 'bought something: no payday');
  await news(900_002, 'salary', 'm3');
  assert.ok(laps().length > 0, `nobody runs round m3: ${JSON.stringify(goals.map(g => g.name))}`);
  assert.deepEqual(laps(), laps().map(() => ({ who: 'm3', lap: true })));
  await act(async () => { t.mock.timers.tick(PAYDAY_MS + 1000); });
  assert.deepEqual(laps(), [], 'the news is old');
});

test('furniture the company put out is in the way of pets, a rug is not', async t => {
  pageAt(t, T0 + 1000);
  owns(t, ['orange-cat', 'goldfish', 'corgi'], T0 - 40 * 86_400_000);
  let now!: ReturnType<typeof usePets>;
  const Probe = ({ rows }: { rows: readonly FurnitureRow[] }) => { now = usePets(layout.plan, rows, people, true); return null; };
  const mounted = await mountScene(createElement(Probe, { rows: [] }));
  after(t, () => mounted.unmount());
  const { origin, cell } = layout.plan;
  const home = now.homes.get('own-0-orange-cat')!;
  // Two cells by two, right where the cat's basket was.
  const [col, row] = [Math.floor((home.x - origin.x) / cell), Math.floor((home.z - origin.z) / cell)];
  const area = { minX: origin.x + col * cell, minZ: origin.z + row * cell, maxX: origin.x + (col + 2) * cell, maxZ: origin.z + (row + 2) * cell };
  const put = (id: string, more: Partial<FurnitureRow> = {}): FurnitureRow[] => [{
    ownedId: 'own-piece', item: CATALOG.items.find(i => i.id === id)!, model: null, footprint: { w: 2, d: 2 }, placement: { ownedId: 'own-piece', col, row, turns: 0 }, problem: null, ...more,
  }];
  const open = () => {
    let n = 0;
    for (let x = area.minX + 0.1; x < area.maxX; x += 0.2) for (let z = area.minZ + 0.1; z < area.maxZ; z += 0.2) if (onFloor(now.floor, x, z)) n++;
    return n;
  };
  const inside = () => [...now.homes.values(), ...now.goals.values()].filter(p => p.x > area.minX && p.x < area.maxX && p.z > area.minZ && p.z < area.maxZ).length;
  const free = open();
  assert.ok(free > 0 && inside() > 0);
  await mounted.render(createElement(Probe, { rows: put('furniture.kitchen-bar') }));
  assert.equal(open(), 0, 'pets walk through it');
  assert.equal(inside(), 0, 'and lie in it');
  for (const rows of [put('furniture.rug-round'), put('furniture.kitchen-bar', { placement: null }), put('furniture.kitchen-bar', { problem: 'blocked' })]) {
    await mounted.render(createElement(Probe, { rows }));
    assert.equal(open(), free);
  }
  // Two cells by one, and turned by a quarter: the cell beside it is free again, the one behind it is not.
  const at = (dCol: number, dRow: number) => onFloor(now.floor, area.minX + (dCol + 0.5) * cell, area.minZ + (dRow + 0.5) * cell);
  for (const [turns, beside, behind] of [[0, false, true], [1, true, false], [2, false, true], [3, true, false]] as const) {
    await mounted.render(createElement(Probe, { rows: put('furniture.kitchen-bar', { footprint: { w: 2, d: 1 }, placement: { ownedId: 'own-piece', col, row, turns } }) }));
    assert.deepEqual([at(0, 0), at(1, 0), at(0, 1)], [false, beside, behind], `turned ${turns} times`);
  }
});

test('the room shows who is out today and nobody who rests, the same as the shop says', async t => {
  pageAt(t, new Date(2027, 4, 7, 12).getTime());
  owns(t, ['orange-cat', 'goldfish', 'tuxedo-cat', 'shiba', 'corgi', 'shiba', 'corgi'], new Date(2027, 2, 1, 12).getTime());
  let [room, goals, out, resting]: string[][] = [[], [], [], []];
  const Probe = () => {
    const pets = usePets(layout.plan, [], people, true, new Set());
    const roster = usePetRoster();
    [room, goals, out, resting] = [pets.pets.map(p => p.id), [...pets.goals.keys()], roster.out.map(p => p.id), roster.resting.map(p => p.id)];
    return null;
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  assert.equal(resting.length, 2);
  assert.equal(room.length, 5, 'four that walk, and the tank');
  assert.deepEqual(room, out);
  assert.deepEqual(goals.sort(), [...out].sort());
});

test('at midnight other pets come out by themselves, in a page that stays open', async t => {
  const evening = new Date(2027, 4, 7, 23, 58).getTime();
  pageAt(t, evening);
  owns(t, ['orange-cat', 'goldfish', 'tuxedo-cat', 'shiba', 'corgi', 'shiba', 'corgi'], new Date(2027, 2, 1, 12).getTime());
  let out: string[] = [];
  let resting: string[] = [];
  const Probe = () => {
    const roster = usePetRoster();
    out = roster.out.map(p => p.id);
    resting = roster.resting.map(p => p.id);
    return null;
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  const { act } = await import('@react-three/fiber');
  const pass = (ms: number) => act(async () => { t.mock.timers.tick(ms); });
  const [first, rested] = [out, resting];
  assert.equal(rested.length, 2);
  await pass(60_000);
  assert.deepEqual(out, first, 'a minute before midnight');
  await pass(61_000);
  assert.equal(localDay(Date.now()), localDay(evening) + 1);
  assert.notDeepEqual(out, first, 'midnight has passed');
  for (const id of rested) assert.ok(out.includes(id), `${id} is out now`);
  assert.ok(first.includes('own-1-goldfish') && out.includes('own-1-goldfish'), 'the tank is there on both days');
  // And the night after that, too.
  const second = out;
  await pass(86_400_000);
  assert.notDeepEqual(out, second);
});

test('people bend down at the pet corner only when a pet that walks is out: a tank or a stand is no reason', async t => {
  pageAt(t, T0 + 1000);
  let some: boolean | null = null;
  const Probe = () => { some = usePetsOut(); return null; };
  for (const [kinds, out] of [[[], false], [['goldfish', 'parrot'], false], [['goldfish', 'corgi'], true]] as Array<[PetKind[], boolean]>) {
    owns(t, kinds, T0 - 40 * 86_400_000);
    const mounted = await mountScene(createElement(Probe));
    assert.equal(some, out, kinds.join(' '));
    await mounted.unmount();
  }
});

test('with a pet corner the baskets, the tank and the stand are around it; without one in the lounge', async t => {
  pageAt(t, T0 + 1000);
  const KINDS: PetKind[] = ['orange-cat', 'goldfish', 'parrot', 'corgi'];
  owns(t, KINDS, T0 - 40 * 86_400_000);
  const team = Array.from({ length: 8 }, (_, i) => ({ id: 'm' + i, activity: 'working' as const }));
  for (const level of [2, 6] as const) {
    const { plan } = planOffice({ level, facilities: new Set(['facility.pet-corner']) }, team);
    const corner = petCorner(plan)!;
    assert.equal(petCorner(planOffice({ level }, team).plan), null);
    let homes: Array<{ x: number; z: number }> = [];
    const Probe = () => { homes = [...usePets(plan, [], [], true).homes.values()]; return null; };
    const mounted = await mountScene(createElement(Probe));
    await mounted.unmount();
    assert.equal(homes.length, 4);
    const inLounge = [...petHomes(plan, petFloor(plan), KINDS.map((kind, i) => ({ id: `own-${i}-${kind}`, kind }))).values()];
    const away = (all: typeof homes) => all.reduce((n, h) => n + far(h, corner), 0) / all.length;
    assert.ok(away(homes) < away(inLounge) - 0.3, `level ${level}: ${away(homes)} from the corner on average, ${away(inLounge)} without knowing of it`);
    for (const h of homes) {
      assert.ok(far(h, corner) < 2, `level ${level}: ${far(h, corner).toFixed(2)} from the corner`);
      for (const thing of plan.facilities[0].things) assert.ok(h.x < thing.minX || h.x > thing.maxX || h.z < thing.minZ || h.z > thing.maxZ, `${thing.name} stands there`);
      // Whoever comes to look at them is not stood in.
      for (const s of plan.facilities[0].spots) assert.ok(far(h, s.spot) > 0.4, `${far(h, s.spot)}`);
    }
  }
});

test('a 30-second slot in which no pet changes its goal neither re-renders nor asks for a picture', async t => {
  const KINDS: PetKind[] = ['orange-cat', 'corgi', 'shiba'];
  const owned: Pet[] = KINDS.map((kind, i) => ({ id: `own-${i}-${kind}`, kind }));
  const homes = petHomes(layout.plan, floor, owned);
  const goalsAt = (slot: number) => petGoals({ now: slot * IDLE_SLOT_MS, plan: layout.plan, floor, homes, pets: owned, people, enabled: true });
  const baseSlot = Math.floor(T0 / IDLE_SLOT_MS);
  let sameSlot = -1;
  let changeSlot = -1;
  for (let s = baseSlot; s < baseSlot + 200; s++) {
    const a = goalsKey(goalsAt(s));
    const b = goalsKey(goalsAt(s + 1));
    if (a === b) {
      sameSlot = s;
      for (let k = s + 2; k < s + 50; k++) {
        if (goalsKey(goalsAt(k)) !== a) { changeSlot = k; break; }
      }
      if (changeSlot > 0) break;
    }
  }
  assert.ok(sameSlot > 0 && changeSlot > sameSlot + 1, 'found an unchanged slot followed by a changed slot');

  pageAt(t, sameSlot * IDLE_SLOT_MS + 1000);
  owns(t, KINDS, T0 - 40 * 86_400_000);
  const runtime = new SceneRuntime(null as never, false);
  let renders = 0;
  let lastGoals: ReadonlyMap<string, PetGoal> = new Map();
  const Probe = () => {
    renders++;
    const pets = usePets(layout.plan, [], people, true);
    lastGoals = pets.goals;
    return createElement(SceneContext.Provider, { value: runtime },
      createElement(Pets, { ...pets, people, lovers: new Set<string>(), still: false, onHover: () => {}, onAnchors: () => {} }));
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  await mounted.drawIfAsked();
  const beforeRenders = renders;
  const beforeGoals = lastGoals;

  const { act } = await import('@react-three/fiber');
  await act(async () => { t.mock.timers.tick(IDLE_SLOT_MS); });
  assert.equal(renders, beforeRenders, 'no re-render when no pet goal changed');
  assert.equal(lastGoals, beforeGoals, 'goals map reference stays the same');
  assert.equal(await mounted.drawIfAsked(), false, 'no picture asked for when no pet goal changed');

  // Later, when a slot actually changes a pet's goal, it still wakes up and asks for a picture.
  await act(async () => { t.mock.timers.tick((changeSlot - sameSlot - 1) * IDLE_SLOT_MS); });
  assert.ok(renders > beforeRenders, 're-renders when a pet goal changes');
  assert.notEqual(lastGoals, beforeGoals);
  assert.equal(await mounted.drawIfAsked(), true, 'asks for a picture when a pet goal changes');
});

test('goalsKey notices a change in round waypoints even when their count is unchanged', () => {
  const base: PetGoal = {
    x: 1, y: 0, z: 2, heading: 0.5, act: 'sit', why: 'payday', person: 'm1',
    lead: { x: 1.5, z: 2 }, loved: false, name: 'payday:m1',
    round: [{ x: 1, z: 1 }, { x: 2, z: 1 }, { x: 2, z: 2 }],
  };
  const a = new Map<string, PetGoal>([['dog', base]]);
  const b = new Map<string, PetGoal>([['dog', { ...base, round: [{ x: 1, z: 1 }, { x: 2.5, z: 1.5 }, { x: 2, z: 2 }] }]]);
  assert.notEqual(goalsKey(a), goalsKey(b), 'round waypoint contents changed with the same length');
});

test('after unchanged slots, recomputing on a people change uses the last checked time and does not re-render again 50ms later', async t => {
  const KINDS: PetKind[] = ['orange-cat', 'corgi', 'shiba'];
  const owned: Pet[] = KINDS.map((kind, i) => ({ id: `own-${i}-${kind}`, kind }));
  const homes = petHomes(layout.plan, floor, owned);
  const peopleA: PetPerson[] = [];
  const peopleB: PetPerson[] = people;
  const goalsAt = (slot: number, who: readonly PetPerson[]) => petGoals({ now: slot * IDLE_SLOT_MS, plan: layout.plan, floor, homes, pets: owned, people: who, enabled: true });
  const baseSlot = Math.floor(T0 / IDLE_SLOT_MS);
  let s0 = -1;
  let s1 = -1;
  for (let s = baseSlot; s < baseSlot + 500 && s0 < 0; s++) {
    const k0 = goalsKey(goalsAt(s, peopleA));
    for (let k = s + 1; k <= s + 10; k++) {
      if (goalsKey(goalsAt(k, peopleA)) !== k0) break;
      if (goalsKey(goalsAt(s, peopleB)) !== goalsKey(goalsAt(k, peopleB))) {
        s0 = s;
        s1 = k;
        break;
      }
    }
  }
  assert.ok(s0 > 0 && s1 > s0, 'found unchanged slots for peopleA where peopleB goals differ between s0 and s1');

  pageAt(t, s0 * IDLE_SLOT_MS + 1000);
  owns(t, KINDS, T0 - 40 * 86_400_000);
  const runtime = new SceneRuntime(null as never, false);
  let renders = 0;
  let lastGoals: ReadonlyMap<string, PetGoal> = new Map();
  const Probe = ({ who }: { who: readonly PetPerson[] }) => {
    renders++;
    const pets = usePets(layout.plan, [], who, true);
    lastGoals = pets.goals;
    return createElement(SceneContext.Provider, { value: runtime },
      createElement(Pets, { ...pets, people: who, lovers: new Set<string>(), still: false, onHover: () => {}, onAnchors: () => {} }));
  };
  const mounted = await mountScene(createElement(Probe, { who: peopleA }));
  after(t, () => mounted.unmount());
  await mounted.drawIfAsked();
  const beforeRenders = renders;

  const { act } = await import('@react-three/fiber');
  await act(async () => { t.mock.timers.tick((s1 - s0) * IDLE_SLOT_MS); });
  assert.equal(renders, beforeRenders, 'no re-render during unchanged slots');

  await mounted.render(createElement(Probe, { who: peopleB }));
  assert.equal(goalsKey(lastGoals), goalsKey(goalsAt(s1, peopleB)), 'recomputed goals match current slot with new people');
  await mounted.drawIfAsked();
  const rendersAfterChange = renders;

  await act(async () => { t.mock.timers.tick(200); });
  assert.equal(renders, rendersAfterChange, 'no extra re-render 50ms after people change');
  assert.equal(await mounted.drawIfAsked(), false, 'no extra picture asked 50ms after people change');
});

test('usePets neither re-renders nor asks for a picture across a slot boundary where a pet keeps following the same lover (59666920 -> 59666921)', async t => {
  const KINDS: PetKind[] = ['orange-cat', 'corgi', 'shiba'];
  const members = demoTeam(12);
  const planner = createOfficePlanner(memberZoneOf);
  const demoLayout = planner({ level: 0, facilities: new Set() }, members, new Map());
  const demoPeople: PetPerson[] = [...demoLayout.spots].map(([id, spot]) => ({ id, spot }));
  const habits = new Map(members.map(m => [m.id, habitOf(m.id, null)]));
  const lovers = petLovers(members.map(m => m.id), habits);

  const slot = 59666920;
  pageAt(t, slot * IDLE_SLOT_MS + 1000);
  owns(t, KINDS, T0 - 40 * 86_400_000);
  const runtime = new SceneRuntime(null as never, false);
  let renders = 0;
  let lastGoals: ReadonlyMap<string, PetGoal> = new Map();
  const Probe = () => {
    renders++;
    const pets = usePets(demoLayout.plan, [], demoPeople, true, lovers);
    lastGoals = pets.goals;
    return createElement(SceneContext.Provider, { value: runtime },
      createElement(Pets, { ...pets, people: demoPeople, lovers, still: false, onHover: () => {}, onAnchors: () => {} }));
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  await mounted.play(4);
  await mounted.drawIfAsked();
  assert.equal(await mounted.drawIfAsked(), false, 'settled before crossing 59666920 -> 59666921');
  const beforeRenders = renders;
  const beforeGoals = lastGoals;

  const { act } = await import('@react-three/fiber');
  await act(async () => { t.mock.timers.tick(IDLE_SLOT_MS); });
  assert.equal(renders, beforeRenders, 'no re-render across 59666920 -> 59666921 when only turn advanced');
  assert.equal(lastGoals, beforeGoals, 'goals map reference stays the same');
  assert.equal(await mounted.drawIfAsked(), false, 'no picture asked for across 59666920 -> 59666921');
});
