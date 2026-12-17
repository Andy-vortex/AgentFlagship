import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync, readdirSync, statSync } from 'node:fs';

// The UI uses exactly four text sizes, defined once in index.css and mapped in tailwind.config.js.
// Hierarchy beyond these four comes from weight and colour only.
const root = new URL('../packages/ui/', import.meta.url);
const SCALE = { caption: '11px', body: '12.5px', title: '14px', heading: '16px' };
// The terminal font size is an xterm.js option, not page text; it is outside the scale on purpose.
const FONT_SIZE_OPTION_ALLOWED = new Set(['src/components/InspectorPane.tsx']);

function sourceFiles(dir, base = '') {
  const out = [];
  for (const name of readdirSync(new URL(dir, root))) {
    const rel = base + name;
    if (rel === 'vendor') continue; // the bundled 3D scene is third-party code
    const url = new URL(dir + name, root);
    if (statSync(url).isDirectory()) out.push(...sourceFiles(dir + name + '/', rel + '/'));
    else if (/\.(tsx?|css)$/.test(name)) out.push(rel);
  }
  return out;
}

test('ui type scale: the four size tokens are defined once', () => {
  const css = readFileSync(new URL('src/index.css', root), 'utf8');
  for (const [name, px] of Object.entries(SCALE)) {
    assert.equal(css.match(new RegExp('--ao-fs-' + name + ':\\s*([^;]+);'))?.[1], px, name);
  }
  assert.equal(css.match(/--ao-fs-[a-z]+:/g).length, 4);
  const config = readFileSync(new URL('tailwind.config.js', root), 'utf8');
  const sizes = config.match(/fontSize:\s*\{([^}]*)\}/)?.[1] ?? '';
  assert.deepEqual([...sizes.matchAll(/'(ao-[a-z]+)'/g)].map(m => m[1]),
    Object.keys(SCALE).map(name => 'ao-' + name));
});

test('ui type scale: no text size outside the four tokens in packages/ui/src', () => {
  const problems = [];
  for (const rel of sourceFiles('src/', '')) {
    const text = readFileSync(new URL('src/' + rel, root), 'utf8');
    text.split('\n').forEach((line, i) => {
      const at = 'src/' + rel + ':' + (i + 1);
      if (rel.endsWith('.css')) {
        for (const m of line.matchAll(/font-size:\s*([^;]+);/g)) {
          if (!/^var\(--ao-fs-(caption|body|title|heading)\)$/.test(m[1].trim()) && m[1].trim() !== 'inherit') problems.push(at + ' ' + m[0]);
        }
        if (/^\s*font:\s/.test(line)) problems.push(at + ' font shorthand');
        return;
      }
      for (const m of line.matchAll(/(?<![\w-])text-\[[^\]]*\d(px|rem|em|%)?\]/g)) problems.push(at + ' ' + m[0]);
      for (const m of line.matchAll(/(?<![\w-])text-(xs|sm|base|lg|xl|[2-9]xl)(?![\w-])/g)) problems.push(at + ' ' + m[0]);
      for (const m of line.matchAll(/(?<![\w-])text-ao-([a-z]+)(?![\w-])/g)) {
        if (/^(caption|body|title|heading)$/.test(m[1])) continue;
        if (!/^(primary|secondary|muted|accent|btn-text)$/.test(m[1])) problems.push(at + ' ' + m[0]);
      }
      if (/\bfontSize\s*:/.test(line) && !FONT_SIZE_OPTION_ALLOWED.has('src/' + rel)) problems.push(at + ' fontSize');
      if (/font-size\s*:/.test(line)) problems.push(at + ' inline font-size');
    });
  }
  assert.deepEqual(problems, [], 'use text-ao-caption / text-ao-body / text-ao-title / text-ao-heading');
});
