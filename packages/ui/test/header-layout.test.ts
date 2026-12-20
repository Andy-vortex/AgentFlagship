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

test('header: a subtitle that does not fit drops the project name whole instead of cutting it to 「last…」', () => {
  // At a 585px column (split view in a 1920px window) the full layout leaves the title block about 90px:
  // 「你和 3 位成员」 fits, 「 · last-seat」 does not. One ellipsis over the whole line showed 「你和 3 位成员 · last…」.
  // The subtitle is now a wrapping row clipped to one line, so the project segment either shows in full or
  // moves to the hidden second line; the hover title keeps the whole text and the path.
  const src = readFileSync(new URL('../src/components/ConversationHeader.tsx', import.meta.url), 'utf8');
  const subtitle = src.match(/<p\s[^>]*data-testid="conversation-subtitle"[^>]*>([\s\S]*?)<\/p>/);
  assert.ok(subtitle, 'subtitle element');
  const [open, body] = [subtitle[0].slice(0, subtitle[0].indexOf('>') + 1), subtitle[1]];
  for (const cls of ['h-4', 'leading-[16px]', 'overflow-hidden', 'flex', 'flex-wrap']) assert.match(open, new RegExp(`[" ]${cls.replace(/[[\]]/g, '\\$&')}[" ]`), cls);
  assert.doesNotMatch(open, /\btruncate\b/, 'no ellipsis over the whole subtitle');
  assert.match(open, /title=\{project \? `\$\{who\} · \$\{session\?\.workspacePath\}` : who\}/);
  assert.match(body, /<span className="min-w-0 max-w-full truncate">\{who\}<\/span>/);
  assert.match(body, /\{project && <span className="whitespace-pre">\{` · \$\{project\}`\}<\/span>\}/);
});

test('header: rename input keeps its focus ring inside the box and does not encroach on the avatars', () => {
  const src = readFileSync(new URL('../src/components/ConversationHeader.tsx', import.meta.url), 'utf8');
  const input = src.match(/<input[\s\S]*?data-testid=\{`session-title-input-\$\{surface\}`\}[\s\S]*?\/>/);
  assert.ok(input, 'rename input');
  assert.match(input[0], /focus-visible:outline-offset-\[-2px\]/);
  const headerEditor = src.match(/<SessionTitleEditor[^>]*surface="header"[^>]*\/>/);
  assert.ok(headerEditor, 'header title editor');
  assert.doesNotMatch(headerEditor[0], /-ml-1\b/);
});

test('U-P6 #3: +N overflow pill sits outside the negative-margin avatar stack with positive spacing and standard caption size', () => {
  const src = readFileSync(new URL('../src/components/ConversationHeader.tsx', import.meta.url), 'utf8');
  const avatarGroup = src.match(/\{layout\.avatars && present\.length > 0 && \([\s\S]*?conversation-avatar-overflow[\s\S]*?\)\}/)?.[0];
  assert.ok(avatarGroup, 'avatar group with overflow pill exists');
  // The -space-x-* stack must wrap only the avatars, closing BEFORE the overflow pill renders.
  const stackCloseIdx = avatarGroup.indexOf('</span>');
  const overflowIdx = avatarGroup.indexOf('conversation-avatar-overflow');
  assert.ok(stackCloseIdx > 0 && stackCloseIdx < overflowIdx, 'negative-margin avatar stack closes before +N pill');
  const pillTag = avatarGroup.match(/<span[^>]*data-testid="conversation-avatar-overflow"[^>]*>/)?.[0];
  assert.ok(pillTag, '+N overflow pill element exists');
  assert.match(pillTag, /\bml-(?:1|1\.5|2)\b/, '+N pill has positive left margin separating it from the 3rd avatar');
  assert.match(pillTag, /\btext-ao-caption\b/, '+N pill uses standard caption type scale token');
  assert.doesNotMatch(pillTag, /\btext-\[/, '+N pill does not use arbitrary font size');
});
