// Block SW-G-R2: a button that spends is never where the focus goes by itself and is pressed by a press of its own; each of
// the three guards of a purchase on its way is enough alone; what the two listeners of the shop let through (keys, a burst
// of clicks), run on a stand-in for the page. In a real page: scripts/world_shop_checks.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { WorldCatalogItem } from '@agent-office/shared';
import { createClickBurst, type Click } from '../src/components/world/clickBurst.ts';
import { mayConfirm, type PurchaseFlow } from '../src/components/world/shopFlow.ts';
import { confirmText } from '../src/components/world/shopModel.ts';
import { useClickBurst } from '../src/components/world/useClickBurst.ts';
import { usePressGate } from '../src/components/world/usePressGate.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld, FIXTURE_CATALOG } from '../src/world/fixture.ts';
import { useWorldStore } from '../src/world/store.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { ShopItemDetail } = await vite.ssrLoadModule('/src/components/world/ShopItemRow.tsx');

const PLANT = FIXTURE_CATALOG.items.find(i => i.id === 'furniture.plant') as WorldCatalogItem;
const TREASURY = { kind: 'treasury' as const };
const TEXT = confirmText(PLANT, TREASURY, '公司金库', 5000, '金币');
const failed = (retryable: boolean) => ({ itemId: PLANT.id, stage: 'failed', failure: { headline: '不确定有没有买成', hint: '再试一次' } as never, retryable, unknown: retryable, text: TEXT }) as PurchaseFlow;
const confirm: PurchaseFlow = { itemId: PLANT.id, stage: 'confirm', text: TEXT };
const busy: PurchaseFlow = { itemId: PLANT.id, stage: 'busy', text: TEXT };
const done: PurchaseFlow = { itemId: PLANT.id, stage: 'done', ownedId: 'o', duplicate: false, balanceText: null, equip: 'idle' };

type Props = Record<string, any>;
/** Everything the detail of an item draws, components drawn too (they have no hooks), in order. */
function drawn(node: React.ReactNode): React.ReactElement<Props>[] {
  if (Array.isArray(node)) return node.flatMap(drawn);
  if (!React.isValidElement<Props>(node)) return [];
  if (typeof node.type === 'function') return drawn((node.type as (p: Props) => React.ReactNode)(node.props));
  return [node, ...drawn(node.props.children)];
}
const detail = (flow: PurchaseFlow, on: { confirm?: () => void; cancel?: () => void; other?: () => void } = {}) => {
  const other = on.other ?? (() => {});
  return drawn(ShopItemDetail({ item: PLANT, flow, onConfirm: on.confirm ?? (() => {}), onCancel: on.cancel ?? (() => {}), onArrange: other, onEquip: other, onWardrobe: other }));
};
const buttons = (flow: PurchaseFlow, on?: Parameters<typeof detail>[1]) => detail(flow, on).filter(e => e.type === 'button').map(e => e.props);

test('the focus never goes by itself to a button that spends; that one comes after the one that does not', () => {
  for (const [name, flow, spends] of [['confirm', confirm, 1], ['lost answer', failed(true), 1], ['refused', failed(false), 0], ['busy', busy, 0], ['done', done, 0]] as const) {
    let sent = 0;
    const all = buttons(flow, { confirm: () => { sent += 1; } });
    // What spends is found by pressing it, not by its name.
    const money = all.map(b => { const was = sent; b.onClick?.(); return sent > was; });
    assert.equal(money.filter(Boolean).length, spends, name);
    const first = all.flatMap((b, i) => (b['data-flow-focus'] ? [i] : []));
    assert.equal(first.length, 1, `${name}: one place for the focus`);
    assert.equal(money[first[0]], false, `${name}: the focus is on a button that spends`);
    assert.ok(!all.some(b => b.autoFocus || b['data-autofocus'] || b.type !== 'button'), name);
    if (spends) assert.ok(first[0] < money.indexOf(true), `${name}: Tab comes to the one that spends first`);
  }
  assert.equal(buttons(confirm)[0].children, '取消');
  assert.equal(buttons(failed(true))[0].children, '知道了');
});

