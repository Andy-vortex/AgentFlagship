import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { anyOverlap, estimateRoomRect, figureRect, headFaceRect, layoutTags, raisedPlace, rectHitsCircle, roomCoverage, TAG_PRIORITY, type PreviousTag, type Rect, type TagInput, type TagPlacement, type TagPriority } from '../../src/office3d/logic/tags.ts';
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

// ---- U-P4a1: three sizes, room coverage cap, priority, hysteresis, anchor distance, leader lines, performance ----

const memberTag = (
  id: string,
  x: number,
  y: number,
  priority: TagInput['priority'] = TAG_PRIORITY.normal,
): TagInput => ({
  id,
  x,
  y,
  width: 180,
  height: 40,
  compactWidth: 110,
  compactHeight: 28,
  minimalWidth: 30,
  minimalHeight: 30,
  nameHeight: 20,
  visible: true,
  priority,
});

const placedBox = (p: TagPlacement): Rect => ({
  left: p.left,
  top: p.top,
  right: p.left + p.width,
  bottom: p.top + p.height,
});

const anyPlacedOverlap = (placements: readonly TagPlacement[], minGap = 2): boolean => {
  const vis = placements.filter(p => p.visible);
  for (let i = 0; i < vis.length; i++) {
    const a = placedBox(vis[i]);
    for (let j = i + 1; j < vis.length; j++) {
      const b = placedBox(vis[j]);
      if (a.left < b.right + minGap && b.left < a.right + minGap && a.top < b.bottom + minGap && b.top < a.bottom + minGap) {
        return true;
      }
    }
  }
  return false;
};

const make20In560 = () => {
  const dock = { viewWidth: 560, viewHeight: 600 };
  // Full-width two-row toolbar band (including ? button) and bottom pending strip.
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 552, right: 548, bottom: 590 },
  ];
  const roomRect: Rect = { left: 48, top: 210, right: 512, bottom: 510 };
  const tags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 95 + col * 92 + (row % 2) * 18;
    const y = 250 + row * 62;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('m' + String(i).padStart(2, '0'), x, y, priority);
  });
  return { dock, obstacles, roomRect, tags };
};

test('U-P4a1: 20 members in 560x600 stay disjoint, off obstacles, <= 35% room coverage, urgent non-minimal, most normal minimal', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  const out = layoutTags(tags, { ...dock, obstacles, roomRect });
  assert.ok(out.every(p => p.visible), 'all 20 tags stay visible');
  assert.equal(anyPlacedOverlap(out, 2), false, 'no two tags overlap (with 2px gap)');
  for (const p of out) {
    const box = placedBox(p);
    assert.ok(box.left >= 8 && box.top >= 8 && box.right <= dock.viewWidth - 8 && box.bottom <= dock.viewHeight - 8, `${p.id} respects 8px view margin`);
    for (const o of obstacles) assert.ok(!hits(box, o), `${p.id} stays out of obstacles`);
  }
  const cov = roomCoverage(out, roomRect);
  assert.ok(cov <= 0.35, `room coverage ${cov.toFixed(3)} must be <= 0.35`);
  for (let i = 0; i < 3; i++) {
    const p = out.find(x => x.id === 'm' + String(i).padStart(2, '0'))!;
    assert.ok(p.size === 'full' || p.size === 'short', `urgent ${p.id} stays full or short, got ${p.size}`);
  }
  const normalMinimal = out.filter(p => Number(p.id.slice(1)) >= 3 && p.size === 'minimal').length;
  assert.ok(normalMinimal > 17 / 2, `majority of normal tags should be minimal, got ${normalMinimal}/17`);
});

test('U-P4a1: 20 members in 1500x900 stay <= 35% coverage with more full tags than 560x600', () => {
  const { dock, obstacles: dockObs, roomRect: dockRoom, tags: dockTags } = make20In560();
  const dockOut = layoutTags(dockTags, { ...dock, obstacles: dockObs, roomRect: dockRoom });
  const dockFullCount = dockOut.filter(p => p.size === 'full').length;

  const wide = { viewWidth: 1500, viewHeight: 900 };
  const wideObs: Rect[] = [
    { left: 0, top: 0, right: 1500, bottom: 52 },
    { left: 12, top: 852, right: 1488, bottom: 890 },
  ];
  const wideRoom: Rect = { left: 200, top: 180, right: 1300, bottom: 760 };
  const wideTags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 320 + col * 215 + (row % 2) * 30;
    const y = 260 + row * 125;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('m' + String(i).padStart(2, '0'), x, y, priority);
  });
  const wideOut = layoutTags(wideTags, { ...wide, obstacles: wideObs, roomRect: wideRoom });
  assert.equal(anyPlacedOverlap(wideOut, 2), false, 'no overlap in 1500x900');
  for (const p of wideOut) {
    const box = placedBox(p);
    assert.ok(box.left >= 8 && box.top >= 8 && box.right <= wide.viewWidth - 8 && box.bottom <= wide.viewHeight - 8);
    for (const o of wideObs) assert.ok(!hits(box, o), `${p.id} stays out of obstacles`);
  }
  const cov = roomCoverage(wideOut, wideRoom);
  assert.ok(cov <= 0.35, `wide room coverage ${cov.toFixed(3)} must be <= 0.35`);
  const wideFullCount = wideOut.filter(p => p.size === 'full').length;
  assert.ok(wideFullCount > dockFullCount, `1500x900 full count (${wideFullCount}) > 560x600 full count (${dockFullCount})`);
});

test('U-P4a1: 7 members in 560x600 have no overlap and all are at least short', () => {
  const dock = { viewWidth: 560, viewHeight: 600 };
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 552, right: 548, bottom: 590 },
  ];
  const roomRect: Rect = { left: 48, top: 210, right: 512, bottom: 510 };
  const coords = [
    [130, 290], [270, 260], [410, 290],
    [150, 385], [295, 360], [435, 390],
    [280, 465],
  ];
  const tags = coords.map(([x, y], i) => memberTag(`m${i}`, x, y, i === 0 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal));
  const out = layoutTags(tags, { ...dock, obstacles, roomRect });
  assert.equal(anyPlacedOverlap(out, 2), false, 'no overlap among 7 tags');
  for (const p of out) {
    assert.ok(p.size === 'full' || p.size === 'short', `7-member tag ${p.id} should be at least short, got ${p.size}`);
  }
});

