// Block U-P4a2 + U-P4e: dark-theme 3D room presets, toolbar surface contrast, distinct shop labels,
// active camera zone / disabled tip helpers, and toolbar single-row / pinned-help layout rules.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { TOP_COLORS } from '../../src/office3d/logic/appearance.ts';
import { contrastRatio, hexToRgb, luminance, over, type Rgb } from '../../src/office3d/logic/contrast.ts';
import { lightAt, lightingPreset } from '../../src/office3d/logic/lighting.ts';
import { ZONE_IDS } from '../../src/office3d/logic/officePlan.ts';
import { C, screenLook } from '../../src/office3d/scene/instancing.ts';
import { roomPalette, shellMeshTint, themedScreenLook } from '../../src/office3d/scene/palette.ts';
import {
  activeCameraZone,
  TOOLBAR_DEFAULT_METRICS,
  toolbarLayout,
  toolbarTopOffset,
  zoneButtonAriaLabel,
  zoneButtonLabel,
  zoneDisabledTip,
} from '../../src/office3d/scene/sceneContext.ts';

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

/** HSL hue in degrees [0, 360) for an sRGB triple. */
function hueDegrees([r, g, b]: Rgb): number {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const d = max - min;
  if (d === 0) return 0;
  const h = max === rn ? ((gn - bn) / d) % 6 : max === gn ? (bn - rn) / d + 2 : (rn - gn) / d + 4;
  return ((h * 60) + 360) % 360;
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
    trimTint: '#ffffff',
    boardTint: '#ffffff',
    idleScreen: null,
    exposure: 1,
  });
  assert.equal(shellMeshTint(light, { roughness: 0.9, castShadow: true, receiveShadow: true }), '#ffffff');
  assert.equal(shellMeshTint(light, { roughness: 0.9, castShadow: false, receiveShadow: true }), '#ffffff');
  assert.equal(shellMeshTint(light, { roughness: 0.9, castShadow: false, receiveShadow: false }), '#ffffff');
  assert.deepEqual(themedScreenLook(screenLook('off', '#38bdf8'), 'off', 'light'), screenLook('off', '#38bdf8'));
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

