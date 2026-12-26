import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry, OwnedItem, WorldBalances, WorldMemberProfile, WorldProfile, WorldServerEvent, WorldSnapshot } from '@agent-office/shared';
import {
  applySnapshot,
  applyWorldEvent,
  initialWorldData,
  ledgerFeedKey,
  memberOwner,
  mergeFirstPage,
  mergeOlderPage,
  newestHeldLedgerId,
  cleanText,
  textProblem,
  TEXT_LIMITS,
  receiveWorldEvent,
  selectEquipped,
  selectEquippedOwned,
  selectIsOwned,
  selectMemberBalance,
  selectMemberDisplayName,
  selectOwnedBy,
  selectOwnersOf,
  selectPurchaseHint,
  selectTreasuryBalance,
  selectWorldDisplayName,
  shortfall,
} from '../src/world/model.ts';
import type { WorldData } from '../src/world/model.ts';
import { FIXTURE_CATALOG } from '../src/world/fixture.ts';

const world = (revision: number, displayName = 'w' + revision): WorldProfile => ({ displayName, revision, updatedAt: revision, economyStartedAt: 0 });
const member = (agentId: string, revision: number, extra: Partial<WorldMemberProfile> = {}): WorldMemberProfile => ({
  agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {},
  revision, updatedAt: revision ? revision : null, known: true, ...extra,
});
const salary = (id: number, agentId: string, gross = 100): LedgerEntry => ({
  id, kind: 'salary', createdAt: id, agentId, gross, memberDelta: gross - gross / 10, treasuryDelta: gross / 10,
  salary: { runId: 'r', taskId: 't' + id, sessionId: 's', taskTitle: 'x', baseTier: 1, reworkCount: 0, finalTier: 1 },
});
const buy = (id: number, agentId: string | null, price: number, itemId = 'apparel.head.cap-blue'): LedgerEntry => ({
  id, kind: 'purchase', createdAt: id, agentId, gross: price,
  memberDelta: agentId ? -price : 0, treasuryDelta: agentId ? 0 : -price,
  purchase: { itemId, ownedId: 'own_' + String(id).padStart(16, '0'), requestId: 'req' + id + 'xxxxx' },
});
const owned = (ledgerId: number, owner: OwnedItem['owner'], itemId = 'apparel.head.cap-blue'): OwnedItem => ({
  id: 'own_' + String(ledgerId).padStart(16, '0'), itemId, owner, acquiredAt: ledgerId, ledgerId,
});
const bal = (treasury: number, members: Record<string, number> = {}): WorldBalances => ({ treasury, members });
const appended = (entries: LedgerEntry[], balances: WorldBalances, acquired?: OwnedItem[]): WorldServerEvent =>
  ({ type: 'LEDGER_APPENDED', entries, balances, ...(acquired ? { acquired } : {}) });

const snapshot = (extra: Partial<WorldSnapshot> = {}): WorldSnapshot => ({
  world: world(1), members: [member('a', 0), member('b', 0)], balances: bal(10, { a: 90 }), inventory: [], catalogVersion: 'v1', ledgerHead: 0,
  layout: { level: 0, placements: [], decor: {}, revision: 0 }, quarantined: 0, milestones: [], memberStats: {}, ...extra,
});

function ready(extra: Partial<WorldSnapshot> = {}): WorldData {
  return applySnapshot(initialWorldData(), snapshot(extra));
}

function loading(): WorldData {
  return { ...initialWorldData(), status: 'loading', syncing: true };
}

test('model: a snapshot fills the store and becomes ready', () => {
  const d = ready({ inventory: [owned(5, 'treasury'), owned(2, memberOwner('a'))], ledgerHead: 6 });
  assert.equal(d.status, 'ready');
  assert.equal(d.world?.displayName, 'w1');
  assert.deepEqual(Object.keys(d.members), ['a', 'b']);
  assert.deepEqual(d.inventory.map((o) => o.ledgerId), [2, 5]);
  assert.equal(d.catalogVersion, 'v1');
  assert.equal(d.ledgerHead, 6, 'the balances belong to the snapshot\'s ledger position');
  assert.equal(initialWorldData().ledgerHead, null);
});

test('model: world profile events apply by revision; older ones are dropped, duplicates change nothing', () => {
  let d = ready();
  d = applyWorldEvent(d, { type: 'WORLD_PROFILE_UPDATED', world: world(3, '三') });
  assert.equal(d.world?.displayName, '三');
  const same = applyWorldEvent(d, { type: 'WORLD_PROFILE_UPDATED', world: world(2, '二') });
  assert.equal(same, d, 'an older revision is dropped');
  assert.equal(applyWorldEvent(d, { type: 'WORLD_PROFILE_UPDATED', world: world(3, '三') }), d, 'the same revision again is a duplicate');
});

