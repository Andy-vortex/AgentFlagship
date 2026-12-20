// P1b: the shared tab list (components/tabList.ts) used by settings, the inspector, the floating
// workspace's view switch and the roster's filters; the resize handles' keys for heights and for the
// floating window's corner (components/separatorKeys.ts); and the Dialog shell's two new options,
// returnFocus and portal (their pure parts in components/dialogLogic.ts). The page-level behaviour is
// checked in scripts/verify-world-browser.py (check_tabs_and_handles).
import assert from 'node:assert/strict';
import test from 'node:test';
import { nextTab, tabElementId, tabList } from '../src/components/tabList.ts';
import { cornerSizeForKey, separatorWidthForKey } from '../src/components/separatorKeys.ts';
import { portalTarget, returnChain } from '../src/components/dialogLogic.ts';

type View = 'terminal' | 'receipt' | 'spec';
const KEYS: readonly View[] = ['terminal', 'receipt', 'spec'];

function key(k: string, mods: Partial<{ altKey: boolean; ctrlKey: boolean; metaKey: boolean }> = {}) {
  const e = { key: k, altKey: false, ctrlKey: false, metaKey: false, ...mods, prevented: false, preventDefault() { e.prevented = true; } };
  return e;
}

// ── Tab list ──

test('tab list: roles, ids and aria wiring; only the chosen tab is in the Tab order', () => {
  const tabs = tabList({ keys: KEYS, active: 'receipt', onSelect: () => {}, idPrefix: 'inspector', label: '过程栏视图' });
  assert.deepEqual(tabs.list, { role: 'tablist', 'aria-label': '过程栏视图', 'aria-orientation': 'horizontal' });
  const t = tabs.tab('terminal');
  const r = tabs.tab('receipt');
  assert.equal(t.id, 'inspector-tab-terminal');
  assert.equal(t.role, 'tab');
  assert.equal(t['aria-selected'], false);
  assert.equal(r['aria-selected'], true);
  assert.equal(t['aria-controls'], 'inspector-panel');
  assert.equal(t.tabIndex, -1);
  assert.equal(r.tabIndex, 0);
  assert.deepEqual(tabs.panel(), { id: 'inspector-panel', role: 'tabpanel', 'aria-labelledby': 'inspector-tab-receipt' });
  assert.equal(tabElementId('x', 'y'), 'x-tab-y');
});

test('tab list: arrows move and switch at once, wrapping; Home and End jump; other keys are left alone', () => {
  const picked: View[] = [];
  const tabs = tabList({ keys: KEYS, active: 'terminal', onSelect: (k) => picked.push(k), idPrefix: 'p', label: 'l' });
  for (const [from, k, to] of [
    ['terminal', 'ArrowRight', 'receipt'],
    ['spec', 'ArrowRight', 'terminal'],
    ['terminal', 'ArrowLeft', 'spec'],
    ['receipt', 'ArrowDown', 'spec'],
    ['receipt', 'ArrowUp', 'terminal'],
    ['receipt', 'Home', 'terminal'],
    ['terminal', 'End', 'spec'],
  ] as const) {
    picked.length = 0;
    const e = key(k);
    tabs.tab(from).onKeyDown(e);
    assert.deepEqual(picked, [to], `${from} ${k}`);
    assert.equal(e.prevented, true);
  }
  picked.length = 0;
  for (const e of [key('Enter'), key('Tab'), key('a'), key('ArrowRight', { altKey: true }), key('ArrowRight', { ctrlKey: true })]) {
    tabs.tab('terminal').onKeyDown(e);
    assert.equal(e.prevented, false, e.key);
  }
  assert.deepEqual(picked, []);
  tabs.select('spec');
  assert.deepEqual(picked, ['spec']);
});

test('tab list: vertical orientation; a chosen key missing from the list leaves the first tab reachable', () => {
  const tabs = tabList({ keys: ['a', 'b'], active: 'gone' as 'a', onSelect: () => {}, idPrefix: 's', label: 'l', orientation: 'vertical' });
  assert.equal(tabs.list['aria-orientation'], 'vertical');
  assert.equal(tabs.tab('a').tabIndex, 0);
  assert.equal(tabs.tab('b').tabIndex, -1);
  assert.equal(tabs.tab('a')['aria-selected'], false);
});

