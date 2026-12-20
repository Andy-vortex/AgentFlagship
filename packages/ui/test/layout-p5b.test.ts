// Block U-P5b: layout third round (inspector drawer anchor & yield, 7-member header avatar cap + icon collapse,
// settings nav left padding, narrow DeskInbox non-truncating mode, narrow composer hint phrase wrapping).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import {
  DOCKED_STAGE_HEADER_HEIGHT,
  INBOX_COMPACT_MAX_WIDTH,
  TOP_BAR_HEIGHT,
  deskInboxBounds,
  deskInboxLayoutMode,
  dockedStageWidthPx,
  inspectorDrawerLayout,
} from '../src/utils/layoutBounds.ts';
import {
  HEADER_AVATARS_MIN_WIDTH,
  HEADER_LABELS_MIN_WIDTH,
  HEADER_LABELS_MIN_WIDTH_CROWDED,
  HEADER_MAX_AVATARS,
  headerAvatarSlice,
  headerLayout,
} from '../src/utils/headerLayout.ts';
import { UI_TERMS, joinWithName } from '../src/components/uiNames.ts';
import { sendHint, sendHintSegments } from '../src/utils/teamVoice.ts';

const src = (rel: string) => readFileSync(new URL('../src/' + rel, import.meta.url), 'utf8');

