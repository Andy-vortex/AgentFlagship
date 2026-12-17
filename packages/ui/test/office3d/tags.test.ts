import assert from 'node:assert/strict';
import test from 'node:test';
import { anyOverlap, layoutTags, type TagInput } from '../../src/office3d/logic/tags.ts';
import { contrastRatio, hexToRgb, worstContrast } from '../../src/office3d/logic/contrast.ts';

const view = { viewWidth: 800, viewHeight: 600 };
const tag = (id: string, x: number, y: number, width = 120, height = 36): TagInput => ({ id, x, y, width, height, visible: true });
const sizes = (tags: TagInput[]) => new Map(tags.map(t => [t.id, { width: t.width, height: t.height }]));

test('tags that do not touch stay right above the head', () => {
  const tags = [tag('a', 200, 300), tag('b', 500, 300)];
  const out = layoutTags(tags, view);
  assert.deepEqual(out.map(p => p.lift), [0, 0]);
  assert.deepEqual(out.map(p => [p.left, p.top]), [[140, 264], [440, 264]]);
});

test('two people standing close get tags that do not cover each other', () => {
  const tags = [tag('a', 400, 300), tag('b', 410, 304), tag('c', 395, 298)];
  const out = layoutTags(tags, view);
  assert.equal(anyOverlap(out, sizes(tags)), false);
  assert.equal(out.find(p => p.id === 'b')?.lift, 0, 'the person lowest on screen keeps the tag at the head');
});

test('many people in a crowd still get separate tags', () => {
  const tags = Array.from({ length: 10 }, (_, i) => tag('p' + i, 380 + (i % 3) * 20, 400 + (i % 4) * 6));
  const out = layoutTags(tags, { ...view, maxSteps: 12 });
  assert.equal(anyOverlap(out, sizes(tags)), false);
});

test('the same input gives the same output, and sub-pixel drift does not move tags', () => {
  const tags = [tag('a', 400, 300), tag('b', 410, 304)];
  const first = layoutTags(tags, view);
  assert.deepEqual(layoutTags(tags, view), first);
  const drift = [tag('a', 400.3, 300.2), tag('b', 409.8, 303.7)];
  assert.deepEqual(layoutTags(drift, view), first);
});

test('a tag keeps its place next to a neighbour instead of hopping', () => {
  const tags = [tag('a', 400, 300), tag('b', 400, 300)];
  const first = layoutTags(tags, view);
  const previous = new Map(first.map(p => [p.id, { lift: p.lift, shift: p.shift }]));
  // b moves a little; the free place at the head is still taken by a, so b stays where it was.
  const next = layoutTags([tag('a', 400, 300), tag('b', 404, 301)], { ...view, previous });
  assert.equal(next.find(p => p.id === 'a')?.lift, first.find(p => p.id === 'a')?.lift);
  // b keeps clear of a by the exact amount: it follows its head by a pixel instead of hopping to another place.
  const before = first.find(p => p.id === 'b')!;
  const after = next.find(p => p.id === 'b')!;
  assert.ok(Math.abs(after.lift - before.lift) <= 2, `lift ${before.lift} -> ${after.lift}`);
  assert.equal(after.shift, before.shift);
  assert.equal(anyOverlap(next, sizes([tag('a', 400, 300), tag('b', 404, 301)])), false);
});

test('a tag that has to make room moves only as far as needed, sideways before upwards', () => {
  // Two heads side by side, 80 px apart: tags 120 px wide touch; one moves sideways by the overlap only.
  const out = layoutTags([tag('a', 400, 300), tag('b', 480, 302)], view);
  assert.equal(anyOverlap(out, sizes([tag('a', 400, 300), tag('b', 480, 302)])), false);
  const moved = out.find(p => p.lift !== 0 || p.shift !== 0);
  assert.ok(moved, 'one of them moves');
  assert.equal(moved.lift, 0, 'no lift when a small sideways move is enough');
  assert.ok(Math.abs(moved.shift) <= 44, `moves by about the overlap, not a whole tag (${moved.shift})`);
});

test('tags stay inside the view and hidden people have hidden tags', () => {
  const out = layoutTags([tag('edge', 5, 300), { ...tag('gone', 100, 100), visible: false }], view);
  assert.ok(out[0].left >= 6);
  assert.equal(out[1].visible, false);
  const top = layoutTags([tag('top', 400, 20)], view)[0];
  assert.ok(top.top >= 0, 'a tag near the top edge drops below instead of leaving the view');
});

test('tag text stays readable over a bright and a dark scene (WCAG AA, 4.5:1)', () => {
  // Light theme: --ao-text-primary on a white tag at 88% opacity; dark theme: light text on --ao-bg-surface at 90%.
  const brightScene = ['#ffffff', '#f3e7d6', '#e9dcc7', '#d97757', '#10a37f', '#4285f4'];
  const darkScene = ['#000000', '#2b2f3a', '#6b5a48'];
  assert.ok(worstContrast('#0f172a', '#ffffff', 0.88, [...brightScene, ...darkScene]) >= 4.5);
  assert.ok(worstContrast('#334155', '#ffffff', 0.88, [...brightScene, ...darkScene]) >= 4.5, 'secondary text too');
  assert.ok(worstContrast('#f1f5f9', '#161a23', 0.9, [...brightScene, ...darkScene]) >= 4.5);
  assert.ok(worstContrast('#cbd5e1', '#161a23', 0.9, [...brightScene, ...darkScene]) >= 4.5, 'dark secondary text too');
  // The "waits for you" line (office3d.css --o3d-wait) in both themes.
  assert.ok(worstContrast('#92400e', '#ffffff', 0.88, [...brightScene, ...darkScene]) >= 4.5, 'light wait line');
  assert.ok(worstContrast('#fbbf24', '#161a23', 0.9, [...brightScene, ...darkScene]) >= 4.5, 'dark wait line');
  assert.ok(Math.abs(contrastRatio(hexToRgb('#000000'), hexToRgb('#ffffff')) - 21) < 1e-9);
});
