// Block U3: the room's decor. Registry and choice (logic/decor.ts), the sky (logic/lighting.ts), the painters on a
// recording canvas (scene/decorPaint.ts) and the geometry with its budget (scene/decorParts.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { BOTTOM_COLORS, TOP_COLORS, isAssetKey } from '../../src/office3d/logic/appearance.ts';
import { contrastRatio, hexToRgb, luminance, type Rgb } from '../../src/office3d/logic/contrast.ts';
import {
  DARK_FLOOR_MAX, DARK_FLOOR_ROUGHNESS, DECOR_REGISTRY, DECOR_SLOTS, DEFAULT_DECOR, decorLight, decorOverride, fixtureGlow, floorGround, floorRoughness, floorShades, lookupDecor, officeDecorOf,
  wallFaces, wallTint,
  type FloorDecor, type LightDecor, type WallDecor, type WindowScene,
} from '../../src/office3d/logic/decor.ts';
import { textureBytes } from '../../src/office3d/logic/frameStats.ts';
import { SKY_STEP, lightAt, skyAt } from '../../src/office3d/logic/lighting.ts';
import { createOfficePlanner, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { NO_SEAT_HINTS } from '../../src/office3d/logic/officeWorld.ts';
import { dressRoomShared } from '../../src/office3d/logic/roomDressing.ts';
import { PANE_PX, WALL_PX, FLOOR_PX, paintFloor, paintView, paintWall, type Paint } from '../../src/office3d/scene/decorPaint.ts';
import { FALL_PER_PANE, PANE, WALL_OFF, fallBatch, fixtureGeometry, sharePanorama, wallGeometry } from '../../src/office3d/scene/decorParts.ts';
import { C, WALL_H, WALL_T, glassParts, mergeParts } from '../../src/office3d/scene/instancing.ts';
import { roomPalette } from '../../src/office3d/scene/palette.ts';

const entries = Object.values(DECOR_REGISTRY);
const floors = entries.filter((e): e is FloorDecor => e.slot === 'floor');
const walls = entries.filter((e): e is WallDecor => e.slot === 'wall');
const lights = entries.filter((e): e is LightDecor => e.slot === 'light');

function planAt(level: number) {
  return createOfficePlanner(() => 'desks')({ level: level as OfficeLevel }, [], NO_SEAT_HINTS).plan;
}

function facesAt(level: number) {
  const plan = planAt(level);
  const dressing = dressRoomShared(plan);
  return { plan, faces: wallFaces(plan, dressing.footprint, dressing.items, WALL_T) };
}

/** A 2D context that writes down what is drawn and in which colour. */
function recorder(): { paint: Paint; log: string[]; colors: Set<string> } {
  const log: string[] = [];
  const colors = new Set<string>();
  const state: Record<string, unknown> = {};
  const paint = new Proxy(state, {
    get: (_, name: string) => {
      if (name in state) return state[name];
      return (...args: unknown[]) => {
        for (const a of args) if (typeof a === 'number') assert.ok(Number.isFinite(a), `${name}(${args.join(',')})`);
        log.push(`${name}(${args.join(',')})`);
        if (/Gradient$/.test(name)) return { addColorStop: (at: number, color: string) => { log.push(`stop(${at},${color})`); colors.add(color); } };
        return undefined;
      };
    },
    set: (_, name: string, value: unknown) => {
      state[name] = value;
      if (name === 'fillStyle' || name === 'strokeStyle') {
        if (typeof value === 'string') colors.add(value);
        log.push(`${name}=${typeof value === 'string' ? value : 'gradient'}`);
      }
      if (name === 'globalAlpha') log.push(`alpha=${value}`);
      return true;
    },
  }) as unknown as Paint;
  return { paint, log, colors };
}

/** The colour a surface shows: picture colour times the material's tint, multiplied in linear light like three does. */
function shown(hex: string, tint: string): Rgb {
  const lin = (c: number) => (c / 255 <= 0.04045 ? c / 255 / 12.92 : Math.pow((c / 255 + 0.055) / 1.055, 2.4));
  const srgb = (l: number) => Math.round((l <= 0.0031308 ? l * 12.92 : 1.055 * Math.pow(l, 1 / 2.4) - 0.055) * 255);
  const [a, b] = [hexToRgb(hex), hexToRgb(tint)];
  return [0, 1, 2].map(i => srgb(lin(a[i]) * lin(b[i]))) as Rgb;
}

const triangles = (g: THREE.BufferGeometry | null | undefined) => (g ? (g.index ? g.index.count : g.getAttribute('position').count) / 3 : 0);

test('D1: 9 floors, 12 walls, 8 lights and 9 views, and every decor item of the kernel catalog has its picture', () => {
  assert.deepEqual(DECOR_SLOTS.map(s => entries.filter(e => e.slot === s).length), [9, 12, 8, 9]);
  for (const [key, e] of Object.entries(DECOR_REGISTRY)) {
    assert.equal(e.key, key);
    assert.ok(isAssetKey(key), key);
    assert.ok(key.startsWith(`decor.${e.slot}-`), key);
    for (const tone of 'tones' in e ? e.tones : []) assert.match(tone, /^#[0-9a-f]{6}$/, key);
  }
  assert.equal(new Set(entries.map(e => e.label)).size, entries.length, 'labels are unique');
  assert.equal(new Set(entries.map(e => ('scene' in e ? e.scene : e.key))).size, entries.length, 'every view is another scene');
  const catalog = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as {
    items: Array<{ category: string; decorSlot?: 'floor' | 'wall' | 'light' | 'window'; assetKey: string; name: string }>;
  };
  const sold = catalog.items.filter(i => i.category === 'decor');
  assert.ok(sold.length >= 10);
  for (const item of sold) {
    const entry = lookupDecor(item.assetKey, item.decorSlot!);
    assert.ok(entry, `${item.name} (${item.assetKey}) has no picture`);
    assert.equal(entry.label, item.name, 'one thing has one name');
  }
});

test('D2: no choice, an unknown key or a key of another place leaves the room as built, without an error', () => {
  for (const none of [null, undefined, {}, { floor: null }, { floor: 'decor.floor-lava.red' }, { floor: 'decor.wall-brick.red' }, { wall: 42, window: 'toString' }]) {
    assert.equal(officeDecorOf(none), DEFAULT_DECOR);
  }
  const some = officeDecorOf({ floor: 'decor.floor-tile.white', wall: 'decor.floor-tile.white', light: '__proto__' });
  assert.equal(some.floor?.pattern, 'tiles');
  assert.deepEqual([some.wall, some.light, some.window], [null, null, null]);
  for (const junk of [undefined, {}, { __AO_OFFICE3D_DECOR__: 'x' }, { __AO_OFFICE3D_DECOR__: [1] }, { __AO_OFFICE3D_DECOR__: null }]) assert.equal(decorOverride(junk), null);
  assert.deepEqual(decorOverride({ __AO_OFFICE3D_DECOR__: { floor: 'a' } }), { floor: 'a' });
});

test('D3: in the dark theme every floor lets clothes and trim show and keeps its pattern, and every wall stays calm and apart from its trim', () => {
  const dark = roomPalette('dark');
  for (const f of floors) {
    assert.deepEqual(floorShades(f, 'light').tones, f.tones, f.key);
    const shades = floorShades(f, 'dark');
    const ground = floorGround(f, shades).map(t => luminance(hexToRgb(t)));
    const mean = ground.reduce((a, b) => a + b, 0) / ground.length;
    const against = (l: number) => (l + 0.05) / (mean + 0.05);
    for (const [name, , hex] of TOP_COLORS) assert.ok(against(luminance(hexToRgb(hex))) >= 1.8, `${f.key}: top ${name} ${against(luminance(hexToRgb(hex))).toFixed(2)}:1`);
    for (const furniture of [C.wood, C.chairSeat, C.fabric]) assert.ok(against(luminance(hexToRgb(furniture))) >= 1.8, f.key);
    assert.ok(against(luminance(shown(C.skirting, dark.trimTint))) >= 3, `${f.key}: the skirting parts floor and wall`);
    const all = [...shades.tones, shades.line, shades.shine, shades.accent].map(t => luminance(hexToRgb(t)));
    assert.ok(Math.max(...all) <= DARK_FLOOR_MAX + 0.002, `${f.key}: nothing on it glares (${Math.max(...all).toFixed(4)})`);
    const tones = shades.tones.map(t => luminance(hexToRgb(t)));
    assert.ok((Math.max(...tones) + 0.05) / (Math.min(...tones) + 0.05) >= 1.1, `${f.key}: the pattern still shows`);
  }
  for (const w of walls) {
    assert.equal(wallTint(w, 'light'), '#ffffff', w.key);
    const wall = shown(w.tones[0], wallTint(w, 'dark'));
    assert.ok(luminance(wall) <= 0.15, `${w.key}: ${luminance(wall).toFixed(3)}`);
    assert.ok(contrastRatio(shown(C.wallCap, dark.trimTint), wall) >= 1.8, `${w.key} against its white cap`);
    assert.ok(contrastRatio(shown(C.frame, dark.trimTint), wall) >= 1.8, `${w.key} against door and window frames`);
  }
});

test('D4: in the light theme every floor stays light and keeps dark trousers readable', () => {
  for (const f of floors) {
    const main = hexToRgb(f.tones[0]);
    assert.ok(luminance(main) >= 0.3, `${f.key} is a light floor`);
    for (const [name, , hex] of BOTTOM_COLORS.filter(([v]) => ['navy', 'black', 'brown', 'burgundy'].includes(v))) {
      assert.ok(contrastRatio(hexToRgb(hex), main) >= 1.8, `${f.key}: ${name}`);
    }
  }
});

test('D5: every floor and wall is painted in its own way, the same every time, with its own colours', () => {
  const seen = new Map<string, string>();
  const run = (key: string, draw: (p: Paint) => void) => {
    const [a, b] = [recorder(), recorder()];
    draw(a.paint);
    draw(b.paint);
    assert.deepEqual(a.log, b.log, `${key}: painted the same twice`);
    assert.ok(a.log.length > 40, `${key}: ${a.log.length} strokes`);
    assert.ok(!a.log.some(l => /^(fillText|strokeText|drawImage)/.test(l)), `${key}: no words, no pictures from elsewhere`);
    const text = a.log.join('\n');
    assert.equal(seen.get(text), undefined, `${key} looks like ${seen.get(text)}`);
    seen.set(text, key);
    return a.colors;
  };
  for (const f of floors) {
    const colors = run(f.key, p => paintFloor(p, FLOOR_PX, f, floorShades(f, 'light')));
    for (const tone of f.tones) assert.ok(colors.has(tone), `${f.key}: ${tone} is used`);
  }
  for (const w of walls) {
    const colors = run(w.key, p => paintWall(p, WALL_PX.width, WALL_PX.height, w));
    assert.ok(colors.has(w.tones[0]), w.key);
    // Bats, ghosts and pumpkins: told by their shapes, each in its own colour.
    if (w.pattern === 'halloween') for (const tone of w.tones) assert.ok(colors.has(tone), `${w.key}: ${tone} is used`);
  }
  for (const scene of ['sky', 'city', 'sea', 'forest', 'rain', 'snow', 'stars', 'fireworks', 'full-moon', 'blossom'] satisfies WindowScene[]) {
    // The starry view, the fireworks and the full moon are a night whatever the hour; rain and snow get dark; the clear views have an evening too.
    for (const minutes of scene === 'stars' || scene === 'fireworks' || scene === 'full-moon' ? [720] : scene === 'rain' || scene === 'snow' ? [720, 1290] : [720, 1080, 1290]) run(`${scene}@${minutes}`, p => paintView(p, 4 * PANE_PX.width, PANE_PX.height, 4, scene, skyAt(minutes)));
  }
});

test('D6: the sky goes from blue by day over a warm evening to a night with stars, in steps', () => {
  const lum = (m: number) => luminance(hexToRgb(skyAt(m).top));
  assert.equal(skyAt(720).stars, 0);
  assert.equal(skyAt(0).stars, 1);
  assert.ok(skyAt(1260).stars > 0.85);
  assert.ok(lum(720) > 0.5 && lum(0) < 0.05, `${lum(720)} ${lum(0)}`);
  const [r, , b] = hexToRgb(skyAt(1080).bottom);
  assert.ok(r > b + 60, 'the evening horizon is warm');
  assert.deepEqual(skyAt(725), skyAt(720 + SKY_STEP - 1), 'one picture for ten minutes');
  assert.notDeepEqual(skyAt(1100), skyAt(1100 + SKY_STEP));
  for (let m = 0; m < 1440; m += SKY_STEP) {
    const s = skyAt(m);
    assert.match(s.top + s.bottom, /^#[0-9a-f]{6}#[0-9a-f]{6}$/, String(m));
    assert.ok(s.stars >= 0 && s.stars <= 1, String(m));
    // No jump from one picture to the next.
    const next = skyAt(m + SKY_STEP);
    for (const side of ['top', 'bottom'] as const) hexToRgb(s[side]).forEach((c, i) => assert.ok(Math.abs(c - hexToRgb(next[side])[i]) <= 24, `${m} ${side}`));
  }
  assert.deepEqual(skyAt(-10), skyAt(1430));
});

test('D7: light decor colours the room and keeps lamps on by day only in automatic mode; off stays off', () => {
  const noon = lightAt(720, 'auto', 'light');
  assert.equal(decorLight(noon, 'auto', null), noon);
  for (const d of lights) {
    const lit = decorLight(noon, 'auto', d);
    assert.equal(lit.lamps, d.floor, d.key);
    assert.deepEqual([lit.sun, lit.windows, lit.phase, lit.fill.intensity], [noon.sun, noon.windows, noon.phase, noon.fill.intensity]);
    const off = decorLight(lightAt(720, 'off', 'light'), 'off', d);
    assert.deepEqual(off, lightAt(720, 'off', 'light'), `${d.key}: the user switched the lamps off`);
    assert.equal(decorLight(lightAt(0, 'on', 'dark'), 'on', d).lamps, 1);
  }
  const tone = (key: string) => hexToRgb(decorLight(noon, 'auto', lookupDecor(key, 'light')).fill.sky);
  const [wr, , wb] = tone('decor.light-ambient.warm');
  const [cr, , cb] = tone('decor.light-ambient.cool');
  assert.ok(wr - wb > 30 && cb - cr > 5, `warm ${wr}/${wb}, cool ${cr}/${cb}`);
  assert.ok(fixtureGlow(0, 'dark') < fixtureGlow(0, 'light') && fixtureGlow(1, 'dark') > 1);
});

test('D8: a wall picture covers exactly the full-height walls of every office level: one mesh, two triangles per wall', () => {
  for (let level = 0; level <= 6; level++) {
    const { plan, faces } = facesAt(level);
    assert.equal(faces.length, level === 5 ? 3 : 2, `L${level}`);
    const g = wallGeometry(faces, WALL_H);
    assert.equal(triangles(g), faces.length * 2);
    g.computeBoundingBox();
    const box = g.boundingBox!;
    assert.ok(Math.abs(box.min.x - (-plan.halfW)) < WALL_T && Math.abs(box.min.z + plan.halfD) < 1e-6 && Math.abs(box.max.z - plan.halfD) < 1e-6);
    assert.equal(box.min.y, 0);
    assert.ok(Math.abs(box.max.y - WALL_H) < 1e-6);
    // In front of the wall, behind the skirting, the frames, the door and the board (0.006 off the wall).
    assert.ok(WALL_OFF > 0.001 && WALL_OFF < 0.006);
    const pos = g.getAttribute('position');
    const nor = g.getAttribute('normal');
    const at = (i: number) => new THREE.Vector3().fromBufferAttribute(pos, i);
    for (let t = 0; t < g.index!.count; t += 3) {
      const [a, b, c] = [0, 1, 2].map(k => at(g.index!.getX(t + k)));
      const facing = b.clone().sub(a).cross(c.clone().sub(a)).normalize();
      assert.ok(facing.distanceTo(new THREE.Vector3().fromBufferAttribute(nor, g.index!.getX(t))) < 1e-6, 'faces the room');
    }
    g.dispose();
  }
});

test('D9: every kind of lamps has at most 900 triangles in the whole room on every level and hangs on the walls, never lower than people walk', () => {
  for (const d of lights) {
    for (let level = 0; level <= 6; level++) {
      const { plan, faces } = facesAt(level);
      const parts = fixtureGeometry(d, faces, plan.windows, WALL_H);
      if (d.fixture === 'none') {
        assert.equal(parts, null, d.key);
        continue;
      }
      assert.ok(parts, d.key);
      const all = [parts.solid, parts.glow, parts.halo].filter(g => g !== null);
      const n = all.reduce((sum, g) => sum + triangles(g), 0);
      assert.ok(n > 40 && n <= 900, `${d.key} L${level}: ${n} triangles`);
      for (const g of all) {
        g.computeBoundingBox();
        const b = g.boundingBox!;
        assert.ok(b.min.x >= -plan.halfW - 0.2 && b.min.z >= -plan.halfD - 0.3 && b.max.y <= WALL_H + 0.6, `${d.key} L${level}`);
        if (d.fixture === 'lanterns' && g !== parts.halo) assert.ok(b.min.y >= WALL_H - 0.1, 'lanterns hang above the wall, clear of the windows');
        g.dispose();
      }
    }
  }
});

test('D10: the windows share one wide picture, and rain and snow are points inside the panes, without triangles', () => {
  const plan = planAt(0);
  const n = plan.windows.length;
  const [glass] = mergeParts(glassParts(plan));
  sharePanorama(glass.geometry, n);
  const uv = glass.geometry.getAttribute('uv');
  const spans = Array.from({ length: n }, (_, w) => [0, 1, 2, 3].map(k => uv.getX(w * 4 + k)));
  spans.forEach((us, w) => assert.deepEqual([Math.min(...us), Math.max(...us)].map(u => Math.round(u * n * 1000) / 1000), [w, w + 1]));
  for (const kind of ['rain', 'snow'] as const) {
    const batch = fallBatch(kind, plan.windows, -1);
    const g = batch.object.geometry;
    const pos = g.getAttribute('position');
    assert.equal(pos.count, n * FALL_PER_PANE[kind]);
    assert.equal(g.index, null);
    for (let i = 0; i < pos.count; i++) {
      assert.ok(plan.windows.some(x => Math.abs(pos.getX(i) - x) <= PANE.width / 2 + 1e-6), 'in a window');
      assert.ok(Math.abs(pos.getY(i) - PANE.y) <= PANE.height / 2 + 1e-6);
      assert.ok(g.getAttribute('aFall').getX(i) > 0, 'falls down');
    }
    // One clock for all points: a step moves only uniforms, no step (reduced motion) moves nothing.
    const material = batch.object.material as THREE.ShaderMaterial;
    const before = pos.array.slice();
    batch.step(0, 800);
    assert.equal(material.uniforms.uTime.value, 0);
    batch.step(0.05, 800);
    assert.equal(material.uniforms.uTime.value, 0.05);
    assert.deepEqual(pos.array, before);
    let freed = 0;
    g.addEventListener('dispose', () => freed++);
    material.addEventListener('dispose', () => freed++);
    batch.dispose();
    assert.equal(freed, 2);
  }
});

test('D11: the room as built mounts no decor, reads the choice in one place, and nothing falls without motion or on the lowest quality step', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/' + file, import.meta.url), 'utf8');
  const layer = read('scene/DecorLayer.tsx');
  assert.match(layer, /\{decor\.wall && <WallPicture/);
  assert.match(layer, /const falling = particles \? decor\.window\?\.falling : null;/);
  assert.match(layer, /fall\.step\(runtime\.animate && !runtime\.reducedMotion \? Math\.min\(dt, 0\.1\) : 0,/);
  assert.doesNotMatch(layer.slice(layer.indexOf('function Falling')), /invalidate/, 'falling never asks for frames by itself');
  assert.match(read('scene/OfficeCanvas.tsx'), /particles=\{props\.quality\.shadowMapSize > 0\}/);
  const view = read('Office3DView.tsx');
  assert.equal(view.match(/officeDecorOf\(/g)?.length, 1);
  assert.doesNotMatch(view, /inventory[^\n]*officeDecorOf|officeDecorOf[^\n]*inventory/, 'owning decor does not put it up');
});

test('D12: the pictures of the decor stay small: together at most 5 MB of video memory in the largest office', () => {
  const windows = Math.max(...[0, 1, 2, 3, 4, 5, 6].map(level => planAt(level).windows.length));
  const bytes = textureBytes(FLOOR_PX, FLOOR_PX, true) + textureBytes(WALL_PX.width, WALL_PX.height, true) + textureBytes(windows * PANE_PX.width, PANE_PX.height, false);
  assert.ok(bytes <= 5 * 1024 * 1024, `${bytes} bytes`);
});

test('D13: in the dark theme the sakura wall stays rose, the cream wall warm without turning olive, and the others keep their own hue', () => {
  const dark = (key: string) => shown(lookupDecor(key, 'wall')!.tones[0], wallTint(lookupDecor(key, 'wall')!, 'dark'));
  const [r, g, b] = dark('decor.wall-paint.sakura');
  assert.ok(r > g + 25 && b > g + 25, `rose is red and blue over green: ${[r, g, b]}`);
  const [cr, cg, cb] = dark('decor.wall-paint.cream');
  assert.ok(cr > cg && cg > cb && cr - cg > 0.8 * (cg - cb), `a warm grey brown: ${[cr, cg, cb]}`);
  for (const w of walls.filter(x => !x.night)) assert.match(wallTint(w, 'dark'), /^#(..)\1\1$/, w.key);
});

test('SW-E-rim: in the dark theme no floor shines, by day each is as smooth as it is, and the pale ones are still known by their pattern', () => {
  const raised: string[] = [];
  for (const f of [null, ...floors]) {
    const own = f?.roughness ?? 0.85, dark = floorRoughness(f, 'dark');
    assert.equal(floorRoughness(f, 'light'), own, f?.key);
    // Less than this, and black clothes had 2.0 to 2.9 on it in a browser, however dark it is painted (scripts/verify-office3d-outline.py).
    assert.ok(dark >= 0.6, `${f?.key}: ${dark}`);
    assert.ok(dark >= own, `${f?.key} shines more than by day`);
    if (dark !== own) raised.push(f?.pattern ?? 'as built');
  }
  assert.ok(DARK_FLOOR_ROUGHNESS <= 0.65, 'rougher than the outline takes: tiles look like cloth');
  assert.deepEqual(raised.sort(), ['checker', 'terrazzo', 'tiles']);
  const l = (hex: string) => luminance(hexToRgb(hex)) + 0.05;
  const [white, black] = floorShades(lookupDecor('decor.floor-checker.mono', 'floor')!, 'dark').tones.map(l);
  assert.ok(white / black >= 1.6, `the squares of a checkered floor: ${(white / black).toFixed(2)}`);
  const [ground, ...chips] = floorShades(lookupDecor('decor.floor-terrazzo.cream', 'floor')!, 'dark').tones.map(l);
  for (const chip of chips) assert.ok(chip / ground >= 1.25, `a chip in the terrazzo: ${(chip / ground).toFixed(2)}`);
});

test('D14: in the dark theme white tiles show their grid and the grass its blades, wider apart than by day', () => {
  const l = (hex: string) => luminance(hexToRgb(hex)) + 0.05;
  const spread = (key: string, theme: 'light' | 'dark') => {
    const s = floorShades(lookupDecor(key, 'floor')!, theme);
    const all = [...s.tones, s.line].map(l);
    return Math.max(...all) / Math.min(...all);
  };
  for (const key of ['decor.floor-tile.white', 'decor.floor-carpet.grass']) assert.ok(spread(key, 'dark') >= 1.4, `${key}: ${spread(key, 'dark').toFixed(2)}`);
  const tiles = floorShades(lookupDecor('decor.floor-tile.white', 'floor')!, 'dark');
  for (const t of tiles.tones) assert.ok(l(tiles.line) >= l(t), 'the grid is the lightest part');
  assert.ok(tiles.seam > floorShades(lookupDecor('decor.floor-tile.white', 'floor')!, 'light').seam);
});
