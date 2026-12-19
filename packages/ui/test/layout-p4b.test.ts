// Block U-P4b: layout & occlusion rules (floating window bounds/title, single-column toasts,
// DeskInbox width & panel scroll hint, left rail auto-collapse & composer hint, split flow height).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import {
  FLOAT_HEADER_GAP,
  clampFloatRect,
  defaultFloatRect,
  deskInboxBounds,
  floatingPlayfield,
  floatingWindowTitle,
  shouldAutoCollapseLeftRail,
  splitFlowHeightPercent,
  type Rect,
} from '../src/utils/layoutBounds.ts';
import { nextToastPlace, placeToasts, type Box } from '../src/utils/toastPlacement.ts';
import { sendHint } from '../src/utils/teamVoice.ts';

const src = (rel: string) => readFileSync(new URL('../src/' + rel, import.meta.url), 'utf8');

const rectToBox = (r: Rect): Box => ({ left: r.left, top: r.top, right: r.left + r.width, bottom: r.top + r.height });
const overlaps = (a: Box, b: Box) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
const box = (left: number, top: number, right: number, bottom: number): Box => ({ left, top, right, bottom });

// ── 1. Floating window never covers conversation header ────────────────────────────────────────────
test('floating window: 1024x768 and 1440x900 default, drag, resize and shrink stay below conversation header and inside workspace', () => {
  const cases = [
    { name: '1024x768', workspace: { top: 40, left: 52, width: 972, height: 728 }, header: box(52, 40, 1024, 88) },
    { name: '1440x900', workspace: { top: 40, left: 260, width: 1180, height: 860 }, header: box(260, 40, 1440, 88) },
  ];
  for (const c of cases) {
    const playfield = floatingPlayfield(c.workspace, c.header.bottom);
    assert.ok(playfield.top >= c.header.bottom + FLOAT_HEADER_GAP, `${c.name}: playfield top leaves 8px gap`);

    const def = defaultFloatRect(playfield);
    const defBox = rectToBox(def);
    assert.ok(!overlaps(defBox, c.header), `${c.name}: default overlaps header: ${JSON.stringify(defBox)}`);
    assert.ok(defBox.top >= c.header.bottom + FLOAT_HEADER_GAP, `${c.name}: default top below header+8`);
    assert.ok(
      defBox.left >= c.workspace.left &&
        defBox.right <= c.workspace.left + c.workspace.width &&
        defBox.bottom <= c.workspace.top + c.workspace.height,
      `${c.name}: default stays inside workspace`,
    );

    // Dragging way up / left / right / down is clamped into playfield
    const draggedUp = clampFloatRect({ ...def, top: c.workspace.top - 100, left: c.workspace.left - 200 }, playfield);
    assert.ok(!overlaps(rectToBox(draggedUp), c.header), `${c.name}: drag up stays below header`);
    assert.ok(draggedUp.top >= c.header.bottom + FLOAT_HEADER_GAP);
    assert.ok(draggedUp.left >= playfield.left);

    const draggedDownRight = clampFloatRect({ ...def, top: 2000, left: 3000 }, playfield);
    assert.ok(draggedDownRight.left + draggedDownRight.width <= c.workspace.left + c.workspace.width);
    assert.ok(draggedDownRight.top + draggedDownRight.height <= c.workspace.top + c.workspace.height);

    // Oversized resize is clamped into playfield
    const resized = clampFloatRect({ ...def, width: 3000, height: 2000 }, playfield);
    assert.ok(resized.top >= c.header.bottom + FLOAT_HEADER_GAP);
    assert.ok(resized.left + resized.width <= c.workspace.left + c.workspace.width);
    assert.ok(resized.top + resized.height <= c.workspace.top + c.workspace.height);
  }

  // Shrinking from 1440x900 to 1024x768 recovers the window into the smaller playfield
  const smallWorkspace = { top: 40, left: 52, width: 972, height: 728 };
  const smallHeader = box(52, 40, 1024, 88);
  const smallPlayfield = floatingPlayfield(smallWorkspace, smallHeader.bottom);
  const largeRect = { left: 400, top: 120, width: 1040, height: 680 };
  const recovered = clampFloatRect(largeRect, smallPlayfield);
  assert.ok(!overlaps(rectToBox(recovered), smallHeader));
  assert.ok(recovered.left + recovered.width <= smallWorkspace.left + smallWorkspace.width);
  assert.ok(recovered.top + recovered.height <= smallWorkspace.top + smallWorkspace.height);
});

