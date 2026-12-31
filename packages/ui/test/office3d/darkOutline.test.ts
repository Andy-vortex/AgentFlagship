// Block SW-E-rim: black clothes and shoes keep an outline on a dark floor (scene/rimLight.ts DARK_CLOTH). Whoever cannot tell
// colours apart knows people by it. Worked out on the real models with fixtures/outline.ts, by the shader's own line.
// These tests tell when the edge of light, the clothes, the shoes or the colours of a floor get worse: they are quick and need no browser. They
// are no proof that an outline has 3 on the screen: no gloss, no lamps, no shadows, and more than a browser says (FLATTERS is a middling
// allowance, some parts would need up to 1.55). The proof is scripts/verify-office3d-outline.py: a browser, the real floor, the real lights;
// CI measures the cells with the least to spare, and `--all` makes the whole table.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { DECOR_REGISTRY, floorGround, floorShades, type FloorDecor } from '../../src/office3d/logic/decor.ts';
import type { LightingTheme } from '../../src/office3d/logic/lighting.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { REGION, roomPalette } from '../../src/office3d/scene/palette.ts';
import { DARK_CLOTH } from '../../src/office3d/scene/rimLight.ts';
import { FLATTERS, contrast, edgeOf, linear, loadCharacter, look, lookEdges, luminance, outline, outlineOnFloors, shown, usualEdge, type Part, type Rgb } from '../fixtures/outline.ts';

/** What an outline has to have here so that nothing is getting worse; whether it is 3 on the screen, only a browser can tell. */
const ENOUGH = 3 * FLATTERS;
const THEMES = ['light', 'dark'] as const satisfies readonly LightingTheme[];
/** Night, midday with the sun, the last of it. */
const HOURS = [0, 12 * 60, 19.5 * 60];

await Promise.all(CHARACTER_MODELS.map(loadCharacter));
const people = new Map(CHARACTER_MODELS.map(m => [m, look(m)]));

const mean = (hexes: readonly string[]) => [0, 1, 2].map(i => hexes.reduce((sum, h) => sum + linear(h)[i], 0) / hexes.length) as unknown as Rgb;
/** The floor as built and every floor of the shop, each as the mean of its colours: how it shines is not in here (logic/decor.ts DARK_FLOOR_ROUGHNESS). */
const floors = (theme: LightingTheme) => new Map<string, Rgb>([['as built', linear(roomPalette(theme).floor)],
  ...Object.values(DECOR_REGISTRY).filter((d): d is FloorDecor => d.slot === 'floor').map((d): [string, Rgb] => [d.key, mean(floorGround(d, floorShades(d, theme)))])]);

/** Every colour of every garment there is, darkest first: also of its pattern, and the ribs of a hoodie. */
const colours = Object.values(APPEARANCE_REGISTRY).flatMap(e => (e.kind !== 'palette' ? [] : [
  { place: e.place, key: e.key, color: linear(e.color) },
  ...(e.accent ? [{ place: e.place, key: `${e.key}, its second colour`, color: linear(e.accent) }] : []),
  ...(e.cut === 'hoodie' ? [{ place: e.place, key: `${e.key}, its ribs`, color: linear(e.color).map(v => v * 0.72) as unknown as Rgb }] : []),
])).sort((a, b) => luminance(a.color) - luminance(b.color));
const DARKEST = { top: colours.find(c => c.place === 'top')!, bottom: colours.find(c => c.place === 'bottom')! };
const BLACK = { top: DARKEST.top.color, bottom: DARKEST.bottom.color };
const CLOTHES = ['top', 'bottom', 'shoe'] as const satisfies readonly Part[];

/** The darkest shoes there are: on a light floor light ones have no such outline, nor did they ever. */
const shade = (p: ReturnType<typeof look>) => { const own = p.flatMap(s => (s?.part === 'shoe' ? [luminance(s.own)] : [])); return own.reduce((a, c) => a + c, 0) / own.length; };
const darkShoes = new Set(CHARACTER_MODELS.filter(m => shade(people.get(m)!) < 0.1));

