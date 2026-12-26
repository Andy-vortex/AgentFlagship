// Block SW-D-R3: a position is told by the shape of its badge. No two positions of an organization look the same, a
// shape stays while other positions come and go, and every shape is drawn as what it is called.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ORG_BADGES, ORG_BADGE_SHAPE_NUMBERS, ORG_LIMITS, ORG_PRESET_POSITION_IDS, assignBadgeShapes } from '@agent-office/shared/org';
import { addPosition, draftOf, draftShapes, type OrgDraft } from '../src/components/org/orgDraft.ts';
import { contrastRatio, hexToRgb } from '../src/office3d/logic/contrast.ts';
import { BADGE_SHAPES, OWN_SHAPES, badgeLook } from '../src/org/badgeShapes.ts';
import { ORG_BADGE_COLOR } from '../src/org/badges.ts';
import { FIXTURE_ORG_DEMO } from '../src/org/fixture.ts';
import { PICTURES, difference, paintedOfHtml, pictureOf, pixelsOf } from './fixtures/badgePicture.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { BadgeMark } = await vite.ssrLoadModule('/src/components/org/BadgeMark.tsx');

const NUMBERS = Array.from({ length: ORG_BADGE_SHAPE_NUMBERS.count }, (_, i) => i);
const mark = (number: number, color = '#3b82e6'): string => renderToStaticMarkup(React.createElement(BadgeMark, { look: badgeLook(number), color }));
const own = (i: number) => `pos_${i.toString(16).padStart(16, '0')}`;

test('the numbers follow the cases the kernel is held to as well', () => {
  const { cases } = JSON.parse(readFileSync(new URL('../../../crates/kernel/src/org/badge_shape_cases.json', import.meta.url), 'utf8'));
  assert.ok(cases.length >= 7);
  for (const c of cases) assert.deepEqual(Object.fromEntries(assignBadgeShapes(new Map(Object.entries(c.kept)), c.ids)), c.expect, c.name);
});

test('there is a number, and a look of its own, for every position an organization may have', () => {
  assert.equal(ORG_BADGE_SHAPE_NUMBERS.ownFirst, ORG_PRESET_POSITION_IDS.length);
  assert.equal(ORG_BADGE_SHAPE_NUMBERS.count, ORG_BADGE_SHAPE_NUMBERS.ownFirst + ORG_LIMITS.positions.max);
  const ids = Array.from({ length: ORG_LIMITS.positions.max }, (_, i) => own(i));
  const numbers = [...assignBadgeShapes(new Map(), ids).values()];
  assert.equal(new Set(numbers).size, ids.length);
  assert.ok(numbers.every((n) => NUMBERS.includes(n)));
  const looks = NUMBERS.map((n) => { const { shape, inverse } = badgeLook(n); return `${shape}${inverse ? ' inverse' : ''}`; });
  assert.equal(new Set(looks).size, looks.length, looks.join());
  // Every shape is used once before any comes again, and then it is the other way round, not another colour.
  assert.deepEqual(NUMBERS.filter((n) => badgeLook(n).inverse), NUMBERS.slice(ORG_BADGE_SHAPE_NUMBERS.ownFirst + OWN_SHAPES));
  assert.deepEqual(new Set(NUMBERS.map((n) => badgeLook(n).shape)).size, Object.keys(BADGE_SHAPES).length);
});

test('a draft shows what the save will give: the saved ones keep theirs, a new one gets a free one', () => {
  const saved = { positions: [...FIXTURE_ORG_DEMO.positions, { ...FIXTURE_ORG_DEMO.positions[4], id: own(7), badgeShape: 9 }] };
  const draft: OrgDraft = draftOf({ ...FIXTURE_ORG_DEMO, ...saved });
  assert.equal(draftShapes(draft, saved).get(own(7)), 9);
  const more = draftShapes(addPosition(draft, own(8)), saved);
  assert.deepEqual([more.get(own(7)), more.get(own(8))], [9, 5]);
  assert.equal(draftShapes({ ...draft, positions: draft.positions.filter((p) => p.id !== 'pos.gm') }, saved).get(own(7)), 9);
});

/** What every number is, for good: organizations are saved with the numbers. Shape, name, the other way round (white ground). */
const KEPT: readonly (readonly [keyof typeof PICTURES, string, boolean])[] = [
  ['peak', '尖顶', false], ['diamond', '菱形', false], ['bars3', '三道杠', false], ['bars2', '两道杠', false], ['bar', '一道杠', false],
  ['dots', '斜着的两点', false], ['triangle', '三角框', false], ['cross', '叉', false], ['step', '台阶', false],
  ['tee', 'T 形', false], ['pillars', '两道竖杠', false], ['right', '向右的尖角', false], ['corner', '右上折角', false],
  ['pillars3', '三道竖杠', false], ['teeUp', '倒 T 形', false], ['left', '向左的尖角', false], ['ell', 'L 形', false],
  ['aitch', 'H 形', false], ['slash', '斜杠', false], ['half', '左半块', false], ['dots3', '三个点', false],
  ['dots', '斜着的两点', true], ['triangle', '三角框', true], ['cross', '叉', true], ['step', '台阶', true],
  ['tee', 'T 形', true], ['pillars', '两道竖杠', true], ['right', '向右的尖角', true], ['corner', '右上折角', true],
  ['pillars3', '三道竖杠', true], ['teeUp', '倒 T 形', true], ['left', '向左的尖角', true], ['ell', 'L 形', true],
  ['aitch', 'H 形', true], ['slash', '斜杠', true], ['half', '左半块', true], ['dots3', '三个点', true],
];