test('U-P4a1: 3 members stay all full', () => {
  const dock = { viewWidth: 560, viewHeight: 600 };
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 552, right: 548, bottom: 590 },
  ];
  const roomRect: Rect = { left: 48, top: 210, right: 512, bottom: 510 };
  const tags = [memberTag('a', 160, 310), memberTag('b', 310, 350), memberTag('c', 420, 420)];
  const out = layoutTags(tags, { ...dock, obstacles, roomRect });
  assert.equal(anyPlacedOverlap(out, 2), false);
  assert.ok(out.every(p => p.size === 'full'), 'all 3 members stay full');
});

test('U-P4a1: hovering a minimal tag expands it to full while keeping all tags disjoint', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  const base = layoutTags(tags, { ...dock, obstacles, roomRect });
  const target = base.find(p => p.size === 'minimal');
  assert.ok(target, 'precondition: at least one minimal tag');
  const previous = new Map<string, PreviousTag>(base.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  const hoveredTags = tags.map(t => (t.id === target.id ? { ...t, priority: TAG_PRIORITY.active } : t));
  const hovered = layoutTags(hoveredTags, { ...dock, obstacles, roomRect, previous });
  const expanded = hovered.find(p => p.id === target.id)!;
  assert.equal(expanded.size, 'full', 'hovered tag expands to full');
  assert.equal(expanded.layer, 1, 'hovered tag floats to top layer');
  assert.equal(anyPlacedOverlap(hovered, 2), false, 'remaining tags do not overlap hovered or each other');
});

test('U-P4a1: hysteresis keeps sizes identical on repeat runs and stable across 19<->20 toggles', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  const first = layoutTags(tags, { ...dock, obstacles, roomRect });
  const prev1 = new Map<string, PreviousTag>(first.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  const second = layoutTags(tags, { ...dock, obstacles, roomRect, previous: prev1 });
  assert.deepEqual(second, first, 'same input twice with previous produces identical output');

  const tags19 = tags.slice(0, 19);
  const at19 = layoutTags(tags19, { ...dock, obstacles, roomRect, previous: prev1 });
  for (const p of at19) {
    const before = first.find(x => x.id === p.id)!;
    assert.equal(p.size, before.size, `20->19: ${p.id} size should not jitter (${before.size} -> ${p.size})`);
  }
  const prev19 = new Map<string, PreviousTag>(at19.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  const back20 = layoutTags(tags, { ...dock, obstacles, roomRect, previous: prev19 });
  for (const p of at19) {
    const after = back20.find(x => x.id === p.id)!;
    assert.equal(after.size, p.size, `19->20: ${p.id} size should not jitter (${p.size} -> ${after.size})`);
  }
});

test('U-P4a1: exceeding anchor distance degrades size instead of pushing far away', () => {
  // Two obstacles form a 126px-wide corridor around x=300, y=220 (tall enough that exiting takes > 96px):
  // a 180x40 full tag cannot fit inside the corridor, so it must degrade to short (110x28) rather than jump > 96px away.
  const opts = {
    viewWidth: 600,
    viewHeight: 600,
    obstacles: [
      { left: 0, top: 80, right: 237, bottom: 360 },
      { left: 363, top: 80, right: 600, bottom: 360 },
    ],
  };
  const out = layoutTags([memberTag('boxed', 300, 220)], opts);
  const p = out[0];
  assert.equal(p.size, 'short', `expected degradation to short when full would exceed 96px anchor limit, got ${p.size}`);
  const cx = p.left + p.width / 2;
  const cy = p.top + p.height / 2;
  const dist = Math.hypot(cx - 300, cy - 220);
  assert.ok(dist <= 64, `degraded short tag stays close to anchor (dist=${dist.toFixed(1)})`);
});

test('U-P4a1: leader line appears when non-minimal tag center is > 28px from anchor and never on minimal', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  const out = layoutTags(tags, { ...dock, obstacles, roomRect });
  for (const p of out) {
    const t = tags.find(x => x.id === p.id)!;
    const cx = p.left + p.width / 2;
    const cy = p.top + p.height / 2;
    const dist = Math.hypot(cx - Math.round(t.x), cy - Math.round(t.y));
    if (p.size === 'minimal' || dist <= 28) {
      assert.equal(p.leader, null, `${p.id} (${p.size}, dist=${dist.toFixed(1)}) should have no leader`);
    } else {
      assert.ok(p.leader !== null, `${p.id} (${p.size}, dist=${dist.toFixed(1)}) should have a leader`);
      assert.equal(p.leader.x2, Math.round(t.x));
      assert.equal(p.leader.y2, Math.round(t.y));
    }
  }
});

// Deterministic pure-JS workload with the same mix of operations as layoutTags
// (20-item Maps, candidate shifts, pairwise rectangle overlap checks, and floating-point distance
// comparisons). Used as a same-moment speed baseline so the perf assertion measures algorithmic
// regressions rather than how busy a shared CI runner happens to be.
const referenceWork = (rounds = 4800): number => {
  const count = 20;
  const gap = 2;
  const ids = Array.from({ length: count }, (_, i) => 'r' + i);
  const shifts = [0, 14, -14, 28, -28, 42, -42, 56, -56, 70, -70, 84];
  let checksum = 0;
  for (let round = 0; round < rounds; round++) {
    const boxes = new Map<string, { left: number; top: number; right: number; bottom: number; cx: number; cy: number }>();
    const list: Array<{ left: number; top: number; right: number; bottom: number; cx: number; cy: number }> = [];
    for (let i = 0; i < count; i++) {
      const col = i % 5;
      const row = (i / 5) | 0;
      const left = 60 + col * 92 + ((round + row) % 5) * 3.5;
      const top = 120 + row * 62 + ((round + col) % 4) * 2.5;
      const width = i < 3 ? 110 : 30;
      const height = i < 3 ? 28 : 30;
      const box = {
        left,
        top,
        right: left + width,
        bottom: top + height,
        cx: left + width * 0.5,
        cy: top + height * 0.5,
      };
      boxes.set(ids[i], box);
      list.push(box);
    }
    for (let i = 0; i < count; i++) {
      const a = list[i];
      let bestCost = 1e9;
      for (let s = 0; s < shifts.length; s++) {
        const dx = shifts[s];
        const aLeft = a.left + dx;
        const aRight = a.right + dx;
        let overlaps = 0;
        for (let j = 0; j < count; j++) {
          if (j === i) continue;
          const b = list[j];
          if (
            aLeft < b.right + gap
            && b.left < aRight + gap
            && a.top < b.bottom + gap
            && b.top < a.bottom + gap
          ) {
            overlaps++;
          }
        }
        const dist = Math.hypot(a.cx + dx - a.cx, (s & 1) ? 12.5 : -8.25);
        const cost = overlaps * 100 + dist;
        if (cost < bestCost) bestCost = cost;
      }
      checksum += bestCost + (boxes.get(ids[i])?.cx ?? 0) * 0.001;
    }
  }
  return checksum;
};

