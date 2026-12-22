// P1 (dialogs and keyboard): the pure parts of the shared dialog shell (components/Dialog.tsx), the
// settings tab list and resize handle keys, the command palette's member names, and the focus ring's
// contrast in both themes. What needs a real page (focus moving, Tab staying in, Escape closing only the
// top layer, focus going back to the opener) is checked in scripts/verify-world-browser.py.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { EscapeNode } from '../src/components/dialogLogic.ts';
import {
  FOCUSABLE_SELECTOR,
  createDialogStack,
  escapeBelongsToInner,
  keepContentWhileClosing,
  keepLayerAfterExit,
  pickReturnTarget,
  rovingIndex,
  tabWrapTarget,
} from '../src/components/dialogLogic.ts';
import { separatorWidthForKey } from '../src/components/separatorKeys.ts';
import { paletteMemberName, paletteMemberSubtitle } from '../src/components/commandPaletteNames.ts';
import { contrastRatio, hexToRgb } from '../src/office3d/logic/contrast.ts';

// ── Tab stays inside ──

test('tab wrap: the edges wrap, the middle is left to the browser', () => {
  assert.equal(tabWrapTarget(3, 2, false), 0); // last → first
  assert.equal(tabWrapTarget(3, 0, true), 2); // first, Shift → last
  assert.equal(tabWrapTarget(3, 1, false), null);
  assert.equal(tabWrapTarget(3, 1, true), null);
  assert.equal(tabWrapTarget(3, 0, false), null);
  assert.equal(tabWrapTarget(3, 2, true), null);
});

test('tab wrap: focus outside the list (on the dialog itself) comes back in at the matching end', () => {
  assert.equal(tabWrapTarget(4, -1, false), 0);
  assert.equal(tabWrapTarget(4, -1, true), 3);
});

test('tab wrap: one control keeps focus on itself; none leaves it to the caller', () => {
  assert.equal(tabWrapTarget(1, 0, false), 0);
  assert.equal(tabWrapTarget(1, 0, true), 0);
  assert.equal(tabWrapTarget(0, -1, false), null);
});

test('focusable selector: covers the usual controls and skips disabled ones and tabindex=-1', () => {
  for (const part of ['button:not([disabled])', 'a[href]', 'select:not([disabled])', 'textarea:not([disabled])', '[tabindex]:not([tabindex="-1"])']) {
    assert.ok(FOCUSABLE_SELECTOR.includes(part), part);
  }
  assert.ok(FOCUSABLE_SELECTOR.includes('input:not([disabled]):not([type="hidden"])'));
});

// ── Escape closes only the dialog on top ──

test('dialog stack: the last opened is on top; closing it hands the top back', () => {
  const stack = createDialogStack();
  assert.equal(stack.size(), 0);
  assert.equal(stack.isTop('a'), false);
  stack.open('a');
  stack.open('b');
  assert.equal(stack.isTop('b'), true);
  assert.equal(stack.isTop('a'), false);
  stack.close('b');
  assert.equal(stack.isTop('a'), true);
  stack.close('a');
  assert.equal(stack.size(), 0);
});

test('dialog stack: closing one underneath leaves the top alone; reopening moves it up; unknown ids are ignored', () => {
  const stack = createDialogStack();
  stack.open('a');
  stack.open('b');
  stack.close('a');
  assert.equal(stack.isTop('b'), true);
  assert.equal(stack.size(), 1);
  stack.open('c');
  stack.open('b');
  assert.equal(stack.isTop('b'), true);
  assert.equal(stack.size(), 2);
  stack.close('nope');
  assert.equal(stack.size(), 2);
});

