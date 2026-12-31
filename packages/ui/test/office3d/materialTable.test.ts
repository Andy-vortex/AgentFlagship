// What is drawn of the whole office (test/fixtures/wholeOffice.ts), held against a list by what comes out and not by how
// the source is written: every thing is of a kind that is listed, every kind is one shader program, and everything has
// the colour, the roughness, the glow and the edge of light that the list says, by day and by night and in both themes.
// test/office3d/materials.test.ts looks through the sources as a second line.
//
// Red after a change that was meant? The message says what is drawn now; TABLE below is where it goes, by hand.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { NIGHT, NOON, openWholeOffice, type Drawn, type OfficeLook, type WholeOffice } from '../fixtures/wholeOffice.ts';
import { whiteUsers } from '../../src/office3d/scene/materials.ts';
import { initialQuality, isSimplest, nextQuality, type Quality } from '../../src/office3d/logic/quality.ts';
import { DECOR_REGISTRY, floorRoughness, type FloorDecor } from '../../src/office3d/logic/decor.ts';
import { KINDS, TABLE } from './materialTable.ts';

const DECOR = { floor: 'decor.floor-herringbone.honey', wall: 'decor.wall-bookshelf.oak', light: 'decor.light-lantern.paper', window: 'decor.window-view.snow' };
const LOOKS = {
  'noon light': { minutes: NOON, dark: false }, 'noon dark': { minutes: NOON, dark: true },
  'night light': { minutes: NIGHT, dark: false }, 'night dark': { minutes: NIGHT, dark: true },
} as const satisfies Record<string, OfficeLook>;
type When = keyof typeof LOOKS;

const rowOf = ({ origin, name, material: m }: Drawn) => [origin.by, name, m.isMeshStandardMaterial && m.transparent ? '(see-through)' : ''].filter(Boolean).join(' ');
const linear = (c: THREE.Color) => c.toArray().map(v => Number(v.toFixed(3))).join(' ');

/** What a material is set to, in words; the usual (opaque, one side, smooth, no edge of light) is left out. */
function setUp({ mesh, material: m }: Drawn): string {
  if ((m as unknown as THREE.ShaderMaterial).isShaderMaterial) return 'its own shader';
  const shader = { uniforms: {} as Record<string, THREE.IUniform>, vertexShader: THREE.ShaderLib.standard.vertexShader, fragmentShader: THREE.ShaderLib.standard.fragmentShader };
  m.onBeforeCompile(shader as never, null as never);
  const rim = shader.uniforms.uRim?.value as THREE.Color | undefined;
  return [
    // Brighter than white has no hex colour.
    Math.max(...m.color.toArray()) > 1 ? `shines ${linear(m.color)}` : m.color.getHexString() === 'ffffff' ? '' : '#' + m.color.getHexString(),
    m.isMeshStandardMaterial ? `rough ${m.roughness} metal ${m.metalness}` : 'unlit',
    m.emissive && m.emissive.getHex() && m.emissiveIntensity ? `glows #${m.emissive.getHexString()} x${Number(m.emissiveIntensity.toFixed(3))}` : '',
    m.transparent ? `see-through ${Number(m.opacity.toFixed(3))}` : '',
    m.blending === THREE.CustomBlending && m.transparent && m.blendDst === THREE.OneFactor ? 'added' : '',
    m.side === THREE.DoubleSide ? 'both sides' : '',
    m.flatShading ? 'flat' : '',
    m.map && m.map.image?.width !== 1 ? 'picture' : '',
    m.polygonOffset ? 'nearer' : '',
    rim ? `edge ${linear(rim)}` : '',
    mesh.castShadow ? 'casts' : '', mesh.receiveShadow ? 'receives' : '',
  ].filter(Boolean).join(', ');
}

/** Row by row what is drawn now. */
function rowsOf(office: WholeOffice): Record<string, string[]> {
  const rows = new Map<string, Set<string>>();
  for (const d of office.drawn()) rows.set(rowOf(d), (rows.get(rowOf(d)) ?? new Set()).add(setUp(d)));
  return Object.fromEntries([...rows].sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, v]) => [k, [...v].sort()]));
}
/** What the list says for `when`. */
const listed = (when: When) => Object.fromEntries(Object.entries(TABLE).flatMap(([row, { is }]) => {
  const now = Array.isArray(is) ? is : is[when] ?? is[when.endsWith('dark') ? 'dark' : 'light'];
  return now ? [[row, now]] : [];
}));

