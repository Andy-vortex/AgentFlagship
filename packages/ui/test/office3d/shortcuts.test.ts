import assert from 'node:assert/strict';
import test from 'node:test';
import {
  SHORTCUTS, SHORTCUT_GROUPS, ZONE_LABEL, keyIsForSomethingElse, shortcutFor, zoneLockedNote,
  type KeyTargetLike, type Shortcut,
} from '../../src/office3d/logic/shortcuts.ts';
import { ZONE_IDS } from '../../src/office3d/logic/officePlan.ts';

test('shortcuts: no key combination is bound twice', () => {
  const seen = new Map<string, string>();
  for (const s of SHORTCUTS) {
    const shifts = s.shift === 'any' ? [false, true] : [s.shift];
    for (const key of s.keys) {
      for (const shift of shifts) {
        const combo = `${shift ? 'Shift+' : ''}${key}`;
        assert.equal(seen.get(combo), undefined, `${combo}: ${seen.get(combo)} and ${s.id}`);
        seen.set(combo, s.id);
      }
    }
  }
  assert.equal(new Set(SHORTCUTS.map(s => s.id)).size, SHORTCUTS.length, 'ids are unique');
});

test('shortcuts: every entry has keys, a shown label, a description and a known group', () => {
  const groups = new Set(SHORTCUT_GROUPS.map(g => g.id));
  for (const s of SHORTCUTS) {
    assert.ok(s.keys.length > 0, s.id);
    assert.ok(s.label.trim().length > 0, s.id);
    assert.ok(s.description.trim().length >= 2, s.id);
    assert.ok(groups.has(s.group), s.id);
  }
  for (const g of SHORTCUT_GROUPS) assert.ok(SHORTCUTS.some(s => s.group === g.id), `${g.id} is not empty`);
});

test('shortcuts: the list holds what the design names (0, 1–8, + / -, arrows, ?, Tab, Enter, Esc)', () => {
  const press = (key: string, shiftKey = false) => shortcutFor({ key, shiftKey })?.action ?? null;
  assert.deepEqual(press('0'), { kind: 'home' });
  ZONE_IDS.forEach((zone, i) => {
    assert.deepEqual(press(String(i + 1)), { kind: 'zone', zone }, `key ${i + 1}`);
    assert.ok(SHORTCUTS.find(s => s.id === `zone-${zone}`)?.description.includes(ZONE_LABEL[zone]));
  });
  assert.deepEqual(press('8'), { kind: 'zone', zone: 'executive' });
  assert.equal(press('9'), null);
  assert.deepEqual(press('+', true), { kind: 'zoom', dir: 1 });
  assert.deepEqual(press('='), { kind: 'zoom', dir: 1 });
  assert.deepEqual(press('-'), { kind: 'zoom', dir: -1 });
  assert.deepEqual(press('ArrowLeft'), { kind: 'orbit', azimuth: -1, polar: 0 });
  assert.deepEqual(press('ArrowDown'), { kind: 'orbit', azimuth: 0, polar: 1 });
  assert.deepEqual(press('ArrowLeft', true), { kind: 'pan', right: -1, forward: 0 });
  assert.deepEqual(press('ArrowUp', true), { kind: 'pan', right: 0, forward: 1 });
  assert.deepEqual(press('?', true), { kind: 'help' });
  // Listed for the help, handled by the name tags and the card: not bound by the view.
  for (const key of ['Tab', 'Enter', 'Escape']) {
    assert.equal(press(key), null, key);
    assert.ok(SHORTCUTS.some(s => s.keys.includes(key) && s.action === null), key);
  }
});

test('shortcuts: never with Ctrl, ⌘ or Alt, nor while an input method composes', () => {
  for (const mod of ['ctrlKey', 'metaKey', 'altKey', 'isComposing'] as const) {
    for (const key of ['0', '1', '+', '-', 'ArrowLeft', '?', 'k', 'b', 'j', ',']) {
      assert.equal(shortcutFor({ key, [mod]: true }), null, `${mod} ${key}`);
    }
  }
  // The app's own keys are not in the table at all.
  for (const key of ['k', 'b', 'j', ',', 'n', 'K']) assert.equal(shortcutFor({ key }), null, key);
});

test('shortcuts: a custom table is matched the same way', () => {
  const table: Shortcut[] = [{ id: 'x', keys: ['x'], shift: true, label: 'Shift + X', description: '测试', group: 'view', action: { kind: 'home' } }];
  assert.equal(shortcutFor({ key: 'x' }, table), null);
  assert.equal(shortcutFor({ key: 'x', shiftKey: true }, table)?.id, 'x');
});