test('U-P4a1: performance — 200 layouts of 20 members stay within relative speed budget', t => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  // Warm up JIT for both the reference workload and layoutTags before timing.
  let prev = new Map<string, PreviousTag>();
  let refChecksum = referenceWork(400);
  for (let i = 0; i < 60; i++) {
    const moved = i % 10 === 0 ? tags.map((t, idx) => (idx === 5 ? { ...t, x: t.x + (i % 20 === 0 ? 4 : -4) } : t)) : tags;
    const r = layoutTags(moved, { ...dock, obstacles, roomRect, previous: prev });
    prev = new Map(r.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  }
  // Shared CI runners can run 3-4x slower under contention, so an absolute millisecond ceiling
  // flakes on healthy code. Instead, interleave a deterministic pure-JS reference workload with
  // 200 layout passes and assert on the minimum layout/reference time ratio across pairs:
  // (1) OS preemption or GC pauses during the layout half only make an individual pair worse,
  //     so running at least 5 pairs and allowing up to 12 pairs before failing gives healthy code
  //     a fair chance to escape transient noise without false positives.
  // (2) Known limit: when the machine is completely saturated, a 2x slowdown can occasionally slip
  //     through (~1 in 10 runs in PT1-R2/R3 measurements), whereas on an idle machine it is
  //     reliably caught every time.
  const MIN_PAIRS = 5;
  const MAX_PAIRS = 12;
  const MAX_RATIO = 1.0;
  const pairs: Array<{ refMs: number; layoutMs: number; ratio: number }> = [];
  let bestRatio = Number.POSITIVE_INFINITY;
  for (let pair = 0; pair < MAX_PAIRS; pair++) {
    const refStart = performance.now();
    refChecksum += referenceWork();
    const refMs = performance.now() - refStart;

    const layoutStart = performance.now();
    for (let i = 0; i < 200; i++) {
      // Slightly perturb every 10th frame to exercise non-trivial layout work as well.
      const moved = i % 10 === 0 ? tags.map((t, idx) => (idx === 5 ? { ...t, x: t.x + (i % 20 === 0 ? 4 : -4) } : t)) : tags;
      const r = layoutTags(moved, { ...dock, obstacles, roomRect, previous: prev });
      prev = new Map(r.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
    }
    const layoutMs = performance.now() - layoutStart;
    const ratio = layoutMs / refMs;
    pairs.push({ refMs, layoutMs, ratio });
    if (ratio < bestRatio) bestRatio = ratio;
    if (pairs.length >= MIN_PAIRS && bestRatio < MAX_RATIO) break;
  }
  assert.ok(refChecksum > 0, 'reference workload must produce a positive checksum');
  const detail = pairs
    .map((p, i) => `#${i + 1}: layout=${p.layoutMs.toFixed(1)}ms ref=${p.refMs.toFixed(1)}ms ratio=${p.ratio.toFixed(3)}`)
    .join('; ');
  t.diagnostic(`U-P4a1 perf ratio: best=${bestRatio.toFixed(3)} budget=${MAX_RATIO} pairs=${pairs.length} (${detail})`);
  assert.ok(
    bestRatio < MAX_RATIO,
    `200 runs of 20 tags failed: best=${bestRatio.toFixed(3)} budget=${MAX_RATIO} pairs=${pairs.length} (${detail})`,
  );
});

test('U-P4a1: urgent priority order keeps hovered/focused > selected > waiting ahead of normal', () => {
  // Tight room where only a couple of full tags fit inside the 35% coverage budget.
  const opts = {
    viewWidth: 420,
    viewHeight: 420,
    obstacles: [{ left: 0, top: 0, right: 420, bottom: 92 }],
    roomRect: { left: 60, top: 180, right: 360, bottom: 360 }, // area 54,000 -> 35% = 18,900 (~2.6 full tags)
  };
  const tags: TagInput[] = [
    memberTag('active', 150, 260, TAG_PRIORITY.active),
    memberTag('selected', 270, 260, TAG_PRIORITY.selected),
    memberTag('waiting1', 150, 320, TAG_PRIORITY.waiting),
    memberTag('waiting2', 270, 320, TAG_PRIORITY.waiting),
    memberTag('normal1', 210, 290, TAG_PRIORITY.normal),
    memberTag('normal2', 210, 345, TAG_PRIORITY.normal),
  ];
  const out = layoutTags(tags, opts);
  assert.equal(anyPlacedOverlap(out, 2), false);
  assert.ok(roomCoverage(out, opts.roomRect) <= 0.35);
  assert.equal(out.find(p => p.id === 'active')?.size, 'full', 'hovered/focused stays full');
  assert.ok(
    ['full', 'short'].includes(out.find(p => p.id === 'selected')!.size),
    'selected stays full or short',
  );
  assert.ok(
    ['full', 'short'].includes(out.find(p => p.id === 'waiting1')!.size),
    'waiting stays full or short',
  );
});

test('U-P4a1: hysteresis upgrades tags back to full once the crowd clears', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  const crowded = layoutTags(tags, { ...dock, obstacles, roomRect });
  const prev = new Map<string, PreviousTag>(crowded.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  const cleared = layoutTags(tags.slice(0, 3), { ...dock, obstacles, roomRect, previous: prev });
  assert.ok(cleared.every(p => p.size === 'full'), 'when 20 drops to 3, tags smoothly upgrade back to full');
});

test('U-P4a1: estimateRoomRect stays strictly between top toolbar and bottom inbox', () => {
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 552, right: 548, bottom: 590 },
  ];
  const r = estimateRoomRect(560, 600, obstacles);
  assert.ok(r.left >= 8 && r.right <= 552);
  assert.ok(r.top >= 92 && r.bottom <= 552);
  assert.ok(r.right > r.left && r.bottom > r.top);
});

// ---- U-P4d: projected room bounds, 30% coverage cap, 16px head keepout, >= 70% normal minimal in crowds ----

const anyOtherHeadCovered = (placements: readonly TagPlacement[], tags: readonly TagInput[], radius = 16): string | null => {
  const heads = tags.filter(t => t.visible).map(t => ({ id: t.id, x: Math.round(t.x), y: Math.round(t.y) }));
  for (const p of placements) {
    if (!p.visible) continue;
    const box = placedBox(p);
    for (const h of heads) {
      if (h.id !== p.id && rectHitsCircle(box, h.x, h.y, radius)) {
        return `${p.id} covers ${h.id}'s head at (${h.x},${h.y})`;
      }
    }
  }
  return null;
};