test('the darkest clothes there are have an outline on every floor in either theme, at any time of day; so do the darkest shoes, and in the dark every shoe', () => {
  assert.ok(darkShoes.size >= 2, [...darkShoes].join());
  assert.ok(luminance(BLACK.top) < 0.05 && luminance(BLACK.bottom) < 0.05, `${DARKEST.top.key}, ${DARKEST.bottom.key}`);
  const seen = new Set<string>();
  for (const theme of THEMES) for (const [name, floor] of floors(theme)) for (const minutes of HOURS) for (const [model, picture] of people) {
    const found = outline(picture, { theme, minutes, floor, cloth: BLACK });
    for (const part of CLOTHES) {
      if (found[part] === undefined || (theme === 'light' && part === 'shoe' && !darkShoes.has(model))) continue;
      seen.add(`${model} ${part}`);
      assert.ok(found[part] >= ENOUGH, `${model}, ${part}, on ${name}, ${theme}, at ${minutes / 60}: ${found[part].toFixed(2)}`);
    }
  }
  for (const model of CHARACTER_MODELS) for (const part of ['top', 'shoe']) assert.ok(seen.has(`${model} ${part}`), `${model} ${part} was not looked at`);
});

test('dark theme at every 5° horizontal camera angle: darkest clothes and shoes keep an outline >= 3 on every floor and carpet', () => {
  const darkFloors = [...floors('dark').entries()];
  const worstByPart = new Map<Part, { v: number; where: string }>();
  for (let deg = 0; deg < 360; deg += 5) {
    const turn = 0.35 + (deg * Math.PI) / 180;
    for (const model of CHARACTER_MODELS) {
      const picture = deg === 0 ? people.get(model)! : lookEdges(model, turn);
      for (const minutes of HOURS) {
        const perFloor = outlineOnFloors(picture, { theme: 'dark', minutes, floors: darkFloors, cloth: BLACK });
        for (const [name, found] of perFloor) {
          for (const part of CLOTHES) {
            const v = found[part];
            if (v === undefined) continue;
            const prev = worstByPart.get(part);
            if (!prev || v < prev.v) worstByPart.set(part, { v, where: `${model} ${part} deg=${deg} on ${name} at ${minutes / 60}` });
            assert.ok(v >= ENOUGH, `RIM2 deg=${deg} ${model}, ${part}, on ${name}, dark, at ${minutes / 60}: ${v.toFixed(2)} < ${ENOUGH.toFixed(2)}`);
          }
        }
      }
    }
  }
  assert.equal(worstByPart.size, 3);
});

test('black cloth stays black in the interior: brightening the cloth itself fails this guard', () => {
  // 1. Darkest cloth colours in the catalogue must remain genuinely black (linear luminance < 0.05).
  assert.ok(luminance(BLACK.top) < 0.05, `top ${DARKEST.top.key} luminance ${luminance(BLACK.top).toFixed(4)} >= 0.05`);
  assert.ok(luminance(BLACK.bottom) < 0.05, `bottom ${DARKEST.bottom.key} luminance ${luminance(BLACK.bottom).toFixed(4)} >= 0.05`);
  // 2. On flat front-facing interior pixels (edge = 0, rimEdge = 0), the rim must add 0 light so black stays black.
  for (const part of ['top', 'bottom'] as const) {
    assert.equal(edgeOf(REGION[part], 0, luminance(BLACK[part]), 0), 0, `${part} interior rim must be 0`);
    // Interior pixel rendered luminance in dark theme at noon stays dark (< 0.04).
    const interior = shown(BLACK[part], 'dark');
    assert.ok(interior < 0.04, `${part} interior luminance ${interior.toFixed(4)} >= 0.04`);
  }
});