test('model: member events apply only with a higher revision (equipping bumps it too), and add new members', () => {
  let d = ready();
  d = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 2, { displayName: '小林' }) });
  assert.equal(d.members.a.displayName, '小林');
  const older = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 1, { displayName: '旧' }) });
  assert.equal(older, d);
  const cap = { ownedId: 'own_0000000000000001', itemId: 'apparel.head.cap-blue', assetKey: 'head.cap.blue' };
  const same = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 2, { displayName: '别的' }) });
  assert.equal(same, d, 'an equal revision is a duplicate or a late copy');
  d = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 3, { displayName: '小林', equipment: { head: cap } }) });
  assert.deepEqual(d.members.a.equipment.head, cap, 'equipping comes with the next revision');
  const late = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 2, { displayName: '小林' }) });
  assert.deepEqual(late.members.a.equipment.head, cap, 'the copy from before equipping, arriving late, is dropped');
  d = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('new', 0) });
  assert.ok(d.members.new);
});

test('model: a ledger event moves balances, merges entries into matching feeds and items into the inventory', () => {
  let d = ready();
  d = { ...d, ledgers: {
    all: mergeFirstPage(undefined, {}, { entries: [salary(1, 'a')], nextBefore: null }),
    'agent:b': mergeFirstPage(undefined, { agentId: 'b' }, { entries: [], nextBefore: null }),
    treasury: mergeFirstPage(undefined, { account: 'treasury' }, { entries: [salary(1, 'a')], nextBefore: null }),
  } };
  d = applyWorldEvent(d, appended([buy(2, 'a', 60)], bal(10, { a: 30 }), [owned(2, memberOwner('a'))]));
  assert.deepEqual(d.balances, bal(10, { a: 30 }));
  assert.equal(d.ledgerHead, 2);
  assert.deepEqual(d.ledgers.all.entries.map((e) => e.id), [2, 1]);
  assert.deepEqual(d.ledgers['agent:b'].entries, []);
  assert.deepEqual(d.ledgers.treasury.entries.map((e) => e.id), [1], 'a member purchase does not touch the treasury view');
  assert.deepEqual(d.inventory.map((o) => o.id), [owned(2, 'member:a').id]);
});

test('model: the same ledger event twice changes nothing the second time', () => {
  const event = appended([salary(4, 'a'), salary(5, 'b')], bal(20, { a: 180, b: 90 }));
  const once = applyWorldEvent({ ...ready(), ledgers: { all: mergeFirstPage(undefined, {}, { entries: [], nextBefore: null }) } }, event);
  const twice = applyWorldEvent(once, event);
  assert.equal(twice, once);
  assert.deepEqual(twice.ledgers.all.entries.map((e) => e.id), [5, 4]);
});

test('model: an older ledger event arriving late does not roll balances back', () => {
  let d = ready();
  d = applyWorldEvent(d, appended([salary(7, 'a')], bal(30, { a: 270 })));
  d = applyWorldEvent(d, appended([salary(6, 'a')], bal(20, { a: 180 })));
  assert.deepEqual(d.balances, bal(30, { a: 270 }));
  assert.equal(d.ledgerHead, 7);
});

test('model: events before any snapshot are dropped (the snapshot will hold them)', () => {
  const idle = initialWorldData();
  assert.equal(receiveWorldEvent(idle, { type: 'WORLD_PROFILE_UPDATED', world: world(5) }), idle);
  const unavailable = { ...idle, status: 'unavailable' as const };
  assert.equal(receiveWorldEvent(unavailable, appended([salary(1, 'a')], bal(10))), unavailable);
});

test('model: events during a snapshot request are queued, then replayed over the snapshot', () => {
  let d = loading();
  d = receiveWorldEvent(d, { type: 'WORLD_PROFILE_UPDATED', world: world(4, '事件里的') });
  d = receiveWorldEvent(d, appended([salary(9, 'a')], bal(99, { a: 900 })));
  assert.equal(d.pending.length, 2);
  assert.equal(d.world, null);
  d = applySnapshot(d, snapshot({ world: world(3, '快照里的'), balances: bal(10, { a: 90 }) }));
  assert.equal(d.world?.displayName, '事件里的', 'the event is newer than the snapshot');
  assert.deepEqual(d.balances, bal(99, { a: 900 }));
  assert.equal(d.pending.length, 0);
});