test('U-P4d: 20 members in a half-canvas projected room stay <= 30% coverage, >= 70% normal minimal, urgent >= short, and clear of heads', () => {
  // 1440-wide dock pane (~800x760); projected room covers ~49% of canvas (600x500 = 300,000 / 608,000).
  const dock1440 = { viewWidth: 800, viewHeight: 760 };
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 800, bottom: 92 },
    { left: 12, top: 712, right: 788, bottom: 750 },
  ];
  const roomRect: Rect = { left: 100, top: 210, right: 700, bottom: 710 };
  const tags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 180 + col * 110 + (row % 2) * 16;
    const y = 280 + row * 95;
    const priority = i === 0
      ? TAG_PRIORITY.active
      : i === 1
        ? TAG_PRIORITY.selected
        : i < 4
          ? TAG_PRIORITY.waiting
          : TAG_PRIORITY.normal;
    return memberTag('m' + String(i).padStart(2, '0'), x, y, priority);
  });

  const out = layoutTags(tags, { ...dock1440, obstacles, roomRect });
  assert.ok(out.every(p => p.visible), 'all 20 tags stay visible');
  assert.equal(anyPlacedOverlap(out, 2), false, 'no two tags overlap');
  for (const p of out) {
    const box = placedBox(p);
    assert.ok(box.left >= 8 && box.top >= 8 && box.right <= dock1440.viewWidth - 8 && box.bottom <= dock1440.viewHeight - 8);
    for (const o of obstacles) assert.ok(!hits(box, o), `${p.id} stays out of obstacles`);
  }
  const cov = roomCoverage(out, roomRect);
  assert.ok(cov <= 0.30, `room coverage ${cov.toFixed(3)} must be <= 0.30`);

  const normals = out.filter(p => Number(p.id.slice(1)) >= 4);
  const minimalNormals = normals.filter(p => p.size === 'minimal').length;
  assert.ok(minimalNormals / normals.length >= 0.70, `normal minimal ratio ${minimalNormals}/${normals.length} must be >= 70%`);

  assert.equal(out.find(p => p.id === 'm00')?.size, 'full', 'hovered/focused tag stays full');
  for (const id of ['m01', 'm02', 'm03']) {
    const p = out.find(x => x.id === id)!;
    assert.ok(p.size === 'full' || p.size === 'short', `urgent ${id} stays at least short, got ${p.size}`);
  }
  assert.equal(anyOtherHeadCovered(out, tags, 16), null, 'no tag covers another member head');
});

test('U-P4d: tags move within anchor distance or degrade to avoid covering another member head (16px radius)', () => {
  const opts = {
    viewWidth: 600,
    viewHeight: 600,
    roomRect: { left: 60, top: 120, right: 540, bottom: 520 },
  };
  // Case 1: front member's default full tag [210,390]x[260,300] would cover back member's head at (300,275).
  const pair = [memberTag('back', 300, 275), memberTag('front', 300, 300)];
  const pairOut = layoutTags(pair, opts);
  assert.equal(anyPlacedOverlap(pairOut, 2), false);
  assert.equal(anyOtherHeadCovered(pairOut, pair, 16), null, 'front tag moves clear of back head');

  // Case 2: surrounding heads + top/bottom obstacles leave a 118px-wide clear band (241..359) so a 180x40
  // full tag cannot fit clear of heads within 96px, forcing mid to degrade to short/minimal without covering any head.
  const boxed = [
    memberTag('mid', 300, 300),
    memberTag('leftWall', 225, 290),
    memberTag('rightWall', 375, 290),
    memberTag('leftWall2', 225, 330),
    memberTag('rightWall2', 375, 330),
  ];
  const boxedOut = layoutTags(boxed, {
    ...opts,
    obstacles: [
      { left: 0, top: 0, right: 600, bottom: 250 },
      { left: 0, top: 355, right: 600, bottom: 600 },
    ],
  });
  assert.equal(anyPlacedOverlap(boxedOut, 2), false);
  assert.equal(anyOtherHeadCovered(boxedOut, boxed, 16), null, 'degraded tag clears all surrounding heads');
  const mid = boxedOut.find(p => p.id === 'mid')!;
  assert.notEqual(mid.size, 'full', `expected mid to degrade from full when boxed in by heads, got ${mid.size}`);
});

test('U-P4d: minimal tag keeps its natural position when even a minimal badge cannot clear surrounding heads', () => {
  // Surround 'trapped' with a dense ring of heads + ceiling so full/short degrade to minimal (maxDist=24)
  // and even minimal (30x30) cannot clear all 16px head circles within 24px -> stays at natural anchor.
  const ring: TagInput[] = [memberTag('trapped', 300, 300, TAG_PRIORITY.selected)];
  const offsets = [
    [-22, -22], [0, -24], [22, -22],
    [-26, 0], [26, 0],
    [-22, 22], [0, 24], [22, 22],
  ];
  offsets.forEach(([dx, dy], i) => {
    ring.push(memberTag(`h${i}`, 300 + dx, 300 + dy, TAG_PRIORITY.normal));
  });
  const out = layoutTags(ring, {
    viewWidth: 600,
    viewHeight: 600,
    obstacles: [
      { left: 0, top: 0, right: 600, bottom: 240 },
      { left: 0, top: 340, right: 600, bottom: 600 },
    ],
    roomRect: { left: 60, top: 240, right: 540, bottom: 340 },
  });
  const trapped = out.find(p => p.id === 'trapped')!;
  assert.equal(trapped.visible, true, 'trapped selected tag stays visible');
  assert.equal(trapped.size, 'short', 'U-P5a: selected urgent tag keeps at least short instead of degrading to minimal');
  assert.equal(trapped.lift, 0, 'trapped tag keeps its natural vertical position');
  assert.equal(trapped.shift, 0, 'trapped tag keeps its natural horizontal position');
});

test('U-P4d: falling back to estimateRoomRect when room projection is unavailable matches explicit estimate', () => {
  const { dock, obstacles, tags } = make20In560();
  const readRoomRect: (() => Rect | null) | undefined = () => null;
  const fallbackRoom = readRoomRect() ?? estimateRoomRect(dock.viewWidth, dock.viewHeight, obstacles);
  const directRoom = estimateRoomRect(dock.viewWidth, dock.viewHeight, obstacles);
  assert.deepEqual(fallbackRoom, directRoom);

  const a = layoutTags(tags, { ...dock, obstacles, roomRect: fallbackRoom });
  const b = layoutTags(tags, { ...dock, obstacles, roomRect: directRoom });
  assert.deepEqual(a, b, 'fallback room layout matches direct estimateRoomRect');
  assert.equal(anyPlacedOverlap(a, 2), false);
  assert.ok(roomCoverage(a, directRoom) <= 0.30, 'fallback coverage still respects 30% cap');
});