/** Every thing listed, one program for each kind of them, and corners with a colour for whatever takes its colour from there. */
function assertKinds(office: WholeOffice, what: string): void {
  const programs = new Map<string, Map<string, string[]>>();
  for (const d of office.drawn()) {
    const row = rowOf(d);
    const from = d.origin.factory ? `scene/materials.ts ${d.origin.factory}` : 'made past scene/materials.ts';
    assert.ok(TABLE[row], `${what}: "${row}" is drawn (${from}) and not in the list`);
    assert.equal(d.origin.factory, TABLE[row].from, `${what}: "${row}" has its material from somewhere else`);
    assert.ok(!d.material.vertexColors || d.mesh.geometry.getAttribute('color'), `${what}: "${row}" has no colours in its corners, so it is black`);
    assert.ok(d.program, `${what}: "${row}" was not drawn`);
    const { kind } = TABLE[row];
    const of = programs.get(kind) ?? new Map<string, string[]>();
    programs.set(kind, of.set(d.program, [...of.get(d.program) ?? [], row]));
  }
  for (const [kind, of] of programs) {
    assert.equal(of.size, 1, `${what}: "${kind}" takes ${of.size} programs, one each for ${[...of.values()].map(rows => [...new Set(rows)].join(' + ')).join('  AND  ')}`);
  }
  assert.equal(new Set([...programs.values()].flatMap(of => [...of.keys()])).size, programs.size, `${what}: two kinds are one program, so they are one kind`);
}

/** The renderer's own for the shadow pass: one for what stands still, one for people. */
const SHADOW_PROGRAMS = 2;
/** Pictures and instances that have been drawn, and which of them were let go. */
function watch() {
  const seen = new Map<THREE.Texture | THREE.InstancedMesh, { row: string; gone: boolean }>();
  const look = (office: WholeOffice, what: string) => {
    for (const d of office.drawn()) {
      const { map, emissiveMap } = d.material;
      for (const thing of [map, emissiveMap, (d.mesh as THREE.InstancedMesh).isInstancedMesh ? d.mesh as THREE.InstancedMesh : null]) {
        if (!thing) continue;
        const known = seen.get(thing);
        assert.ok(!known?.gone, `${what}: "${rowOf(d)}" still shows a picture that was let go`);
        if (known) continue;
        const entry = { row: `${rowOf(d)}: ${'isTexture' in thing ? 'a picture' : 'its instances'}`, gone: false };
        seen.set(thing, entry);
        (thing as THREE.Texture).addEventListener('dispose', () => { entry.gone = true; });
      }
    }
  };
  return { look, kept: () => [...seen.values()].filter(e => !e.gone).map(e => e.row) };
}

test('one of everything: each thing is in the list, each kind is one program, and all are set up as the list says', async () => {
  const office = await openWholeOffice({ ...LOOKS['noon light'], decor: DECOR });
  assertKinds(office, 'just opened');
  assert.deepEqual([...new Set(office.drawn().map(d => TABLE[rowOf(d)].kind))].sort(), KINDS, 'every kind is in the picture, and no other');
  assert.equal(office.gl.info.programs!.length, KINDS.length + SHADOW_PROGRAMS, 'nothing was compiled that is not in use');
  // The same office all the while: what is set by the light and the theme has to follow them.
  for (const [when, look] of [...Object.entries(LOOKS), ['noon light', LOOKS['noon light']]] as Array<[When, OfficeLook]>) {
    await office.show({ ...look, decor: DECOR });
    assertKinds(office, when);
    assert.deepEqual(rowsOf(office), listed(when), when);
  }
  await office.unmount();
});

test('an office opened in the dark at night is set up like one that got there', async () => {
  const office = await openWholeOffice({ ...LOOKS['night dark'], decor: DECOR });
  assertKinds(office, 'opened at night');
  assert.deepEqual(rowsOf(office), listed('night dark'));
  await office.unmount();
});