test('model: a queued event older than the snapshot does not overwrite the snapshot', () => {
  let d = loading();
  d = receiveWorldEvent(d, { type: 'WORLD_PROFILE_UPDATED', world: world(2, '旧事件') });
  d = receiveWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 1, { displayName: '旧名' }) });
  d = applySnapshot(d, snapshot({ world: world(5, '新快照'), members: [member('a', 3, { displayName: '新名' })] }));
  assert.equal(d.world?.displayName, '新快照');
  assert.equal(d.members.a.displayName, '新名');
});

test('model: a queued ledger event the snapshot already holds (id <= ledgerHead) leaves its balances alone', () => {
  // The snapshot was read after entries 9 and 10; the event for 9 arrived while the request was in flight.
  let d = loading();
  d = receiveWorldEvent(d, appended([salary(9, 'a')], bal(10, { a: 90 }), [owned(9, 'treasury')]));
  d = applySnapshot(d, snapshot({ balances: bal(20, { a: 180 }), ledgerHead: 10 }));
  assert.deepEqual(d.balances, bal(20, { a: 180 }), 'never shows the older balances, not even briefly');
  assert.equal(d.ledgerHead, 10);
  assert.deepEqual(d.inventory.map((o) => o.ledgerId), [9], 'entries and items still merge by id');
  d = receiveWorldEvent(d, appended([salary(10, 'a')], bal(20, { a: 180 })));
  assert.deepEqual(d.balances, bal(20, { a: 180 }));
  d = receiveWorldEvent(d, appended([salary(11, 'b')], bal(30, { a: 180, b: 90 })));
  assert.deepEqual(d.balances, bal(30, { a: 180, b: 90 }), 'the first entry past the snapshot moves them');
});

test('model: a snapshot keeps ledger feeds and takes its own ledger position; newestHeldLedgerId sees both', () => {
  let d = ready();
  d = { ...d, ledgers: { all: mergeFirstPage(undefined, {}, { entries: [salary(1, 'a')], nextBefore: null }) } };
  d = applyWorldEvent(d, appended([salary(2, 'a')], bal(20)));
  assert.equal(newestHeldLedgerId(d), 2);
  d = applySnapshot(d, snapshot({ balances: bal(30), ledgerHead: 5 }));
  assert.deepEqual(d.ledgers.all.entries.map((e) => e.id), [2, 1]);
  assert.equal(d.ledgerHead, 5);
  assert.deepEqual(d.balances, bal(30));
  assert.equal(newestHeldLedgerId(d), 5);
  assert.equal(newestHeldLedgerId({ ...d, ledgerHead: null }), 2);
  assert.equal(newestHeldLedgerId(initialWorldData()), 0);
});

test('model: an unknown event type changes nothing', () => {
  const d = ready();
  assert.equal(applyWorldEvent(d, { type: 'ROOM_PLACED' } as unknown as WorldServerEvent), d);
});

test('model ledger paging: first page, older pages, refresh with and without overlap', () => {
  const q = {};
  let feed = mergeFirstPage(undefined, q, { entries: [salary(10, 'a'), salary(9, 'a')], nextBefore: 9 });
  feed = mergeOlderPage(feed, { entries: [salary(8, 'a'), salary(7, 'a')], nextBefore: null });
  assert.deepEqual([feed.entries.map((e) => e.id), feed.nextBefore], [[10, 9, 8, 7], null]);
  const overlap = mergeFirstPage(feed, q, { entries: [salary(12, 'a'), salary(11, 'a'), salary(10, 'a')], nextBefore: 10 });
  assert.deepEqual([overlap.entries.map((e) => e.id), overlap.nextBefore], [[12, 11, 10, 9, 8, 7], null], 'joined: the deeper paging is kept');
  const gap = mergeFirstPage(feed, q, { entries: [salary(30, 'a'), salary(29, 'a')], nextBefore: 29 });
  assert.deepEqual([gap.entries.map((e) => e.id), gap.nextBefore], [[30, 29], 29], 'a possible gap: restart from the page');
  const filtered = mergeFirstPage(
    mergeFirstPage(undefined, { agentId: 'a' }, { entries: [salary(5, 'a')], nextBefore: 5 }),
    { agentId: 'a' }, { entries: [salary(20, 'a'), salary(5, 'a')], nextBefore: 5 },
  );
  assert.deepEqual(filtered.entries.map((e) => e.id), [20, 5], 'ids of a filtered view are not contiguous');
  assert.equal(ledgerFeedKey({ agentId: 'a', limit: 5 }), 'agent:a');
  assert.equal(ledgerFeedKey({ account: 'treasury', before: 3 }), 'treasury');
  assert.equal(ledgerFeedKey(), 'all');
});