/** A tiny tree of fake elements, enough for closest() and contains(). */
function node(attrs: string[], parent: FakeNode | null = null): FakeNode {
  return new FakeNode(attrs, parent);
}
class FakeNode implements EscapeNode {
  attrs: string[];
  parent: FakeNode | null;
  constructor(attrs: string[], parent: FakeNode | null) {
    this.attrs = attrs;
    this.parent = parent;
  }
  closest(selector: string): FakeNode | null {
    const wanted = selector.split(',').map((s) => s.trim());
    return ancestors(this).find((n) => n.attrs.some((attr) => wanted.includes(attr))) ?? null;
  }
  contains(other: unknown): boolean {
    return other instanceof FakeNode && ancestors(other).includes(this);
  }
}
/** The node itself, then its parent, and so on up. */
function ancestors(start: FakeNode): FakeNode[] {
  const out: FakeNode[] = [];
  for (let n: FakeNode | null = start; n; n = n.parent) out.push(n);
  return out;
}

test('escape: a nested dialog or a field that cancels its own edit goes first; the dialog stays', () => {
  const layer = node(['[data-handles-escape]']);
  const panel = node(['[role="dialog"]'], layer);
  const button = node([], panel);
  const inner = node(['[role="dialog"]'], panel);
  const innerButton = node([], inner);
  const titleEditor = node(['[data-handles-escape]'], panel);
  assert.equal(escapeBelongsToInner(button, panel), false);
  assert.equal(escapeBelongsToInner(panel, panel), false);
  assert.equal(escapeBelongsToInner(innerButton, panel), true);
  assert.equal(escapeBelongsToInner(titleEditor, panel), true);
  assert.equal(escapeBelongsToInner(null, panel), false);
  // The dialog's own layer (outside the panel) is not "inner".
  assert.equal(escapeBelongsToInner(layer, panel), false);
});

// ── Focus goes back to the opener ──

test('return target: the opener when it is still there, else the chain of the dialog it came from, else the fallback', () => {
  const ok = new Set(['rail-button', 'composer']);
  const usable = (el: string) => ok.has(el);
  assert.equal(pickReturnTarget(['rail-button'], usable), 'rail-button');
  // Opened from the command palette's search box, which has closed since: its own opener is next.
  assert.equal(pickReturnTarget(['palette-input', 'rail-button'], usable), 'rail-button');
  assert.equal(pickReturnTarget(['palette-input', 'gone-menu-item'], usable, 'composer'), 'composer');
  assert.equal(pickReturnTarget([], usable, 'composer'), 'composer');
  assert.equal(pickReturnTarget([null, undefined], usable, null), null);
  assert.equal(pickReturnTarget(['gone'], usable, 'also-gone'), null);
});

// ── Settings tab list ──

test('tab list keys: arrows move and wrap, Home and End jump, other keys do nothing', () => {
  assert.equal(rovingIndex(4, 0, 'ArrowDown'), 1);
  assert.equal(rovingIndex(4, 3, 'ArrowDown'), 0);
  assert.equal(rovingIndex(4, 0, 'ArrowUp'), 3);
  assert.equal(rovingIndex(4, 2, 'ArrowRight'), 3);
  assert.equal(rovingIndex(4, 2, 'ArrowLeft'), 1);
  assert.equal(rovingIndex(4, 2, 'Home'), 0);
  assert.equal(rovingIndex(4, 1, 'End'), 3);
  assert.equal(rovingIndex(4, 1, 'Enter'), null);
  assert.equal(rovingIndex(0, 0, 'ArrowDown'), null);
  assert.equal(rovingIndex(4, -1, 'ArrowDown'), 1);
});

// ── The inspector's resize handle ──

const INSPECTOR = { min: 360, max: 620, reset: 460, panel: 'right' as const };

test('resize handle: the panel on the right grows with ← and shrinks with →; Shift moves four steps', () => {
  assert.equal(separatorWidthForKey('ArrowLeft', false, 460, INSPECTOR), 476);
  assert.equal(separatorWidthForKey('ArrowRight', false, 460, INSPECTOR), 444);
  assert.equal(separatorWidthForKey('ArrowLeft', true, 460, INSPECTOR), 524);
  assert.equal(separatorWidthForKey('ArrowRight', true, 460, INSPECTOR), 396);
});

