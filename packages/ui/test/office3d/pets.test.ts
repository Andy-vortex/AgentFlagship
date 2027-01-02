// Block U9: where the company's pets go. They stay on free floor, out of the rows of desks and off everybody's seat; at
// most four are in the picture and at most two walk; reduced motion leaves them lying.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { OCCUPANCY, occupancy, planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import {
  MAX_PETS, MAX_PETS_MOVING, PET_KINDS, PET_REGISTRY, besidePerson, deskRows, jumpHeight, onFloor, petFloor, petGoals, petHomes, petOf, petWay, petsOverride, petsToday, stepPets,
  type Pet, type PetGoal, type PetInput, type PetMotion, type PetPerson,
} from '../../src/office3d/logic/pets.ts';

const LEVELS: readonly OfficeLevel[] = [0, 1, 2, 3, 4, 5, 6];
const FOUR: readonly Pet[] = [{ id: 'p1', kind: 'orange-cat' }, { id: 'p2', kind: 'shiba' }, { id: 'p3', kind: 'corgi' }, { id: 'p4', kind: 'tuxedo-cat' }];
const T0 = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS);

function scene(level: OfficeLevel, n = 12) {
  const rows = Array.from({ length: n }, (_, i) => ({ id: 'm' + i, activity: (i % 3 ? 'resting' : 'working') as 'resting' | 'working', isSupervisor: i === 0 }));
  const layout = planOffice({ level }, rows, { zoneOf: m => (m.activity === 'resting' ? 'lounge' : 'desks') });
  const people: PetPerson[] = [...layout.spots].map(([id, spot]) => ({ id, spot }));
  // Something the company put out, in the middle of the lounge.
  const taken = [{ minX: -2, maxX: -1.2, minZ: 0.4, maxZ: 0.8 }];
  return { plan: layout.plan, people, taken, floor: petFloor(layout.plan, taken) };
}
const input = (s: ReturnType<typeof scene>, now: number, over: Partial<PetInput> = {}): PetInput => ({ now, plan: s.plan, floor: s.floor, people: s.people, pets: FOUR, enabled: true, ...over });

/** Plays `minutes` and calls `look` after every step. */
function play(s: ReturnType<typeof scene>, minutes: number, look: (motions: Map<string, PetMotion>, goals: ReadonlyMap<string, PetGoal>) => void, over: Partial<PetInput> = {}): void {
  const motions = new Map<string, PetMotion>();
  const dt = 0.1;
  let goals = petGoals(input(s, T0, over));
  for (let step = 0; step < minutes * 600; step++) {
    const now = T0 + step * 100;
    if (now % IDLE_SLOT_MS === 0) goals = petGoals(input(s, now, over));
    stepPets(FOUR, motions, goals, s.floor, dt);
    look(motions, goals);
  }
}

test('the pets\' floor is free floor and lanes only: never the rows of desks, a wall, or what the company put out', () => {
  for (const level of LEVELS) {
    const s = scene(level);
    const grid = occupancy(s.plan, 0.2);
    const rows = deskRows(s.plan)!;
    let n = 0;
    for (let i = 0; i < s.floor.open.length; i++) {
      if (!s.floor.open[i]) continue;
      n++;
      const x = s.floor.origin.x + ((i % s.floor.cols) + 0.5) * 0.2;
      const z = s.floor.origin.z + (Math.floor(i / s.floor.cols) + 0.5) * 0.2;
      assert.ok(grid.data[i] === OCCUPANCY.free || grid.data[i] === OCCUPANCY.lane, `L${level} cell ${i}`);
      assert.ok(!(x > rows.minX && x < rows.maxX && z > rows.minZ && z < rows.maxZ), `L${level}: in the rows of desks at ${x}, ${z}`);
      for (const b of s.taken) assert.ok(!(x > b.minX && x < b.maxX && z > b.minZ && z < b.maxZ), `L${level}: through furniture`);
    }
    assert.ok(n > 60, `L${level}: ${n} open cells`);
  }
});

test('every way lies on that floor from end to end, corners included', () => {
  for (const level of LEVELS) {
    const s = scene(level);
    const open = [...s.floor.open.keys()].filter(i => s.floor.open[i]);
    const at = (i: number) => ({ x: s.floor.origin.x + ((i % s.floor.cols) + 0.5) * 0.2, z: s.floor.origin.z + (Math.floor(i / s.floor.cols) + 0.5) * 0.2 });
    for (let k = 0; k < 40; k++) {
      const [a, b] = [at(open[(k * 37) % open.length]), at(open[(k * 91 + 13) % open.length])];
      const way = petWay(s.floor, a, b);
      assert.ok(way, `L${level}: a way from ${JSON.stringify(a)}`);
      assert.deepEqual([way![0], way!.at(-1)], [a, b]);
      for (let i = 1; i < way!.length; i++) for (let t = 0; t <= 1; t += 0.25) {
        const [p, q] = [way![i - 1], way![i]];
        const x = p.x + (q.x - p.x) * t;
        const z = p.z + (q.z - p.z) * t;
        // A slant step touches the corner of four cells, all of them open.
        assert.ok([[-1, -1], [1, -1], [-1, 1], [1, 1]].some(([sx, sz]) => onFloor(s.floor, x + sx * 1e-6, z + sz * 1e-6)), `L${level}: off the floor at ${x}, ${z}`);
      }
    }
  }
});