// ── 2. Toast placement never crosses column boundary ───────────────────────────────────────────────
test('toasts: 1024px split columns keep toast inside one column, preferring stage above inbox and width <= colWidth - 24', () => {
  const vp = { width: 1024, height: 768 };
  const chatCol = box(52, 40, 450, 768);
  const stageCol = box(450, 40, 1024, 768);
  const dividerX = 450;
  const inbox = box(462, 712, 1012, 756);
  const composer = box(68, 630, 434, 752);

  // Stage is free above inbox -> placed inside stage column, above inbox, never crossing dividerX
  const r1 = placeToasts({
    viewport: vp,
    size: { width: 400, height: 52 },
    avoid: [inbox, composer],
    columns: { stage: stageCol, chat: chatCol, inbox },
  });
  const w1 = r1.width ?? 400;
  const h1 = r1.width && r1.width < 400 ? 52 + 22 : 52;
  const t1 = box(vp.width - r1.right - w1, vp.height - r1.bottom - h1, vp.width - r1.right, vp.height - r1.bottom);
  assert.ok(t1.left >= dividerX && t1.right <= stageCol.right, `stays in stage column: ${JSON.stringify(t1)}`);
  assert.ok(t1.bottom <= inbox.top, `above inbox: ${JSON.stringify(t1)}`);
  assert.ok(w1 <= stageCol.right - stageCol.left - 24);

  // Stage is crowded (side panel + tags) -> falls back to chat column, stays completely left of dividerX and <= chatWidth - 24
  const panel = box(652, 96, 1012, 756);
  const tags: Box[] = [];
  for (let y = 100; y < 700; y += 44) tags.push(box(462, y, 648, y + 36));
  const r2 = placeToasts({
    viewport: vp,
    size: { width: 400, height: 52 },
    avoid: [inbox, composer, panel, ...tags],
    columns: { stage: stageCol, chat: chatCol, inbox },
  });
  const w2 = r2.width ?? 400;
  const h2 = r2.width && r2.width < 400 ? 52 + 22 : 52;
  const t2 = box(vp.width - r2.right - w2, vp.height - r2.bottom - h2, vp.width - r2.right, vp.height - r2.bottom);
  assert.ok(t2.left >= chatCol.left && t2.right <= dividerX, `stays in chat column without crossing divider: ${JSON.stringify(t2)}`);
  assert.ok(w2 <= chatCol.right - chatCol.left - 24, `width respects chat column - 24: ${w2}`);
  assert.ok(!overlaps(t2, composer));

  // nextToastPlace moves out of a cross-column spot even if avoid count is 0
  const crossSpot = { right: 420, bottom: 144 }; // at 1024px with w=400 -> [204, 604], crosses 450!
  const moved = nextToastPlace(crossSpot, {
    viewport: vp,
    size: { width: 400, height: 52 },
    avoid: [inbox, composer],
    columns: { stage: stageCol, chat: chatCol, inbox },
  });
  assert.notDeepEqual(moved, crossSpot);
});

// ── 3. DeskInbox width shrinks for side panels + 3 panels have consistent scroll hint ──────────────
test('desk inbox: available width stops 8px left of an open side panel, and uses full width when closed', () => {
  // Container [450, 1024] (width 574), no panel
  const full = deskInboxBounds(574, 1024, null);
  assert.equal(full.rightInset, 12);
  assert.equal(full.availableWidth, 550);

  // Arrange panel 300px wide at right:12 -> panelLeft = 1024 - 12 - 300 = 712
  const withArrange = deskInboxBounds(574, 1024, 712);
  assert.equal(withArrange.rightInset, 320); // 1024 - 712 + 8
  assert.equal(withArrange.availableWidth, 242); // 574 - 12 - 320

  // Shop / wardrobe 360px wide at right:12 -> panelLeft = 1024 - 12 - 360 = 652
  const withShop = deskInboxBounds(574, 1024, 652);
  assert.equal(withShop.rightInset, 380); // 1024 - 652 + 8
  assert.equal(withShop.availableWidth, 182); // 574 - 12 - 380
  // Right edge of inbox is containerRight - rightInset = 644 <= panelLeft - 8 (644)
  assert.equal(1024 - withShop.rightInset, 652 - 8);
});