test('U-P4d: 7 members stay at least short and 3 members stay all full in half-canvas projected room', () => {
  const dock1440 = { viewWidth: 800, viewHeight: 760 };
  const obstacles: Rect[] = [
    { left: 0, top: 0, right: 800, bottom: 92 },
    { left: 12, top: 712, right: 788, bottom: 750 },
  ];
  const roomRect: Rect = { left: 100, top: 210, right: 700, bottom: 710 };

  const sevenCoords = [
    [210, 310], [390, 290], [560, 310],
    [230, 440], [410, 420], [580, 445],
    [400, 560],
  ];
  const seven = sevenCoords.map(([x, y], i) => memberTag(`s${i}`, x, y, i === 0 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal));
  const sevenOut = layoutTags(seven, { ...dock1440, obstacles, roomRect });
  assert.equal(anyPlacedOverlap(sevenOut, 2), false);
  assert.equal(anyOtherHeadCovered(sevenOut, seven, 16), null);
  assert.ok(roomCoverage(sevenOut, roomRect) <= 0.30);
  for (const p of sevenOut) {
    assert.ok(p.size === 'full' || p.size === 'short', `7-member tag ${p.id} should be at least short, got ${p.size}`);
  }

  const three = [memberTag('a', 240, 340), memberTag('b', 420, 390), memberTag('c', 560, 470)];
  const threeOut = layoutTags(three, { ...dock1440, obstacles, roomRect });
  assert.equal(anyPlacedOverlap(threeOut, 2), false);
  assert.equal(anyOtherHeadCovered(threeOut, three, 16), null);
  assert.ok(roomCoverage(threeOut, roomRect) <= 0.30);
  assert.ok(threeOut.every(p => p.size === 'full'), 'all 3 members stay full');
});

// ---- U-P5a: urgent never minimal, overflow order, no face overlap, 7-member room tightening, 1024-max consistency ----

test('U-P5a: urgent members (waiting/error) stay at least short in tight 20-member split and shop-confirm views', () => {
  // 1024-split: 560x330 with two-row toolbar, bottom inbox, and 20 densely packed members (3 waiting/error).
  const split = { viewWidth: 560, viewHeight: 330 };
  const splitObs: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 88 },
    { left: 12, top: 292, right: 548, bottom: 322 },
  ];
  const splitRoom: Rect = { left: 60, top: 110, right: 500, bottom: 285 };
  const splitTags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 115 + col * 80 + (row % 2) * 14;
    const y = 148 + row * 34;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('sp' + String(i).padStart(2, '0'), x, y, priority);
  });
  const splitOut = layoutTags(splitTags, { ...split, obstacles: splitObs, roomRect: splitRoom });
  assert.equal(anyPlacedOverlap(splitOut, 2), false, 'no overlap in 1024-split');
  for (const p of splitOut) {
    const box = placedBox(p);
    for (const o of splitObs) assert.ok(!hits(box, o), `${p.id} stays out of obstacles in split`);
  }
  for (let i = 0; i < 3; i++) {
    const p = splitOut.find(x => x.id === 'sp' + String(i).padStart(2, '0'))!;
    assert.ok(p.size === 'full' || p.size === 'short', `urgent ${p.id} must stay at least short in split, got ${p.size}`);
  }

  // Shop-confirm narrow visible room (1440 dock with right 360px shop panel).
  const shop = { viewWidth: 440, viewHeight: 680 };
  const shopObs: Rect[] = [
    { left: 0, top: 0, right: 440, bottom: 92 },
    { left: 12, top: 634, right: 428, bottom: 670 },
  ];
  const shopRoom: Rect = { left: 40, top: 210, right: 410, bottom: 510 };
  const shopTags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 90 + col * 68 + (row % 2) * 12;
    const y = 250 + row * 56;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('sh' + String(i).padStart(2, '0'), x, y, priority);
  });
  const shopOut = layoutTags(shopTags, { ...shop, obstacles: shopObs, roomRect: shopRoom });
  assert.equal(anyPlacedOverlap(shopOut, 2), false, 'no overlap in shop-confirm');
  for (let i = 0; i < 3; i++) {
    const p = shopOut.find(x => x.id === 'sh' + String(i).padStart(2, '0'))!;
    assert.ok(p.size === 'full' || p.size === 'short', `urgent ${p.id} must stay at least short in shop-confirm, got ${p.size}`);
  }
});

test('U-P5a: overflow rule when too many urgent members cannot all fit as short preserves priority order', () => {
  // Compact usable band (340x132 between toolbar and inbox): not all 10 urgent short tags (110x28) can fit,
  // so higher-priority / frontmost urgent members keep short and excess waiting members fall back to minimal.
  const tiny = { viewWidth: 340, viewHeight: 260 };
  const obs: Rect[] = [
    { left: 0, top: 0, right: 340, bottom: 76 },
    { left: 8, top: 212, right: 332, bottom: 252 },
  ];
  const room: Rect = { left: 20, top: 84, right: 320, bottom: 204 };
  const tags: TagInput[] = [
    memberTag('act', 170, 150, TAG_PRIORITY.active),
    memberTag('sel', 110, 150, TAG_PRIORITY.selected),
    ...Array.from({ length: 8 }, (_, i) =>
      memberTag('w' + String(i).padStart(2, '0'), 65 + (i % 4) * 70, 120 + Math.floor(i / 4) * 42, TAG_PRIORITY.waiting),
    ),
  ];
  const out = layoutTags(tags, { ...tiny, obstacles: obs, roomRect: room });
  assert.equal(anyPlacedOverlap(out, 2), false, 'no overlap even under urgent overflow');
  for (const p of out) {
    if (!p.visible) continue;
    const box = placedBox(p);
    for (const o of obs) assert.ok(!hits(box, o), `${p.id} stays out of obstacles`);
  }
  assert.ok(['full', 'short'].includes(out.find(p => p.id === 'act')!.size), 'active keeps text');
  assert.ok(['full', 'short'].includes(out.find(p => p.id === 'sel')!.size), 'selected keeps text');
  const waitingShort = out.filter(p => p.id.startsWith('w') && (p.size === 'short' || p.size === 'full'));
  assert.ok(waitingShort.length >= 2, `some waiting tags still keep short when overflowing, got ${waitingShort.length}`);
});