test('every floor is as smooth by day as it is, and in the dark theme as rough as it takes for black clothes to part from it', async () => {
  const office = await openWholeOffice({ full: false });
  const roughness = () => office.drawn().filter(d => rowOf(d).startsWith('scene/Room.tsx Floor ')).map(d => d.material.roughness);
  const floors: Array<FloorDecor | null> = [null, ...Object.values(DECOR_REGISTRY).filter((e): e is FloorDecor => e.slot === 'floor')];
  for (const floor of floors) for (const dark of [false, true, false]) {
    await office.show({ full: false, dark, decor: floor ? { floor: floor.key } : {} });
    assert.deepEqual(roughness(), [floorRoughness(floor, dark ? 'dark' : 'light')], `${floor?.key ?? 'as built'}, ${dark ? 'dark' : 'light'}`);
  }
  await office.unmount();
});

test('nothing else comes in with another decor, level or time of day, and what is replaced or closed is let go', async () => {
  const keys = (slot: string) => Object.values(DECOR_REGISTRY).filter(e => e.slot === slot).map(e => e.key);
  const all = { floor: keys('floor'), wall: keys('wall'), light: keys('light'), window: keys('window') };
  const turns = Math.max(...Object.values(all).map(k => k.length));
  const office = await openWholeOffice({ decor: DECOR });
  const { look, kept } = watch();
  look(office, 'just opened');
  for (let i = 0; i < turns; i++) {
    const decor = Object.fromEntries(Object.entries(all).map(([slot, k]) => [slot, k[i % k.length]]));
    const what = JSON.stringify(decor);
    await office.show({ decor, minutes: i % 2 ? NIGHT : NOON, dark: i % 3 === 0 });
    assertKinds(office, what);
    look(office, what);
  }
  for (const level of [0, 3, 5] as const) {
    await office.show({ level, full: false });
    assertKinds(office, `level ${level} as built`);
    look(office, `level ${level} as built`);
  }
  await office.unmount();
  assert.deepEqual(kept(), []);
  assert.deepEqual(office.left(), []);
  assert.equal(office.gl.info.memory.geometries, 0);
  assert.equal(office.gl.info.programs!.length, SHADOW_PROGRAMS);
});

test('left open all day, down to the simplest picture and up again, it holds the programs it draws with and no others', async () => {
  const noon = { ...LOOKS['noon light'], decor: DECOR };
  const night = { ...LOOKS['night light'], decor: DECOR };
  const simplest = { ...noon, quality: { level: 3, shadowMapSize: 512 } };
  const office = await openWholeOffice(noon);
  const held = office.gl.info.programs!.length;
  assert.equal(held, KINDS.length + SHADOW_PROGRAMS);
  // Things put away just now are not in the scene, and they have programs too: the bare office comes in between.
  const day: Array<[string, OfficeLook]> = [
    ['night', night], ['noon again', noon], ['simplest', simplest], ['simplest at night', { ...night, quality: simplest.quality }], ['best again', noon],
    ['bare', { ...noon, full: false }], ['bare at night', { ...night, full: false }], ['bare again', { ...noon, full: false }],
    // What is new at night and what is there since noon are of the same kinds.
    ['filled at night', night], ['everything back', noon],
    ['dark', { ...noon, dark: true }], ['dark at night', { ...night, dark: true }], ['light again', noon],
  ];
  for (let round = 1; round <= 20; round++) {
    for (const [what, look] of round === 1 ? day : day.slice(0, 5)) {
      await office.show(look);
      assert.deepEqual(office.idle(), [], `${what}, round ${round}: held and not used`);
      // It snows outside the window, but not in the simplest picture.
      if (look.full !== false) assert.equal(office.gl.info.programs!.length, look.quality ? held - 1 : held, `${what}, round ${round}`);
      assertKinds(office, `${what}, round ${round}`);
    }
  }
  assert.deepEqual(rowsOf(office), listed('noon light'), 'all of it looks as before');
  await office.unmount();
  assert.deepEqual(office.left(), []);
  assert.equal(whiteUsers(), 0, 'the white point went with its last material');
  assert.equal(office.gl.info.programs!.length, SHADOW_PROGRAMS);
});

