// Asking whether there is WebGL leaves nothing behind (logic/webgl.ts). A page may have 16 contexts; the question was asked
// again each time the view opened, some fourteen times on the first one (it waits for its models before it is mounted), and
// every answer kept one until the garbage was collected: "Too many active WebGL contexts" after a few changes of the page.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { webglAvailable } from '../../src/office3d/logic/webgl.ts';

const g = globalThis as { document?: unknown };
const before = g.document;
afterEach(() => { g.document = before; });

/** A page whose canvases answer to `kinds`; says how many contexts it gave out and how many are still there. */
function page(kinds: readonly string[], extension = true) {
  const contexts: { lost: boolean }[] = [];
  g.document = {
    createElement: () => ({
      getContext: (kind: string) => {
        if (!kinds.includes(kind)) return null;
        const own = { lost: false };
        contexts.push(own);
        return { getExtension: (name: string) => (name === 'WEBGL_lose_context' && extension ? { loseContext: () => { own.lost = true; } } : null) };
      },
    }),
  };
  return { made: () => contexts.length, left: () => contexts.filter((c) => !c.lost).length };
}

test('forty questions leave no context behind', () => {
  for (const kinds of [['webgl2', 'webgl'], ['webgl']]) {
    const p = page(kinds);
    for (let i = 0; i < 40; i++) assert.equal(webglAvailable(), true);
    assert.equal(p.made(), 40);
    assert.equal(p.left(), 0, `${kinds}: contexts still there`);
  }
});

test('without WebGL the answer is no; without the extension it is still yes', () => {
  page([]);
  assert.equal(webglAvailable(), false);
  page(['webgl2'], false);
  assert.equal(webglAvailable(), true);
  g.document = { createElement: () => { throw new Error('no canvas'); } };
  assert.equal(webglAvailable(), false);
});

test('this is the one place that asks for a context by hand', () => {
  const src = new URL('../../src/', import.meta.url);
  const asking = readdirSync(src, { recursive: true, encoding: 'utf8' }).map((f) => f.replaceAll('\\', '/'))
    .filter((f) => /\.tsx?$/.test(f) && /getContext\(\s*['"`](?:experimental-)?webgl/.test(readFileSync(new URL(f, src), 'utf8')));
  assert.deepEqual(asking, ['office3d/logic/webgl.ts']);
});
