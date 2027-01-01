// Block U17: what is said when milestones are reached (the banner, the badge toast), end to end from the fake kernel:
// each once, never one found on an upgrade or brought by a snapshot, and the money told is the ledger's.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { LedgerEntry, WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { LEVEL_OPENS, MILESTONE_SHOW_MS, badgeSentence, milestoneNews, milestoneRewards, milestoneSentence, restTogether, whileVisible } from '../src/components/world/payrollFeedback.ts';
import { ZONE_IDS, planOfficeRoom, type OfficeLevel } from '../src/office3d/logic/officePlan.ts';
import { zoneButtonAriaLabel } from '../src/office3d/scene/sceneContext.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { subscribeMilestones, useWorldStore } from '../src/world/store.ts';

const store = () => useWorldStore.getState();
const reached = (id: string, agentId: string | null = null, bonus = 0): WorldMilestone => ({ id, agentId, achievedAt: 1, backfilled: false, bonus });
const reward = (id: number, milestoneId: string, itemId: string, agentId: string | null = null): LedgerEntry => ({
  id, kind: 'reward', createdAt: 1, agentId, gross: 500, memberDelta: 0, treasuryDelta: 0, reward: { milestoneId, itemId, ownedId: 'own_' + id },
});

test('milestone banner: one is told in full, several are named, the bonus is the one the kernel paid', () => {
  assert.equal(milestoneSentence([reached('delivery-1', null, 200)]), '达成里程碑「开张大吉」：公司第一次交付。奖金 +200 金币进了金库。');
  assert.equal(milestoneSentence([reached('level-1')]), '达成里程碑「第一次扩建」：办公室扩建成大开间，会议区已开放。');
  assert.equal(milestoneSentence([reached('delivery-1', null, 200), reached('tier3-clean-1', null, 300)], [], (x) => x, '币'),
    '达成 2 个里程碑：「开张大吉」公司第一次交付；「一次过」第一次一遍做成最难的任务。奖金 +500 币进了金库。');
  const five = ['delivery-1', 'first-purchase', 'first-decor', 'level-2', 'team-5'].map((id) => reached(id));
  assert.match(milestoneSentence(five), /^达成 5 个里程碑：.*「焕然一新」第一次给办公室换装修；还有 2 个。$/);
  assert.equal(milestoneSentence([]), '');
  // 「还有 2 个。」 is one piece of the banner, so its last line is never 「个。」 alone; nothing is lost on the way.
  const paid = five.map((m) => ({ ...m, bonus: 100 }));
  for (const [list, rest] of [[five, '还有 2 个。'], [paid, '还有 2 个。'], [five.slice(0, 3), '']] as const) {
    const parts = restTogether(milestoneSentence(list));
    assert.equal(parts.join(''), milestoneSentence(list));
    assert.equal(parts[1], rest);
  }
  assert.match(readFileSync(new URL('../src/components/world/PayrollToasts.tsx', import.meta.url), 'utf8'), /<span className="whitespace-nowrap">\{bannerRest\}<\/span>/);
});

test('milestone banner: items are named only from the ledger\'s reward entries of those milestones', () => {
  const entries = [reward(1, 'delivery-50', 'furniture.opening-plaque'), reward(2, 'delivery-100', 'apparel.desk.trophy-100', 'a'), reward(3, 'delivery-100', 'apparel.desk.trophy-100', 'b')];
  const rewards = milestoneRewards(entries);
  const name = (id: string) => (id.includes('plaque') ? '开业牌匾' : '百单奖杯');
  assert.equal(milestoneSentence([reached('delivery-50', null, 800)]), '达成里程碑「小有名气」：公司累计交付 50 次。奖金 +800 金币进了金库。', 'no entry, no item (the catalog may not have it yet)');
  assert.match(milestoneSentence([reached('delivery-50')], rewards, name), /。奖励「开业牌匾」放进了仓库。$/);
  assert.match(milestoneSentence([reached('delivery-100')], rewards, name), /。交付过的成员都得到「百单奖杯」。$/);
});

test('milestone texts: what an expansion opens is what the floor plan adds at that level', () => {
  for (let level = 1; level <= 6; level++) {
    const before = planOfficeRoom({ level: (level - 1) as OfficeLevel }, 3).zones;
    const after = planOfficeRoom({ level: level as OfficeLevel }, 3).zones;
    const added = ZONE_IDS.filter((z) => after[z] && !before[z]).map((z) => zoneButtonAriaLabel(z).replace('把镜头转到', ''));
    assert.deepEqual(added, LEVEL_OPENS['level-' + level] ? [LEVEL_OPENS['level-' + level]] : [], 'level ' + level);
  }
  for (const m of MILESTONES) {
    const said = m.scope === 'company' ? milestoneSentence([reached(m.id)]) : badgeSentence([reached(m.id, 'a')], () => '小林');
    assert.ok(said.includes(`「${m.name}」`) && said.includes(m.description), said);
  }
});