test('every step of the quality has its shadows, down and up again: the map is as big as it is read', async () => {
  const noon = { ...LOOKS['noon light'], decor: DECOR };
  const office = await openWholeOffice(noon);
  const best = initialQuality({ devicePixelRatio: 1 });
  const steps: Quality[] = [best];
  while (!isSimplest(steps[0])) steps.unshift(nextQuality(steps[0], Infinity, 1));
  for (const quality of [...steps].reverse().concat(steps)) {
    await office.show({ ...noon, quality });
    const suns: THREE.DirectionalLight[] = [];
    office.scene.traverse(o => { if ((o as THREE.DirectionalLight).isDirectionalLight && o.castShadow) suns.push(o as THREE.DirectionalLight); });
    assert.equal(suns.length, 1, `step ${quality.level}: the sun casts`);
    const { map, mapSize } = suns[0].shadow;
    assert.deepEqual([map!.width, map!.height, mapSize.x, mapSize.y], new Array(4).fill(quality.shadowMapSize), `step ${quality.level}`);
    assert.ok(quality.shadowMapSize > 0);
  }
  await office.unmount();
});

test('programs are let go of when there is another number of lights or shadows, and at no other time', async () => {
  const noon = { ...LOOKS['noon light'], decor: DECOR };
  const office = await openWholeOffice(noon);
  const casts = () => {
    let n = 0;
    office.scene.traverse(o => { if ((o as THREE.DirectionalLight).isDirectionalLight && o.castShadow) n++; });
    return n;
  };
  /** What is drawn before and after `look` and had to be compiled again for it, by its row. */
  const again = async (look: OfficeLook) => {
    const before = new Map(office.drawn().map(d => [d.material as THREE.Material, rowOf(d)]));
    const gone = new Set<THREE.Material>();
    const note = (e: { target: THREE.Material }) => { gone.add(e.target); };
    for (const m of before.keys()) m.addEventListener('dispose', note);
    await office.show(look);
    for (const m of before.keys()) m.removeEventListener('dispose', note);
    const stayed = new Set(office.drawn().map(d => d.material as THREE.Material).filter(m => before.has(m)));
    assert.ok(stayed.size > 20, `most of it stays: ${stayed.size}`);
    return { all: stayed.size, gone: [...stayed].filter(m => gone.has(m)).map(m => before.get(m)!) };
  };
  assert.equal(casts(), 1);
  // An hour later, the lamps up for a dark theme, people come and go, another model: as many lights and shadows as before.
  for (const [what, look] of [
    ['an hour later', { ...noon, minutes: NOON + 60 }], ['dark', { ...noon, dark: true }], ['light again', noon],
    ['fifteen people', { ...noon, there: 15 }], ['twenty again', noon], ['other people', { ...noon, others: 3 }],
  ] as Array<[string, OfficeLook]>) {
    assert.deepEqual((await again(look)).gone, [], what);
    assert.equal(casts(), 1, what);
  }
  for (const [what, look] of [['no shadows', { ...noon, quality: { level: 3, shadowMapSize: 0 } }], ['shadows again', noon]] as Array<[string, OfficeLook]>) {
    const { all, gone } = await again(look);
    assert.equal(gone.length, all, `${what}: everything that stays`);
  }
  await office.unmount();
});

test('whoever leaves or becomes somebody else, by whatever light, takes their geometry and materials along', async () => {
  const office = await openWholeOffice({ decor: DECOR, there: 0 });
  const { gl } = office;
  const nobody = gl.info.memory.geometries;
  const first = new Map<string, number>();
  const states: Array<[string, OfficeLook]> = [
    ['noon', {}], ['somebody else', { others: 5 }], ['dark', { dark: true }], ['night', { minutes: NIGHT, others: 3 }], ['simplest', { quality: { level: 3, shadowMapSize: 512 } }], ['five', { there: 5 }],
  ];
  for (let round = 1; round <= 3; round++) {
    for (const [what, look] of states) {
      await office.show({ decor: DECOR, ...look });
      assert.equal(office.drawn().filter(d => d.name === 'ao-person').length, look.there ?? 20, what);
      const people = office.putAway().filter(by => /Person|palette|dress|onePerson/.test(by));
      assert.deepEqual(people, [], `${what}, round ${round}: of somebody who is not there any more`);
      const now = gl.info.memory.geometries;
      assert.equal(now, first.get(what) ?? now, `${what}, round ${round}: geometries`);
      first.set(what, now);
    }
    await office.show({ decor: DECOR, there: 0 });
    assert.equal(gl.info.memory.geometries, nobody, `everybody gone, round ${round}`);
    assert.deepEqual(office.idle(), [], `everybody gone, round ${round}`);
  }
  await office.unmount();
  assert.deepEqual(office.left(), []);
  assert.equal(gl.info.memory.geometries, 0);
});