test('dark room palette lifts exposure to 0.78-0.85, uses cool slate walls, and separates wall/floor/trim/board', () => {
  const light = roomPalette('light');
  const dark = roomPalette('dark');
  assert.ok(dark.exposure < light.exposure, `dark exposure ${dark.exposure} < light ${light.exposure}`);
  assert.ok(dark.exposure >= 0.78 && dark.exposure <= 0.85, `dark exposure in [0.78, 0.85], got ${dark.exposure}`);

  const wallRgb = hexToRgb(dark.wall);
  const tintedWallRgb = multiplySrgb(C.wall, dark.shellTint);
  const floorRgb = hexToRgb(dark.floor);
  const wallLum = luminance(wallRgb);
  const tintedWallLum = luminance(tintedWallRgb);
  const floorLum = luminance(floorRgb);

  assert.ok(wallLum <= 0.20, `dark wall luminance ${wallLum.toFixed(4)} <= 0.20`);
  assert.ok(tintedWallLum <= 0.20, `dark tinted wall luminance ${tintedWallLum.toFixed(4)} <= 0.20`);
  assert.ok(floorLum <= 0.15, `dark floor luminance ${floorLum.toFixed(4)} <= 0.15`);

  // Wall vs floor relative luminance ratio >= 1.6 so wall base and floor separate clearly.
  assert.ok(wallLum / floorLum >= 1.6, `dark wall/floor luminance ratio ${(wallLum / floorLum).toFixed(2)} >= 1.6`);
  assert.ok(tintedWallLum / floorLum >= 1.6, `dark tinted wall/floor luminance ratio ${(tintedWallLum / floorLum).toFixed(2)} >= 1.6`);

  // Wall hue sits in the cool slate-blue range (matching --ao-* dark surfaces around 213-222 deg).
  const wallHue = hueDegrees(wallRgb);
  const tintedWallHue = hueDegrees(tintedWallRgb);
  assert.ok(wallHue >= 185 && wallHue <= 250, `dark wall hue ${wallHue.toFixed(1)} in cool range [185, 250]`);
  assert.ok(tintedWallHue >= 185 && tintedWallHue <= 250, `dark tinted wall hue ${tintedWallHue.toFixed(1)} in cool range [185, 250]`);

  // Wall cap, door frame, and whiteboard separate clearly from the dark wall without adding draw calls.
  const trimTint = shellMeshTint(dark, { roughness: 0.9, castShadow: false, receiveShadow: true });
  const frameTint = shellMeshTint(dark, { roughness: 0.8, castShadow: false, receiveShadow: false });
  const boardTint = shellMeshTint(dark, { roughness: 0.9, castShadow: false, receiveShadow: false });
  assert.equal(trimTint, dark.trimTint);
  assert.equal(frameTint, dark.trimTint);
  assert.equal(boardTint, dark.boardTint);
  const capVsWall = contrastRatio(multiplySrgb(C.wallCap, trimTint), tintedWallRgb);
  const frameVsWall = contrastRatio(multiplySrgb(C.frame, frameTint), tintedWallRgb);
  const boardVsWall = contrastRatio(multiplySrgb(C.board, boardTint), tintedWallRgb);
  assert.ok(capVsWall >= 1.8, `dark wallCap vs wall contrast ${capVsWall.toFixed(2)} >= 1.8`);
  assert.ok(frameVsWall >= 1.8, `dark door/window frame vs wall contrast ${frameVsWall.toFixed(2)} >= 1.8`);
  assert.ok(boardVsWall >= 2.0, `dark whiteboard vs wall contrast ${boardVsWall.toFixed(2)} >= 2.0`);

  // Idle desk monitor emits a subtle cool-white glow in dark theme without adding lights or draw calls.
  const idleDark = themedScreenLook(screenLook('off', '#38bdf8'), 'off', 'dark');
  assert.ok(idleDark.intensity > 0 && idleDark.intensity <= 0.35, `dark idle screen glow ${idleDark.intensity} is subtle`);
  const idleHue = hueDegrees(hexToRgb(idleDark.color));
  assert.ok(idleHue >= 185 && idleHue <= 250, `dark idle screen hue ${idleHue.toFixed(1)} is cool-white`);
  assert.deepEqual(themedScreenLook(screenLook('blue', '#38bdf8'), 'blue', 'dark'), screenLook('blue', '#38bdf8'));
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
  const darkNight = lightAt(0, 'auto', 'dark');
  assert.ok(darkNoon.fill.intensity < lightNoon.fill.intensity, 'lower fill in dark theme');
  assert.ok(darkNoon.fill.intensity >= 1.5, `dark noon fill lifted above dim baseline (${darkNoon.fill.intensity})`);
  assert.ok(darkNight.fill.intensity >= 1.3, `dark night fill lifted above dim baseline (${darkNight.fill.intensity})`);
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

test('toolbar pins ? button to top-right without orphan wrapping across 1024/1280/1440/1920 dock widths', () => {
  // CSS structure: outer .o3d-toolbar must not wrap, .o3d-toolbar__main wraps groups, ? button stays pinned.
  const toolbarBlocks = [...o3dCss.matchAll(/\.o3d-toolbar\s*\{([^}]+)\}/g)].map(m => m[1]);
  assert.ok(toolbarBlocks.length > 0, '.o3d-toolbar rule exists');
  const mergedToolbarCss = toolbarBlocks.join('\n');
  assert.match(mergedToolbarCss, /flex-wrap:\s*nowrap/, '.o3d-toolbar stays single-column for pinned help button');
  assert.doesNotMatch(mergedToolbarCss, /flex-wrap:\s*wrap\b/, '.o3d-toolbar must not re-enable outer flex-wrap');

  const mainBlock = o3dCss.match(/\.o3d-toolbar__main\s*\{([^}]+)\}/)?.[1];
  assert.ok(mainBlock, '.o3d-toolbar__main rule exists');
  assert.match(mainBlock, /flex-wrap:\s*wrap/, '.o3d-toolbar__main wraps the zone group to row 2 when narrow');

  const helpBlock = o3dCss.match(/\.o3d-toolbar__help\s*\{([^}]+)\}/)?.[1];
  assert.ok(helpBlock, '.o3d-toolbar__help rule exists');
  assert.match(helpBlock, /flex:\s*none/, '? button does not shrink or wrap');

  // Side panels (.o3d-panel, .o3d-card) track --o3d-top from actual toolbar height.
  const panelBlock = o3dCss.match(/\.o3d-panel\s*\{([^}]+)\}/)?.[1];
  assert.ok(panelBlock && /top:\s*var\(--o3d-top,\s*56px\)/.test(panelBlock), '.o3d-panel top follows --o3d-top');

  // DOM structure in Office3DView.tsx: groups inside .o3d-toolbar__main, ? button as direct sibling after it.
  const mainIdx = viewTsx.indexOf('className="o3d-toolbar__main"');
  const helpIdx = viewTsx.indexOf('o3d-toolbar__help');
  assert.ok(mainIdx > 0 && helpIdx > mainIdx, '.o3d-toolbar__help is placed after .o3d-toolbar__main');
  assert.match(viewTsx, /toolbarTopOffset\(/, 'Office3DView computes --o3d-top via toolbarTopOffset');

  // Dock viewport widths -> approximate 3D toolbar inner width (dock panel minus 24px horizontal inset).
  const dockCases: ReadonlyArray<{ viewport: number; availableWidth: number; expectRows: 1 | 2; maxPanelTop: number }> = [
    { viewport: 1024, availableWidth: 500, expectRows: 2, maxPanelTop: 104 },
    { viewport: 1280, availableWidth: 650, expectRows: 2, maxPanelTop: 104 },
    { viewport: 1440, availableWidth: 780, expectRows: 1, maxPanelTop: 58 },
    { viewport: 1920, availableWidth: 1080, expectRows: 1, maxPanelTop: 58 },
  ];
  for (const c of dockCases) {
    const layout = toolbarLayout(c.availableWidth, TOOLBAR_DEFAULT_METRICS);
    assert.equal(layout.helpRow, 1, `${c.viewport}px dock: ? stays on row 1`);
    assert.equal(layout.zonesRow, c.expectRows, `${c.viewport}px dock: zone group row`);
    assert.equal(layout.rows, c.expectRows, `${c.viewport}px dock: total rows`);
    assert.ok(layout.panelTop <= c.maxPanelTop, `${c.viewport}px dock: panelTop ${layout.panelTop} <= ${c.maxPanelTop}`);
    assert.equal(layout.panelTop, toolbarTopOffset(TOOLBAR_DEFAULT_METRICS.topOffset, layout.toolbarHeight, TOOLBAR_DEFAULT_METRICS.gap));
  }

  // Sweep every width from 360px to 1920px: ? never wraps to row 2 alone.
  for (let w = 360; w <= 1920; w += 20) {
    const layout = toolbarLayout(w, TOOLBAR_DEFAULT_METRICS);
    assert.equal(layout.helpRow, 1, `width ${w}: ? never drops to row 2`);
    assert.ok(layout.rows === 1 || layout.zonesRow === 2, `width ${w}: row 2 only exists when zone group wraps`);
  }
});
