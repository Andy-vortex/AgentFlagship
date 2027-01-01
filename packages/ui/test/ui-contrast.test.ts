// U-P4c2 item 12: contrast rules for disabled send button (light & dark >= 3:1, visible border),
// dark-theme roster secondary badges (>= 4.5:1), and dark-theme inline rename hint (>= 4.5:1).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync, readdirSync } from 'node:fs';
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

test('disabled buttons that fade: their dashed edge stays >= 3:1 on every ground, light and dark', () => {
  const rule = css.match(/\.ao-btn:disabled,\s*\.ao-btn\[aria-disabled='true'\],\s*\.ao-btn-quiet:disabled\s*\{([^}]+)\}/)?.[1];
  assert.ok(rule, 'one rule for the kinds of button that fade');
  assert.match(rule, /border-style:\s*dashed\s*;/);
  const edge = rule.match(/border-color:\s*([^;]+);/)?.[1];
  assert.ok(edge, 'it says the colour of the edge');

  // The fade takes the edge along. What a button without a fade of its own gets, and every one written next to it.
  const fades = new Map([['index.css button:disabled', Number(css.match(/\nbutton:disabled\s*\{\s*opacity:\s*([\d.]+)/)?.[1])]]);
  const src = new URL('../src/', import.meta.url);
  for (const file of readdirSync(src, { recursive: true, encoding: 'utf8' }).filter((f) => f.endsWith('.tsx'))) {
    readFileSync(new URL(file.replaceAll('\\', '/'), src), 'utf8').split('\n').forEach((line, i) => {
      if (!/\bao-btn(-quiet)?(?![\w-])/.test(line)) return;
      for (const [, percent] of line.matchAll(/disabled:opacity-(\d+)/g)) fades.set(`${file}:${i + 1} ${percent}`, Number(percent) / 100);
    });
  }
  assert.ok(fades.size > 20, `found only ${fades.size} buttons that fade`);
  for (const [name, block] of Object.entries(themes)) {
    for (const ground of ['canvas', 'rail', 'surface', 'elevated', 'subtle']) {
      const bg = hexToRgb(token(block, `ao-bg-${ground}`));
      for (const [where, fade] of fades) {
        const ratio = contrastRatio(over(resolveColor(block, edge), fade, bg), bg);
        assert.ok(ratio >= 3, `${name}, ${where}: edge at ${fade} on ${ground} is ${ratio.toFixed(2)}:1 < 3:1`);
      }
    }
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

test('dark-theme disabled roster @ mention button: contrast >= 3:1, distinct from enabled, light unchanged', () => {
  const darkRule = css.match(/\[data-theme='dark'\]\s+\.ao-btn-disabled-muted\s*\{([^}]+)\}/)?.[1];
  assert.ok(darkRule, "[data-theme='dark'] .ao-btn-disabled-muted rule exists");
  assert.match(darkRule, /background-color:\s*transparent\s*;/, 'dark disabled mention button uses flat transparent background');
  const darkColorDecl = darkRule.match(/(?:^|[\s;])color:\s*([^;]+);/)?.[1]?.trim();
  assert.ok(darkColorDecl, 'dark disabled mention button declares color');

  // Verify light mode keeps muted 0.5 fade (unchanged appearance)
  const lightRule = css.match(/(?:^|\n)\.ao-btn-disabled-muted\s*\{([^}]+)\}/)?.[1];
  assert.ok(lightRule, '.ao-btn-disabled-muted base rule exists for light mode');
  const lightChildRule = css.match(/(?:^|\n)\.ao-btn-disabled-muted\s*>\s*\*\s*\{([^}]+)\}/)?.[1];
  assert.ok(lightChildRule && /opacity:\s*0\.5\s*;/.test(lightChildRule), 'light mode preserves 0.5 muted opacity on button contents');

  const darkFg = resolveColor(themes.dark, darkColorDecl);
  const darkRailBg = hexToRgb(token(themes.dark, 'ao-bg-rail'));
  const darkSurfaceBg = hexToRgb(token(themes.dark, 'ao-bg-surface'));
  const disabledOnRail = contrastRatio(darkFg, darkRailBg);
  const disabledOnSurface = contrastRatio(darkFg, darkSurfaceBg);
  assert.ok(disabledOnRail >= 3, `dark disabled mention contrast on rail ${disabledOnRail.toFixed(2)}:1 < 3:1`);
  assert.ok(disabledOnSurface >= 3, `dark disabled mention contrast on surface ${disabledOnSurface.toFixed(2)}:1 < 3:1`);

  // Must remain clearly distinct from enabled primary button text on surface
  const enabledFg = hexToRgb(token(themes.dark, 'ao-text-primary'));
  const enabledRatio = contrastRatio(enabledFg, darkSurfaceBg);
  assert.ok(enabledRatio - disabledOnRail >= 5, `disabled (${disabledOnRail.toFixed(2)}:1) must be clearly dimmer than enabled (${enabledRatio.toFixed(2)}:1)`);
});

