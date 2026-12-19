// U-P4c2 item 12: contrast rules for disabled send button (light & dark >= 3:1, visible border),
// dark-theme roster secondary badges (>= 4.5:1), and dark-theme inline rename hint (>= 4.5:1).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { contrastRatio, hexToRgb, over, type Rgb } from '../src/office3d/logic/contrast.ts';

const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
const directory = readFileSync(new URL('../src/components/OfficeDirectoryView.tsx', import.meta.url), 'utf8');
const header = readFileSync(new URL('../src/components/ConversationHeader.tsx', import.meta.url), 'utf8');

const themes = {
  light: css.slice(css.indexOf(':root'), css.indexOf("[data-theme='dark']")),
  dark: css.slice(css.indexOf("[data-theme='dark']")),
};

function token(block: string, name: string): string {
  const value = block.match(new RegExp('--' + name + ':\\s*([^;]+);'))?.[1]?.trim();
  assert.ok(value, `missing token --${name}`);
  return value;
}

function rgbaOver(rgba: string, bg: Rgb): Rgb {
  const m = rgba.match(/rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)/);
  assert.ok(m, `expected rgba(), got ${rgba}`);
  return over([Number(m[1]), Number(m[2]), Number(m[3])], Number(m[4]), bg);
}

function resolveColor(block: string, raw: string): Rgb {
  const varMatch = raw.match(/var\(--([a-z0-9-]+)\)/);
  const value = varMatch ? token(block, varMatch[1]) : raw;
  return hexToRgb(value);
}

test('disabled send button: opacity 1, visible border, and text contrast >= 3:1 in light and dark', () => {
  const rule = css.match(/\.ao-btn-send:disabled\s*\{([^}]+)\}/)?.[1];
  assert.ok(rule, '.ao-btn-send:disabled rule exists');
  assert.match(rule, /opacity:\s*1\s*;/, 'disabled send button must not inherit button:disabled opacity 0.5');
  assert.match(rule, /border-color:\s*var\(--ao-border-strong\)\s*;/, 'disabled send button has visible border');
  const colorDecl = rule.match(/(?:^|[\s;])color:\s*([^;]+);/)?.[1]?.trim();
  assert.ok(colorDecl, 'disabled send button declares color');

  for (const [name, block] of Object.entries(themes)) {
    const fg = resolveColor(block, colorDecl);
    const canvas = hexToRgb(token(block, 'ao-bg-canvas'));
    const glass = rgbaOver(token(block, 'ao-glass-bg'), canvas);
    const ratio = contrastRatio(fg, glass);
    assert.ok(ratio >= 3, `${name} disabled send button contrast ${ratio.toFixed(2)}:1 < 3:1`);
    // Border must be visibly distinct (alpha >= 0.15)
    const borderAlpha = Number(token(block, 'ao-border-strong').match(/rgba\([^,]+,[^,]+,[^,]+,\s*([\d.]+)\)/)?.[1] ?? '0');
    assert.ok(borderAlpha >= 0.15, `${name} border-strong alpha ${borderAlpha} too faint`);
  }
});

test('dark-theme roster secondary badges (歇着 / 未安装 / 等同事): contrast >= 4.5:1 using --ao-*', () => {
  // Ensure secondary states do not use hardcoded SIGNAL_COLORS.idle (#52525B, 2.46:1 on dark canvas).
  const mapBlock = directory.match(/const STATUS_COLOR[\s\S]*?\};/)?.[0];
  assert.ok(mapBlock, 'STATUS_COLOR map exists');
  for (const key of ['waitingColleague', 'resting', 'absent', 'offline']) {
    const entry = mapBlock.match(new RegExp(`${key}:\\s*([^,}]+)`))?.[1]?.trim();
    assert.ok(entry, `STATUS_COLOR.${key} exists`);
    assert.doesNotMatch(entry, /SIGNAL_COLORS\.idle/, `STATUS_COLOR.${key} must not use low-contrast SIGNAL_COLORS.idle`);
    const varMatch = entry.match(/var\(--([a-z0-9-]+)\)/);
    assert.ok(varMatch, `STATUS_COLOR.${key} uses an existing --ao-* CSS variable`);
    for (const [themeName, block] of Object.entries(themes)) {
      const fg = hexToRgb(token(block, varMatch[1]));
      const bg = hexToRgb(token(block, 'ao-bg-canvas'));
      const ratio = contrastRatio(fg, bg);
      assert.ok(ratio >= 4.5, `${themeName} roster ${key} contrast ${ratio.toFixed(2)}:1 < 4.5:1`);
    }
  }
  // Uninstalled fallback color on the status chip
  const chipBlock = directory.match(/data-testid=\{`directory-agent-status-\$\{agent\.id\}`\}[\s\S]{0,200}/)?.[0]
    ?? directory.match(/style=\{\{\s*color:\s*status\s*\?\s*STATUS_COLOR\[status\.key\]\s*:\s*([^}]+)\}\}/)?.[0];
  assert.ok(chipBlock, 'roster status chip style exists');
  assert.doesNotMatch(chipBlock, /SIGNAL_COLORS\.idle/, 'uninstalled badge must not use SIGNAL_COLORS.idle');
});