test('over an hour in every office: at most two walk, on the floor all the way, and nobody shares a place', () => {
  for (const level of LEVELS) {
    const s = scene(level);
    const why = new Set<string>();
    let walked = 0;
    play(s, 60, (motions, goals) => {
      const walking = [...motions.values()].filter(m => m.way);
      walked += walking.length;
      assert.ok(walking.length <= MAX_PETS_MOVING, `L${level}: ${walking.length} walk`);
      // On the way over the floor (the jumps at both ends and a turn round somebody just paid aside).
      for (const m of walking) if (m.y === 0) assert.ok([-1, 1].some(k => onFloor(s.floor, m.x + k * 0.02, m.z + 0.02) || onFloor(s.floor, m.x + k * 0.02, m.z - 0.02)), `L${level}: off the floor at ${m.x}, ${m.z}`);
      for (const g of goals.values()) why.add(g.why);
      const list = [...goals.values()];
      for (let i = 0; i < list.length; i++) for (let j = 0; j < i; j++) assert.ok(Math.hypot(list[i].x - list[j].x, list[i].z - list[j].z) >= 0.25, `L${level}: two in one place`);
    });
    assert.ok(walked > 100, `L${level}: they do move`);
    assert.ok(why.has('home') && why.has('stroll') && why.has('company'), `L${level}: ${[...why].join()}`);
  }
});

test('off the floor a pet only lies on a free seat of the sofa, or a cat sits on an empty desk; nobody is sat on', () => {
  const seen = new Set<string>();
  // A full lounge and an almost empty one.
  for (const level of LEVELS) for (const n of [12, 4]) {
    const s = scene(level, n);
    for (let slot = 0; slot < 100; slot++) for (const [id, g] of petGoals(input(s, T0 + slot * IDLE_SLOT_MS))) {
      if (g.why === 'home') continue;
      for (const p of s.people) assert.ok(Math.hypot(p.spot.x - g.x, p.spot.z - g.z) > 0.28, `L${level}: ${g.name} on ${p.id}`);
      if (g.y === 0) {
        assert.ok(onFloor(s.floor, g.x, g.z), `L${level} ${g.name}`);
        continue;
      }
      seen.add(g.why);
      if (g.why === 'desk') {
        assert.match(FOUR.find(p => p.id === id)!.kind, /cat/, 'only a cat');
        assert.ok(s.plan.emptyDesks.some(d => Math.hypot(d.x - g.x, d.z - g.z) < 0.2), 'an empty desk');
      } else assert.equal(g.why, 'sofa');
    }
  }
  assert.deepEqual([...seen].sort(), ['desk', 'sofa']);
});

test('somebody just paid gets company: the pets whose turn it is come and go once round them', () => {
  const s = scene(3);
  const paid = s.people.find(p => p.spot.kind === 'lounge' && besidePerson(s.floor, p.spot, p.spot))!;
  const goals = [...petGoals(input(s, T0, { paid: [paid.id] })).values()];
  const near = goals.filter(g => g.why === 'payday');
  assert.ok(near.length >= 1);
  for (const g of near) {
    assert.equal(g.person, paid.id);
    assert.ok(Math.hypot(g.x - paid.spot.x, g.z - paid.spot.z) < 0.9);
  }
  assert.ok([...petGoals(input(s, T0)).values()].every(g => g.why !== 'payday'), 'nobody paid: nothing of the kind');
});

test('reduced motion, a hidden view or the lowest quality: everybody lies in its basket and nothing walks', () => {
  const s = scene(4);
  const homes = petHomes(s.plan, s.floor, FOUR);
  const motions = new Map<string, PetMotion>();
  for (let slot = 0; slot < 50; slot++) {
    const goals = petGoals(input(s, T0 + slot * IDLE_SLOT_MS, { enabled: false, paid: ['m1'] }));
    stepPets(FOUR, motions, goals, s.floor, 0.1, true);
    for (const p of FOUR) {
      const m = motions.get(p.id)!;
      assert.deepEqual([m.act, m.way, m.x, m.z], ['lie', null, homes.get(p.id)!.x, homes.get(p.id)!.z]);
    }
  }
});