test('the focus of the result is on 好的 whatever else it offers, which comes after it and is pressed by hand', () => {
  for (const equip of ['idle', 'busy', 'done', { failed: '没换成' }] as const) {
    const heard: string[] = [];
    const all = buttons({ ...done, equip } as PurchaseFlow, { cancel: () => heard.push('closed'), other: () => heard.push('other') });
    assert.deepEqual(all.flatMap(b => (b['data-flow-focus'] ? [b['data-testid']] : [])), ['shop-result-ok'], JSON.stringify(equip));
    assert.equal(all[0]['data-testid'], 'shop-result-ok', 'Tab goes on from it to the others');
    all.find(b => b['data-flow-focus'])!.onClick();
    assert.deepEqual(heard, ['closed'], 'Enter where the focus is only closes the notice');
    assert.ok(all.length >= 3, 'the others are offered too');
  }
});

test('a screen reader hears with the focus what is bought, for how much and out of whose money', () => {
  const all = detail(confirm);
  const box = all.find(e => e.props['data-testid'] === 'shop-confirm')!.props;
  assert.deepEqual([box.role, box['aria-label']], ['group', `确认购买${PLANT.name}`]);
  const said = all.find(e => e.props.id === box['aria-describedby'])!.props.children as string;
  assert.ok(said.includes(PLANT.name) && said.includes(`${PLANT.price} 金币`) && said.includes('用公司金库'), said);
  assert.equal(buttons(confirm).find(b => b['data-flow-focus'])!['aria-describedby'], box['aria-describedby']);
  assert.match(confirmText(PLANT, { kind: 'member', agentId: 'claude' }, 'Claude', 500, '金币'), /Claude ?的钱包/);
});

// ---- the three guards of a purchase on its way ----

afterEach(() => useWorldStore.getState().reset());

/**
 * The spending button pressed five times, drawn anew after each press, while the answer is held back; how many requests
 * were sent. A guard that is on is the one of the shop itself: the button (what ShopItemRow draws while busy), the rule
 * (mayConfirm, asked first by ShopPanel's confirm; test/shop-steps.test.ts holds that it is), the store (purchase).
 */
async function sentWith(start: PurchaseFlow, on: { button: boolean; rule: boolean; store: boolean }): Promise<number> {
  useWorldStore.getState().reset();
  const fx = createFixtureWorld({ now: () => 1000 });
  let sent = 0;
  const adapter = createHttpWorldAdapter(async (path, init) => {
    if (path !== '/api/world/purchases') return fx.fetch(path, init);
    sent += 1;
    return new Promise<Response>(() => {});
  });
  setWorldAdapter(adapter);
  await useWorldStore.getState().load();
  let flow: PurchaseFlow = start;
  let n = 0;
  const onConfirm = () => {
    if (on.rule && !mayConfirm(flow, PLANT.id)) return;
    flow = busy;
    if (on.store) void useWorldStore.getState().purchase(PLANT.id, TREASURY);
    else void adapter.purchase({ itemId: PLANT.id, payer: TREASURY, requestId: `request-${n++}` });
  };
  for (let press = 0; press < 5; press++) {
    const button = buttons(flow, { confirm: onConfirm }).find(b => ['shop-confirm-buy', 'shop-retry'].includes(b['data-testid']))!;
    if (on.button) button.onClick?.();
    else onConfirm();
    await new Promise(r => setImmediate(r));
  }
  return sent;
}

const OFF = { button: false, rule: false, store: false };
for (const guard of ['button', 'rule', 'store'] as const) {
  test(`a purchase on its way is not sent again with only this guard left: the ${guard}`, async () => {
    assert.equal(await sentWith(confirm, { ...OFF, [guard]: true }), 1, '确认购买');
    assert.equal(await sentWith(failed(true), { ...OFF, [guard]: true }), 1, '再试一次');
  });
}

test('with none of the three guards each press is a request (so the tests above see what a guard does)', async () => {
  assert.equal(await sentWith(confirm, OFF), 5);
  assert.equal(await sentWith(confirm, { button: true, rule: true, store: true }), 1);
});

