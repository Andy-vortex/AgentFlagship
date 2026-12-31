// SWSEL: Every selected toggle/radio/tab in the 3D office has a shape mark (checkmark) in addition to colour/fill,
// with >= 3:1 contrast in both light and dark themes. Adding a new aria-pressed/aria-checked/aria-selected control
// in office3d without registering how its shape mark is drawn fails this test.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { contrastRatio, hexToRgb, over, type Rgb } from '../../src/office3d/logic/contrast.ts';

const indexCss = readFileSync(new URL('../../src/index.css', import.meta.url), 'utf8');
const o3dCss = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8');
const office3dDir = new URL('../../src/office3d/', import.meta.url);
const office3dUiDir = new URL('../../src/office3d/ui/', import.meta.url);

const themes = {
  light: indexCss.slice(indexCss.indexOf(':root'), indexCss.indexOf("[data-theme='dark']")),
  dark: indexCss.slice(indexCss.indexOf("[data-theme='dark']")),
};

function token(block: string, name: string): string {
  const value = block.match(new RegExp('--' + name + ':\\s*([^;]+);'))?.[1]?.trim();
  assert.ok(value, `missing token --${name}`);
  return value;
}

function parseColor(raw: string, block: string, surface: Rgb): Rgb {
  const trimmed = raw.trim();
  const varMatch = trimmed.match(/^var\(--([^,)]+)/);
  if (varMatch) return parseColor(token(block, varMatch[1].trim()), block, surface);
  if (trimmed.startsWith('#')) return hexToRgb(trimmed);
  const rgba = trimmed.match(/^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/);
  assert.ok(rgba, `cannot parse colour: ${raw}`);
  const rgb: Rgb = [Number(rgba[1]), Number(rgba[2]), Number(rgba[3])];
  return rgba[4] !== undefined ? over(rgb, Number(rgba[4]), surface) : rgb;
}

/** Extract the body of a CSS rule whose selector list contains `selectorNeedle`. */
function findCssBlock(css: string, selectorNeedle: string): string | null {
  const blocks = css.matchAll(/([^{}]+)\{([^{}]+)\}/g);
  for (const m of blocks) {
    if (m[1].includes(selectorNeedle)) return m[2];
  }
  return null;
}

