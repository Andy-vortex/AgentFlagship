// P1c: the world panels on the shared Dialog. The pure parts: where focus goes back (several targets, getters
// asked at close time), what a key pressed outside the top dialog does, when a 3D side panel leaves a key to a
// modal open on top of it (review N1), and the profile panel's fallback after the 3D card is gone. The page-level
// Esc combinations are checked in scripts/verify-world-browser.py (check_world_dialogs, check_escape_layers).
import assert from 'node:assert/strict';
import test from 'node:test';
import { outsideKeyPlan, resolveReturnTargets, returnChain } from '../src/components/dialogLogic.ts';
import { dialogKeyPlan, escapeFocusPlace, escapeReachesPanel, sidePanelYields } from '../src/components/world/dialogKeys.ts';

test('return targets: elements and getters in order, getters asked now, empty ones and repeats dropped', () => {
  const card = { id: 'card' };
  const row = { id: 'row' };
  let asked = 0;
  const later = () => { asked += 1; return row; };
  assert.deepEqual(resolveReturnTargets([card, null, later, undefined, () => null, card]), [card, row]);
  assert.equal(asked, 1);
  assert.deepEqual(resolveReturnTargets(card), [card]);
  assert.deepEqual(resolveReturnTargets(undefined), []);
  assert.deepEqual(resolveReturnTargets(() => undefined), []);
});

test('return chain: a list of explicit targets comes first, then the openers not already named', () => {
  assert.deepEqual(returnChain(['a', 'b'], ['b', 'c']), ['a', 'b', 'c']);
  assert.deepEqual(returnChain([], ['c']), ['c']);
  assert.deepEqual(returnChain('a', ['c']), ['a', 'c']);
});

test('keys outside the top dialog: Esc closes it, Tab brings focus back in; inside the panel the panel decides', () => {
  assert.equal(outsideKeyPlan('Escape', false, false), 'close');
  assert.equal(outsideKeyPlan('Tab', false, false), 'focus');
  assert.equal(outsideKeyPlan('Escape', true, false), null);
  assert.equal(outsideKeyPlan('Tab', true, false), null);
  assert.equal(outsideKeyPlan('Escape', false, true), null, 'an IME composition keeps its Esc');
  assert.equal(outsideKeyPlan('Enter', false, false), null);
});

test('side panel: leaves every key to a layer above it on the stack or another modal (N1: the 「?」 list over the shop)', () => {
  assert.equal(sidePanelYields(true, false), false, 'the panel is the top layer');
  assert.equal(sidePanelYields(false, false), true, 'settings, the command palette, the profile panel, the 「?」 list above it');
  assert.equal(sidePanelYields(true, true), true, 'a modal that is not on the stack');
  // Without one on top, the B15 rule stands: Esc with focus elsewhere in the 3D view still closes the panel.
  assert.deepEqual(dialogKeyPlan({ key: 'Escape', shift: false, focus: escapeFocusPlace('elsewhere', true), index: -1, count: 0 }), { action: 'close' });
});

test('side panel on top: Esc reaches it from the view, the top bar or the message box, not from another Esc handler', () => {
  assert.equal(escapeReachesPanel(true, true), true, 'elsewhere in the 3D view (its root handles Escape too)');
  assert.equal(escapeReachesPanel(false, false), true, 'the wallet button a closed popover gave focus back to');
  assert.equal(escapeReachesPanel(false, true), false, 'a title being edited, an open menu: that one goes first');
});

test('the 3D view\'s 「?」 list is on the same stack of modal layers (N1), so the app and the side panels step aside', async () => {
  const { readFileSync } = await import('node:fs');
  const help = readFileSync(new URL('../src/office3d/ui/ShortcutHelp.tsx', import.meta.url), 'utf8');
  assert.match(help, /dialogStack\.open\(stackId\)/);
  assert.match(help, /dialogStack\.close\(stackId\)/);
  assert.match(help, /addEventListener\('keydown', onOutsideKey, true\)/, 'Esc with focus on the page body still closes it first');
});

test('the 3D card and the arrange panel (useEscape) are on the stack too: App leaves Esc to them, a layer above goes first', async () => {
  const { readFileSync } = await import('node:fs');
  const hook = readFileSync(new URL('../src/office3d/ui/useEscape.ts', import.meta.url), 'utf8');
  assert.match(hook, /dialogStack\.open\(id\)/);
  assert.match(hook, /dialogStack\.close\(id\)/);
  assert.match(hook, /!dialogStack\.isTop\(id\)\) return;/);
});