// ---- the listeners, on a stand-in for the page ----

class FakeElement {
  readonly fits: string;
  constructor(fits: string) { this.fits = fits; }
  closest(selector: string) { return selector.split(', ').some(s => this.fits.split(' ').includes(s)) ? this : null; }
}

/** A page with one window: capture listeners of the window, then the element pressed, then the window's others. */
function fakePage(hook: () => void) {
  let listeners: { type: string; fn: (e: unknown) => void; capture: boolean }[] = [];
  const cleanups: (() => void)[] = [];
  const g = globalThis as Record<string, any>;
  const was = { window: g.window, Element: g.Element };
  g.Element = FakeElement;
  g.window = { addEventListener: (type: string, fn: (e: unknown) => void, capture = false) => listeners.push({ type, fn, capture }),
    removeEventListener: (type: string, fn: unknown, capture = false) => { listeners = listeners.filter(l => l.type !== type || l.fn !== fn || l.capture !== capture); } };
  // The hook only has effects: run at once, as after the first drawing.
  const dispatcher = (React as Record<string, any>).__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED.ReactCurrentDispatcher;
  const before = dispatcher.current;
  dispatcher.current = { useEffect: (effect: () => void | (() => void)) => { const undo = effect(); if (undo) cleanups.push(undo); } };
  try { hook(); } finally { dispatcher.current = before; }
  return {
    /** Sends the event; true when `target` heard of it. */
    send(type: string, target: FakeElement | null, props: object = {}): boolean {
      let stopped = false;
      const e = { type, target, repeat: false, isComposing: false, isTrusted: true, preventDefault() {}, stopPropagation() { stopped = true; }, stopImmediatePropagation() { stopped = true; }, ...props };
      for (const l of listeners) if (l.type === type && l.capture) l.fn(e);
      const heard = !stopped;
      for (const l of listeners) if (l.type === type && !l.capture && !stopped) l.fn(e);
      return heard;
    },
    /** What the hook was in is gone from the page. */
    unmount() { for (const undo of cleanups) undo(); },
    listening: () => listeners.length,
    restore() { Object.assign(g, was); },
  };
}
const panel = { current: { contains: () => true } as unknown as HTMLElement };

test('keys on the page: a repeat never reaches the button, nor the end of a Space it did not begin; a lost keyboard locks nothing', () => {
  const page = fakePage(() => usePressGate(panel));
  try {
    const [buy, cancel] = [new FakeElement('button'), new FakeElement('button')];
    const down = (key: string, on: FakeElement, repeat = false) => page.send('keydown', on, { key, repeat });
    const up = (key: string, on: FakeElement) => page.send('keyup', on, { key });
    assert.equal(down('Enter', buy), true);
    assert.equal(down('Enter', cancel, true), false, 'stopped before the button hears of it');
    assert.equal(down(' ', cancel), false, 'while Enter is still down');
    assert.equal(up(' ', cancel), false, 'Space presses when it comes up: this one was not let through');
    up('Enter', cancel);
    assert.equal(down(' ', buy), true);
    assert.equal(up(' ', buy), true, 'one whole press');
    down(' ', buy);
    assert.equal(up(' ', cancel), false, 'the focus went on meanwhile');
    down('Enter', buy);
    page.send('blur', null);
    assert.equal(down('Enter', cancel), true, 'let go in another window: the next press counts');
  } finally { page.restore(); }
});

