// Block U9, what pets do about people: a follower goes where its person goes and lies down at their feet; payday brings a
// lap round everybody paid, at a desk too; whoever is mad about pets has more of them around and strokes them.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { petLovers, petLoversOverride } from '../../src/office3d/logic/petLovers.ts';
import {
  MAX_PETS, MAX_PETS_MOVING, onFloor, petAt, petFloor, petGoals, petHomes, petsMayMove, stepPets, strokesOfLovers,
  type Pet, type PetGoal, type PetInput, type PetMotion, type PetPerson,
} from '../../src/office3d/logic/pets.ts';

const LEVELS: readonly OfficeLevel[] = [0, 1, 2, 3, 4, 5, 6];
const FOUR: readonly Pet[] = [{ id: 'p1', kind: 'orange-cat' }, { id: 'p2', kind: 'shiba' }, { id: 'p3', kind: 'corgi' }, { id: 'p4', kind: 'tuxedo-cat' }];
const T0 = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS);
const far = (a: { x: number; z: number }, b: { x: number; z: number }) => Math.hypot(a.x - b.x, a.z - b.z);

function scene(level: OfficeLevel, n = 12) {
  const rows = Array.from({ length: n }, (_, i) => ({ id: 'm' + i, activity: (i % 3 ? 'resting' : 'working') as 'resting' | 'working', isSupervisor: i === 0 }));
  const layout = planOffice({ level }, rows, { zoneOf: m => (m.activity === 'resting' ? 'lounge' : 'desks') });
  const people: PetPerson[] = [...layout.spots].map(([id, spot]) => ({ id, spot }));
  return { plan: layout.plan, people, floor: petFloor(layout.plan) };
}
const input = (s: ReturnType<typeof scene>, now: number, over: Partial<PetInput> = {}): PetInput => ({ now, plan: s.plan, floor: s.floor, people: s.people, pets: FOUR, enabled: true, ...over });

test('the limits are the ones of the design: four in the picture, two on their feet', () => {
  assert.equal(MAX_PETS, 4);
  assert.equal(MAX_PETS_MOVING, 2);
});

/** A follower with its person, and points on the floor for that person to walk to. */
function follower(level: OfficeLevel) {
  const s = scene(level);
  const dog: Pet[] = [{ id: 'p2', kind: 'shiba' }];
  for (let slot = 0; slot < 400; slot++) {
    const now = T0 + slot * IDLE_SLOT_MS;
    const goal = petGoals(input(s, now, { pets: dog })).get('p2')!;
    if (goal.why === 'follow' && s.people.find(p => p.id === goal.person)!.spot.pose === 'sit') return { s, dog, now, goal };
  }
  throw new Error('nobody was followed in 400 slots');
}