test('the goldfish and the parrot stay where they are', () => {
  const s = scene(2);
  const pets: Pet[] = [{ id: 'f', kind: 'goldfish' }, { id: 'b', kind: 'parrot' }, { id: 'c', kind: 'corgi' }];
  const first = petGoals(input(s, T0, { pets }));
  for (const id of ['f', 'b']) assert.equal(first.get(id)?.why, 'home', id);
  for (let slot = 1; slot < 60; slot++) {
    const now = petGoals(input(s, T0 + slot * IDLE_SLOT_MS, { pets, paid: ['m1'] }));
    for (const id of ['f', 'b']) assert.deepEqual(now.get(id), first.get(id));
  }
});

test('baskets, tank and stand stand on quiet floor, apart from each other and from every seat', () => {
  for (const level of LEVELS) {
    const s = scene(level);
    const homes = [...petHomes(s.plan, s.floor, [...FOUR.slice(0, 2), { id: 'f', kind: 'goldfish' }, { id: 'b', kind: 'parrot' }]).values()];
    assert.equal(homes.length, 4);
    homes.forEach((h, i) => {
      assert.ok(onFloor(s.floor, h.x, h.z), `L${level}`);
      for (const o of homes.slice(0, i)) assert.ok(Math.hypot(o.x - h.x, o.z - h.z) > 0.6, `L${level}: too close`);
      for (const seat of s.plan.lounge) assert.ok(Math.hypot(seat.x - h.x, seat.z - h.z) >= 0.3, `L${level}: on a seat`);
    });
  }
  // With a corner of their own they gather there.
  const s = scene(3);
  const spot = petHomes(s.plan, s.floor, FOUR.slice(0, 1)).get('p1')!;
  const other = petHomes(s.plan, s.floor, FOUR.slice(0, 1), { x: spot.x, z: spot.z + 1.2 }).get('p1')!;
  assert.ok(other.z > spot.z + 0.5);
});

test('at most four are in the picture; a company with more shows other ones every day, all of them in turn', () => {
  const six: Pet[] = PET_KINDS.map(kind => ({ id: kind, kind }));
  const seen = new Set<string>();
  for (let day = 20_000; day < 20_006; day++) {
    const today = petsToday(six, day);
    assert.equal(today.length, MAX_PETS);
    assert.equal(new Set(today.map(p => p.id)).size, MAX_PETS);
    for (const p of today) seen.add(p.id);
  }
  assert.equal(seen.size, 6);
  assert.deepEqual(petsToday(six.slice(0, 3), 7), six.slice(0, 3));
});

test('a jump goes up from the floor and down to it, and the floor in between is the floor', () => {
  assert.equal(jumpHeight(1, 3, 0.3, 0.3), 0);
  assert.equal(jumpHeight(0, 3, 0.3, 0), 0.3);
  assert.ok(Math.abs(jumpHeight(3, 3, 0, 0.384) - 0.384) < 1e-9);
  assert.equal(jumpHeight(2, 3, 0, 0), 0);
});

test('the registry has the six pets of the catalog, and the test switch lets nothing else in', () => {
  const catalog = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as { items: Array<{ category: string; assetKey: string; name: string }> };
  const pets = catalog.items.filter(i => i.category === 'pet');
  assert.deepEqual(pets.map(i => petOf(i.assetKey)?.label).sort(), pets.map(i => i.name).sort());
  assert.equal(pets.length, Object.keys(PET_REGISTRY).length);
  assert.equal(petOf('pet.dragon.default'), null);
  assert.equal(petsOverride({}), null);
  assert.deepEqual(petsOverride({ __AO_OFFICE3D_PETS__: ['shiba', 'dragon', 7, { kind: 'corgi', x: 1, z: NaN }] })!.map(p => [p.kind, p.pin]), [['shiba', undefined], ['corgi', undefined]]);
  assert.equal(petsOverride({ __AO_OFFICE3D_PETS__: Array(9).fill('shiba') })!.length, MAX_PETS);
});

test('pets and gear are only looks: nothing outside the 3D office and the shop\'s pictures reads them', () => {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../src');
  const files: string[] = [];
  const walk = (dir: string) => { for (const f of readdirSync(dir)) { const p = path.join(dir, f); if (statSync(p).isDirectory()) walk(p); else if (/\.tsx?$/.test(f)) files.push(p); } };
  walk(root);
  const readers = files.filter(f => /from '[^']*\/(pets|gear|petStroke|usePets|petHerd|petShapes|petPose|gearShapes|gearScreens)(\.ts)?'/.test(readFileSync(f, 'utf8')));
  assert.ok(readers.length > 5);
  for (const f of readers) assert.ok(path.relative(root, f).startsWith('office3d' + path.sep), path.relative(root, f));
  // And they send nothing themselves.
  for (const f of ['logic/pets.ts', 'logic/petStroke.ts', 'logic/gear.ts', 'hooks/usePets.ts', 'scene/Pets.tsx', 'ui/PetKeys.tsx']) {
    assert.doesNotMatch(readFileSync(path.join(root, 'office3d', f), 'utf8'), /\bfetch\(|localStorage|\.(purchase|equip|dispatch|send)\(/, f);
  }
});