test('U-P5a: normal trapped minimal badge still keeps its natural position when surrounded by heads', () => {
  const ring: TagInput[] = [memberTag('a_trapped', 300, 300, TAG_PRIORITY.normal)];
  const offsets = [
    [-22, -22], [0, -24], [22, -22],
    [-26, 0], [26, 0],
  ];
  offsets.forEach(([dx, dy], i) => {
    ring.push(memberTag(`h${i}`, 300 + dx, 300 + dy, TAG_PRIORITY.normal));
  });
  const out = layoutTags(ring, {
    viewWidth: 600,
    viewHeight: 600,
    obstacles: [
      { left: 0, top: 0, right: 600, bottom: 240 },
      { left: 0, top: 306, right: 600, bottom: 600 },
    ],
    roomRect: { left: 60, top: 240, right: 540, bottom: 306 },
  });
  const trapped = out.find(p => p.id === 'a_trapped')!;
  assert.equal(trapped.visible, true);
  assert.equal(trapped.size, 'minimal');
  assert.equal(trapped.lift, 0);
  assert.equal(trapped.shift, 0);
});

test('U-P5a: tags do not drop onto their own face or cover another member face', () => {
  // Reproduces office3d-states-1440 where a back member sits just behind a front-left member:
  // the front member tag must not drop below its own head anchor onto its own face, nor cover the back head/face.
  const dock = { viewWidth: 800, viewHeight: 760 };
  const obs: Rect[] = [
    { left: 0, top: 0, right: 800, bottom: 92 },
    { left: 12, top: 712, right: 788, bottom: 750 },
  ];
  const room: Rect = { left: 100, top: 210, right: 700, bottom: 680 };
  const tags: TagInput[] = [
    memberTag('qwen', 350, 290, TAG_PRIORITY.waiting),
    memberTag('copilot', 210, 355, TAG_PRIORITY.normal),
    memberTag('kimi', 350, 370, TAG_PRIORITY.normal),
    memberTag('claude', 360, 412, TAG_PRIORITY.normal),
    memberTag('codex', 490, 350, TAG_PRIORITY.normal),
    memberTag('cursor', 550, 395, TAG_PRIORITY.normal),
    memberTag('gemini', 620, 435, TAG_PRIORITY.normal),
  ];
  const out = layoutTags(tags, { ...dock, obstacles: obs, roomRect: room });
  assert.equal(anyPlacedOverlap(out, 2), false, 'no overlap');
  const heads = tags.map(t => ({ id: t.id, x: Math.round(t.x), y: Math.round(t.y) }));
  for (const p of out) {
    const self = heads.find(h => h.id === p.id)!;
    const box = placedBox(p);
    // Must not drop down onto its own face circle (centered at self.y + 16, radius 16).
    assert.equal(
      rectHitsCircle(box, self.x, self.y + 16, 16),
      false,
      `${p.id} must not drop onto its own face (box.bottom=${box.bottom}, anchor.y=${self.y})`,
    );
    // Must not cover any other member's head or face.
    for (const h of heads) {
      if (h.id === p.id) continue;
      assert.equal(rectHitsCircle(box, h.x, h.y, 16), false, `${p.id} covers ${h.id}'s head`);
      assert.equal(rectHitsCircle(box, h.x, h.y + 16, 16), false, `${p.id} covers ${h.id}'s face`);
    }
  }
});

test('U-P5a: 7 members in 1024 dock stay tightened within room bounds instead of flying outside walls', () => {
  // Reproduces office3d-states-1024 where back-wall Copilot/Claude flew far above the back wall
  // and Gemini poked halfway past the right wall.
  const dock1024 = { viewWidth: 560, viewHeight: 600 };
  const obs: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 552, right: 548, bottom: 590 },
  ];
  const room: Rect = { left: 52, top: 245, right: 508, bottom: 485 };
  const tags: TagInput[] = [
    memberTag('qwen', 250, 290, TAG_PRIORITY.waiting),
    memberTag('copilot', 145, 340, TAG_PRIORITY.normal),
    memberTag('kimi', 240, 355, TAG_PRIORITY.normal),
    memberTag('claude', 285, 330, TAG_PRIORITY.normal),
    memberTag('codex', 355, 385, TAG_PRIORITY.normal),
    memberTag('cursor', 415, 365, TAG_PRIORITY.normal),
    memberTag('gemini', 465, 395, TAG_PRIORITY.normal),
  ];
  const out = layoutTags(tags, { ...dock1024, obstacles: obs, roomRect: room });
  assert.equal(anyPlacedOverlap(out, 2), false, 'no overlap among 7 tags in 1024 dock');
  assert.ok(roomCoverage(out, room) <= 0.30, `7-member 1024 room coverage ${roomCoverage(out, room).toFixed(3)} <= 0.30`);
  for (const p of out) {
    assert.ok(p.size === 'full' || p.size === 'short', `7-member tag ${p.id} stays at least short, got ${p.size}`);
    const box = placedBox(p);
    assert.ok(box.left >= room.left - 24, `${p.id} left=${box.left} stays near room left=${room.left}`);
    assert.ok(box.right <= room.right + 24, `${p.id} right=${box.right} stays near room right=${room.right}`);
    assert.ok(box.top >= room.top - 32, `${p.id} top=${box.top} does not fly far above back wall room.top=${room.top}`);
    assert.ok(box.bottom <= room.bottom + 20, `${p.id} bottom=${box.bottom} stays near room bottom=${room.bottom}`);
  }
});

