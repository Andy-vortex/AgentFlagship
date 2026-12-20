import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { GRID_LEGEND, gridCellKinds } from '../../src/office3d/logic/gridMap.ts';
import { contrastRatio, hexToRgb } from '../../src/office3d/logic/contrast.ts';

test('every cell is free, blocked, a placed piece or the selected piece', () => {
  // 4 × 3 grid; the second row's first two cells are blocked.
  const blocked = new Uint8Array([0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0]);
  const kinds = gridCellKinds(4, 3, blocked, [
    { ownedId: 'plant', placement: { ownedId: 'plant', col: 3, row: 0, turns: 0 } },
    { ownedId: 'desk', placement: { ownedId: 'desk', col: 2, row: 1, turns: 1 }, footprint: { w: 1, d: 2 } },
  ], 'desk');
  assert.deepEqual(kinds, [
    'free', 'free', 'free', 'piece',
    'blocked', 'blocked', 'active', 'active',
    'free', 'free', 'free', 'free',
  ]);
  // A piece sticking out of the grid is cut at the edge, nothing is written past it.
  const edge = gridCellKinds(2, 2, new Uint8Array(4), [{ ownedId: 'x', placement: { ownedId: 'x', col: 1, row: 1, turns: 0 }, footprint: { w: 3, d: 3 } }], null);
  assert.deepEqual(edge, ['free', 'free', 'free', 'piece']);
  assert.deepEqual(GRID_LEGEND.map(l => l.kind), ['free', 'blocked', 'piece', 'active', 'target']);
});

// The colours the map uses (office3d.css .o3d-grid-map*), read from the theme variables in index.css.
const css = readFileSync(new URL('../../src/index.css', import.meta.url), 'utf8');
function theme(selector: string): Record<string, string> {
  const start = css.indexOf(selector);
  const block = css.slice(start, css.indexOf('}', start));
  const out: Record<string, string> = {};
  for (const m of block.matchAll(/--(ao-[a-z-]+):\s*(#[0-9a-f]{6})/gi)) out[m[1]] = m[2];
  return out;
}
const map = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8');

for (const [name, vars] of [['light', theme(":root,\n[data-theme='light'] {")], ['dark', theme("[data-theme='dark'] {")]] as const) {
  test(`the grid map's kinds and cursor stay apart in the ${name} theme (3:1, not by colour alone)`, () => {
    const c = (a: string, b: string) => contrastRatio(hexToRgb(vars[a]), hexToRgb(vars[b]));
    const surface = 'ao-bg-surface';
    // Free is the plain surface; blocked draws its hatch, a piece its fill, the selected piece its fill and dot on it.
    assert.ok(c('ao-text-muted', surface) >= 3, 'blocked hatch on free');
    assert.ok(c('ao-text-secondary', surface) >= 3, 'piece fill on free and on the hatch gaps');
    assert.ok(c('ao-accent', surface) >= 3, 'selected fill on free; its surface dot on its fill');
    assert.ok(c(surface, 'ao-text-secondary') >= 3, 'the selected dot on a placed piece');
    // The cursor ring: accent outside, surface inside; one of them stands out on every kind of cell.
    for (const fill of [surface, 'ao-text-muted', 'ao-text-secondary', 'ao-accent']) {
      assert.ok(Math.max(c('ao-accent', fill), c(surface, fill)) >= 3, 'cursor ring on ' + fill);
    }
  });
}

test('the map draws each kind with its texture or symbol, not only a colour', () => {
  assert.match(map, /\.o3d-grid-map__cell--blocked\s*\{[^}]*repeating-linear-gradient\([^}]*var\(--ao-text-muted\)/);
  assert.match(map, /\.o3d-grid-map__cell--piece\s*\{[^}]*var\(--ao-text-secondary\)/);
  assert.match(map, /\.o3d-grid-map__cell--active\s*\{[^}]*radial-gradient\([^}]*var\(--ao-bg-surface\)[^}]*var\(--ao-accent\)/);
  assert.match(map, /\.o3d-grid-map__cell--target\s*\{[^}]*var\(--ao-accent\)[^}]*var\(--ao-bg-surface\)/);
});