test('a follower goes where its person goes, a little way behind, and lies down at their feet when they sit', () => {
  for (const level of LEVELS) {
    const { s, dog, now, goal } = follower(level);
    const person = s.people.find(p => p.id === goal.person)!;
    const motions = new Map<string, PetMotion>([['p2', petAt(goal)]]);
    assert.equal(goal.act, 'lie', 'somebody sits there');
    // They get up, walk along the corridor and stand there; the same follower the whole time.
    const k = s.plan.corridor;
    const walk = Array.from({ length: 40 }, (_, i) => ({ x: k.x, z: k.fromZ + 0.3 + (k.toZ - k.fromZ - 0.6) * (i / 39) }));
    if (far(walk[0], person.spot) > far(walk[39], person.spot)) walk.reverse();
    const stop = walk[39];
    const away: PetPerson[] = s.people.map(p => (p.id === person.id ? { id: p.id, spot: { ...stop, rotationY: 0, pose: 'stand', kind: 'waiting' } } : p));
    const live = new Map([[person.id, { x: person.spot.x, z: person.spot.z }]]);
    const m = motions.get('p2')!;
    const goals = petGoals(input(s, now, { pets: dog, people: away }));
    assert.equal(goals.get('p2')!.name, goal.name, `L${level}: it stays with its person`);
    let farthest = 0;
    let walked = 0;
    const at = live.get(person.id)!;
    const points = [walk[0], stop];
    for (let step = 0; step < 900; step++) {
      // WALK_SPEED of people, 20 steps a second.
      const to = points[0];
      if (to) {
        const d = far(at, to);
        const go = Math.min(d, 0.9 * 0.05);
        if (d > 1e-6) Object.assign(at, { x: at.x + ((to.x - at.x) / d) * go, z: at.z + ((to.z - at.z) / d) * go });
        if (d <= 0.9 * 0.05) points.shift();
      }
      stepPets(dog, motions, goals, s.floor, 0.05, false, live);
      if (points.length === 1) farthest = Math.max(farthest, far(m, at));
      if (points.length > 0 && m.way) walked++;
      if (points.length > 0 && step > 40) assert.ok(m.act === 'walk' || m.act === 'stand', `L${level}: on its feet while they walk, not ${m.act}`);
      if (m.way && m.y === 0) assert.ok([-1, 1].some(q => onFloor(s.floor, m.x + q * 0.02, m.z + 0.02) || onFloor(s.floor, m.x + q * 0.02, m.z - 0.02)), `L${level}: off the floor`);
    }
    assert.ok(walked > 20, `L${level}: it walked with them`);
    assert.ok(farthest < 2.4, `L${level}: never far behind, ${farthest}`);
    assert.ok(far(m, stop) > 0.3 && far(m, stop) < 0.95, `L${level}: beside them in the end, ${far(m, stop)}`);
    assert.equal(m.act, 'sit');
    // Back to the seat: it comes along and lies down again.
    const back = petGoals(input(s, now, { pets: dog }));
    Object.assign(at, { x: person.spot.x, z: person.spot.z });
    for (let step = 0; step < 900; step++) stepPets(dog, motions, back, s.floor, 0.05, false, live);
    assert.deepEqual([m.act, m.way], ['lie', null], `L${level}`);
    assert.ok(far(m, back.get('p2')!) < 0.06);
  }
});

test('with nothing allowed to move nobody is followed: a pet is where it should be at once, walking or not', () => {
  const { s, dog, now, goal } = follower(3);
  const other = petGoals(input(s, now, { pets: dog, enabled: false }));
  const motions = new Map<string, PetMotion>([['p2', petAt(goal)]]);
  stepPets(dog, motions, other, s.floor, 0.05, false);
  assert.ok(motions.get('p2')!.way, 'otherwise it walks home');
  assert.equal(stepPets(dog, motions, other, s.floor, 0.05, true), false);
  const home = petHomes(s.plan, s.floor, dog).get('p2')!;
  const m = motions.get('p2')!;
  assert.deepEqual([m.way, m.act, m.x, m.z], [null, 'lie', home.x, home.z]);
  // Its person far off: still no step.
  stepPets(dog, motions, new Map([['p2', goal]]), s.floor, 0.05, true, new Map([[goal.person!, { x: goal.x + 3, z: goal.z }]]));
  assert.deepEqual([m.way, m.x, m.z], [null, goal.x, goal.z]);
});

test('pets walk only without reduced motion, in a view that is seen, with shadows on; the view asks just that', () => {
  assert.equal(petsMayMove({ reducedMotion: false, visible: true, shadows: true }), true);
  assert.equal(petsMayMove({ reducedMotion: true, visible: true, shadows: true }), false);
  assert.equal(petsMayMove({ reducedMotion: false, visible: false, shadows: true }), false);
  assert.equal(petsMayMove({ reducedMotion: false, visible: true, shadows: false }), false);
  const view = readFileSync(new URL('../../src/office3d/Office3DView.tsx', import.meta.url), 'utf8');
  assert.match(view, /const petsMove = petsMayMove\(\{ reducedMotion, visible, shadows: quality\.shadowMapSize > 0 \}\);/);
  assert.match(view, /usePets\(layout\.plan, furniture\.rows, scenePeople, petsMove, petFriends\)/);
  assert.match(view, /still: !petsMove/);
});