test('U-P5a: 1024-max layout matches fresh layout even after transitioning from a smaller floating window', () => {
  // Reproduces office3d-20-light-1024-max (fresh) vs office3d-20-dark-1024-max (had previous from small float).
  const smallFloat = { viewWidth: 560, viewHeight: 420 };
  const smallObs: Rect[] = [
    { left: 0, top: 0, right: 560, bottom: 92 },
    { left: 12, top: 376, right: 548, bottom: 412 },
  ];
  const smallRoom: Rect = { left: 50, top: 155, right: 510, bottom: 365 };
  const smallTags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 105 + col * 86 + (row % 2) * 14;
    const y = 190 + row * 42;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('m' + String(i).padStart(2, '0'), x, y, priority);
  });
  const beforeMax = layoutTags(smallTags, { ...smallFloat, obstacles: smallObs, roomRect: smallRoom });
  const prevFromFloat = new Map<string, PreviousTag>(
    beforeMax.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]),
  );

  // Maximized at 1024x768 (~960x660 canvas, room ~780x500 = 390,000 px², 30% = 117,000 px²):
  // realistic ~146x38 tags have fullArea ~110,960 < 117,000, so fresh produces many full tags while
  // the buggy hysteresis trapped all 17 normal tags at minimal after transitioning from the small float.
  const max1024 = { viewWidth: 960, viewHeight: 660 };
  const maxObs: Rect[] = [
    { left: 0, top: 0, right: 960, bottom: 52 },
    { left: 12, top: 614, right: 948, bottom: 650 },
  ];
  const maxRoom: Rect = { left: 90, top: 140, right: 870, bottom: 640 };
  const maxTags: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 185 + col * 145 + (row % 2) * 24;
    const y = 210 + row * 102;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return { ...memberTag('m' + String(i).padStart(2, '0'), x, y, priority), width: 146, height: 38 };
  });

  const fresh = layoutTags(maxTags, { ...max1024, obstacles: maxObs, roomRect: maxRoom });
  const afterResize = layoutTags(maxTags, { ...max1024, obstacles: maxObs, roomRect: maxRoom, previous: prevFromFloat });

  const countSizes = (ps: readonly TagPlacement[]) => ({
    full: ps.filter(p => p.size === 'full').length,
    short: ps.filter(p => p.size === 'short').length,
    minimal: ps.filter(p => p.size === 'minimal').length,
  });
  assert.ok(countSizes(fresh).full >= 8, `precondition: fresh 1024-max has many full tags, got ${countSizes(fresh).full}`);
  assert.deepEqual(
    countSizes(afterResize),
    countSizes(fresh),
    `1024-max tier counts after resize (${JSON.stringify(countSizes(afterResize))}) must match fresh (${JSON.stringify(countSizes(fresh))})`,
  );
});

// ---- U-P6: 7-member 1440 no head/face overlap, extreme narrow inspector stage tags stay in room ----

test('U-P6 #2: 7 members at 1440 dock never cover any member head/face rectangle (including front-left Claude Code)', () => {
  // Reproduces office3d-states-{light,dark}-1440 where back-row Kimi & Codex sit tightly above
  // front-left Claude Code with realistic ~180x40 full tags: previously a tag pushed below y + 28
  // slipped past the 16px head/face circles (which stopped at y + 28) and landed right on the face.
  const dock1440 = { viewWidth: 800, viewHeight: 760 };
  const obs: Rect[] = [
    { left: 0, top: 0, right: 800, bottom: 58 },
    { left: 12, top: 712, right: 788, bottom: 750 },
  ];
  const room: Rect = { left: 80, top: 210, right: 720, bottom: 680 };
  const wideTag = (id: string, x: number, y: number, priority: TagPriority = TAG_PRIORITY.normal): TagInput => ({
    ...memberTag(id, x, y, priority),
    width: 180,
    height: 40,
  });
  const tags: TagInput[] = [
    wideTag('qwen', 330, 290, TAG_PRIORITY.waiting),
    wideTag('copilot', 185, 365),
    wideTag('kimi', 310, 355),
    wideTag('codex', 430, 355),
    wideTag('claude', 330, 390),
    wideTag('cursor', 515, 415),
    wideTag('gemini', 600, 445),
  ];
  const out = layoutTags(tags, { ...dock1440, obstacles: obs, roomRect: room });
  assert.equal(anyPlacedOverlap(out, 2), false, 'no tag-tag overlap');
  for (const p of out) {
    assert.equal(p.visible, true, `${p.id} stays visible`);
    assert.ok(p.size === 'full' || p.size === 'short', `${p.id} stays at least short, got ${p.size}`);
    const box = placedBox(p);
    // Tag rectangle must not intersect ANY member's head/face rectangle [x-16, y, x+16, y+48].
    for (const h of tags) {
      const headRect = headFaceRect(Math.round(h.x), Math.round(h.y), 16);
      assert.equal(
        hits(box, headRect),
        false,
        `${p.id} (${p.size}, ${box.left}..${box.right}, ${box.top}..${box.bottom}) covers ${h.id}'s head/face (${headRect.left}..${headRect.right}, ${headRect.top}..${headRect.bottom})`,
      );
    }
  }
});

test('U-P6 #1: extreme narrow stage (inspector open at 346px and min 220px) keeps 20 tags/badges inside canvas and room', () => {
  // Reproduces main-light-1440-dock-inspector where the 3D stage is squeezed to ~346px wide.
  const narrow346 = { viewWidth: 346, viewHeight: 760 };
  const obs346: Rect[] = [
    { left: 0, top: 0, right: 346, bottom: 104 },
    { left: 12, top: 712, right: 334, bottom: 750 },
  ];
  const room346: Rect = { left: 32, top: 340, right: 314, bottom: 560 };
  const tags346: TagInput[] = Array.from({ length: 20 }, (_, i) => {
    const col = i % 5;
    const row = Math.floor(i / 5);
    const x = 66 + col * 52 + (row % 2) * 8;
    const y = 376 + row * 42;
    const priority = i < 3 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('n' + String(i).padStart(2, '0'), x, y, priority);
  });
  const out346 = layoutTags(tags346, { ...narrow346, obstacles: obs346, roomRect: room346 });
  assert.equal(anyPlacedOverlap(out346, 2), false, 'no overlap at 346px inspector width');
  for (const p of out346) {
    assert.equal(p.visible, true, `${p.id} visible at 346px`);
    const box = placedBox(p);
    assert.ok(box.left >= 8 && box.right <= narrow346.viewWidth - 8, `${p.id} inside 346px canvas X`);
    assert.ok(box.top >= 8 && box.bottom <= narrow346.viewHeight - 8, `${p.id} inside 346px canvas Y`);
    for (const o of obs346) assert.ok(!hits(box, o), `${p.id} off obstacles at 346px`);
    assert.ok(box.left >= room346.left && box.right <= room346.right, `${p.id} (${box.left}..${box.right}) stays inside room X (${room346.left}..${room346.right})`);
    assert.ok(box.top >= room346.top && box.bottom <= room346.bottom, `${p.id} (${box.top}..${box.bottom}) stays inside room Y (${room346.top}..${room346.bottom})`);
  }

  // Extreme minimum visible stage (220px wide): badges still stay inside canvas and room bounds.
  const narrow220 = { viewWidth: 220, viewHeight: 760 };
  const obs220: Rect[] = [
    { left: 0, top: 0, right: 220, bottom: 140 },
    { left: 12, top: 712, right: 208, bottom: 750 },
  ];
  const room220: Rect = { left: 16, top: 340, right: 204, bottom: 560 };
  const tags220: TagInput[] = Array.from({ length: 12 }, (_, i) => {
    const col = i % 4;
    const row = Math.floor(i / 4);
    const x = 42 + col * 42;
    const y = 376 + row * 50;
    const priority = i === 0 ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal;
    return memberTag('m' + String(i).padStart(2, '0'), x, y, priority);
  });
  const out220 = layoutTags(tags220, { ...narrow220, obstacles: obs220, roomRect: room220 });
  assert.equal(anyPlacedOverlap(out220, 2), false, 'no overlap at 220px min stage width');
  for (const p of out220) {
    assert.equal(p.visible, true, `${p.id} visible at 220px`);
    const box = placedBox(p);
    assert.ok(box.left >= 8 && box.right <= narrow220.viewWidth - 8, `${p.id} inside 220px canvas X`);
    assert.ok(box.top >= 8 && box.bottom <= narrow220.viewHeight - 8, `${p.id} inside 220px canvas Y`);
    for (const o of obs220) assert.ok(!hits(box, o), `${p.id} off obstacles at 220px`);
    assert.ok(box.left >= room220.left && box.right <= room220.right, `${p.id} stays inside 220px room X`);
    assert.ok(box.top >= room220.top && box.bottom <= room220.bottom, `${p.id} stays inside 220px room Y`);
  }
});