/** A stand-in for an element: its tag, type, editability and the ancestors `closest` can find. */
function el(tagName: string, extra: { type?: string; editable?: boolean; inside?: string[] } = {}): KeyTargetLike & { found: object | null } {
  const found = extra.inside && extra.inside.length > 0 ? { roles: extra.inside } : null;
  return {
    tagName,
    type: extra.type,
    isContentEditable: extra.editable ?? false,
    found,
    closest(selector: string) {
      if (!found) return null;
      return extra.inside!.some(r => selector.includes(r)) ? found : null;
    },
  };
}

test('shortcuts: keys typed into fields, cards, panels and dialogs of the view are left alone', () => {
  for (const type of [undefined, 'text', 'search', 'number', 'email', 'password', 'range', 'radio']) {
    assert.equal(keyIsForSomethingElse(el('INPUT', { type })), true, `input ${type}`);
  }
  assert.equal(keyIsForSomethingElse(el('textarea')), true);
  assert.equal(keyIsForSomethingElse(el('SELECT')), true);
  assert.equal(keyIsForSomethingElse(el('DIV', { editable: true })), true);
  assert.equal(keyIsForSomethingElse(el('SPAN', { inside: ['[role="dialog"]'] })), true);
  assert.equal(keyIsForSomethingElse(el('BUTTON', { inside: ['[role="dialog"]'] })), true, 'a button in the card');
  assert.equal(keyIsForSomethingElse(el('INPUT', { type: 'checkbox', inside: ['[role="dialog"]'] })), true, 'a checkbox in a panel');
  assert.equal(keyIsForSomethingElse(el('DIV', { inside: ['[role="combobox"]'] })), true);
  assert.equal(keyIsForSomethingElse(el('DIV', { inside: ['[data-shortcuts-off]'] })), true);
});

test('shortcuts: keys on the view, its toolbar and name tags work', () => {
  assert.equal(keyIsForSomethingElse(null), false);
  assert.equal(keyIsForSomethingElse(undefined), false);
  assert.equal(keyIsForSomethingElse(el('DIV')), false, 'the view itself');
  assert.equal(keyIsForSomethingElse(el('BUTTON')), false, 'a toolbar button or a name tag');
  assert.equal(keyIsForSomethingElse(el('INPUT', { type: 'button' })), false);
  assert.equal(keyIsForSomethingElse(el('INPUT', { type: 'checkbox' })), false);
  assert.equal(keyIsForSomethingElse({}), false, 'an element with nothing known about it');
});

test('shortcuts: a dialog around the whole view (the floating workspace window) does not count', () => {
  const target = el('BUTTON', { inside: ['[role="dialog"]'] });
  assert.equal(keyIsForSomethingElse(target, found => found !== target.found), false);
  assert.equal(keyIsForSomethingElse(target, found => found === target.found), true);
  // A text field is a text field wherever it is.
  assert.equal(keyIsForSomethingElse(el('INPUT', { inside: ['[role="dialog"]'] }), () => false), true);
});

test('shortcuts: Esc description matches the top-layer-first rule', () => {
  const esc = SHORTCUTS.find(s => s.id === 'close');
  assert.ok(esc);
  assert.match(esc.description, /每次只关最上面的一层/);
  assert.match(esc.description, /收起工作台/);
});

test('shortcuts: a locked zone says so in words', () => {
  assert.equal(ZONE_LABEL.shop, '商店区');
  assert.equal(SHORTCUTS.find(s => s.id === 'zone-shop')?.description, '看商店区');
  assert.equal(zoneLockedNote('shop'), '商店区还没解锁，镜头先不动。');
  assert.match(zoneLockedNote('meeting'), /会议区还没解锁/);
  assert.match(zoneLockedNote('meeting'), /镜头先不动/);
  for (const zone of ZONE_IDS) {
    assert.ok(zoneLockedNote(zone).includes(ZONE_LABEL[zone]), zone);
    assert.doesNotMatch(zoneLockedNote(zone), /区区/, zone);
  }
});

test('shortcuts: 6 and 7 look at the terrace and the lobby; locked notes say what to buy', () => {
  assert.deepEqual(shortcutFor({ key: '6' })?.action, { kind: 'zone', zone: 'terrace' });
  assert.deepEqual(shortcutFor({ key: '7' })?.action, { kind: 'zone', zone: 'lobby' });
  assert.equal(SHORTCUTS.find(s => s.id === 'zone-terrace')?.description, '看露台');
  assert.equal(SHORTCUTS.find(s => s.id === 'zone-lobby')?.description, '看大堂');
  assert.match(zoneLockedNote('terrace'), /屋顶花园/);
  assert.match(zoneLockedNote('lobby'), /前台大堂/);
  for (const zone of ['terrace', 'lobby'] as const) {
    const note = zoneLockedNote(zone);
    assert.doesNotMatch(note, /区区/);
    assert.doesNotMatch(note, /露台区|大堂区/);
  }
});
