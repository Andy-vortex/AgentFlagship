// Block U-P4a2: dark-theme 3D room presets, toolbar surface contrast, distinct shop labels,
// and active camera zone / disabled tip pure helpers.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { TOP_COLORS } from '../../src/office3d/logic/appearance.ts';
import { contrastRatio, hexToRgb, luminance, over, type Rgb } from '../../src/office3d/logic/contrast.ts';
import { lightAt, lightingPreset } from '../../src/office3d/logic/lighting.ts';
import { ZONE_IDS } from '../../src/office3d/logic/officePlan.ts';
import { C } from '../../src/office3d/scene/instancing.ts';
import { roomPalette } from '../../src/office3d/scene/palette.ts';
import { activeCameraZone, zoneButtonAriaLabel, zoneButtonLabel, zoneDisabledTip } from '../../src/office3d/scene/sceneContext.ts';

const indexCss = readFileSync(new URL('../../src/index.css', import.meta.url), 'utf8');
const o3dCss = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8');
const viewTsx = readFileSync(new URL('../../src/office3d/Office3DView.tsx', import.meta.url), 'utf8');

const themes = {
  light: indexCss.slice(indexCss.indexOf(':root'), indexCss.indexOf("[data-theme='dark']")),
  dark: indexCss.slice(indexCss.indexOf("[data-theme='dark']")),
};

function token(block: string, name: string): string {
  const value = block.match(new RegExp('--' + name + ':\\s*([^;]+);'))?.[1]?.trim();
  assert.ok(value, `missing token --${name}`);
  return value;
}

function compositeVar(block: string, name: string, surface: Rgb): Rgb {
  const raw = token(block, name);
  if (raw.startsWith('#')) return hexToRgb(raw);
  const m = raw.match(/rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)/);
  assert.ok(m, `--${name} should be hex or rgba, got ${raw}`);
  return over([Number(m[1]), Number(m[2]), Number(m[3])], Number(m[4]), surface);
}

/** Multiply two sRGB hex colours in linear space (matches Three.js vertexColor * material.color). */
function multiplySrgb(aHex: string, bHex: string): Rgb {
  const toLin = (c: number) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  const toSrgb = (l: number) => {
    const s = l <= 0.0031308 ? l * 12.92 : 1.055 * Math.pow(l, 1 / 2.4) - 0.055;
    return Math.round(Math.min(1, Math.max(0, s)) * 255);
  };
  const a = hexToRgb(aHex);
  const b = hexToRgb(bHex);
  return [0, 1, 2].map(i => toSrgb(toLin(a[i]) * toLin(b[i]))) as Rgb;
}

test('light room palette and lighting match pre-change values exactly', () => {
  const light = roomPalette('light');
  assert.deepEqual(light, {
    floor: '#ead8bd',
    floorSeam: '#dcc6a6',
    floorLightTint: 'rgba(255,255,255,0.10)',
    floorDarkTint: 'rgba(120,90,50,0.035)',
    wall: '#f5f2ed',
    shellTint: '#ffffff',
    exposure: 1,
  });
  assert.deepEqual(roomPalette(), light, 'defaults to light');
  assert.deepEqual(lightingPreset('light'), { lampScale: 1, lampColor: '#ffc98a' });
  assert.deepEqual(lightAt(12 * 60, 'auto', 'light'), {
    phase: 'day',
    sun: { intensity: 1.6, color: '#fffaf2', elevation: 1.05 },
    fill: { intensity: 2.35, sky: '#f8f9fd', ground: '#f2eadd' },
    lamps: 0,
    windows: 1,
  });
  assert.deepEqual(lightAt(0, 'auto', 'light'), {
    phase: 'night',
    sun: { intensity: 0, color: '#ffd9a8', elevation: 0.35 },
    fill: { intensity: 1.75, sky: '#d6dbef', ground: '#d8c6ae' },
    lamps: 1,
    windows: 0,
  });
  assert.deepEqual(lightAt(18 * 60, 'auto', 'light'), lightAt(18 * 60, 'auto'));
});

test('dark room palette keeps wall luminance <= 0.20, floor luminance <= 0.15, and lower exposure', () => {
  const light = roomPalette('light');
  const dark = roomPalette('dark');
  assert.ok(dark.exposure < light.exposure, `dark exposure ${dark.exposure} < light ${light.exposure}`);
  assert.ok(dark.exposure >= 0.65 && dark.exposure <= 0.75, `dark exposure around 0.70, got ${dark.exposure}`);
  const wallLum = luminance(hexToRgb(dark.wall));
  const tintedWallLum = luminance(multiplySrgb(C.wall, dark.shellTint));
  const floorLum = luminance(hexToRgb(dark.floor));
  assert.ok(wallLum <= 0.20, `dark wall luminance ${wallLum.toFixed(4)} <= 0.20`);
  assert.ok(tintedWallLum <= 0.20, `dark tinted wall luminance ${tintedWallLum.toFixed(4)} <= 0.20`);
  assert.ok(floorLum <= 0.15, `dark floor luminance ${floorLum.toFixed(4)} <= 0.15`);
});

