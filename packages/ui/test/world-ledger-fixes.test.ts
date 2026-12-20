// Block B14 fixes: Escape and Tab in the wallet dialogs, which page 重试 asks for, a list replaced
// by a fresh first page, the kernel's gross as is, and the catalog after a manual world retry.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { LedgerEntry, LedgerQuery } from '@agent-office/shared';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld, type FixtureWorldOptions } from '../src/world/fixture.ts';
import { ledgerFeedKey } from '../src/world/model.ts';
import { useWorldStore } from '../src/world/store.ts';
import { dialogKeyPlan } from '../src/components/world/dialogKeys.ts';
import { ledgerRetryTarget } from '../src/components/world/walletModel.ts';
import { retryLedger, retryWorld } from '../src/components/world/walletActions.ts';
import { LEDGER_ROW_HEIGHT, newEntriesPlan, topChange } from '../src/components/world/ledgerWindow.ts';
import { describeLedgerEntry, ledgerDelta } from '../src/components/world/ledgerText.ts';

const store = () => useWorldStore.getState();
const ALL: LedgerQuery = { limit: 2 };
const feed = () => store().ledgers[ledgerFeedKey(ALL)];

async function setup(salaries: number, options: FixtureWorldOptions = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1_000_000, ...options });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  if (salaries) fx.paySalaries('run-0', Array.from({ length: salaries }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 2 as const })));
  return fx;
}

// ---- 1. Escape and Tab -------------------------------------------------------------------------

test('dialog keys: Escape closes only the dialog that holds focus (or when focus fell to the body)', () => {
  assert.deepEqual(dialogKeyPlan({ key: 'Escape', shift: false, focus: 'inside', index: 0, count: 3 }), { action: 'close' });
  assert.deepEqual(dialogKeyPlan({ key: 'Escape', shift: false, focus: 'nowhere', index: -1, count: 3 }), { action: 'close' });
  assert.equal(dialogKeyPlan({ key: 'Escape', shift: false, focus: 'elsewhere', index: -1, count: 3 }), null, 'another layer on top closes itself');
  assert.equal(dialogKeyPlan({ key: 'Enter', shift: false, focus: 'inside', index: 0, count: 3 }), null);
});