test('two more than may walk wait, and the scene is told that somebody still wants to go', () => {
  const s = scene(3);
  const homes = petHomes(s.plan, s.floor, FOUR);
  const motions = new Map(FOUR.map(p => [p.id, petAt({ ...homes.get(p.id)!, y: 0, act: 'lie', why: 'home', name: 'home:lie' })]));
  const goals = new Map<string, PetGoal>(FOUR.map((p, i) => [p.id, { ...homes.get(FOUR[(i + 1) % 4].id)!, y: 0, act: 'sit', why: 'stroll', name: 'elsewhere' }]));
  assert.equal(stepPets(FOUR, motions, goals, s.floor, 0.05), true);
  assert.equal([...motions.values()].filter(m => m.way).length, 2);
  // Both arrive in the same moment while the first in the list still waits for its turn: there is more to come.
  const [last, first] = [new Map(FOUR.map(p => [p.id, structuredClone(motions.get(p.id)!)])), FOUR.slice(2)];
  for (const p of first) Object.assign(last.get(p.id)!, structuredClone(motions.get(FOUR[first.indexOf(p)].id)!));
  for (const p of FOUR.slice(0, 2)) Object.assign(last.get(p.id)!, petAt({ ...homes.get(p.id)!, y: 0, act: 'lie', why: 'home', name: 'home:lie' }));
  assert.equal(stepPets(FOUR, last, goals, s.floor, 1000), true);
  assert.ok([...last.values()].every(m => !m.way));
  let steps = 0;
  while (stepPets(FOUR, motions, goals, s.floor, 0.05) && steps < 4000) steps++;
  assert.ok(steps < 4000);
  assert.ok([...motions.values()].every(m => m.goal === 'elsewhere' && !m.way), 'everybody got there in the end');
});

/** How far a lap turns round its own middle, in whole turns. */
function turns(round: readonly { x: number; z: number }[], middle: { x: number; z: number }): number {
  let sum = 0;
  for (let i = 1; i < round.length; i++) {
    const a = Math.atan2(round[i - 1].x - middle.x, round[i - 1].z - middle.z);
    const b = Math.atan2(round[i].x - middle.x, round[i].z - middle.z);
    sum += Math.abs(Math.atan2(Math.sin(b - a), Math.cos(b - a)));
  }
  return sum / (Math.PI * 2);
}

test('payday: whoever is paid, wherever they are, gets a pet that runs a lap: round them, round half of them and back, or beside them', () => {
  const kinds = { whole: 0, half: 0, beside: 0 };
  let atDesks = 0;
  for (const level of LEVELS) for (const n of [5, 14]) {
    const s = scene(level, n);
    for (const person of s.people) {
      const goals = [...petGoals(input(s, T0, { paid: [person.id] })).values()].filter(g => g.why === 'payday');
      const where = `L${level} ${person.id} at ${person.spot.kind}`;
      assert.ok(goals.length >= 1, `${where}: nobody came`);
      if (person.spot.kind === 'desk') atDesks++;
      for (const g of goals) {
        assert.equal(g.person, person.id);
        assert.ok(g.round && g.round.length >= 8, `${where}: no lap`);
        for (const p of g.round!) assert.ok(onFloor(s.floor, p.x, p.z), `${where}: off the floor`);
        const all = g.round!.reduce((m, p) => ({ x: m.x + p.x / g.round!.length, z: m.z + p.z / g.round!.length }), { x: 0, z: 0 });
        const around = turns(g.round!, person.spot);
        const own = turns(g.round!, all);
        const kind = around > 0.95 && far(all, person.spot) < 0.15 ? 'whole' : around > 0.95 ? 'half' : 'beside';
        kinds[kind]++;
        assert.ok(kind !== 'beside' || own > 0.9, `${where}: a lap goes all the way round, ${own}`);
      }
    }
  }
  assert.ok(atDesks > 20);
  assert.ok(kinds.whole > 5 && kinds.half > 5 && kinds.beside > 5, JSON.stringify(kinds));
});

test('payday: the lap is really run, once, and ends sitting by the person; several people paid share the pets', () => {
  const s = scene(3);
  const pet: Pet[] = [{ id: 'p3', kind: 'corgi' }];
  const goals = petGoals(input(s, T0, { pets: pet, paid: ['m0'] }));
  const g = goals.get('p3')!;
  const motions = new Map([['p3', petAt({ ...petHomes(s.plan, s.floor, pet).get('p3')!, y: 0, act: 'lie', why: 'home', name: 'home:lie' })]]);
  const m = motions.get('p3')!;
  const missed = new Set(g.round!.map((_, i) => i));
  let laps = 0;
  for (let step = 0; step < 1200; step++) {
    const before = m.way;
    stepPets(pet, motions, goals, s.floor, 0.05);
    if (m.way && m.way !== before) laps++;
    g.round!.forEach((p, i) => { if (far(p, m) < 0.06) missed.delete(i); });
  }
  assert.equal(missed.size, 0, 'every point of it');
  assert.equal(laps, 1);
  assert.deepEqual([m.act, m.way], ['sit', null]);
  assert.ok(far(m, g) < 1e-6);
  // Forty-five seconds are enough for it.
  const paid = ['m1', 'm2', 'm3'];
  const who = new Set([...petGoals(input(s, T0, { paid })).values()].flatMap(x => (x.why === 'payday' ? [x.person] : [])));
  assert.deepEqual([...who].sort(), paid);
});