test('resize handle: stays within the limits; Home, End and Enter; other keys are not taken', () => {
  assert.equal(separatorWidthForKey('ArrowLeft', true, 610, INSPECTOR), 620);
  assert.equal(separatorWidthForKey('ArrowRight', true, 370, INSPECTOR), 360);
  assert.equal(separatorWidthForKey('Home', false, 500, INSPECTOR), 360);
  assert.equal(separatorWidthForKey('End', false, 500, INSPECTOR), 620);
  assert.equal(separatorWidthForKey('Enter', false, 600, INSPECTOR), 460);
  assert.equal(separatorWidthForKey('ArrowUp', false, 500, INSPECTOR), null);
  assert.equal(separatorWidthForKey('Tab', false, 500, INSPECTOR), null);
});

test('resize handle: a panel on the left grows with →', () => {
  const left = { min: 200, max: 400, reset: 260, panel: 'left' as const, step: 10 };
  assert.equal(separatorWidthForKey('ArrowRight', false, 260, left), 270);
  assert.equal(separatorWidthForKey('ArrowLeft', false, 260, left), 250);
});

// ── Command palette: member names ──

test('palette names: the world name when the world is loaded and the member has one, else the tool name', () => {
  const members = { claude: { displayName: '小克' }, codex: { displayName: null } };
  assert.equal(paletteMemberName(members, 'claude', 'Claude Code'), '小克');
  assert.equal(paletteMemberName(members, 'codex', 'Codex CLI'), 'Codex CLI');
  assert.equal(paletteMemberName(members, 'gemini', 'Gemini CLI'), 'Gemini CLI');
  // World not loaded, or the kernel has no world routes: exactly as before.
  assert.equal(paletteMemberName(null, 'claude', 'Claude Code'), 'Claude Code');
});

test('palette names: the subtitle keeps the tool name searchable when the member goes by another name', () => {
  assert.equal(paletteMemberSubtitle('Claude Code', 'Claude Code', 'claude'), '@claude');
  assert.equal(paletteMemberSubtitle('小克', 'Claude Code', 'claude'), 'Claude Code · @claude');
});

// ── Focus ring ──

test('focus ring: opaque, and at least 3:1 against every background it sits on, light and dark', () => {
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
  const light = css.slice(css.indexOf(':root'), css.indexOf("[data-theme='dark']"));
  const dark = css.slice(css.indexOf("[data-theme='dark']"));
  for (const [name, block] of [['light', light], ['dark', dark]] as const) {
    const read = (v: string) => block.match(new RegExp('--' + v + ':\\s*([^;]+);'))?.[1]?.trim() ?? '';
    const ring = read('ao-focus-ring');
    assert.match(ring, /^#[0-9a-f]{6}$/i, `${name}: the ring is an opaque colour, got ${ring}`);
    for (const bg of ['ao-bg-canvas', 'ao-bg-rail', 'ao-bg-surface', 'ao-bg-elevated']) {
      const value = read(bg);
      assert.match(value, /^#[0-9a-f]{6}$/i, `${name} ${bg}`);
      const ratio = contrastRatio(hexToRgb(ring), hexToRgb(value));
      assert.ok(ratio >= 3, `${name}: ring ${ring} on ${bg} ${value} is ${ratio.toFixed(2)}:1`);
    }
  }
  // Every focus outline uses the ring.
  assert.equal((css.match(/outline: 2px solid var\(--ao-focus-ring\)/g) ?? []).length, 2);
});

// ── Layer unmount after exit animation ──

test('keepLayerAfterExit: keeps the layer mounted when reopened, unmounts only when still closed', () => {
  assert.equal(keepLayerAfterExit(true), true);
  assert.equal(keepLayerAfterExit(false), false);
});

test('keepContentWhileClosing: content stays as shown during the fade-out and updates while open', () => {
  assert.equal(keepContentWhileClosing({ open: true }, { open: false }), true);
  assert.equal(keepContentWhileClosing({ open: false }, { open: false }), true);
  assert.equal(keepContentWhileClosing({ open: true }, { open: true }), false);
  assert.equal(keepContentWhileClosing({ open: false }, { open: true }), false);
});