test('selectors: display names, balances, world name', () => {
  const d = applyWorldEvent(ready(), { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 1, { displayName: '小林' }) });
  const agents = [{ id: 'a', displayName: 'Claude Code' }, { id: 'b', displayName: 'Codex' }];
  assert.equal(selectMemberDisplayName(d, 'a', agents), '小林');
  assert.equal(selectMemberDisplayName(d, 'b', agents), 'Codex', 'no profile name: the tool name');
  assert.equal(selectMemberDisplayName(d, 'zz', agents), 'zz');
  assert.equal(selectMemberDisplayName(initialWorldData(), 'a', agents), 'Claude Code', 'works before the world loads');
  assert.equal(selectMemberBalance(d, 'a'), 90);
  assert.equal(selectMemberBalance(d, 'b'), 0, 'no wallet counts as 0');
  assert.equal(selectTreasuryBalance(d), 10);
  assert.equal(selectWorldDisplayName(d, 'AgentFlagship'), 'w1');
  assert.equal(selectWorldDisplayName({ ...initialWorldData(), status: 'unavailable' }, 'AgentFlagship'), 'AgentFlagship');
  assert.equal(shortfall(120, 70), 50);
  assert.equal(shortfall(60, 70), 0);
});

test('selectors: ownership, equipment, purchase hints', () => {
  const cap = owned(3, memberOwner('a'));
  const sofa = owned(4, 'treasury', 'furniture.sofa');
  let d = ready({ inventory: [cap, sofa], balances: bal(700, { a: 50, b: 500 }) });
  d = { ...d, catalog: FIXTURE_CATALOG };
  d = applyWorldEvent(d, { type: 'MEMBER_PROFILE_UPDATED', member: member('a', 1, { equipment: { head: { ownedId: cap.id, itemId: cap.itemId, assetKey: 'head.cap.blue' } } }) });
  assert.equal(selectIsOwned(d, 'apparel.head.cap-blue'), true);
  assert.equal(selectIsOwned(d, 'apparel.head.cap-blue', memberOwner('b')), false);
  assert.deepEqual(selectOwnersOf(d, 'apparel.head.cap-blue'), ['member:a']);
  assert.deepEqual(selectOwnedBy(d, 'treasury').map((o) => o.itemId), ['furniture.sofa']);
  assert.equal(selectEquipped(d, 'a', 'head')?.ownedId, cap.id);
  assert.equal(selectEquipped(d, 'a', 'top'), null);
  assert.deepEqual(selectEquippedOwned(d, cap.id), { agentId: 'a', slot: 'head' });
  const a = { kind: 'member' as const, agentId: 'a' };
  const b = { kind: 'member' as const, agentId: 'b' };
  assert.equal(selectPurchaseHint(d, 'apparel.head.cap-blue', a), 'owned');
  assert.equal(selectPurchaseHint(d, 'apparel.head.cap-blue', b), 'ok');
  assert.equal(selectPurchaseHint(d, 'apparel.top.hoodie-blue', a), 'insufficient');
  assert.equal(selectPurchaseHint(d, 'apparel.head.beanie', b), 'retired');
  assert.equal(selectPurchaseHint(d, 'character.male-a', b), 'free');
  assert.equal(selectPurchaseHint(d, 'room.expansion-2', { kind: 'treasury' }), 'locked');
  assert.equal(selectPurchaseHint(d, 'furniture.sofa', { kind: 'treasury' }), 'ok', 'stackable up to maxOwned');
  assert.equal(selectPurchaseHint(d, 'nope.nope', b), 'unknown');
});

