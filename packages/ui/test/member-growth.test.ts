// What a member earned (components/world/memberGrowth.ts) and the milestone record (milestoneRecord.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { MemberStats, WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { badgeProgress, daysJoined, growthTitle, memberBadges, wornBadge } from '../src/components/world/memberGrowth.ts';
import {
  closeMilestoneRecord, companyBadges, dayText, missedMilestones, openMilestoneRecord, rememberShown, useMilestoneRecord,
} from '../src/components/world/milestoneRecord.ts';
import { settleKept } from '../src/components/world/browserKept.ts';
import { storedJson } from '../src/utils/storedJson.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { mergeSeen, milestoneKey } from '../src/world/model.ts';
import { useWorldStore } from '../src/world/store.ts';

const DAY = 24 * 60 * 60 * 1000;
const NOW = new Date(2026, 11, 22, 15).getTime();
const stats = (more: Partial<MemberStats> = {}): MemberStats => ({ deliveries: 0, cleanTier3: 0, reworkedDelivered: 0, firstPaidAt: null, joinedAt: null, badges: [], ...more });
const store = () => useWorldStore.getState();
const refs = (milestones: readonly WorldMilestone[]) => milestones.map(({ id, agentId }) => ({ id, agentId }));

/** A world where `a` has delivered once, loaded into the store. */
async function office() {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], milestones: true, now: () => 1000 });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  assert.ok(store().milestones.length > 2);
  return fx;
}
type Office = Awaited<ReturnType<typeof office>>;
const sent = (fx: Office, path: RegExp) => fx.requests.filter((r) => r.method !== 'GET' && path.test(r.path)).map((r) => r.body);

/** `kept` as this browser's storage while `run` runs. */
async function withStorage(kept: Map<string, string>, run: () => Promise<void>): Promise<void> {
  const before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true, writable: true,
    value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => { kept.set(k, v); }, removeItem: (k: string) => { kept.delete(k); } },
  });
  try { await run(); } finally {
    if (before) Object.defineProperty(globalThis, 'localStorage', before);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
}

const reached = (id: string, agentId: string | null, achievedAt = NOW, more: Partial<WorldMilestone> = {}): WorldMilestone => ({ id, agentId, achievedAt, backfilled: false, bonus: 0, ...more });

test('the title comes with deliveries, and says how many are left to the next', () => {
  for (const [n, name] of [[0, '新人'], [9, '新人'], [10, '熟手'], [49, '熟手'], [50, '骨干'], [199, '骨干'], [200, '元老'], [5000, '元老']] as const) {
    assert.equal(growthTitle(n).name, name, String(n));
  }
  assert.deepEqual(growthTitle(47).next, { name: '骨干', left: 3 });
  assert.equal(growthTitle(200).next, null);
});

test('days since joining are whole days, never negative, and unknown for a profile that was never stored', () => {
  assert.equal(daysJoined(stats(), NOW), null);
  assert.equal(daysJoined(stats({ joinedAt: NOW - 30 * DAY }), NOW), 30);
  assert.equal(daysJoined(stats({ joinedAt: NOW - 30 * DAY + 1 }), NOW), 29);
  assert.equal(daysJoined(stats({ joinedAt: NOW + DAY }), NOW), 0);
});

test('a member\'s wall has every member badge, reached only by that member, with progress for the others', () => {
  const wall = memberBadges(stats({ deliveries: 12, cleanTier3: 1, joinedAt: NOW - 7 * DAY }), [
    reached('member-delivery-1', 'codex', 5), reached('member-delivery-10', 'claude'), reached('delivery-1', null),
  ], 'codex', NOW);
  assert.deepEqual(wall.map((b) => b.definition.id), MILESTONES.filter((m) => m.scope === 'member').map((m) => m.id));
  const by = (id: string) => wall.find((b) => b.definition.id === id)!;
  assert.equal(by('member-delivery-1').reached?.achievedAt, 5);
  assert.equal(by('member-delivery-10').reached, null, 'a colleague\'s badge is not mine');
  assert.equal(badgeProgress(by('member-delivery-1')), '');
  assert.equal(badgeProgress(by('member-delivery-10')), '10 / 10 次', 'never more than the target');
  assert.equal(badgeProgress(by('member-delivery-50')), '12 / 50 次');
  assert.equal(badgeProgress(by('member-days-30')), '7 / 30 天');
  assert.equal(badgeProgress(by('member-rework-1')), '', 'one of a kind has no count');
});

test('only a badge the member really has is worn', () => {
  const mine = stats({ badges: ['member-delivery-1', 'member-clean-1'] });
  assert.equal(wornBadge({ pinnedBadge: 'member-clean-1' }, mine)?.id, 'member-clean-1');
  assert.equal(wornBadge({ pinnedBadge: 'member-delivery-300' }, mine), null, 'not reached');
  assert.equal(wornBadge({ pinnedBadge: null }, mine), null);
  assert.equal(wornBadge(null, mine), null);
  assert.equal(wornBadge({}, mine), null, 'an older kernel');
});

