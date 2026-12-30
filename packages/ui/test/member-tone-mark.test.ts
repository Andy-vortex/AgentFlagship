// The user is colour-blind: the sign of each state at a member has an outline of its own and a name, wherever it is drawn.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createElement as h } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { TONE_MARKS } = await vite.ssrLoadModule('/src/components/MemberToneMark.tsx');
const { MemberAvatar } = await vite.ssrLoadModule('/src/components/MemberAvatar.tsx');

const agent = { id: 'codex', name: 'codex', kind: 'cli' };
const avatar = (tone?: string) => renderToStaticMarkup(h(MemberAvatar, { agent, size: 'lg', tone }));
/** What is drawn, without anything that only colours, sizes or moves it. */
const outline = (svg: string) => [...svg.matchAll(/<(path|rect|circle|line|polygon|polyline|ellipse)\b[^>]*>/g)].map((m) => m[0]).join('')
  .replace(/ (class|style|fill|stroke|opacity)="[^"]*"/g, '');
const shown = Object.entries(TONE_MARKS as Record<string, { name: string } | null>).filter(([, mark]) => mark).map(([tone]) => tone);

test('every state with a sign has a shape and a name of its own', () => {
  for (const tone of ['working', 'waiting', 'waitingOthers', 'failed', 'paused', 'partly']) assert.ok(shown.includes(tone), tone);
  const shapes = new Map<string, string>();
  const names = new Map<string, string>();
  for (const tone of shown) {
    const mark = avatar(tone).match(/<span role="img"[^]*?<\/svg><\/span>/)?.[0] ?? '';
    const shape = outline(mark);
    assert.ok(shape, `${tone}: drawn, not only a spot of colour`);
    assert.equal(shapes.get(shape), undefined, `${tone} looks like ${shapes.get(shape)} without its colour`);
    shapes.set(shape, tone);
    const name = mark.match(/aria-label="([^"]+)"/)?.[1] ?? '';
    assert.ok(name, `${tone}: has a name`);
    assert.equal(names.get(name), undefined, `${tone} is called like ${names.get(name)}`);
    names.set(name, tone);
    assert.equal(mark.match(/title="([^"]+)"/)?.[1], name, `${tone}: the same name on hover`);
  }
});

test('who is not there is struck through, and nobody else: a paler picture alone tells it to nobody', () => {
  const line = (html: string) => html.match(/<svg data-absent[^]*?<\/svg>/)?.[0];
  const [halo, stroke] = [...(line(avatar('absent')) ?? '').matchAll(/<path d="([^"]+)" stroke="([^"]+)" stroke-width="([\d.]+)"/g)].map((m) => m.slice(1));
  assert.equal(halo[0], stroke[0]);
  assert.ok(Number(halo[2]) > Number(stroke[2]) && halo[1] !== stroke[1], 'set off from the picture');
  for (const tone of [undefined, 'idle', 'done', ...shown]) assert.equal(line(avatar(tone)), undefined, String(tone));
});

test('the sign can be read out: nothing around it is hidden, and the picture of the tool is', () => {
  const html = avatar('failed');
  assert.match(html, /^<span class=/, 'the avatar itself is not hidden');
  assert.match(html, /^<span [^>]*><span aria-hidden="true"/);
  for (const tone of [undefined, 'idle', 'done', 'absent']) assert.doesNotMatch(avatar(tone), /role="img" aria-label/, String(tone));
});