// ── 1. Inspector drawer anchored below docked workspace header & stage yields horizontally ────────
test('inspector drawer: anchors below docked workspace header and yields stage width at 1440 / 1024', () => {
  // 1440px with docked workspace (56%): header is 40..82px, drawer starts at 82px and never covers 小窗/关闭
  const stage1440 = dockedStageWidthPx(1440, 56);
  const lay1440 = inspectorDrawerLayout({
    viewportWidth: 1440,
    inspectorWidthPx: 460,
    stageDocked: true,
    stageWidthPx: stage1440,
  });
  assert.equal(lay1440.topOffset, TOP_BAR_HEIGHT + DOCKED_STAGE_HEADER_HEIGHT);
  assert.equal(lay1440.topOffset, 82);
  assert.equal(lay1440.drawerWidth, 460);
  assert.equal(lay1440.stageYieldWidth, 460);
  // Remaining stage area to the left of the drawer stays usable (>= 220px) and never overlaps the drawer
  const visibleStage1440 = stage1440 - lay1440.stageYieldWidth;
  assert.ok(visibleStage1440 >= 220, `1440 visible stage width: ${visibleStage1440}`);

  // 1024px with docked workspace (56%): drawer caps width so stage still keeps >= 220px
  const stage1024 = dockedStageWidthPx(1024, 56);
  const lay1024 = inspectorDrawerLayout({
    viewportWidth: 1024,
    inspectorWidthPx: 460,
    stageDocked: true,
    stageWidthPx: stage1024,
  });
  assert.equal(lay1024.topOffset, 82);
  assert.ok(lay1024.drawerWidth >= 320);
  assert.ok(stage1024 - lay1024.stageYieldWidth >= 220, `1024 visible stage width: ${stage1024 - lay1024.stageYieldWidth}`);

  // Without docked workspace: drawer anchors below TopBar (40px) and needs no stage yield
  const layNoDock = inspectorDrawerLayout({
    viewportWidth: 1280,
    inspectorWidthPx: 460,
    stageDocked: false,
  });
  assert.equal(layNoDock.topOffset, TOP_BAR_HEIGHT);
  assert.equal(layNoDock.stageYieldWidth, 0);

  // Wiring check in App.tsx and FloatingWorkspaceWindow.tsx
  const app = src('App.tsx');
  assert.match(app, /inspectorDrawerLayout\(/);
  assert.match(app, /top-\[82px\]/);
  const floatWin = src('components/FloatingWorkspaceWindow.tsx');
  assert.match(floatWin, /inspectorDrawerLayout\(/);
  assert.match(floatWin, /docked-stage-inspector-yield/);
});

// ── 2. 1440px 7-member conversation header: avatar cap + +N and icon collapse ─────────────────────
test('header: caps stacked avatars at 3 with +N overflow and collapses labels at 1440 docked with 7 members', () => {
  assert.equal(HEADER_MAX_AVATARS, 3);
  assert.deepEqual(headerAvatarSlice(0), { shown: 0, overflow: 0 });
  assert.deepEqual(headerAvatarSlice(3), { shown: 3, overflow: 0 });
  assert.deepEqual(headerAvatarSlice(4), { shown: 3, overflow: 1 });
  assert.deepEqual(headerAvatarSlice(7), { shown: 3, overflow: 4 });

  // At 1440 docked (header width ≈ 611px):
  // - 3 members keeps labels + avatars (unchanged)
  assert.deepEqual(headerLayout(611, 3), { labels: true, avatars: true, tight: false });
  // - 7 members collapses view tabs + 「过程」 to icons so 「默认工作区」 stays intact
  assert.ok(HEADER_LABELS_MIN_WIDTH_CROWDED > HEADER_LABELS_MIN_WIDTH);
  assert.deepEqual(headerLayout(611, 7), { labels: false, avatars: true, tight: false });
  // - wide undocked 1440 (header width ≈ 1180px) with 7 members still shows labels
  assert.deepEqual(headerLayout(1180, 7), { labels: true, avatars: true, tight: false });
  // - 1024 narrow column keeps existing behavior
  assert.deepEqual(headerLayout(HEADER_AVATARS_MIN_WIDTH - 1, 7), { labels: false, avatars: false, tight: true });

  const hdr = src('components/ConversationHeader.tsx');
  assert.match(hdr, /headerAvatarSlice\(/);
  assert.match(hdr, /conversation-avatar-overflow/);
  assert.match(hdr, /headerLayout\(headerWidth,\s*present\.length\)/);
});

// ── 3. Settings modal left nav reserves horizontal padding on both sides for the 4px focus ring ───
test('settings nav: left scroll container keeps >= 6px left and right padding so the blue focus ring is never clipped', () => {
  const settings = src('components/SettingsModal.tsx');
  const navBlock = settings.match(/<nav aria-label="设置分类"[\s\S]{0,400}/);
  assert.ok(navBlock, 'settings nav element');
  assert.match(navBlock[0], /\bpx-1\.5\b/, 'scroll container has 6px horizontal padding on both left and right');
  assert.doesNotMatch(navBlock[0], /\bpx-0\.5\b/, 'removed cramped 2px horizontal padding that clipped left focus ring');
});

// ── 4. Narrow DeskInbox (1024 shop / wardrobe) switches to compact non-truncating layout ──────────
test('desk inbox: 1024px with shop/wardrobe enters compact mode and CSS prevents 「等你处…」 truncation', () => {
  // 1024 docked stage (574px) with 360px shop/wardrobe panel leaves 182px -> compact mode
  const withShop = deskInboxBounds(574, 1024, 652);
  assert.equal(withShop.availableWidth, 182);
  assert.equal(deskInboxLayoutMode(withShop.availableWidth), 'compact');
  assert.equal(deskInboxLayoutMode(INBOX_COMPACT_MAX_WIDTH), 'compact');
  assert.equal(deskInboxLayoutMode(INBOX_COMPACT_MAX_WIDTH + 1), 'full');

  // Full width (no panel) stays in full mode
  const full = deskInboxBounds(574, 1024, null);
  assert.equal(deskInboxLayoutMode(full.availableWidth), 'full');

  // CSS rules live in index.css (without touching office3d/) and prevent title truncation
  const css = src('index.css');
  assert.match(css, /\.o3d\s+\.o3d-inbox\b[\s\S]*?container-type:\s*inline-size/);
  assert.match(css, /\.o3d\s+\.o3d-inbox__title\b[\s\S]*?flex:\s*0\s+0\s+auto/);
  assert.match(css, /@container\s*\(max-width:\s*240px\)/);
});

// ── 5. Narrow composer hint wraps by phrase using UI_TERMS, never mid-word (先出方 / 案) ──────────
test('composer hint: phrases come from UI_TERMS, join cleanly, and render as nowrap phrase spans', () => {
  assert.equal(UI_TERMS.composerHintApprovalLead, '动手前，');
  assert.equal(UI_TERMS.composerHintApprovalAction, '先出方案，');
  assert.equal(UI_TERMS.composerHintApprovalConfirm, '你点头再做');
  assert.equal(UI_TERMS.composerHintDirectLead, '动手前不出方案，');
  assert.equal(UI_TERMS.composerHintDirectAction, '直接分派');
  assert.equal(UI_TERMS.composerHintNoLeader, '还没有能带队的成员，先去添加一位');

  const approvalSegs = sendHintSegments('Claude Code', true);
  assert.deepEqual(approvalSegs, ['动手前，', 'Claude Code', '先出方案，', '你点头再做']);
  assert.equal(joinWithName(approvalSegs), sendHint('Claude Code', true));
  assert.equal(sendHint('Claude Code', true), '动手前，Claude Code 先出方案，你点头再做');

  const directSegs = sendHintSegments('Claude Code', false);
  assert.deepEqual(directSegs, ['动手前不出方案，', 'Claude Code', '直接分派']);
  assert.equal(joinWithName(directSegs), sendHint('Claude Code', false));
  assert.equal(sendHint('Claude Code', false), '动手前不出方案，Claude Code 直接分派');

  assert.deepEqual(sendHintSegments(undefined, true), [UI_TERMS.composerHintNoLeader]);

  const composer = src('components/Composer.tsx');
  assert.match(composer, /sendHintSegments\(/);
  assert.match(composer, /whitespace-nowrap/);
});
