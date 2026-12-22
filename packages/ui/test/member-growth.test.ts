// What a member earned (components/world/memberGrowth.ts) and the milestone record (milestoneRecord.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { MemberStats, WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { badgeProgress, daysJoined, growthTitle, memberBadges, pinnedBadges, togglePin, wornBadge } from '../src/components/world/memberGrowth.ts';
import {
  closeMilestoneRecord, companyBadges, dayText, missedMilestones, openMilestoneRecord, seenMilestones, useMilestoneRecord, withSeen,
} from '../src/components/world/milestoneRecord.ts';
import { storedJson } from '../src/utils/storedJson.ts';

const DAY = 24 * 60 * 60 * 1000;
const NOW = new Date(2026, 11, 22, 15).getTime();
const stats = (more: Partial<MemberStats> = {}): MemberStats => ({ deliveries: 0, cleanTier3: 0, reworkedDelivered: 0, firstPaidAt: null, joinedAt: null, badges: [], ...more });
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

test('only a badge the member really has is worn, one at a time, and a second click takes it off', () => {
  const mine = stats({ badges: ['member-delivery-1', 'member-clean-1'] });
  let pins = togglePin({ claude: 'member-clean-1' }, 'codex', 'member-delivery-1');
  assert.equal(wornBadge(pins, mine, 'codex')?.id, 'member-delivery-1');
  pins = togglePin(pins, 'codex', 'member-clean-1');
  assert.deepEqual(pins, { claude: 'member-clean-1', codex: 'member-clean-1' });
  assert.deepEqual(togglePin(pins, 'codex', 'member-clean-1'), { claude: 'member-clean-1' });
  assert.equal(wornBadge({ codex: 'member-delivery-300' }, mine, 'codex'), null, 'not reached');
  assert.equal(wornBadge({}, stats({ badges: ['x'] }), 'constructor'), null);
});

test('the first look at the record is history; later whatever was not told is missed, newest first', () => {
  const a = reached('delivery-1', null, 1);
  const b = reached('member-delivery-1', 'codex', 2, { backfilled: true });
  const c = reached('member-delivery-1', 'claude', 3);
  const odd = reached('from-a-later-version', null, 4);
  assert.deepEqual(missedMilestones([a, b], null), []);
  const seen = withSeen(null, [a]);
  assert.deepEqual(missedMilestones([a, b, c, odd], seen), [c, b]);
  assert.equal(withSeen(seen, [a]), seen, 'nothing new: the same list');
  assert.deepEqual(missedMilestones([a, b, c], withSeen(seen, [b, c, b])), []);
  // Another world: reached again at another time, it is news.
  assert.deepEqual(missedMilestones([{ ...a, achievedAt: 99 }], seen).length, 1);
});

test('opening the record shows what was missed until it closes, and counts it as seen at once', () => {
  const all = [reached('delivery-1', null, 1), reached('member-delivery-1', 'codex', 2)];
  seenMilestones.set(withSeen(null, all.slice(0, 1)));
  openMilestoneRecord(all);
  assert.deepEqual(useMilestoneRecord.getState().missed, [all[1]]);
  assert.deepEqual(missedMilestones(all, seenMilestones.get()), []);
  closeMilestoneRecord();
  assert.deepEqual(useMilestoneRecord.getState(), { open: false, missed: [], opener: null });
  openMilestoneRecord(all);
  assert.deepEqual(useMilestoneRecord.getState().missed, []);
  closeMilestoneRecord();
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
  assert.deepEqual(typeof pinnedBadges.get(), 'object');
});

test('growth and badges are for show: nothing outside the pages that draw them reads them', () => {
  const read = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');
  for (const file of ['components/world/memberGrowth.ts', 'components/world/milestoneRecord.ts', 'components/world/MemberGrowthTab.tsx', 'components/world/MilestoneBook.tsx']) {
    assert.doesNotMatch(read(file), /\bfetch\(|sendCommand|\/api\//, `${file} sends nothing`);
  }
  assert.match(read('components/world/MemberGrowthTab.tsx'), /不影响分工/);
});