test('side panels: ArrangePanel, WardrobePanel and ShopPanel all use the shared scroll hint class', () => {
  for (const file of ['office3d/ui/ArrangePanel.tsx', 'office3d/ui/WardrobePanel.tsx', 'components/world/ShopPanel.tsx']) {
    assert.match(src(file), /\bao-panel-scroll\b/, `${file} uses ao-panel-scroll`);
  }
  const css = src('index.css');
  assert.match(css, /\.ao-panel-scroll\b/);
});

// ── 4. Left rail auto-collapse keeps chat >= 440px + short wrapping composer hint ──────────────────
test('left rail: auto-collapse across 1024 / 1280 / 1440 / 1920 with stage docked on and off', () => {
  // Stage off: only narrow <1280 collapses
  assert.equal(shouldAutoCollapseLeftRail(1024, false, 56), true);
  assert.equal(shouldAutoCollapseLeftRail(1280, false, 56), false);
  assert.equal(shouldAutoCollapseLeftRail(1440, false, 56), false);
  assert.equal(shouldAutoCollapseLeftRail(1920, false, 56), false);

  // Stage docked (56%): 1024, 1280, 1440 would leave chat < 440px -> collapse; 1920 leaves 585px -> keep expanded
  assert.equal(shouldAutoCollapseLeftRail(1024, true, 56), true);
  assert.equal(shouldAutoCollapseLeftRail(1280, true, 56), true);
  assert.equal(shouldAutoCollapseLeftRail(1440, true, 56), true);
  assert.equal(shouldAutoCollapseLeftRail(1920, true, 56), false);

  // Docked width resized: 1440 at 40% leaves 1440 - 260 - 576 = 604 >= 440 -> no collapse; 1920 at 70% leaves 316 < 440 -> collapse
  assert.equal(shouldAutoCollapseLeftRail(1440, true, 40), false);
  assert.equal(shouldAutoCollapseLeftRail(1920, true, 70), true);
});

test('composer hint: shortened copy and allows wrapping to two lines instead of truncating', () => {
  assert.equal(sendHint('Claude Code', true), '动手前，Claude Code 先出方案，你点头再做');
  assert.equal(sendHint('Claude Code', false), '动手前不出方案，Claude Code 直接分派');
  const composer = src('components/Composer.tsx');
  const hintLine = composer.match(/<p id="composer-hint"[^>]*>/);
  assert.ok(hintLine, 'composer-hint element');
  assert.doesNotMatch(hintLine[0], /\btruncate\b/);
  assert.match(hintLine[0], /\bline-clamp-2\b/);
});

// ── 5. Maximized floating window title & aria-label ────────────────────────────────────────────────
test('floating window title: 小窗 vs 铺满 heading and aria-label', () => {
  assert.deepEqual(floatingWindowTitle(false, '办公室'), { heading: '工作台 · 小窗', ariaLabel: '工作台小窗：办公室' });
  assert.deepEqual(floatingWindowTitle(true, '办公室'), { heading: '工作台 · 铺满', ariaLabel: '工作台（铺满）：办公室' });
  assert.deepEqual(floatingWindowTitle(true, '名单'), { heading: '工作台 · 铺满', ariaLabel: '工作台（铺满）：名单' });
});

// ── 6. Split view flowchart height by node count ───────────────────────────────────────────────────
test('split flowchart height: <=3 nodes 30%, 4-8 nodes 40%, >8 nodes 50%, user drag override wins', () => {
  assert.equal(splitFlowHeightPercent(1), 30);
  assert.equal(splitFlowHeightPercent(2), 30);
  assert.equal(splitFlowHeightPercent(3), 30);
  assert.equal(splitFlowHeightPercent(4), 40);
  assert.equal(splitFlowHeightPercent(8), 40);
  assert.equal(splitFlowHeightPercent(9), 50);
  assert.equal(splitFlowHeightPercent(20), 50);

  // User drag override takes precedence and is clamped to [20, 75]
  assert.equal(splitFlowHeightPercent(1, 62), 62);
  assert.equal(splitFlowHeightPercent(10, 25), 25);
  assert.equal(splitFlowHeightPercent(1, 5), 20);
  assert.equal(splitFlowHeightPercent(1, 95), 75);
});
