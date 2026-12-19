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

// ---- P3a: controls, crowds and the coin band ----

const toolbar = [{ left: 12, top: 12, right: 560, bottom: 48 }, { left: 12, top: 52, right: 330, bottom: 88 }];
const inbox = { left: 12, top: 552, right: 788, bottom: 588 };
const hits = (a: { left: number; top: number; right: number; bottom: number }, b: { left: number; top: number; right: number; bottom: number }) =>
  a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
const boxOf = (p: { left: number; top: number; compact: boolean }, t: TagInput) => ({
  left: p.left, top: p.top, right: p.left + (p.compact ? t.compactWidth! : t.width), bottom: p.top + (p.compact ? t.compactHeight! : t.height),
});
const nameOf = (p: { left: number; top: number; compact: boolean }, t: TagInput) => ({
  left: p.left, top: p.top, right: p.left + (p.compact ? t.compactWidth! : t.width), bottom: p.top + (p.compact ? t.compactHeight! : t.nameHeight!),
});
const full = (id: string, x: number, y: number): TagInput => ({ ...tag(id, x, y, 180, 40), compactWidth: 110, compactHeight: 28, nameHeight: 20 });

test('a tag never covers the toolbar or the strip at the bottom, also when its person stands right under them', () => {
  const tags = [full('under-toolbar', 200, 70), full('under-second-row', 150, 95), full('at-the-bottom', 400, 575)];
  const out = layoutTags(tags, { ...view, obstacles: [...toolbar, inbox] });
  for (const p of out) {
    assert.ok(p.visible, p.id + ' is shown');
    const t = tags.find(x => x.id === p.id)!;
    for (const o of [...toolbar, inbox]) assert.ok(!hits(boxOf(p, t), o), `${p.id} covers a control`);
  }
});

test('in a crowd tags shrink to the short form, never cover a control, and every name stays readable', () => {
  // Twenty people in a short view (the split layout at 1280): two toolbar rows above, the strip below.
  const small = { viewWidth: 700, viewHeight: 360 };
  const bar = [{ left: 12, top: 12, right: 460, bottom: 46 }, { left: 12, top: 50, right: 320, bottom: 84 }];
  const strip = { left: 12, top: 318, right: 688, bottom: 350 };
  const tags = Array.from({ length: 20 }, (_, i) => full('p' + String(i).padStart(2, '0'), 200 + (i % 5) * 70, 150 + Math.floor(i / 5) * 40));
  const out = layoutTags(tags, { ...small, obstacles: [...bar, strip] });
  assert.ok(out.every(p => p.visible), 'no tag is hidden');
  assert.ok(out.some(p => p.compact), 'some tags use the short form');
  for (const p of out) {
    const t = tags.find(x => x.id === p.id)!;
    const box = boxOf(p, t);
    for (const o of [...bar, strip]) assert.ok(!hits(box, o), `${p.id} covers a control`);
    assert.ok(box.top >= 0 && box.bottom <= small.viewHeight, `${p.id} stays inside the view`);
    for (const q of out) {
      if (q === p) continue;
      const other = tags.find(x => x.id === q.id)!;
      // A tag drawn below (layer 0) may be covered only by a layer-1 tag, and never on its name row.
      if (hits(box, boxOf(q, other))) {
        assert.ok(p.layer !== q.layer, `${p.id} and ${q.id} overlap on the same layer`);
        const top = p.layer > q.layer ? p : q;
        const under = top === p ? q : p;
        assert.ok(!hits(boxOf(top, tags.find(x => x.id === top.id)!), nameOf(under, tags.find(x => x.id === under.id)!)),
          `${top.id} covers the name of ${under.id}`);
      }
    }
  }
  assert.deepEqual(layoutTags(tags, { ...small, obstacles: [...bar, strip] }), out, 'the same input gives the same output');
});

test('the band above a paid member stays free for the coin float', () => {
  const tags = [{ ...full('paid', 400, 300), reserveTop: 30 }, full('behind', 400, 262)];
  const out = layoutTags(tags, view);
  const paid = out.find(p => p.id === 'paid')!;
  const behind = out.find(p => p.id === 'behind')!;
  const band = { left: paid.left, top: paid.top - 30, right: paid.left + 180, bottom: paid.top };
  assert.ok(!hits(boxOf(behind, tags[1]), band), 'the other tag keeps out of the coin band');
  assert.ok(band.top >= 0);
});

test('a very short view (the split layout at 1024) still keeps every name readable and off the controls', () => {
  const tiny = { viewWidth: 570, viewHeight: 330 };
  const bar = [{ left: 12, top: 12, right: 470, bottom: 46 }, { left: 12, top: 50, right: 330, bottom: 84 }];
  const strip = { left: 12, top: 286, right: 558, bottom: 318 };
  const tags = Array.from({ length: 20 }, (_, i) => full('q' + String(i).padStart(2, '0'), 120 + (i % 5) * 80, 110 + Math.floor(i / 5) * 45));
  const out = layoutTags(tags, { ...tiny, obstacles: [...bar, strip] });
  for (const p of out) {
    assert.ok(p.visible, p.id + ' is shown');
    const t = tags.find(x => x.id === p.id)!;
    for (const o of [...bar, strip]) assert.ok(!hits(boxOf(p, t), o), `${p.id} covers a control`);
    for (const q of out) {
      if (q === p || q.layer > p.layer) continue;
      // p is drawn above (or level with) q: it never covers q's name.
      assert.ok(!hits(boxOf(p, t), nameOf(q, tags.find(x => x.id === q.id)!)) || p.id === q.id, `${p.id} covers the name of ${q.id}`);
    }
  }
});
