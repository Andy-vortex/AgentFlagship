// Block P3c: an uninstalled member's name in the wallet popover stays readable (WCAG AA, 4.5:1) on the popover
// and on its hover background, in the light and the dark theme.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { contrastRatio, hexToRgb, over, type Rgb } from '../src/office3d/logic/contrast.ts';

const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
const chip = readFileSync(new URL('../src/components/world/WalletChip.tsx', import.meta.url), 'utf8');
const themes = {
  light: css.slice(css.indexOf(':root'), css.indexOf("[data-theme='dark']")),
  dark: css.slice(css.indexOf("[data-theme='dark']")),
};

function token(block: string, name: string): string {
  const value = block.match(new RegExp('--' + name + ':\\s*([^;]+);'))?.[1]?.trim();
  assert.ok(value, name);
  return value;
}

/** The hover background (an rgba over the popover surface) as a solid colour. */
function hoverOver(block: string, surface: Rgb): Rgb {
  const m = token(block, 'ao-bg-hover').match(/rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)/);
  assert.ok(m, 'hover is an rgba');
  return over([Number(m[1]), Number(m[2]), Number(m[3])], Number(m[4]), surface);
}

test('wallet popover: an uninstalled member\'s name is at least 4.5:1, at rest and on hover, light and dark', () => {
  const used = chip.match(/row\.uninstalled \? 'text-(ao-[a-z]+)'/)?.[1];
  assert.ok(used, 'the uninstalled name has its own text colour class');
  const variable = { 'ao-muted': 'ao-text-muted', 'ao-secondary': 'ao-text-secondary', 'ao-primary': 'ao-text-primary' }[used];
  assert.ok(variable, `known colour class ${used}`);
  for (const [name, block] of Object.entries(themes)) {
    const text = hexToRgb(token(block, variable));
    const surface = hexToRgb(token(block, 'ao-bg-surface'));
    for (const [where, bg] of [['rest', surface], ['hover', hoverOver(block, surface)]] as const) {
      const ratio = contrastRatio(text, bg);
      assert.ok(ratio >= 4.5, `${name} ${where}: ${used} is ${ratio.toFixed(2)}:1`);
    }
  }
});