/** Verify a CSS pseudo-element rule draws a non-empty checkmark shape and return its declared colour. */
function assertCheckmarkRule(css: string, selectorNeedle: string, label: string): string {
  const body = findCssBlock(css, selectorNeedle);
  assert.ok(body, `${label}: missing CSS checkmark rule matching "${selectorNeedle}"`);
  assert.match(body, /content:\s*['"]/, `${label}: checkmark rule must set content`);
  assert.doesNotMatch(body, /content:\s*none\b/, `${label}: checkmark content must not be none`);
  const w = Number(body.match(/\bwidth:\s*([\d.]+)px/)?.[1] ?? 0);
  const h = Number(body.match(/\bheight:\s*([\d.]+)px/)?.[1] ?? 0);
  assert.ok(w > 0 && h > 0, `${label}: checkmark must have positive width and height, got ${w}x${h}`);
  const borderColor = body.match(/border-(?:right|bottom)(?:-color)?:\s*[^;]*?(currentColor|#[0-9a-fA-F]{3,8}|rgba?\([^)]+\)|var\([^)]+\))/)?.[1];
  const bgColor = body.match(/background(?:-color)?:\s*([^;]+)/)?.[1]?.trim();
  const color = borderColor ?? bgColor;
  assert.ok(color, `${label}: checkmark must have a stroke/fill colour`);
  return color;
}

interface ChosenEntry {
  /** Path relative to packages/ui/src/office3d/ */
  file: string;
  /** Unique substring on the same JSX element/line as the aria attribute */
  anchor: string;
  attr: 'aria-pressed' | 'aria-checked' | 'aria-selected';
  /** Where the non-colour shape mark comes from */
  shape:
    | { kind: 'css-btn-check' }
    | { kind: 'css-tab-check' }
    | { kind: 'css-wardrobe-filter-check' }
    | { kind: 'css-wardrobe-tab-check' }
    | { kind: 'tsx-existing'; pattern: RegExp; note: string };
}

/**
 * Exhaustive manifest of every aria-pressed / aria-checked / aria-selected in packages/ui/src/office3d/.
 * Any new occurrence added to Office3DView.tsx or office3d/ui/*.tsx MUST be listed here with its shape source.
 */
const MANIFEST: readonly ChosenEntry[] = [
  { file: 'Office3DView.tsx', anchor: 'office3d-arrange-btn', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'Office3DView.tsx', anchor: 'office3d-shop-btn', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'Office3DView.tsx', anchor: 'office3d-wardrobe-btn', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'Office3DView.tsx', anchor: 'office3d-zone-${zone}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/ArrangePanel.tsx', anchor: 'data-arrange-page={p.id}', attr: 'aria-selected', shape: { kind: 'css-tab-check' } },
  { file: 'ui/ArrangePanel.tsx', anchor: 'config.lightingMode === l.id', attr: 'aria-checked', shape: { kind: 'css-btn-check' } },
  {
    file: 'ui/ArrangePanel.tsx',
    anchor: 'o3d-grid-item__pick',
    attr: 'aria-pressed',
    shape: { kind: 'tsx-existing', pattern: /o3d-grid-item__check[\s\S]{0,80}<Check\b/, note: 'already has Check badge + 选中 · text' },
  },
  { file: 'ui/ArrangePanel.tsx', anchor: 'aria-pressed={zone === null}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/ArrangePanel.tsx', anchor: 'aria-pressed={zone === z.id}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/DecorSection.tsx', anchor: 'aria-pressed={place.isDefault}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/DecorSection.tsx', anchor: 'aria-pressed={c.inUse}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/HabitEditor.tsx', anchor: 'aria-pressed={stored === h.label}', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/HabitEditor.tsx', anchor: "aria-pressed={stored === ''}", attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
  { file: 'ui/WardrobeGrid.tsx', anchor: 'wardrobe-tab-${t.id}', attr: 'aria-selected', shape: { kind: 'css-wardrobe-tab-check' } },
  {
    file: 'ui/WardrobeGrid.tsx',
    anchor: 'o3d-wardrobe__cell',
    attr: 'aria-pressed',
    shape: { kind: 'tsx-existing', pattern: /o3d-wardrobe__mark[\s\S]{0,80}<Check\b/, note: 'already has Check badge on worn and dashed border + 试穿中 on trying' },
  },
  { file: 'ui/WardrobePanel.tsx', anchor: 'wardrobe-filter-${f.id}', attr: 'aria-pressed', shape: { kind: 'css-wardrobe-filter-check' } },
  { file: 'ui/WardrobePanel.tsx', anchor: 'wardrobe-set-try', attr: 'aria-pressed', shape: { kind: 'css-btn-check' } },
];

test('every aria-pressed / aria-checked / aria-selected in office3d is registered in the chosen-shape manifest', () => {
  const files: Array<{ rel: string; text: string }> = [
    { rel: 'Office3DView.tsx', text: readFileSync(new URL('Office3DView.tsx', office3dDir), 'utf8') },
    ...readdirSync(office3dUiDir)
      .filter(f => f.endsWith('.tsx'))
      .sort()
      .map(f => ({ rel: `ui/${f}`, text: readFileSync(new URL(f, office3dUiDir), 'utf8') })),
  ];

  const found: Array<{ file: string; line: number; attr: string; context: string }> = [];
  for (const { rel, text } of files) {
    const lines = text.split('\n');
    lines.forEach((line, idx) => {
      for (const m of line.matchAll(/\b(aria-pressed|aria-checked|aria-selected)=/g)) {
        const start = Math.max(0, idx - 6);
        const end = Math.min(lines.length, idx + 4);
        found.push({ file: rel, line: idx + 1, attr: m[1], context: lines.slice(start, end).join('\n') });
      }
    });
  }

  const matchedManifest = new Set<number>();
  for (const occ of found) {
    const idx = MANIFEST.findIndex((e, i) => !matchedManifest.has(i) && e.file === occ.file && e.attr === occ.attr && occ.context.includes(e.anchor));
    assert.ok(
      idx >= 0,
      `Unregistered ${occ.attr} at ${occ.file}:${occ.line} — add it to chosenShape.test.ts MANIFEST and ensure its selected state has a shape mark, not colour alone`,
    );
    matchedManifest.add(idx);
  }
  assert.equal(matchedManifest.size, MANIFEST.length, 'stale entry in MANIFEST no longer present in source');

  // Verify existing TSX shape marks are still present.
  for (const entry of MANIFEST) {
    if (entry.shape.kind === 'tsx-existing') {
      const text = readFileSync(new URL(entry.file, office3dDir), 'utf8');
      assert.match(text, entry.shape.pattern, `${entry.file} (${entry.anchor}): expected existing TSX shape mark`);
    }
  }
});

test('office3d.css defines checkmark shape rules for all CSS-backed chosen groups (and does not drop decor)', () => {
  const btnCheckColor = assertCheckmarkRule(o3dCss, "[aria-pressed='true']::before", '.o3d-btn[aria-pressed="true"]');
  const radioCheckColor = assertCheckmarkRule(o3dCss, "[aria-checked='true']::before", '.o3d-btn[aria-checked="true"]');
  const tabCheckColor = assertCheckmarkRule(o3dCss, ".o3d-shop-tabs [role='tab'][aria-selected='true']::before", '.o3d-shop-tabs selected tab');
  const filterCheckColor = assertCheckmarkRule(o3dCss, ".o3d-wardrobe__filters button[aria-pressed='true']::before", '.o3d-wardrobe__filters active button');
  const wTabCheckColor = assertCheckmarkRule(o3dCss, ".o3d-wardrobe__tab[aria-selected='true']::before", '.o3d-wardrobe__tab selected tab');

  // Guard against group-specific overrides that accidentally suppress ::before (e.g. .o3d-decor-choices).
  for (const group of ['.o3d-decor-choices', '.o3d-storage-zones', '.o3d-shop-groups', '.o3d-habit__choices', '.o3d-shop-filters', '.o3d-shop-view']) {
    const suppressed = findCssBlock(o3dCss, `${group} .o3d-btn[aria-pressed='true']::before`);
    if (suppressed) {
      assert.doesNotMatch(suppressed, /content:\s*none|display:\s*none/, `${group} must not suppress the checkmark ::before`);
    }
  }

  // Contrast >= 3:1 in both light and dark themes for every checkmark colour against its selected button background.
  const checks: ReadonlyArray<{ label: string; markColor: string; bgToken: string }> = [
    { label: '.o3d-btn[aria-pressed=true] (accent-soft)', markColor: btnCheckColor, bgToken: 'var(--ao-accent-soft)' },
    { label: '.o3d-btn[aria-pressed=true] (bg-active: decor/storage/shop)', markColor: btnCheckColor, bgToken: 'var(--ao-bg-active)' },
    { label: '.o3d-btn[aria-checked=true]', markColor: radioCheckColor, bgToken: 'var(--ao-accent-soft)' },
    { label: '.o3d-shop-tabs[aria-selected=true]', markColor: tabCheckColor, bgToken: 'var(--ao-bg-active)' },
    { label: '.o3d-wardrobe__filters[aria-pressed=true]', markColor: filterCheckColor, bgToken: 'var(--ao-bg-elevated)' },
    { label: '.o3d-wardrobe__tab[aria-selected=true]', markColor: wTabCheckColor, bgToken: 'var(--ao-accent-soft)' },
  ];

  for (const [themeName, block] of Object.entries(themes)) {
    const surface = hexToRgb(token(block, 'ao-bg-surface'));
    const textPrimary = hexToRgb(token(block, 'ao-text-primary'));
    for (const c of checks) {
      const bg = parseColor(c.bgToken, block, surface);
      const fg = c.markColor === 'currentColor' ? textPrimary : parseColor(c.markColor, block, bg);
      const ratio = contrastRatio(fg, bg);
      assert.ok(ratio >= 3, `${themeName} ${c.label}: checkmark contrast ${ratio.toFixed(2)}:1 < 3:1`);
    }
  }
});