test('dialog keys: the wallet popover, the ledger drawer and the profile panel are on the shared Dialog; the side panels step aside for it', () => {
  // P1c: the three modal world panels moved to components/Dialog.tsx, whose layer carries the marker App.tsx
  // steps aside for and which takes back focus that falls to the body (reclaimFocus).
  const app = readFileSync(new URL('../src/App.tsx', import.meta.url), 'utf8');
  assert.match(app, /closest\('\[data-handles-escape\]'\)/, 'App still uses this marker');
  const dialog = readFileSync(new URL('../src/components/Dialog.tsx', import.meta.url), 'utf8');
  assert.match(dialog, /data-handles-escape=""/);
  assert.match(dialog, /MutationObserver/, 'focus that falls to the body when a control is removed is taken back');
  assert.match(dialog, /addEventListener\('focusout'/, 'focus blurred away to nowhere is taken back');
  for (const file of ['LedgerDrawer.tsx', 'WalletChip.tsx', 'MemberProfilePanel.tsx']) {
    const source = readFileSync(new URL('../src/components/world/' + file, import.meta.url), 'utf8');
    assert.match(source, /<Dialog\b/, file);
    assert.match(source, /reclaimFocus/, file);
    assert.doesNotMatch(source, /useDialogFocus/, file);
  }
  const hook = readFileSync(new URL('../src/components/world/useDialogFocus.ts', import.meta.url), 'utf8');
  assert.match(hook, /stopImmediatePropagation\(\)/);
  assert.match(hook, /if \(sidePanelYields\(dialogStack\.isTop\(stackId\), otherModalOpen\(root\)\)\) return;/, 'a side panel leaves keys to a layer open on top');
  assert.match(hook, /dialogStack\.open\(stackId\)/, 'the panel is on the stack, so App leaves Esc to it');
});

test('dialog keys: Dialog and useDialogFocus register on dialogStack before paint, and side panels yield to any non-inert modal', () => {
  const dialog = readFileSync(new URL('../src/components/Dialog.tsx', import.meta.url), 'utf8');
  assert.match(dialog, /useLayoutEffect\(\(\) => \{\s*if \(!open\) return;[\s\S]*?dialogStack\.open\(id\)/,
    'Dialog joins dialogStack in useLayoutEffect before paint so Esc cannot race first mount');
  const hook = readFileSync(new URL('../src/components/world/useDialogFocus.ts', import.meta.url), 'utf8');
  assert.match(hook, /useLayoutEffect\(\(\) => \{\s*if \(!open\) return;[\s\S]*?dialogStack\.open\(stackId\)/,
    'side panel joins dialogStack in useLayoutEffect before paint');
  assert.doesNotMatch(hook, /:not\(\[data-dialog-panel\]\)/,
    'otherModalOpen must not ignore open shared Dialog panels');
  assert.match(hook, /!el\.inert/, 'otherModalOpen skips only inert fading-out modals');
});

test('dialog keys: Tab cycles inside, and re-enters from the body when a button vanished', () => {
  const tab = (focus: 'inside' | 'nowhere' | 'elsewhere', index: number, shift = false, count = 3) => dialogKeyPlan({ key: 'Tab', shift, focus, index, count });
  assert.deepEqual(tab('inside', 0), { action: 'focus', index: 1 });
  assert.deepEqual(tab('inside', 2), { action: 'focus', index: 0 });
  assert.deepEqual(tab('inside', 0, true), { action: 'focus', index: 2 });
  assert.deepEqual(tab('nowhere', -1), { action: 'focus', index: 0 });
  assert.deepEqual(tab('nowhere', -1, true), { action: 'focus', index: 2 });
  assert.deepEqual(tab('inside', -1), { action: 'focus', index: 0 }, 'on the container itself');
  assert.deepEqual(tab('inside', 0, false, 0), { action: 'block' });
  assert.equal(tab('elsewhere', -1), null);
});

// ---- 2. Which page 重试 asks for ------------------------------------------------------------------

test('store: a failed first-page refresh is marked "first", a failed older page "older"', async () => {
  const fx = await setup(5);
  await store().load();
  await store().loadLedger(ALL);
  fx.failNext('getLedger', 'before');
  await store().loadLedger(ALL);
  assert.equal(feed().status, 'ready');
  assert.equal(feed().errorAt, 'first');
  assert.equal(ledgerRetryTarget(feed()), 'first');
  // An older page loading meanwhile does not hide the failed refresh.
  await store().loadMoreLedger(ALL);
  assert.equal(feed().entries.length, 4);
  assert.equal(feed().errorAt, 'first');
  assert.notEqual(feed().error, null);
  await store().loadLedger(ALL);
  assert.equal(feed().error, null);
  assert.equal('errorAt' in feed(), false);
  fx.failNext('getLedger', 'before');
  await store().loadMoreLedger(ALL);
  assert.equal(feed().errorAt, 'older');
  assert.equal(ledgerRetryTarget(feed()), 'older');
  await retryLedger(ALL);
  assert.equal(feed().error, null);
  assert.equal('errorAt' in feed(), false);
  assert.equal(feed().entries.length, 5);
});

test('store: a first load that fails is retried as a first page', async () => {
  const fx = await setup(3);
  await store().load();
  fx.failNext('getLedger', 'before');
  await store().loadLedger(ALL);
  assert.equal(feed().status, 'error');
  assert.equal(feed().errorAt, 'first');
  assert.equal(ledgerRetryTarget(feed()), 'first');
  assert.equal(ledgerRetryTarget(undefined), 'first');
  await retryLedger(ALL);
  assert.equal(feed().status, 'ready');
  assert.deepEqual(feed().entries.map((e) => e.id), [3, 2]);
});

test('drawer retry after a reconnect: the failed refresh is retried as the first page, so missed entries come back', async () => {
  const fx = await setup(3, { eventDelivery: 'manual' });
  await store().load();
  await store().loadLedger(ALL); // [3, 2], older pages behind
  // While "disconnected", 4 more salaries are paid and their events never arrive.
  fx.paySalaries('run-1', Array.from({ length: 4 }, (_, i) => ({ taskId: 'n' + i, agentId: 'b', baseTier: 1 as const })));
  fx.failNext('getLedger', 'before');
  await store().loadLedger(ALL); // the refresh after the reconnect fails
  assert.equal(ledgerRetryTarget(feed()), 'first', 'the old drawer asked for an older page here');
  await retryLedger(ALL);
  assert.equal(feed().error, null);
  assert.equal(feed().entries[0].id, 7, 'the newest entry missed while disconnected is on top');
});

// ---- 3. A list replaced by a fresh first page ------------------------------------------------------

test('list: a replaced first page is not "50 new entries"', () => {
  const held = [{ id: 40 }, { id: 39 }, { id: 38 }];
  assert.deepEqual(topChange([{ id: 42 }, { id: 41 }, ...held], 40), { kind: 'added', added: 2 });
  assert.deepEqual(topChange(held, 40), { kind: 'none', added: 0 });
  assert.deepEqual(topChange([...held, { id: 37 }], 40), { kind: 'none', added: 0 }, 'an older page appended');
  const fresh = Array.from({ length: 50 }, (_, i) => ({ id: 200 - i }));
  assert.deepEqual(topChange(fresh, 40), { kind: 'replaced', added: 0 });
  assert.deepEqual(topChange(fresh, null), { kind: 'none', added: 0 });
  assert.deepEqual(topChange([], 40), { kind: 'none', added: 0 });
  // Only "added" moves a reader who scrolled down; a replaced list sends them to the top instead.
  assert.equal(newEntriesPlan({ scrollTop: 30 * LEDGER_ROW_HEIGHT, added: topChange(fresh, 40).added }).notify, false);
});

test('store + list: after a reconnect gap the first page replaces the list and topChange calls it "replaced"', async () => {
  const fx = await setup(3, { eventDelivery: 'manual' });
  await store().load();
  await store().loadLedger(ALL);
  const before = feed().entries[0].id;
  fx.paySalaries('run-1', Array.from({ length: 5 }, (_, i) => ({ taskId: 'g' + i, agentId: 'a', baseTier: 1 as const })));
  await store().loadLedger(ALL); // page [8, 7]: does not reach 3, and more is behind it
  assert.deepEqual(feed().entries.map((e) => e.id), [8, 7]);
  assert.equal(topChange(feed().entries, before).kind, 'replaced');
});

// ---- 5. The kernel's gross, as is ---------------------------------------------------------------

test('ledger text: the "all" view shows the kernel gross, never member + treasury added up', () => {
  // A kernel answer whose parts do not add up to gross: the UI shows gross, not its own sum.
  const odd: LedgerEntry = {
    id: 1, kind: 'salary', createdAt: 0, agentId: 'a', gross: 300, memberDelta: 250, treasuryDelta: 30,
    salary: { runId: 'r', taskId: 't', sessionId: 's', taskTitle: '修登录页', baseTier: 3, reworkCount: 0, finalTier: 3 },
  };
  assert.equal(ledgerDelta(odd, 'all'), 300);
  const line = describeLedgerEntry(odd, { nameOf: () => '小林', isUninstalled: () => false, itemOf: () => null, catalogLoaded: false, view: 'all' });
  assert.equal(line.amount, '+300');
  assert.match(line.title, /得 300 金币/);
  const buy: LedgerEntry = { id: 2, kind: 'purchase', createdAt: 0, agentId: null, gross: 600, memberDelta: 0, treasuryDelta: -600, purchase: { itemId: 'x.y', ownedId: 'own_1', requestId: 'r' } };
  assert.equal(ledgerDelta(buy, 'all'), -600);
});

// ---- extra: catalog after a manual world retry ----------------------------------------------------

test('wallet retry: a world load retried by hand also fetches the catalog', async () => {
  const fx = await setup(1);
  fx.setCorrupt(true);
  await store().load();
  assert.equal(store().status, 'error');
  assert.equal(store().catalog, null);
  fx.setCorrupt(false);
  await retryWorld();
  assert.equal(store().status, 'ready');
  assert.equal(store().catalogStatus, 'ready');
  assert.equal(store().catalog?.currency.name, '金币');
  // Still failing: no catalog request.
  const fx2 = await setup(0);
  fx2.setCorrupt(true);
  await store().load();
  const before = fx2.requests.length;
  await retryWorld();
  assert.equal(fx2.requests.filter((r) => r.path === '/api/world/catalog').length, 0);
  assert.equal(fx2.requests.length, before + 1);
});