test('roster @ mention button: single tooltip without duplicate span/title, keyboard focusable with aria-describedby', () => {
  const footer = directory.slice(directory.indexOf('{/* 操作脚部 */}'), directory.indexOf('{/* 操作脚部 */}') + 2500);
  // Only one element carries ao-disabled-tip and data-disabled-tip (no wrapper span + inner button duplication)
  assert.equal((footer.match(/ao-disabled-tip/g) ?? []).length, 1, 'ao-disabled-tip appears only once on the mention button');
  assert.equal((footer.match(/data-disabled-tip=/g) ?? []).length, 1, 'data-disabled-tip appears only once');
  assert.doesNotMatch(footer, /title=\{mention\.hint\}/, 'no native title alongside custom ao-disabled-tip');
  assert.match(footer, /aria-disabled=\{mention\.ariaDisabled\}/, 'button exposes aria-disabled');
  assert.match(footer, /aria-describedby=\{mention\.disabled \? ROSTER_UNINSTALLED_MENTION_HINT_ID : undefined\}/, 'button links disabled reason via aria-describedby');
  assert.doesNotMatch(footer, /\bdisabled=\{mention\.disabled\}/, 'button stays keyboard-focusable (no native disabled blocking Tab)');
  assert.match(directory, /id=\{ROSTER_UNINSTALLED_MENTION_HINT_ID\}[\s\S]{0,80}ROSTER_UNINSTALLED_MENTION_HINT/, 'accessible hint element rendered for aria-describedby');
  // CSS tooltip uses ::before so it does not collide with button.h-6::after hit-target expansion
  assert.match(css, /\.ao-disabled-tip::before\s*\{/, 'ao-disabled-tip renders via ::before');
});

test('profile drawer and 3D overlays: shared scroll padding and light/dark scroll hint', () => {
  const profile = readFileSync(new URL('../src/components/world/MemberProfilePanel.tsx', import.meta.url), 'utf8');
  assert.match(profile, /className="[^"]*\bao-panel-scroll\b[^"]*"/, 'MemberProfilePanel scroll area uses ao-panel-scroll');
  const scrollRule = css.match(/\.ao-panel-scroll,\s*\.o3d-panel\.ao-panel-scroll\s*\{([^}]+)\}/)?.[1];
  assert.ok(scrollRule, '.ao-panel-scroll, .o3d-panel.ao-panel-scroll rule exists');
  assert.match(scrollRule, /padding-bottom:\s*24px\s*;/, 'scroll container reserves 24px bottom padding');
  assert.match(scrollRule, /scrollbar-width:\s*thin\s*;/, 'thin scrollbar declared');
  assert.match(scrollRule, /scrollbar-color:\s*var\(--ao-scroll-thumb-hover\)\s+transparent\s*;/, 'visible thin scrollbar color in light and dark');
  const fadeRule = css.match(/\.ao-panel-scroll::after\s*\{([^}]+)\}/)?.[1];
  assert.ok(fadeRule, '.ao-panel-scroll::after bottom fade exists');
  assert.match(fadeRule, /position:\s*sticky\s*;/, 'bottom fade sticks to scroll viewport bottom');
  assert.match(fadeRule, /linear-gradient\(to bottom,\s*transparent,\s*var\(--ao-bg-surface\)/, 'bottom fade adapts to light and dark surface');
  // Scrollbar thumb has >= 0.24 alpha in both light and dark themes
  for (const [name, block] of Object.entries(themes)) {
    const alpha = Number(token(block, 'ao-scroll-thumb-hover').match(/rgba\([^,]+,[^,]+,[^,]+,\s*([\d.]+)\)/)?.[1] ?? '0');
    assert.ok(alpha >= 0.24, `${name} scrollbar thumb alpha ${alpha} too faint`);
  }
});