test('without more of it than anything else has, black cloth would have none: the measure tells one from the other', () => {
  const floor = floors('dark').get('as built')!;
  const all = [...people.values()].map(p => outline(p, { theme: 'dark', minutes: 0, floor, cloth: BLACK, edge: usualEdge }));
  for (const part of CLOTHES) assert.ok(all.some(o => o[part]! < ENOUGH), part);
});

test('black cloth gets no more light than its outline takes: it is grey already, and all of it, not only its edge', () => {
  // The mean of the light over all that is seen of a garment, at most 0.96 of it today. That is no praise, only a stop: twice as strong,
  // or falling off so slowly that it is no edge any more, and every outline above is better still.
  for (const [model, picture] of people) for (const part of ['top', 'bottom'] as const) {
    const light = picture.flatMap(s => (s?.part === part ? [edgeOf(REGION[part], s.edge, luminance(BLACK[part]), s.rimEdge)] : []));
    if (light.length < 200) continue;
    const mean = light.reduce((a, v) => a + v, 0) / light.length;
    assert.ok(mean <= 1, `${model}, ${part}: ${mean.toFixed(2)}`);
  }
});

test('no garment and no shoe has less of an outline than before, and light ones look as they did', () => {
  const floor = floors('dark').get('as built')!, minutes = 12 * 60;
  let light = 0;
  for (const { place, key, color } of colours) for (const model of [CHARACTER_MODELS[0], CHARACTER_MODELS[6]]) {
    const at = { theme: 'dark', minutes, floor, cloth: { [place]: color } } as const, part = place as 'top' | 'bottom';
    const [before, now] = [usualEdge, edgeOf].map(edge => outline(people.get(model)!, { ...at, edge })[part]!);
    assert.ok(now >= before, `${key} on ${model}: ${before} before, ${now} now`);
    if (luminance(color) < DARK_CLOTH.above) continue;
    light++;
    for (const edge of [0, 0.2, 0.7, 1]) assert.equal(edgeOf(REGION[part], edge, luminance(color)), edge ** 2, key);
  }
  assert.ok(light > 20, `${light} light ones`);
});

test('in the light theme nobody has an edge of light, as before', () => {
  for (const [, floor] of floors('light')) for (const [, picture] of people) {
    const at = { theme: 'light', minutes: 12 * 60, floor, cloth: BLACK } as const;
    assert.deepEqual(outline(picture, at), outline(picture, { ...at, edge: usualEdge }));
  }
});

test('black things on a head part from the hair as they did, and bare arms, belts and heads have no more light than before', () => {
  // The rim of a black thing against the hair behind it, which has no edge of light; more of it makes the two alike.
  const black = Object.values(APPEARANCE_REGISTRY).flatMap(e => (e.place === 'head' || e.place === 'face') && 'color' in e && luminance(linear(e.color)) < 0.06 ? [e] : []);
  assert.ok(black.length >= 4, black.map(e => e.key).join());
  for (const { key, color } of black) for (const region of [REGION.worn, REGION.held]) for (let edge = 0; edge <= 1; edge += 0.05) {
    const own = luminance(linear(color));
    for (const hair of [0.03, 0.1, 0.3, 0.6]) {
      assert.ok(contrast(own + 0.235 * edgeOf(region, edge, own), hair) >= contrast(own + 0.235 * usualEdge(region, edge, own), hair), `${key}, ${edge}, on hair of ${hair}`);
    }
  }
  for (const own of [0.02, 0.1, 0.5]) for (const edge of [0, 0.3, 1]) {
    assert.equal(edgeOf(REGION.other, edge, own), edge ** 2);
    assert.equal(edgeOf(REGION.head, edge, own), 0);
  }
});

test('dark cloth never has less of it than anything else, whichever way it falls off', () => {
  for (let own = 0; own < 0.5; own += 0.02) for (let edge = 0; edge <= 1; edge += 0.05) assert.ok(edgeOf(REGION.shoe, edge, own) >= edge ** 2 - 1e-12);
  assert.ok(new THREE.Vector2(DARK_CLOTH.below, DARK_CLOTH.above).toArray().every(v => v > 0 && v < 1));
});