test('dark room keeps character clothes and furniture readable against the floor (contrast >= 1.8)', () => {
  const floor = hexToRgb(roomPalette('dark').floor);
  const darkTint = roomPalette('dark').shellTint;
  for (const [variant, , hex] of TOP_COLORS) {
    const ratio = contrastRatio(hexToRgb(hex), floor);
    assert.ok(ratio >= 1.8, `top colour ${variant} (${hex}) vs dark floor: ${ratio.toFixed(2)}:1`);
  }
  const furnitureColors: ReadonlyArray<[string, Rgb]> = [
    ['wood (un-tinted)', hexToRgb(C.wood)],
    ['chairSeat', hexToRgb(C.chairSeat)],
    ['fabric (un-tinted)', hexToRgb(C.fabric)],
    ['wood (shell tinted)', multiplySrgb(C.wood, darkTint)],
    ['fabric (shell tinted)', multiplySrgb(C.fabric, darkTint)],
  ];
  for (const [name, rgb] of furnitureColors) {
    const ratio = contrastRatio(rgb, floor);
    assert.ok(ratio >= 1.8, `furniture ${name} vs dark floor: ${ratio.toFixed(2)}:1`);
  }
});

test('dark lighting lowers ambient fill and brings out warm evening lamps', () => {
  const lightNoon = lightAt(12 * 60, 'auto', 'light');
  const darkNoon = lightAt(12 * 60, 'auto', 'dark');
  assert.ok(darkNoon.fill.intensity < lightNoon.fill.intensity, 'lower fill in dark theme');
  assert.ok(darkNoon.sun.intensity < lightNoon.sun.intensity, 'softer sun in dark theme');
  assert.ok(darkNoon.lamps > lightNoon.lamps, 'warm lamps visible in dark theme');
  assert.equal(lightAt(12 * 60, 'off', 'dark').lamps, 0, 'explicit off mode still turns lamps off');
  assert.equal(lightAt(12 * 60, 'on', 'dark').lamps, 1, 'explicit on mode turns lamps fully on');
  assert.ok(lightingPreset('dark').lampScale > lightingPreset('light').lampScale, 'stronger warm lamps in dark theme');
});

test('3D toolbar has an opaque surface backdrop and >= 4.5:1 text contrast in both themes', () => {
  const groupBlock = o3dCss.match(/\.o3d-toolbar__group\s*\{([^}]+)\}/)?.[1];
  assert.ok(groupBlock, '.o3d-toolbar__group rule exists');
  assert.match(groupBlock, /background:\s*var\(--ao-bg-surface\)/, 'toolbar group uses --ao-bg-surface');
  const directBtnBlock = o3dCss.match(/\.o3d-toolbar\s*>\s*\.o3d-btn\s*\{([^}]+)\}/)?.[1];
  assert.ok(directBtnBlock, '.o3d-toolbar > .o3d-btn rule exists');
  assert.match(directBtnBlock, /background:\s*var\(--ao-bg-surface\)/, 'standalone toolbar buttons use --ao-bg-surface');

  for (const [themeName, block] of Object.entries(themes)) {
    const surface = hexToRgb(token(block, 'ao-bg-surface'));
    const primary = hexToRgb(token(block, 'ao-text-primary'));
    const secondary = hexToRgb(token(block, 'ao-text-secondary'));
    const hover = compositeVar(block, 'ao-bg-hover', surface);
    const active = compositeVar(block, 'ao-bg-active', surface);
    const accentSoft = compositeVar(block, 'ao-accent-soft', surface);
    for (const [where, bg] of [['rest', surface], ['hover', hover], ['active', active], ['accent-soft', accentSoft]] as const) {
      const ratio = contrastRatio(primary, bg);
      assert.ok(ratio >= 4.5, `${themeName} toolbar button text (${where}): ${ratio.toFixed(2)}:1`);
    }
    const countRatio = contrastRatio(secondary, surface);
    assert.ok(countRatio >= 4.5, `${themeName} toolbar count text: ${countRatio.toFixed(2)}:1`);
  }
});

test('zone camera buttons distinguish 商店区 from 商店 and have complete aria-labels', () => {
  assert.equal(zoneButtonLabel('shop'), '商店区');
  assert.notEqual(zoneButtonLabel('shop'), '商店');
  for (const zone of ZONE_IDS) {
    const label = zoneButtonAriaLabel(zone);
    assert.ok(label.startsWith('把镜头转到'), `${zone}: ${label}`);
  }
  assert.equal(zoneButtonAriaLabel('desks'), '把镜头转到工位');
  assert.equal(zoneButtonAriaLabel('shop'), '把镜头转到商店区');
  assert.match(viewTsx, /data-testid="office3d-shop-btn"/);
  assert.match(viewTsx, /data-testid=\{`office3d-zone-\$\{zone\}`\}/);
});

test('activeCameraZone returns the active preset zone and clears when camera moves freely or resets', () => {
  for (const zone of ZONE_IDS) {
    assert.equal(activeCameraZone(zone), zone);
  }
  assert.equal(activeCameraZone('home'), null);
  assert.equal(activeCameraZone('free'), null);
  assert.equal(activeCameraZone('person'), null);
  assert.equal(activeCameraZone(null), null);
  assert.equal(activeCameraZone(undefined), null);
  assert.equal(activeCameraZone('meeting', new Set(['meeting'])), null, 'locked zone is never active');
  assert.equal(activeCameraZone('board', new Set(['meeting'])), 'board');
  assert.equal(zoneDisabledTip('meeting'), '还没有会议区');
  for (const zone of ZONE_IDS) {
    assert.ok(zoneDisabledTip(zone).startsWith('还没有'), `${zone} disabled tip`);
  }
});