test('the duty line of the row in hand, choosing who leads: contrast >= 4.5:1 in both themes', (t) => {
  const picker = readFileSync(new URL('../src/components/SupervisorPicker.tsx', import.meta.url), 'utf8');
  const colour = picker.match(/\(refusal \|\| duty\) && <span className=\{`block text-ao-caption text-ao-(\w+) /)?.[1];
  assert.ok(colour, 'the line and its colour');
  assert.match(picker, /idx === highlight \? 'bg-ao-hover'/);
  for (const [name, block] of Object.entries(themes)) {
    const row = rgbaOver(token(block, 'ao-bg-hover'), hexToRgb(token(block, 'ao-bg-surface')));
    const ratio = contrastRatio(hexToRgb(token(block, `ao-text-${colour}`)), row);
    t.diagnostic(`${name} ${ratio.toFixed(2)}`);
    assert.ok(ratio >= 4.5, `${name}: ${ratio.toFixed(2)}:1 < 4.5:1`);
  }
});

test('small text on a tint of its own, the header, a receipt and a plan: >= 4.5:1 in both themes', (t) => {
  const places: [string, RegExp, string, string[]][] = [
    // The steps 01 to 03 of a receipt lie on bg-ao-subtle, the names of a plan's files on bg-ao-hover over the card.
    ['DeliveryBoard.tsx', /<span className="([^"]+)">0\{i\+1\}/, 'bg-ao-subtle', ['ao-bg-subtle']],
    ['PlanCards.tsx', /key=\{file\}\s+className="([^"]+)"/, 'bg-ao-hover', ['ao-bg-hover']],
    ['ConversationHeader.tsx', /active \? 'text-ao-primary' : '([^']+)'/, '', ['ao-canvas-light']],
    ['ConversationHeader.tsx', /inspectorOpen \? 'bg-ao-active text-ao-primary' : '([^']+)'/, '', ['ao-canvas-light']],
  ];
  for (const [file, place, on, [tint]] of places) {
    const source = readFileSync(new URL('../src/components/' + file, import.meta.url), 'utf8');
    assert.ok(source.includes(on), `${file} ${on}`);
    const color = place.exec(source)?.[1].split(' ').find((c) => /^text-ao-(primary|secondary|muted|accent)$/.test(c));
    assert.ok(color, `${file} ${place} names its colour`);
    for (const [name, block] of Object.entries(themes)) {
      const under = [hexToRgb(token(block, 'ao-bg-surface')), hexToRgb(token(block, 'ao-bg-canvas'))];
      const tints = tint === 'ao-canvas-light' ? token(block, tint).split('radial-gradient').slice(1).map((g) => /rgba\([^)]+\)/.exec(g)![0]) : [token(block, tint)];
      const text = hexToRgb(token(block, color.replace('text-ao-', 'ao-text-')));
      const least = Math.min(...under.flatMap((back) => tints.map((c) => contrastRatio(text, c.startsWith('#') ? hexToRgb(c) : rgbaOver(c, back)))));
      t.diagnostic(`${file} ${color} ${name} ${least.toFixed(2)}`);
      assert.ok(least >= 4.5, `${file} ${color} ${name}: ${least.toFixed(2)}:1`);
    }
  }
});

test('small text written straight on the canvas, the system messages first: >= 4.5:1 where the canvas is tinted most', () => {
  // The grey of --ao-text-muted is not enough there in light; what is on a card or a panel may keep it.
  const parts: Record<string, RegExp[]> = {
    'ChatTimeline.tsx': [/data-testid="system-message" className="([^"]+)"/, /<div className="(h-6 flex [^"]+)"/, /<p className="(h-6 flex [^"]+)"/],
    'MemberMessage.tsx': [/<time [^>]*className="([^"]+)"/, /'(h-6 px-2 [^']+)'/],
    'ConversationHeader.tsx': [/className="(h-4 leading-[^"]+)"/],
    'GroupChat.tsx': [/<nav aria-label="对话历史" className="([^"]+)"/],
  };
  for (const [file, places] of Object.entries(parts)) {
    const source = readFileSync(new URL('../src/components/' + file, import.meta.url), 'utf8');
    for (const place of places) {
      const color = place.exec(source)?.[1].split(' ').find((c) => /^text-ao-(primary|secondary|muted|accent)$/.test(c));
      assert.ok(color, `${file} ${place} names its colour`);
      for (const [name, block] of Object.entries(themes)) {
        const light = token(block, 'ao-canvas-light').split('radial-gradient').slice(1).map((g) => /rgba\([^)]+\)/.exec(g)![0]);
        const canvas = hexToRgb(token(block, 'ao-bg-canvas'));
        const text = hexToRgb(token(block, color.replace('text-ao-', 'ao-text-')));
        for (const back of [canvas, ...light.map((tint) => rgbaOver(tint, canvas))]) {
          const ratio = contrastRatio(text, back);
          assert.ok(ratio >= 4.5, `${file} ${color} ${name}: ${ratio.toFixed(2)}:1`);
        }
      }
    }
  }
});

const office = readFileSync(new URL('../src/office3d/office3d.css', import.meta.url), 'utf8');
const profilePanel = readFileSync(new URL('../src/components/world/MemberProfilePanel.tsx', import.meta.url), 'utf8');

/** A colour of a theme, see-through or not, on what it lies on. */
const on = (value: string, ground: Rgb): Rgb => (value.startsWith('rgba') ? rgbaOver(value, ground) : hexToRgb(value));
/** What filter: grayscale(1) makes of a colour. */
const grey = ([r, g, b]: Rgb): Rgb => { const v = Math.round(0.2126 * r + 0.7152 * g + 0.0722 * b); return [v, v, v]; };

test('the Zz over a sleeper reads >= 4.5:1 on its chip, light and dark, in colour and in grey', () => {
  const rule = office.match(/\.o3d-mood\[data-mood='lunch'\],\s*\.o3d-mood\[data-mood='asleep'\]\s*\{([^}]+)\}/)?.[1];
  assert.ok(rule, 'the rule of the two sleeping chips');
  const ink = rule.match(/(?:^|[\s;])color:\s*var\(--([a-z-]+)\)/)?.[1];
  const ground = rule.match(/background:\s*var\(--([a-z-]+)\)/)?.[1];
  const tint = rule.match(/linear-gradient\(var\(--([a-z-]+)\),\s*var\(--\1\)\)/)?.[1];
  assert.ok(ink && ground && tint, 'ink, ground and tint are tokens');
  for (const [name, block] of Object.entries(themes)) {
    const chip = on(token(block, tint), hexToRgb(token(block, ground)));
    const text = on(token(block, ink), chip);
    for (const [how, ratio] of [['colour', contrastRatio(text, chip)], ['grey', contrastRatio(grey(text), grey(chip))]] as const) {
      assert.ok(ratio >= 4.5, `${name}, ${how}: Zz ${ratio.toFixed(2)}:1 < 4.5:1`);
    }
  }
});

test('the line under the open tab of a profile is >= 3:1 on the panel, light and dark, in colour and in grey', () => {
  const chosen = profilePanel.match(/key === tab \? '([^']+)'/)?.[1];
  assert.ok(chosen, 'the classes of the open tab');
  const named = chosen.split(' ').find((c) => c.startsWith('border-'))!;
  const name = named.match(/^border-\[(?:color:)?var\(--([a-z-]+)\)\]$/)?.[1]
    ?? css.match(new RegExp(`\\.${named}\\s*\\{\\s*border-color:\\s*var\\(--([a-z-]+)\\)`))?.[1];
  assert.ok(name, `${named} is a colour of the theme`);
  for (const [theme, block] of Object.entries(themes)) {
    const panel = hexToRgb(token(block, 'ao-bg-surface'));
    const line = on(token(block, name), panel);
    for (const [how, ratio] of [['colour', contrastRatio(line, panel)], ['grey', contrastRatio(grey(line), grey(panel))]] as const) {
      assert.ok(ratio >= 3, `${theme}, ${how}: tab line ${ratio.toFixed(2)}:1 < 3:1`);
    }
  }
});

// ── The accent: as text, as the edge of what is chosen, as the ring of the keyboard (K6B-3) ──

/** Every ground something can lie on: the five backgrounds, each plain, pointed at, chosen, and tinted with the accent. */
function grounds(block: string): [string, Rgb][] {
  return ['canvas', 'rail', 'surface', 'elevated', 'subtle'].flatMap((name) => {
    const bg = hexToRgb(token(block, `ao-bg-${name}`));
    return [[name, bg] as [string, Rgb], ...['ao-bg-hover', 'ao-bg-active', 'ao-accent-soft'].map((tint): [string, Rgb] => [`${name} + ${tint}`, on(token(block, tint), bg)])];
  });
}

/** The worst contrast of a colour of the theme on all of them, in colour and in grey, is no less than `least`. */
function readsEverywhere(t: { diagnostic: (text: string) => void }, name: string, least: number) {
  for (const [theme, block] of Object.entries(themes)) {
    const seen = grounds(block).flatMap(([where, bg]) => {
      const ink = on(token(block, name), bg);
      return [[contrastRatio(ink, bg), `${where}, colour`], [contrastRatio(grey(ink), grey(bg)), `${where}, grey`]] as [number, string][];
    }).sort((a, b) => a[0] - b[0]);
    t.diagnostic(`${theme} --${name}: ${seen[0][0].toFixed(2)} on ${seen[0][1]}`);
    assert.ok(seen[0][0] >= least, `${theme} --${name} on ${seen[0][1]}: ${seen[0][0].toFixed(2)}:1 < ${least}:1`);
  }
}

test('the accent as text: >= 4.5:1 on every ground, light and dark, in colour and in grey', (t) => {
  assert.match(css, /\.text-ao-accent\s*\{\s*color:\s*var\(--ao-accent\);/);
  readsEverywhere(t, 'ao-accent', 4.5);
});

test('the accent edge of what is chosen: >= 3:1 on every ground, light and dark, in colour and in grey', (t) => {
  assert.match(css, /\.border-ao-accent\s*\{\s*border-color:\s*var\(--ao-border-accent\);/);
  readsEverywhere(t, 'ao-border-accent', 3);
  // The organization, the small world and the 3D office take it, no blue of their own (sky-500 is 2.77:1 on white).
  const src = new URL('../src/', import.meta.url);
  for (const dir of ['components/org/', 'components/world/', 'office3d/']) {
    for (const file of readdirSync(new URL(dir, src), { recursive: true, encoding: 'utf8' }).filter((f) => f.endsWith('.tsx'))) {
      assert.doesNotMatch(readFileSync(new URL(dir + file.replaceAll('\\', '/'), src), 'utf8'), /\b(?:border|accent|outline|ring)-sky-/, dir + file);
    }
  }
});

test('the ring of the keyboard: 2px, solid, its own colour, >= 3:1 on every ground, and a gap tells it from chosen', (t) => {
  readsEverywhere(t, 'ao-focus-ring', 3);
  const rules = [css, office].flatMap((sheet) => [...sheet.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{};]*:focus[^{}]*)\{([^{}]*)\}/g)].map(([, selector, body]) => [selector.trim(), body] as const));
  const outlined = rules.filter(([selector, body]) => /outline:/.test(body) && !/outline:\s*none/.test(body) && !selector.includes('[data-focus-landed]'));
  assert.ok(outlined.length >= 6, `found only ${outlined.length} rules`);
  for (const [selector, body] of outlined) assert.match(body, /outline:\s*2px solid var\(--ao-focus-ring\)/, selector);
  assert.match(outlined.find(([selector]) => selector.includes('.o3d-wardrobe__search'))?.[1] ?? '', /outline-offset:\s*2px/, 'the box around the search of the wardrobe, whose field has no ring');

  // A name tag lies over the room: its ring stands between two lines of the tag's own ground.
  const halo = office.match(/--o3d-focus-halo:\s*([^;]+);/)?.[1];
  assert.equal(halo, '0 0 0 2px var(--ao-bg-surface), 0 0 0 4px var(--ao-focus-ring), 0 0 0 5px var(--ao-bg-surface)');
  for (const tag of ['.o3d-tag[data-focused]', ".o3d-tag[data-size='minimal'][data-focused]", '.o3d-pet-tag[data-focused]']) {
    assert.ok(office.includes(`${tag} {`) && office.split(`${tag} {`)[1].split('}')[0].includes('var(--o3d-focus-halo)'), tag);
  }
  const shadow = (selector: string) => office.split(`${selector} {`)[1]?.match(/box-shadow:\s*([^;]+);/)?.[1];
  const chosen = shadow('.o3d-tag[data-selected]')!;
  const both = shadow(".o3d-tag[data-size='minimal'][data-selected][data-focused]")!;
  assert.ok(chosen !== halo && both.startsWith(`${chosen}, `) && both.length > chosen.length, 'the frame of who is chosen stays inside the ring');
  // A colour that is not there draws the fallback beside it, white in the dark theme too.
  for (const [, name] of office.matchAll(/var\(--(ao-[a-z0-9-]+)/g)) assert.ok(css.includes(`--${name}:`), `--${name} is a colour of the theme`);
});