test('no lap and no visit with reduced motion', () => {
  const s = scene(3);
  for (const g of petGoals(input(s, T0, { enabled: false, paid: ['m0', 'm1'] })).values()) assert.deepEqual([g.why, g.round, g.act], ['home', undefined, 'lie']);
});

test('whoever is mad about pets has far more of their company, cats follow them too, and only then', () => {
  let [plain, loved, catFollows] = [0, 0, 0];
  for (const level of [1, 3, 6] as const) {
    const s = scene(level);
    const lover = s.people.find(p => p.spot.kind === 'lounge')!.id;
    for (let slot = 0; slot < 200; slot++) {
      const now = T0 + slot * IDLE_SLOT_MS;
      const with_ = petGoals(input(s, now, { lovers: new Set([lover]) }));
      for (const g of petGoals(input(s, now)).values()) if (g.person === lover) plain++;
      for (const g of with_.values()) if (g.person === lover) loved++;
      for (const id of ['p1', 'p4']) {
        if (with_.get(id)!.why === 'follow') catFollows++;
        assert.notEqual(petGoals(input(s, now)).get(id)!.why, 'follow');
      }
    }
  }
  assert.ok(loved > plain * 3, `${loved} against ${plain}`);
  assert.ok(catFollows > 20);
});

test('a member who is mad about pets strokes one that sits with them: once a visit, never at work, never on the way', () => {
  const spot = { x: 0, z: 0, rotationY: 0, pose: 'stand', kind: 'coffee' } as const;
  const person: PetPerson = { id: 'a', spot };
  const g: PetGoal = { x: 0, y: 0, z: 0.5, heading: 0, act: 'sit', why: 'company', person: 'a', lead: { x: 0, z: 0 }, name: 'company:a:1' };
  const goals = new Map([['p', g], ['q', { ...g, x: 0.5, z: 0 }]]);
  const there = () => new Map([...goals].map(([id, goal]) => [id, petAt(goal)]));
  const lovers = new Set(['a']);
  const done = new Map<string, string>();
  assert.deepEqual(strokesOfLovers(goals, there(), [person], lovers, done), [{ pet: 'p', person: 'a', pose: 'stand' }], 'one at a time');
  assert.deepEqual(strokesOfLovers(goals, there(), [person], lovers, done).map(s => s.pet), ['q']);
  assert.deepEqual(strokesOfLovers(goals, there(), [person], lovers, done), [], 'once a visit');
  assert.deepEqual(strokesOfLovers(goals, there(), [person], new Set(['b']), new Map()), [], 'somebody else');
  assert.deepEqual(strokesOfLovers(goals, there(), [{ id: 'a', spot: { ...spot, kind: 'desk' } }], lovers, new Map()), [], 'at work');
  const walking = there();
  for (const m of walking.values()) m.way = { points: [], length: 1, gone: 0, fromY: 0, toY: 0 };
  assert.deepEqual(strokesOfLovers(goals, walking, [person], lovers, new Map()), []);
  const scenes = readFileSync(new URL('../../src/office3d/scene/Pets.tsx', import.meta.url), 'utf8');
  assert.match(scenes, /if \(!still && !runtime\.reducedMotion\) \{\s+for \(const s of strokesOfLovers\(/, 'not with reduced motion');
});

test('who that is comes from the habits; without them nobody is', () => {
  assert.equal(petLovers(['a', 'b']).size, 0);
  assert.deepEqual([...petLovers(['a', 'b', 'c'], new Map([['a', 'coffee'], ['b', 'pets'], ['gone', 'pets']]))], ['b']);
  assert.equal(petLoversOverride({}), null);
  assert.deepEqual([...petLoversOverride({ __AO_OFFICE3D_PET_LOVERS__: ['a', 3] })!], ['a']);
});