test('nobody\'s name covers who is being dressed: colleagues in front of them move aside, their own name stays above the head', () => {
  const me = { ...tag('me', 400, 286), visible: true };
  const colleagues = [tag('in-front', 420, 380), tag('beside', 330, 350), tag('below', 390, 420)];
  const shown = figureRect({ x: 400, y: 300 });
  const covering = (obstacles: Rect[]) => layoutTags([me, ...colleagues], { ...view, obstacles })
    .filter(p => p.visible && p.left < shown.right && shown.left < p.left + 120 && p.top < shown.bottom && shown.top < p.top + 36).map(p => p.id);
  assert.ok(covering([]).length >= 2, 'they would cover them');
  assert.deepEqual(covering([shown]), []);
  const own = layoutTags([me, ...colleagues], { ...view, obstacles: [shown] }).find(p => p.id === 'me')!;
  assert.ok(own.visible && own.top + 36 <= 300);
});

test('NP1: the whole tag of the hovered member covers their own tag wherever that is, inside the view and off the controls where it can be', () => {
  const v = { viewWidth: 560, viewHeight: 420 };
  const bar: Rect = { left: 0, top: 0, right: 560, bottom: 90 };
  const full = { width: 180, height: 41 };
  for (const own of [{ width: 30, height: 30 }, { width: 120, height: 24 }, { ...full }]) {
    for (let left = 8; left + own.width <= 552; left += 7) {
      for (let top = 92; top + own.height <= 412; top += 5) {
        for (const down of [false, true]) {
          const p = raisedPlace({ left, top, ...own }, full, { ...v, obstacles: [bar], down });
          assert.ok(p.left <= left && p.top <= top && p.left + full.width >= left + own.width && p.top + full.height >= top + own.height, `covers ${left},${top}`);
          assert.ok(p.left >= 8 && p.left + full.width <= 552 && p.top >= 90 && p.top + full.height <= 412, `inside at ${left},${top}: ${p.left},${p.top}`);
        }
      }
    }
  }
  // A view too small for it: covering comes first.
  assert.deepEqual(raisedPlace({ left: 8, top: 8, width: 30, height: 30 }, full, { viewWidth: 100, viewHeight: 40 }), { left: 8, top: 8 });
  assert.deepEqual(raisedPlace({ left: 200, top: 200, width: 30, height: 30 }, full, v), { left: 125, top: 189 }, 'over the middle, upwards');
  assert.deepEqual(raisedPlace({ left: 200, top: 200, width: 30, height: 30 }, full, { ...v, down: true }), { left: 125, top: 200 }, 'downwards below a coin');
});

test('PQ1: .o3d-tag has no backdrop-filter and light/dark tag contrast stays >= old frosted baseline (and >= 4.5:1)', () => {
  const css = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8');
  assert.equal(/backdrop-filter\s*:/i.test(css), false, 'office3d.css must not use backdrop-filter on tags');

  const lightMatch = /\.o3d\s*\{[^}]*--o3d-frost:\s*rgba\(\s*(\d+),\s*(\d+),\s*(\d+),\s*([0-9.]+)\s*\)/s.exec(css);
  const darkMatch = /\[data-theme='dark'\]\s*\.o3d\s*\{[^}]*--o3d-frost:\s*rgba\(\s*(\d+),\s*(\d+),\s*(\d+),\s*([0-9.]+)\s*\)/s.exec(css);
  assert.ok(lightMatch && darkMatch, 'light and dark --o3d-frost rgba values present in office3d.css');
  const toHex = (m: RegExpExecArray) =>
    '#' + [1, 2, 3].map(i => Number(m[i]).toString(16).padStart(2, '0')).join('');
  const lightBg = toHex(lightMatch);
  const lightAlpha = Number(lightMatch[4]);
  const darkBg = toHex(darkMatch);
  const darkAlpha = Number(darkMatch[4]);

  const scenes = ['#ffffff', '#f3e7d6', '#e9dcc7', '#d97757', '#10a37f', '#4285f4', '#000000', '#2b2f3a', '#6b5a48'];
  const checks: Array<[string, string, string, number, number]> = [
    ['light primary', '#0f172a', lightBg, lightAlpha, worstContrast('#0f172a', '#ffffff', 0.88, scenes)],
    ['light secondary', '#334155', lightBg, lightAlpha, worstContrast('#334155', '#ffffff', 0.88, scenes)],
    ['light wait', '#92400e', lightBg, lightAlpha, worstContrast('#92400e', '#ffffff', 0.88, scenes)],
    ['dark primary', '#f1f5f9', darkBg, darkAlpha, worstContrast('#f1f5f9', '#161a23', 0.9, scenes)],
    ['dark secondary', '#cbd5e1', darkBg, darkAlpha, worstContrast('#cbd5e1', '#161a23', 0.9, scenes)],
    ['dark wait', '#fbbf24', darkBg, darkAlpha, worstContrast('#fbbf24', '#161a23', 0.9, scenes)],
  ];
  for (const [label, fg, bg, alpha, prev] of checks) {
    const now = worstContrast(fg, bg, alpha, scenes);
    assert.ok(now >= 4.5, `${label}: contrast ${now.toFixed(2)} < 4.5`);
    assert.ok(now >= prev - 1e-6, `${label}: contrast ${now.toFixed(2)} dropped below old baseline ${prev.toFixed(2)}`);
  }
});
