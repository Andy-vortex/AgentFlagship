import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { HEADER_AVATARS_MIN_WIDTH, HEADER_LABELS_MIN_WIDTH, headerLayout } from '../src/utils/headerLayout.ts';

test('header: a wide chat column shows labels and avatars', () => {
  assert.deepEqual(headerLayout(1180), { labels: true, avatars: true, tight: false });
  assert.deepEqual(headerLayout(HEADER_LABELS_MIN_WIDTH), { labels: true, avatars: true, tight: false });
});

test('header: below the label breakpoint the view tabs and 「过程」 collapse to icons', () => {
  assert.deepEqual(headerLayout(HEADER_LABELS_MIN_WIDTH - 1), { labels: false, avatars: true, tight: false });
  assert.deepEqual(headerLayout(HEADER_AVATARS_MIN_WIDTH), { labels: false, avatars: true, tight: false });
});

test('header: the split-view column (about 375px at a 1440px window) drops the avatars as well', () => {
  // 1440 window − 260 left rail − the docked workbench (56% default) leaves the chat column ≈ 375–520px.
  assert.deepEqual(headerLayout(375), { labels: false, avatars: false, tight: true });
  assert.deepEqual(headerLayout(HEADER_AVATARS_MIN_WIDTH - 1), { labels: false, avatars: false, tight: true });
  assert.deepEqual(headerLayout(0), { labels: false, avatars: false, tight: true });
});

test('header: the layout only ever loses parts as the column narrows', () => {
  let previous = headerLayout(2000);
  for (let w = 2000; w >= 0; w -= 5) {
    const next = headerLayout(w);
    assert.ok(!next.labels || previous.labels, 'labels came back at ' + w);
    assert.ok(!next.avatars || previous.avatars, 'avatars came back at ' + w);
    assert.ok(next.tight || !previous.tight, 'spacing loosened at ' + w);
    previous = next;
  }
  assert.ok(HEADER_AVATARS_MIN_WIDTH < HEADER_LABELS_MIN_WIDTH);
});

test('header: before the first measurement it renders the full layout', () => {
  assert.deepEqual(headerLayout(null), { labels: true, avatars: true, tight: false });
  assert.deepEqual(headerLayout(Number.NaN), { labels: true, avatars: true, tight: false });
});

test('header: the conversation header follows its own width, not window breakpoints', () => {
  // The header sits in a column that the docked workbench and the process pane narrow while the
  // window stays wide, so sm:/md:/lg: classes would decide from the wrong width.
  const src = readFileSync(new URL('../src/components/ConversationHeader.tsx', import.meta.url), 'utf8');
  assert.deepEqual(src.match(/(?<![\w-])(sm|md|lg|xl|2xl):[\w[\]-]+/g) ?? [], []);
  assert.match(src, /headerLayout\(/);
});