test('dark-theme inline rename hint (回车保存 · Esc 取消): contrast >= 4.5:1 using --ao-text-secondary', () => {
  const hintSpan = header.match(/data-testid=\{`session-title-hint-\$\{surface\}`\}[\s\S]{0,300}/)?.[0];
  assert.ok(hintSpan, 'session-title-hint span exists');
  const cls = hintSpan.match(/:\s*'(text-ao-[a-z]+)'/)?.[1];
  assert.equal(cls, 'text-ao-secondary', 'inline rename hint uses text-ao-secondary for crisp dark-mode contrast');
  const fg = hexToRgb(token(themes.dark, 'ao-text-secondary'));
  for (const bgToken of ['ao-bg-canvas', 'ao-bg-rail', 'ao-bg-surface']) {
    const bg = hexToRgb(token(themes.dark, bgToken));
    const ratio = contrastRatio(fg, bg);
    assert.ok(ratio >= 4.5, `dark rename hint on ${bgToken}: ${ratio.toFixed(2)}:1 < 4.5:1`);
  }
});

test('shop confirm & buy buttons: >= 4.5:1 contrast in light and dark, and not faded while confirming', () => {
  const o3dCss = readFileSync(new URL('../src/office3d/office3d.css', import.meta.url), 'utf8');
  const primaryRule = o3dCss.match(/\.o3d-btn--primary\s*\{([^}]+)\}/)?.[1];
  assert.ok(primaryRule, '.o3d-btn--primary rule exists');
  const primaryBg = primaryRule.match(/background(?:-color)?:\s*([^;]+);/)?.[1]?.trim();
  const primaryFg = primaryRule.match(/(?:^|[\s;])color:\s*([^;]+);/)?.[1]?.trim();
  assert.ok(primaryBg && primaryFg, '.o3d-btn--primary sets both background and color');
  for (const [name, block] of Object.entries(themes)) {
    const ratio = contrastRatio(resolveColor(block, primaryFg), resolveColor(block, primaryBg));
    assert.ok(ratio >= 4.5, `${name} .o3d-btn--primary contrast ${ratio.toFixed(2)}:1 < 4.5:1`);
  }

  const buyDisabledRule = o3dCss.match(/\.o3d-shop-buy:disabled\s*\{([^}]+)\}/)?.[1];
  assert.ok(buyDisabledRule, '.o3d-shop-buy:disabled rule exists');
  assert.match(buyDisabledRule, /opacity:\s*1\s*;/, 'shop buy button must not fade to 0.5 while confirm is open');
  const buyFg = buyDisabledRule.match(/(?:^|[\s;])color:\s*([^;]+);/)?.[1]?.trim();
  assert.ok(buyFg, '.o3d-shop-buy:disabled declares color');
  for (const [name, block] of Object.entries(themes)) {
    const fg = resolveColor(block, buyFg);
    const bg = hexToRgb(token(block, 'ao-bg-surface'));
    const ratio = contrastRatio(fg, bg);
    assert.ok(ratio >= 4.5, `${name} .o3d-shop-buy:disabled contrast ${ratio.toFixed(2)}:1 < 4.5:1`);
  }
});

test('wallet popover: treasury and member balances both display unified coin unit via formatCoinAmount', () => {
  const wallet = readFileSync(new URL('../src/components/world/WalletChip.tsx', import.meta.url), 'utf8');
  assert.match(wallet, /data-testid="wallet-treasury"[\s\S]{0,160}formatCoinAmount\(world\.balances\.treasury,\s*currency\)/);
  assert.match(wallet, /data-testid="wallet-member"[\s\S]{0,700}formatCoinAmount\(row\.balance,\s*currency\)/);
});
