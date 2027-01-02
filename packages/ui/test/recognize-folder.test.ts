// A folder that is not known to be the registered one: told with its place, an icon and words, and one button for it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { RECOGNIZE_LABEL, asksWhoseFolder } from '../src/localFolder/model.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { WhoseFolder } = await vite.ssrLoadModule('/src/components/RecognizeFolder.tsx');

const project = { id: '0123456789ab', path: 'D:\\我的资料\\活动\u202e策划' };
const draw = (state: string, more = {}) => renderToStaticMarkup(React.createElement(WhoseFolder, {
  project, folder: { state, message: '这个位置上现在不是登记时的那个文件夹。', shown: 'abc' }, onAgree() {}, onNotMeant() {}, ...more,
}));

test('the two states are asked about, and only with what the user is shown', () => {
  for (const state of ['otherFolder', 'unsureFolder'] as const) {
    assert.ok(asksWhoseFolder({ state, message: 'x', shown: 'abc' }));
    assert.ok(!asksWhoseFolder({ state, message: 'x' }));
  }
  for (const state of ['there', 'diskAway', 'notThere', 'replaced', 'unreadable', 'noAnswer'] as const) assert.ok(!asksWhoseFolder({ state, message: null }));
  assert.ok(!asksWhoseFolder(null));
});

test('it names the place, says it in words with an icon, and the two icons differ', () => {
  const other = draw('otherFolder'), unsure = draw('unsureFolder');
  for (const html of [other, unsure]) {
    assert.match(html, /不是登记时的那个文件夹/);
    assert.match(html, /D:\\我的资料\\活动\\u202E策划/);
    assert.ok(html.includes(RECOGNIZE_LABEL) && html.includes('data-testid="recognize-folder-yes"'));
    assert.doesNotMatch(html, /text-(red|amber|green)-/);
  }
  const icon = (html: string) => html.match(/<svg[^>]*>([\s\S]*?)<\/svg>/)![1];
  assert.notEqual(icon(other), icon(unsure));
  assert.match(draw('otherFolder', { busy: true }), /recognize-folder-yes"[^>]* disabled=""/);
  assert.match(draw('otherFolder', { notTaken: 'just-changed' }), /没有重新认：/);
});

test('the kernel calls the button by the name it has', () => {
  const kernel = readFileSync(new URL('../../../crates/kernel/src/local/recognize.rs', import.meta.url), 'utf8');
  assert.ok(kernel.includes(`“设置 → 本地文件夹”里点“${RECOGNIZE_LABEL}”`));
});