test('badges are the members\', the banner is the company\'s; an id this version does not know is not shown', () => {
  const news = milestoneNews([reached('delivery-1'), reached('member-delivery-1', 'a'), reached('from-the-future'), reached('member-from-the-future', 'a')]);
  assert.deepEqual([news.company.map((m) => m.id), news.badges.map((m) => m.id)], [['delivery-1'], ['member-delivery-1']]);
  const name = (id: string) => id.toUpperCase();
  assert.equal(badgeSentence([reached('member-delivery-1', 'a')], name), 'A 拿到徽章「首单」：第一次交付');
  assert.equal(badgeSentence([reached('member-delivery-1', 'a'), reached('member-clean-1', 'a')], name), 'A 拿到 2 枚徽章：「首单」「漂亮」');
  assert.equal(badgeSentence([reached('member-delivery-1', 'a'), reached('member-delivery-1', 'b')], name), '2 位成员拿到了 2 枚新徽章');
  assert.equal(badgeSentence([], name), '');
});

test('from the kernel to the banner: told once; backfilled ones and those a snapshot brings are never told', async () => {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, milestones: true });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  await store().load();
  const said: string[] = [];
  const stop = subscribeMilestones((list) => {
    const news = milestoneNews(list);
    said.push(milestoneSentence(news.company), badgeSentence(news.badges, (id) => id));
  });
  fx.paySalaries('r1', [{ taskId: 't', agentId: 'a', baseTier: 1 }]);
  const once = ['达成里程碑「开张大吉」：公司第一次交付。奖金 +200 金币进了金库。', 'a 拿到徽章「首单」：第一次交付'];
  assert.deepEqual(said, once);
  for (const event of fx.emitted) store().receiveEvent(event);
  await store().load();
  assert.deepEqual(said, once, 'the same events again, and a snapshot that has them');
  store().receiveEvent({ type: 'WORLD_MILESTONE', milestones: [{ ...reached('delivery-10', null, 400), backfilled: true }, { ...reached('member-delivery-10', 'a'), backfilled: true }] });
  stop();
  assert.deepEqual(said, once, 'found on an upgrade');
  assert.ok(store().milestones.some((m) => m.id === 'delivery-10'), 'but it counts as reached');
});

test('the page has one banner for all milestones: the first-expansion rule and its wording are gone', () => {
  const read = (path: string) => readFileSync(new URL('../src/components/world/' + path, import.meta.url), 'utf8');
  for (const file of ['payrollFeedback.ts', 'PayrollToasts.tsx']) assert.doesNotMatch(read(file), /firstExpansion|expansionSentence|画不出来/);
});

test('banner: its ten seconds count only while the page can be seen', t => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const heard = new Set<() => void>();
  const page = { hidden: false, addEventListener: (_: string, fn: () => void) => { heard.add(fn); }, removeEventListener: (_: string, fn: () => void) => { heard.delete(fn); } };
  const show = (hidden: boolean) => { page.hidden = hidden; for (const fn of [...heard]) fn(); };
  let gone = 0;
  whileVisible(MILESTONE_SHOW_MS, () => { gone++; }, page);
  t.mock.timers.tick(4_000);
  show(true);
  t.mock.timers.tick(600_000);
  assert.equal(gone, 0, 'ten minutes in the background take nothing away');
  show(false);
  t.mock.timers.tick(MILESTONE_SHOW_MS - 4_000 - 1);
  assert.equal(gone, 0);
  t.mock.timers.tick(1);
  assert.equal(gone, 1);
  assert.equal(heard.size, 0, 'nothing is left listening');

  // It comes while the page is hidden: the whole time is still to come. Called off: never.
  page.hidden = true;
  const off = whileVisible(MILESTONE_SHOW_MS, () => { gone++; }, page);
  t.mock.timers.tick(600_000);
  show(false);
  t.mock.timers.tick(MILESTONE_SHOW_MS - 1);
  assert.equal(gone, 1);
  off();
  t.mock.timers.tick(600_000);
  assert.deepEqual([gone, heard.size], [1, 0]);
});