test('the badge a member wears is the kernel\'s: shown at once, there after a reload, and taken back when it was refused', async () => {
  const fx = await office();
  const saving = store().updateMemberProfile('a', { pinnedBadge: 'member-delivery-1' });
  assert.equal(store().members.a.pinnedBadge, 'member-delivery-1', 'at once');
  assert.deepEqual(await saving, { ok: true });
  assert.deepEqual(sent(fx, /members/), [{ pinnedBadge: 'member-delivery-1' }], 'without a revision: the last click wins');
  store().reset();
  await store().load();
  assert.equal(store().members.a.pinnedBadge, 'member-delivery-1', 'nothing of it was in this page');
  const refused = await store().updateMemberProfile('b', { pinnedBadge: 'member-delivery-1' });
  assert.equal(!refused.ok && refused.error.kind === 'world' && refused.error.code, 'INVALID_MEMBER_PROFILE');
  assert.equal(store().members.b.pinnedBadge, null);
  assert.deepEqual(await store().updateMemberProfile('a', { pinnedBadge: null }), { ok: true });
  assert.equal(store().members.a.pinnedBadge, null);
});

test('the first look at the record is history; later whatever was not told is missed, newest first', () => {
  const a = reached('delivery-1', null, 1);
  const b = reached('member-delivery-1', 'codex', 2, { backfilled: true });
  const c = reached('member-delivery-1', 'claude', 3);
  const odd = reached('from-a-later-version', null, 4);
  assert.deepEqual(missedMilestones([a, b], null), []);
  const seen = mergeSeen(null, [a]);
  assert.deepEqual(seen, [{ id: 'delivery-1', agentId: null }]);
  assert.deepEqual(missedMilestones([a, b, c, odd], seen), [c, b]);
  assert.equal(mergeSeen(seen, [a]), seen, 'nothing new: the same list');
  assert.deepEqual(missedMilestones([a, b, c], mergeSeen(seen, [b, c, b])), []);
  assert.deepEqual(mergeSeen(null, []), [], 'looked, and there was nothing');
});

test('opening the record shows what was missed until it closes, and counts it as seen at once', async () => {
  const fx = await office();
  const all = store().milestones;
  await store().markMilestonesSeen(all.slice(0, 1));
  openMilestoneRecord(all);
  assert.deepEqual(useMilestoneRecord.getState().missed, all.slice(1).reverse());
  assert.deepEqual(missedMilestones(all, store().milestonesSeen), []);
  closeMilestoneRecord();
  assert.deepEqual(useMilestoneRecord.getState(), { open: false, missed: [], opener: null });
  openMilestoneRecord(all);
  assert.deepEqual(useMilestoneRecord.getState().missed, []);
  closeMilestoneRecord();
  await new Promise((done) => setImmediate(done));
  assert.deepEqual(fx.snapshot().milestonesSeen, refs(all), 'and the kernel knows');
});

test('what was seen survives a reload, and what could not be stored goes out again with the next snapshot', async () => {
  const fx = await office();
  const all = store().milestones;
  fx.failNext('markMilestonesSeen', 'before');
  assert.equal(await store().markMilestonesSeen(all), false);
  assert.deepEqual(missedMilestones(all, store().milestonesSeen), [], 'still seen on this page');
  assert.equal(fx.snapshot().milestonesSeen, null);
  await store().load();
  await new Promise((done) => setImmediate(done));
  assert.deepEqual(fx.snapshot().milestonesSeen, refs(all), 'sent again');
  const count = sent(fx, /seen/).length;
  assert.equal(await store().markMilestonesSeen(all), true);
  assert.equal(sent(fx, /seen/).length, count, 'nothing new: nothing sent');
  store().reset();
  await store().load();
  assert.deepEqual(store().milestonesSeen, refs(all));
});

test('a banner counts as seen once its page is visible, not before', () => {
  const page = { hidden: true, listeners: new Set<() => void>(), addEventListener(_: string, l: () => void) { this.listeners.add(l); }, removeEventListener(_: string, l: () => void) { this.listeners.delete(l); } };
  const marked: string[][] = [];
  let tell: (m: WorldMilestone[]) => void = () => {};
  const stop = rememberShown(page, (l) => { tell = l; return () => { tell = () => {}; }; }, (seen) => { marked.push(seen.map((m) => m.id)); });
  tell([reached('delivery-1', null)]);
  tell([reached('delivery-10', null)]);
  assert.deepEqual(marked, [], 'nobody could see them');
  page.hidden = false;
  for (const l of page.listeners) l();
  assert.deepEqual(marked, [['delivery-1', 'delivery-10']]);
  for (const l of page.listeners) l();
  tell([reached('delivery-50', null)]);
  assert.deepEqual(marked, [['delivery-1', 'delivery-10'], ['delivery-50']], 'on a visible page at once, each once');
  stop();
  assert.equal(page.listeners.size, 0);
});

