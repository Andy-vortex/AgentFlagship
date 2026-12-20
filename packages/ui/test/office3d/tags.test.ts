import assert from 'node:assert/strict';
import test from 'node:test';
import { anyOverlap, estimateRoomRect, layoutTags, rectHitsCircle, roomCoverage, TAG_PRIORITY, type PreviousTag, type Rect, type TagInput, type TagPlacement } from '../../src/office3d/logic/tags.ts';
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

test('U-P4a1: performance — 200 layouts of 20 members finish in under 200ms', () => {
  const { dock, obstacles, roomRect, tags } = make20In560();
  // Warm up JIT
  let prev = new Map<string, PreviousTag>();
  for (let i = 0; i < 5; i++) {
    const r = layoutTags(tags, { ...dock, obstacles, roomRect, previous: prev });
    prev = new Map(r.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  }
  const t0 = performance.now();
  for (let i = 0; i < 200; i++) {
    // Slightly perturb every 10th frame to exercise non-trivial layout work as well.
    const moved = i % 10 === 0 ? tags.map((t, idx) => (idx === 5 ? { ...t, x: t.x + (i % 20 === 0 ? 4 : -4) } : t)) : tags;
    const r = layoutTags(moved, { ...dock, obstacles, roomRect, previous: prev });
    prev = new Map(r.map(p => [p.id, { lift: p.lift, shift: p.shift, compact: p.compact, size: p.size }]));
  }
  const elapsed = performance.now() - t0;
  assert.ok(elapsed < 200, `200 runs of 20 tags took ${elapsed.toFixed(1)}ms (budget: < 200ms)`);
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
  assert.equal(trapped.visible, true, 'trapped minimal tag stays visible');
  assert.equal(trapped.size, 'minimal', 'trapped tag degrades to minimal');
  assert.equal(trapped.lift, 0, 'trapped minimal tag keeps its natural vertical position');
  assert.equal(trapped.shift, 0, 'trapped minimal tag keeps its natural horizontal position');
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