test('every number keeps its shape, its name and its ground', () => {
  assert.equal(KEPT.length, ORG_BADGE_SHAPE_NUMBERS.count);
  for (const [n, [shape, name, inverse]] of KEPT.entries()) {
    const look = badgeLook(n);
    assert.deepEqual([look.shape, BADGE_SHAPES[look.shape].name, look.inverse], [shape, name, inverse], `number ${n}`);
    const picture = pictureOf(paintedOfHtml(mark(n)));
    assert.equal(inverse ? picture.replace(/[#.]/g, (c) => (c === '#' ? '.' : '#')) : picture, PICTURES[shape], `number ${n}, ${name}`);
  }
});

test('the colours of a mark are its own, the same in the dark: no class or style repaints them', () => {
  for (const n of NUMBERS) {
    // The <svg> around them neither: a filter, a fade or a move of the whole mark would sit there.
    const [, outside] = /^<svg ([^>]*)>/.exec(mark(n))!;
    const said = Object.fromEntries([...outside.matchAll(/([\w-]+)="([^"]*)"/g)].map(([, name, value]) => [name, value.trim()]));
    const { 'data-shape': shape, 'data-inverse': inverse, ...rest } = said;
    assert.deepEqual([shape, inverse === 'true'], [badgeLook(n).shape, badgeLook(n).inverse]);
    assert.deepEqual(rest, { 'aria-hidden': 'true', width: '14', height: '14', viewBox: '-0.7 -0.7 1.4 1.4', class: 'shrink-0', style: 'flex:none' }, `number ${n}`);
  }
  for (const n of NUMBERS) for (const [, attributes] of mark(n).matchAll(/<rect ([^>]*)>/g)) {
    const names = [...attributes.matchAll(/([\w-]+)="/g)].map(([, name]) => name);
    assert.deepEqual(names.filter((name) => !['x', 'y', 'width', 'height', 'rx', 'fill', 'transform'].includes(name)), [], `number ${n}: ${attributes}`);
  }
});

test('every shape is drawn as what it is called', () => {
  const drawn = Object.fromEntries(NUMBERS.filter((n) => !badgeLook(n).inverse).map((n) => [badgeLook(n).shape, pictureOf(paintedOfHtml(mark(n)))]));
  assert.deepEqual(drawn, PICTURES);
});

test('inverse is the same picture with white and colour swapped, with an edge in the colour', () => {
  for (const n of NUMBERS.filter((x) => badgeLook(x).inverse)) {
    const swapped = pictureOf(paintedOfHtml(mark(n))).replace(/[#.]/g, (c) => (c === '#' ? '.' : '#'));
    assert.equal(swapped, PICTURES[badgeLook(n).shape], badgeLook(n).shape);
    const pixels = pixelsOf(paintedOfHtml(mark(n)), 14, 0.7);
    assert.ok(pixels.slice(0, 14).every((white) => white < 0.05), 'the outermost pixels are the edge');
  }
});

test('drawn as small as on the pages, 12 pixels, no two looks are alike, not even a pixel off', () => {
  const pixels = NUMBERS.map((n) => pixelsOf(paintedOfHtml(mark(n)), 12, 0.7));
  let least = { by: Infinity, pair: '' };
  for (const a of NUMBERS) for (const b of NUMBERS.slice(a + 1)) {
    const by = difference(pixels[a], pixels[b], 12);
    if (by < least.by) least = { by, pair: [a, b].map((n) => JSON.stringify(badgeLook(n))).join(' ') };
  }
  assert.ok(least.by >= 11, `${least.by.toFixed(1)} of 144 pixels: ${least.pair}`);
});

test('the shape stands out from its badge by brightness, 3:1, in every colour and both ways round', () => {
  for (const badge of ORG_BADGES) for (const n of [0, ORG_BADGE_SHAPE_NUMBERS.count - 1]) {
    const fills = [...mark(n, ORG_BADGE_COLOR[badge]).matchAll(/fill="(#[0-9a-f]+)"/g)].map(([, c]) => (c.length === 4 ? c.replace(/[^#]/g, '$&$&') : c));
    const [shape, behind] = [fills.at(-1)!, fills[badgeLook(n).inverse ? 1 : 0]];
    const ratio = contrastRatio(hexToRgb(shape), hexToRgb(behind));
    assert.ok(ratio >= 3, `${badge} ${n}: ${shape} on ${behind} is ${ratio.toFixed(2)}`);
  }
});