test('a burst of clicks is one click: what goes on with it is known by its number, for fingers counted by three', () => {
  const touch = (detail: number, x = 100): Click => ({ detail, pointer: 'touch', x, y: 50 });
  const mouse = (detail: number, x = 100): Click => ({ detail, pointer: 'mouse', x, y: 50 });
  const run = (...clicks: Click[]) => { const goesOn = createClickBurst(); return clicks.map(c => goesOn(c)); };
  assert.deepEqual(run(mouse(1), mouse(2), mouse(3), mouse(3)), [false, true, true, true]);
  assert.deepEqual(run(touch(1), touch(2), touch(3), touch(1, 104), touch(2), touch(3), touch(1)), [false, true, true, true, true, true, true]);
  assert.deepEqual(run(mouse(1), mouse(1), mouse(1)), [false, false, false], 'clicks apart are clicks');
  assert.deepEqual(run(touch(1), touch(1), touch(2), touch(1)), [false, false, true, false], 'two and a pause');
  assert.deepEqual(run(touch(1), touch(2), touch(3), touch(1, 160)), [false, true, true, false], 'another place');
  assert.deepEqual(run(mouse(1), mouse(2), mouse(3), mouse(1)), [false, true, true, false], 'a mouse is not counted by three');
  const pressed: Click = { detail: 0, pointer: '', x: 0, y: 0 };
  assert.deepEqual(run(mouse(2), pressed, pressed, pressed), [true, false, false, false], 'a key or a screen reader presses each time');
});

test('the rest of a burst does not reach the buttons of a step of buying, nor anything else when it began there', () => {
  const page = fakePage(() => useClickBurst(panel, '.o3d-shop-flow'));
  try {
    const [inFlow, elsewhere] = [new FakeElement('button .o3d-shop-flow'), new FakeElement('button')];
    const click = (on: FakeElement, detail: number) => page.send('click', on, { detail, pointerType: 'mouse', clientX: 9, clientY: 9 });
    assert.deepEqual([click(inFlow, 1), click(inFlow, 2), click(inFlow, 3)], [true, false, false]);
    assert.equal(click(inFlow, 1), true, 'a click of its own');
    assert.equal(click(inFlow, 0), true, 'a screen reader');
    assert.equal(click(elsewhere, 1), true);
    assert.equal(click(elsewhere, 2), true, 'a burst that began elsewhere is not the business of the shop');
    assert.equal(click(inFlow, 3), false, 'but presses no step that comes up under it');
    // 取消, and the panel is shorter: the rest lands on the picture. Not its press, its click nor its double click is heard.
    assert.equal(click(inFlow, 1), true);
    const other = (type: string, detail: number, button = 0) => page.send(type, elsewhere, { detail, button, clientX: 9, clientY: 9 });
    assert.deepEqual([other('mousedown', 2), click(elsewhere, 2), other('dblclick', 2), other('mousedown', 3), click(elsewhere, 3)], [false, false, false, false, false]);
    assert.equal(other('mousedown', 2, 2), true, 'another button of the mouse');
    assert.deepEqual([other('mousedown', 1), click(elsewhere, 1), other('mousedown', 2), click(elsewhere, 2), other('dblclick', 2)], [true, true, true, true, true], 'the next burst is heard');
    // A key or a screen reader's press in between, inside or elsewhere, is heard and is no end of the burst; nor does one begin it.
    for (const on of [inFlow, elsewhere]) {
      click(inFlow, 1);
      assert.equal(click(on, 0), true);
      assert.equal(click(elsewhere, 2), false);
    }
    click(elsewhere, 1); click(inFlow, 0);
    assert.equal(click(elsewhere, 2), true);
    // A finger, counted from 1 again.
    const tap = (on: FakeElement, detail: number) => {
      page.send('pointerdown', on, { pointerType: 'touch' });
      const pressed = page.send('mousedown', on, { detail, button: 0, clientX: 9, clientY: 9 });
      return [pressed, page.send('click', on, { detail, pointerType: 'touch', clientX: 9, clientY: 9 })];
    };
    assert.deepEqual([tap(inFlow, 1), tap(elsewhere, 2), tap(elsewhere, 3), tap(elsewhere, 1), tap(elsewhere, 2)], [[true, true], [false, false], [false, false], [false, false], [false, false]]);
    // 去布置 closes the shop with the first click: the rest of that burst is still stopped, and then nothing is left behind.
    assert.equal(click(inFlow, 1), true);
    page.unmount();
    assert.deepEqual([click(elsewhere, 2), click(elsewhere, 3)], [false, false]);
    assert.equal(click(elsewhere, 1), true);
    assert.equal(page.listening(), 0);
  } finally { page.restore(); }
  const source = readFileSync(new URL('../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  assert.match(source, /useClickBurst\(panelRef, '\.o3d-shop-flow'\)/);
});