test('text rule: trimmed first, limits on the trimmed text, characters not UTF-16 units, no control characters', () => {
  assert.equal(cleanText('  小屋  ', 'worldDisplayName'), '小屋');
  assert.equal(cleanText(' ' + 'x'.repeat(24) + ' ', 'worldDisplayName'), 'x'.repeat(24), 'surrounding spaces do not count');
  assert.equal(cleanText('x'.repeat(25), 'worldDisplayName'), null);
  assert.equal(cleanText('   ', 'worldDisplayName'), null, 'blank is empty after trimming');
  assert.equal(cleanText('   ', 'catchphrase'), '', 'optional fields may be empty');
  assert.equal(cleanText('😀'.repeat(16), 'memberDisplayName'), '😀'.repeat(16));
  assert.equal(cleanText('😀'.repeat(17), 'memberDisplayName'), null);
  for (const bad of ['a\nb', 'a\tb', 'a\u202Eb', 'a\u200Bb', 'a\uFEFFb', 'a\u2066b']) assert.equal(cleanText(bad, 'toneText'), null, JSON.stringify(bad));
  assert.equal(cleanText(42, 'toneText'), null);
  assert.deepEqual(TEXT_LIMITS, { worldDisplayName: { min: 1, max: 24 }, memberDisplayName: { min: 1, max: 16 }, toneText: { min: 0, max: 60 }, catchphrase: { min: 0, max: 20 }, habit: { min: 0, max: 20 } });
  assert.equal(textProblem(' 好 ', 'memberDisplayName'), null);
  assert.equal(textProblem('  ', 'memberDisplayName'), '不能为空');
  assert.equal(textProblem('x'.repeat(21), 'catchphrase'), '最多 20 个字');
  assert.equal(textProblem('a\nb', 'catchphrase'), '不能包含换行或不可见的控制字符');
});

test('text rules: U+200D only between two emoji; everything else about it is refused (ruling, B12b)', () => {
  const coder = '\u{1F468}\u200D\u{1F4BB}'; // 👨‍💻
  assert.equal(cleanText(coder, 'memberDisplayName'), coder, 'a joined emoji is fine');
  assert.equal(cleanText('小林' + coder, 'memberDisplayName'), '小林' + coder);
  assert.equal(cleanText('\u2764\uFE0F\u200D\u{1F525}', 'catchphrase'), '\u2764\uFE0F\u200D\u{1F525}', 'after U+FE0F is fine (❤️‍🔥)');
  assert.equal(cleanText('\u{1F3F3}\uFE0F\u200D\u{1F308}', 'worldDisplayName'), '\u{1F3F3}\uFE0F\u200D\u{1F308}', 'world name follows the same rule');
  for (const bad of ['小\u200D林', '\u200D\u{1F468}', '\u{1F468}\u200D', '\u200D', 'a\u200D\u{1F4BB}', '\u{1F468}\u200Da', '\u{1F468}\u200D\u200D\u{1F4BB}']) {
    assert.equal(cleanText(bad, 'memberDisplayName'), null, JSON.stringify(bad));
    assert.equal(textProblem(bad, 'memberDisplayName'), '不能包含换行或不可见的控制字符', JSON.stringify(bad));
  }
  assert.equal(cleanText('小\u200D林', 'worldDisplayName'), null);
  // The other zero-width and direction characters stay refused, between emoji too.
  for (const bad of ['\u{1F468}\u200B\u{1F4BB}', '\u{1F468}\u200C\u{1F4BB}', '\u{1F468}\u200E\u{1F4BB}', '\u{1F468}\u202E\u{1F4BB}']) assert.equal(cleanText(bad, 'toneText'), null, JSON.stringify(bad));
  // Length is counted in code points: 👨‍💻 is three.
  assert.equal(cleanText('\u{1F468}\u200D\u{1F4BB}'.repeat(5) + 'x', 'memberDisplayName'), '\u{1F468}\u200D\u{1F4BB}'.repeat(5) + 'x', '16 code points');
  assert.equal(cleanText('\u{1F468}\u200D\u{1F4BB}'.repeat(5) + 'xy', 'memberDisplayName'), null, '17 code points');
  assert.equal(textProblem('\u{1F468}\u200D\u{1F4BB}'.repeat(5) + 'xy', 'memberDisplayName'), '最多 16 个字');
});

test('text rules: trimmed first with the JavaScript trim() set, then checked', () => {
  // U+FEFF and U+3000 at the ends are trimmed away (and so not refused); inside they are refused / kept.
  assert.equal(cleanText('\uFEFF小林\u3000', 'memberDisplayName'), '小林');
  assert.equal(cleanText('\u3000\u3000', 'memberDisplayName'), null, 'only ideographic spaces: empty');
  assert.equal(cleanText('小\u3000林', 'memberDisplayName'), '小\u3000林');
  assert.equal(cleanText('小\uFEFF林', 'memberDisplayName'), null);
  // U+0085 is not trimmed by trim(), and it is a control character: refused at the ends too.
  assert.equal(cleanText('\u0085小林', 'memberDisplayName'), null);
  // A U+200D that is only at the end once the spaces are gone is refused; one between emoji inside spaces is fine.
  assert.equal(cleanText('\u{1F468}\u200D ', 'memberDisplayName'), null);
  assert.equal(cleanText(' \u{1F468}\u200D\u{1F4BB} ', 'memberDisplayName'), '\u{1F468}\u200D\u{1F4BB}');
});