test('what an earlier version kept in the browser moves to the kernel once, and only then leaves the browser', async () => {
  const fx = await office();
  const [first, ...rest] = store().milestones;
  const pins = JSON.stringify({ a: 'member-delivery-1', b: 'member-delivery-1', gone: 'x', a2: 5 });
  const kept = new Map([['ao.world.pinnedBadges', pins], ['ao.world.milestonesSeen', JSON.stringify([`${milestoneKey(first)}@${first.achievedAt}`, 'of|another@7', 3])], ['other', '1']]);
  await withStorage(kept, async () => {
    // The kernel cannot be reached: everything stays, and the next start tries again.
    fx.failNext('markMilestonesSeen', 'before');
    fx.failNext('updateMemberProfile', 'before');
    await settleKept();
    assert.deepEqual([...kept.keys()], ['ao.world.pinnedBadges', 'ao.world.milestonesSeen', 'other']);
    assert.equal(fx.snapshot().members[0].pinnedBadge, null);
    await settleKept();
    assert.deepEqual([...kept.keys()], ['other']);
    assert.deepEqual(fx.snapshot().members.map((m) => m.pinnedBadge), ['member-delivery-1', null], 'only a badge the member has');
    assert.deepEqual(fx.snapshot().milestonesSeen, refs([first]));
    assert.deepEqual(missedMilestones(store().milestones, store().milestonesSeen), rest.reverse(), 'what was news stays news');
    // The kernel's own choice is newer than anything left in a browser.
    await store().updateMemberProfile('a', { pinnedBadge: 'member-clean-1' });
    kept.set('ao.world.pinnedBadges', pins);
    await settleKept();
    assert.equal(store().members.a.pinnedBadge, 'member-clean-1');
    assert.equal(kept.has('ao.world.pinnedBadges'), false);
  });
});

test('on the very first look everything reached so far is history', async () => {
  const fx = await office();
  await withStorage(new Map(), settleKept);
  assert.deepEqual(fx.snapshot().milestonesSeen, refs(store().milestones));
  await withStorage(new Map(), settleKept);
  assert.equal(sent(fx, /seen/).length, 1, 'asked once');
});

test('the company\'s wall counts everybody together', () => {
  const wall = companyBadges([reached('level-1', null)], { a: { deliveries: 30, cleanTier3: 1 }, b: { deliveries: 25, cleanTier3: 0 } }, { level: 2, team: 3 });
  assert.deepEqual(wall.map((b) => b.definition.id), MILESTONES.filter((m) => m.scope === 'company').map((m) => m.id));
  const by = (id: string) => wall.find((b) => b.definition.id === id)!;
  assert.ok(by('level-1').reached);
  assert.equal(badgeProgress(wall.find((b) => b.definition.metric === 'deliveries' && b.definition.target === 100)!), '55 / 100 次');
  assert.equal(badgeProgress(by('level-3')), '', 'a level is not a count');
});

test('days read as people say them', () => {
  assert.equal(dayText(new Date(2026, 11, 22, 0, 1).getTime(), NOW), '今天');
  assert.equal(dayText(new Date(2026, 11, 21, 23, 59).getTime(), NOW), '昨天');
  assert.equal(dayText(new Date(2026, 11, 3).getTime(), NOW), '12 月 3 日');
  assert.equal(dayText(new Date(2025, 11, 3).getTime(), NOW), '2025 年 12 月 3 日');
});

test('what this browser remembers survives a reload, and broken or missing storage never throws', () => {
  const kept = new Map<string, string>();
  const g = globalThis as { localStorage?: unknown };
  const before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const use = (value: unknown) => Object.defineProperty(globalThis, 'localStorage', { value, configurable: true, writable: true });
  try {
    use({ getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => { kept.set(k, v); } });
    const numbers = () => storedJson<number[]>('t', (raw) => (Array.isArray(raw) ? raw.filter((n) => typeof n === 'number') : []));
    const one = numbers();
    let told = 0;
    const stop = one.subscribe(() => { told += 1; });
    one.set([1, 2]);
    stop();
    one.set([3]);
    assert.equal(told, 1);
    assert.deepEqual(numbers().get(), [3], 'read again from storage');
    assert.equal(one.get(), one.get(), 'the same value between changes');
    kept.set('t', '{broken');
    assert.deepEqual(numbers().get(), []);
    use({ getItem: () => { throw new Error('no'); }, setItem: () => { throw new Error('full'); } });
    const forbidden = numbers();
    forbidden.set([7]);
    assert.deepEqual(forbidden.get(), [7], 'kept for this page');
  } finally {
    if (before) Object.defineProperty(globalThis, 'localStorage', before);
    else delete g.localStorage;
  }
});

test('growth and badges are for show: nothing outside the pages that draw them reads them', () => {
  const read = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');
  for (const file of ['components/world/memberGrowth.ts', 'components/world/milestoneRecord.ts', 'components/world/MemberGrowthTab.tsx', 'components/world/MilestoneBook.tsx', 'components/world/browserKept.ts']) {
    assert.doesNotMatch(read(file), /\bfetch\(|sendCommand|\/api\//, `${file} sends nothing`);
  }
  assert.match(read('components/world/MemberGrowthTab.tsx'), /不影响分工/);
});
