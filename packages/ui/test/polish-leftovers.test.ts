// S5-A: the six remaining stage-5 polish items (#18, #24, #13, #11, #20, and #10/#21 leftovers in those six files).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const src = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src');
const read = (rel: string) => readFileSync(path.join(src, rel), 'utf8');

function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, '')
    .replace(/^\s*\/\/.*$/gm, '');
}

function parseHex(hex: string): [number, number, number] {
  const clean = hex.replace('#', '');
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function contrastRatio(fgHex: string, bgHex: string): number {
  const l1 = relativeLuminance(parseHex(fgHex));
  const l2 = relativeLuminance(parseHex(bgHex));
  const [hi, lo] = l1 >= l2 ? [l1, l2] : [l2, l1];
  return (hi + 0.05) / (lo + 0.05);
}

function themeVars(css: string, block: 'light' | 'dark'): Record<string, string> {
  const marker = block === 'light' ? "[data-theme='light']" : "[data-theme='dark']";
  const start = css.indexOf(marker);
  assert.ok(start >= 0, `missing ${marker}`);
  const open = css.indexOf('{', start);
  const close = css.indexOf('}', open);
  const body = css.slice(open + 1, close);
  const vars: Record<string, string> = {};
  for (const m of body.matchAll(/(--ao-[a-z-]+)\s*:\s*(#[0-9a-fA-F]{6})\s*;/g)) {
    vars[m[1]] = m[2];
  }
  return vars;
}

test('#18 HistoryDrawer: measures top from layout via ResizeObserver + CSS variable, never hardcodes 48px or timers', () => {
  const drawer = stripComments(read('components/HistoryDrawer.tsx'));
  assert.doesNotMatch(drawer, /top-\[\d+px\]/, 'must not hardcode a pixel top offset');
  assert.match(drawer, /top-\[var\(--ao-history-drawer-top,0px\)\]/);
  assert.match(drawer, /--ao-history-drawer-top/);
  assert.match(drawer, /getBoundingClientRect\(\)\.top/);
  assert.match(drawer, /ResizeObserver/);
  assert.doesNotMatch(drawer, /\bsetInterval\b|\bsetTimeout\b/, 'must not poll height with timers');
});

test('#24 empty office copy: Lists.tsx and Office3DView.tsx share one exported constant word-for-word', () => {
  const lists = stripComments(read('office3d/ui/Lists.tsx'));
  const view = stripComments(read('office3d/Office3DView.tsx'));
  const match = lists.match(/export const EMPTY_OFFICE_TEXT\s*=\s*'([^']+)'/);
  assert.ok(match, 'Lists.tsx must export EMPTY_OFFICE_TEXT');
  assert.equal(match[1], '办公室里还没有人。装好命令行工具后，成员会来这里坐下。');
  assert.match(lists, /\{EMPTY_OFFICE_TEXT\}/);
  assert.doesNotMatch(lists, /办公室里现在没有人/);
  assert.match(view, /import\s*\{[^}]*\bEMPTY_OFFICE_TEXT\b[^}]*\}\s*from\s*'\.\/ui\/Lists'/);
  assert.match(view, /\{EMPTY_OFFICE_TEXT\}/);
  assert.doesNotMatch(view, /办公室里还没有人|办公室里现在没有人/, 'Office3DView.tsx must use the shared constant');
});

test('#13 OfficeDirectoryView: selected filter tabs show a 2px indicator bar shape alongside aria-selected', () => {
  const dir = stripComments(read('components/OfficeDirectoryView.tsx'));
  assert.match(dir, /data-testid="directory-roster-filter-indicator"/);
  assert.match(dir, /data-testid="directory-ledger-scope-indicator"/);
  assert.match(dir, /data-testid="directory-ledger-status-indicator"/);
  assert.match(dir, /h-\[2px\]\s+rounded-full\s+bg-ao-primary/);
  assert.match(dir, /rosterTabs\.tab\(tab\.id\)/);
});

test('#11 & #20 contrast: CommandPaletteModal and FloatingWorkspaceWindow use theme colors with WCAG >= 4.5 text / >= 3 icon contrast', () => {
  const palette = stripComments(read('components/CommandPaletteModal.tsx'));
  assert.doesNotMatch(palette, /#10B981/i, 'must not hardcode low-contrast #10B981');
  assert.doesNotMatch(palette, /hintColor/, 'must not bypass theme tokens with raw hintColor');
  assert.match(palette, /text-\[var\(--ao-diff-added\)\]/);
  assert.match(palette, /data-testid="command-item-hint"/);

  const floatWin = stripComments(read('components/FloatingWorkspaceWindow.tsx'));
  assert.doesNotMatch(floatWin, /text-emerald-500/, 'must not use low-contrast text-emerald-500');
  assert.match(floatWin, /data-testid="docked-active-badge"/);
  assert.match(floatWin, /data-testid="float-active-badge"/);
  assert.match(floatWin, /border-\[var\(--ao-diff-added\)\]\s+text-\[var\(--ao-diff-added\)\]/);

  const css = read('index.css');
  for (const mode of ['light', 'dark'] as const) {
    const v = themeVars(css, mode);
    const pairs: Array<[string, string, string, number]> = [
      ['diff-added text on canvas', v['--ao-diff-added'], v['--ao-bg-canvas'], 4.5],
      ['secondary text on canvas', v['--ao-text-secondary'], v['--ao-bg-canvas'], 4.5],
      ['secondary text on rail', v['--ao-text-secondary'], v['--ao-bg-rail'], 4.5],
      ['secondary text on elevated', v['--ao-text-secondary'], v['--ao-bg-elevated'], 4.5],
      ['primary text on surface', v['--ao-text-primary'], v['--ao-bg-surface'], 4.5],
      ['primary text on rail', v['--ao-text-primary'], v['--ao-bg-rail'], 4.5],
      ['diff-added border on rail', v['--ao-diff-added'], v['--ao-bg-rail'], 3.0],
      ['accent icon on surface', v['--ao-accent'], v['--ao-bg-surface'], 3.0],
    ];
    for (const [label, fg, bg, min] of pairs) {
      const ratio = contrastRatio(fg, bg);
      assert.ok(ratio >= min, `${mode} ${label} (${fg} on ${bg}) contrast ${ratio.toFixed(2)} < ${min}`);
    }
  }
});

test('#10 & #21 leftovers: the six touched UI files have no 会话 / Checkpoint / Diff / Chinese+ASCII ... in user-visible copy', () => {
  const six = [
    'components/HistoryDrawer.tsx',
    'office3d/ui/Lists.tsx',
    'office3d/Office3DView.tsx',
    'components/OfficeDirectoryView.tsx',
    'components/CommandPaletteModal.tsx',
    'components/FloatingWorkspaceWindow.tsx',
  ];
  for (const file of six) {
    const clean = stripComments(read(file));
    assert.doesNotMatch(clean, /会话/, `${file} still contains 会话`);
    assert.doesNotMatch(clean, /['"`][^'"`\n]*\bCheckpoint\b[^'"`\n]*['"`]/, `${file} still contains user-visible Checkpoint`);
    assert.doesNotMatch(clean, />\s*Diff\s*</, `${file} still contains user-visible Diff`);
    assert.doesNotMatch(clean, /[\u4e00-\u9fff]\.\.\./, `${file} still contains ASCII ... after Chinese`);
  }
});