test('tab list: two lists over one panel; the panel names both choices', () => {
  const scope = tabList({ keys: ['latest', 'all'], active: 'all', onSelect: () => {}, idPrefix: 'scope', label: 'l', panelId: 'ledger' });
  const status = tabList({ keys: ['all', 'done'], active: 'done', onSelect: () => {}, idPrefix: 'status', label: 'l', panelId: 'ledger' });
  assert.equal(scope.tab('latest')['aria-controls'], 'ledger');
  assert.equal(status.tab('done')['aria-controls'], 'ledger');
  assert.deepEqual(scope.panel(status.tabId('done')), { id: 'ledger', role: 'tabpanel', 'aria-labelledby': 'scope-tab-all status-tab-done' });
});

test('next tab: the pure step behind the keys', () => {
  assert.equal(nextTab(KEYS, 'spec', 'ArrowRight'), 'terminal');
  assert.equal(nextTab(KEYS, 'terminal', 'PageDown'), null);
});

// ── Resize handles ──

test('resize handle for a height: the panel above grows with ↓, the panel below with ↑', () => {
  const top = { min: 100, max: 300, reset: 200, step: 10, panel: 'top' as const };
  assert.equal(separatorWidthForKey('ArrowDown', false, 200, top), 210);
  assert.equal(separatorWidthForKey('ArrowUp', false, 200, top), 190);
  assert.equal(separatorWidthForKey('ArrowLeft', false, 200, top), null);
  const bottom = { ...top, panel: 'bottom' as const };
  assert.equal(separatorWidthForKey('ArrowUp', true, 200, bottom), 240);
  assert.equal(separatorWidthForKey('ArrowDown', true, 200, bottom), 160);
});

test('docked workspace edge: percent steps of 2, clamped to 32–74, Enter back to 56', () => {
  const dock = { min: 32, max: 74, reset: 56, step: 2, panel: 'right' as const };
  assert.equal(separatorWidthForKey('ArrowLeft', false, 56, dock), 58);
  assert.equal(separatorWidthForKey('ArrowRight', true, 56, dock), 48);
  assert.equal(separatorWidthForKey('ArrowLeft', true, 72, dock), 74);
  assert.equal(separatorWidthForKey('Enter', false, 40, dock), 56);
});

test('corner handle: ← → change the width, ↑ ↓ the height, Home/End/Enter both; limits hold', () => {
  const width = { min: 480, max: 1200, reset: 980, step: 16 };
  const height = { min: 360, max: 800, reset: 640, step: 16 };
  const size = { width: 900, height: 600 };
  assert.deepEqual(cornerSizeForKey('ArrowRight', false, size, width, height), { width: 916, height: 600 });
  assert.deepEqual(cornerSizeForKey('ArrowLeft', true, size, width, height), { width: 836, height: 600 });
  assert.deepEqual(cornerSizeForKey('ArrowDown', false, size, width, height), { width: 900, height: 616 });
  assert.deepEqual(cornerSizeForKey('ArrowUp', true, size, width, height), { width: 900, height: 536 });
  assert.deepEqual(cornerSizeForKey('Home', false, size, width, height), { width: 480, height: 360 });
  assert.deepEqual(cornerSizeForKey('End', false, size, width, height), { width: 1200, height: 800 });
  assert.deepEqual(cornerSizeForKey('Enter', false, size, width, height), { width: 980, height: 640 });
  assert.deepEqual(cornerSizeForKey('ArrowRight', true, { width: 1190, height: 600 }, width, height), { width: 1200, height: 600 });
  assert.equal(cornerSizeForKey('Tab', false, size, width, height), null);
});

// ── Dialog: returnFocus and portal ──

test('dialog return chain: an explicit target comes first, then the openers; no duplicates; none → just the openers', () => {
  assert.deepEqual(returnChain('card-button', ['palette-input', 'rail-button']), ['card-button', 'palette-input', 'rail-button']);
  assert.deepEqual(returnChain('rail-button', ['palette-input', 'rail-button']), ['rail-button', 'palette-input']);
  assert.deepEqual(returnChain(null, ['opener']), ['opener']);
  assert.deepEqual(returnChain(undefined, []), []);
});

test('dialog portal: the body when asked for (and there is a document), else in place', () => {
  const doc = { body: 'BODY' };
  assert.equal(portalTarget(true, doc), 'BODY');
  assert.equal(portalTarget(false, doc), null);
  assert.equal(portalTarget(true, undefined), null);
  assert.equal(portalTarget(true, { body: null }), null);
});
