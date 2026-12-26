// Block B14: every wording of a ledger row, and the times.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry, WorldCatalogItem } from '@agent-office/shared';
import {
  describeLedgerEntry,
  fullTime,
  itemName,
  ledgerDelta,
  memberLabel,
  relativeTime,
  salarySentence,
  salaryMultiplierText,
  salaryTierText,
  taskName,
  type LedgerTextContext,
} from '../src/components/world/ledgerText.ts';
import { FIXTURE_CATALOG } from '../src/world/fixture.ts';
import { MINUS } from '../src/components/world/walletFormat.ts';

const catalog = new Map<string, WorldCatalogItem>(FIXTURE_CATALOG.items.map((i) => [i.id, i]));
const names: Record<string, string> = { a: '小林', b: 'Codex', gone: '老王' };

function ctx(patch: Partial<LedgerTextContext> = {}): LedgerTextContext {
  return {
    nameOf: (id) => names[id] ?? id,
    isUninstalled: (id) => id === 'gone',
    itemOf: (id) => catalog.get(id) ?? null,
    catalogLoaded: true,
    view: 'all',
    ...patch,
  };
}

function salary(baseTier: 1 | 2 | 3, reworkCount: number, agentId = 'a', taskTitle = '修登录页'): LedgerEntry {
  const finalTier = Math.max(1, baseTier - reworkCount) as 1 | 2 | 3;
  const gross = 100 * finalTier;
  const treasury = Math.floor(gross / 10);
  return {
    id: 7, kind: 'salary', createdAt: 0, agentId, gross, memberDelta: gross - treasury, treasuryDelta: treasury,
    salary: { runId: 'run-9', taskId: 'task-3', sessionId: 's', taskTitle, baseTier, reworkCount, finalTier },
  };
}

function purchase(itemId: string, agentId: string | null, price: number): LedgerEntry {
  return {
    id: 8, kind: 'purchase', createdAt: 0, agentId, gross: price,
    memberDelta: agentId ? -price : 0, treasuryDelta: agentId ? 0 : -price,
    purchase: { itemId, ownedId: 'own_0000000000000001', requestId: 'req-12345678' },
  };
}

test('ledger text: a milestone bonus goes into the treasury, a reward item moves no money', () => {
  const bonus: LedgerEntry = { id: 9, kind: 'bonus', createdAt: 0, agentId: null, gross: 200, memberDelta: 0, treasuryDelta: 200, bonus: { milestoneId: 'delivery-1' } };
  for (const view of ['all', 'treasury'] as const) {
    const line = describeLedgerEntry(bonus, ctx({ view }));
    assert.deepEqual([line.title, line.kind, line.amount, line.amountLabel], ['达成里程碑「开张大吉」，金库得 200 金币', '里程碑奖金', '+200', '进金库'], view);
  }
  assert.match(describeLedgerEntry({ ...bonus, bonus: { milestoneId: 'from-a-newer-kernel' } }, ctx()).title, /^达成里程碑，金库得 200 金币$/);
  const reward: LedgerEntry = {
    id: 10, kind: 'reward', createdAt: 0, agentId: 'a', gross: 120, memberDelta: 0, treasuryDelta: 0,
    reward: { milestoneId: 'delivery-100', itemId: 'apparel.head.cap-blue', ownedId: 'own_0000000000000002' },
  };
  for (const view of ['all', 'member'] as const) {
    const line = describeLedgerEntry(reward, ctx({ view }));
    assert.equal(line.title, `达成里程碑「百单老店」，小林 得到 ${catalog.get('apparel.head.cap-blue')!.name}`, view);
    assert.deepEqual([line.kind, line.delta, line.money], ['里程碑奖励', 0, '不花钱'], view);
    assert.deepEqual([line.amountLabel, line.amount], ['赠送', '0'], 'nothing was spent');
    assert.match(line.spoken, /。右边一栏是赠送，金币不变$/);
    assert.doesNotMatch(line.spoken, /花费/);
  }
});

test('ledger text: salary at each tier, without rework', () => {
  for (const tier of [1, 2, 3] as const) {
    const line = describeLedgerEntry(salary(tier, 0), ctx());
    const gross = 100 * tier;
    assert.equal(line.title, `小林 完成了《修登录页》，得 ${gross} 金币；其中金库 ${gross / 10}`);
    assert.equal(line.detail, `难度 ${tier} 档`);
    assert.equal(line.kind, '薪水');
    assert.equal(line.amount, '+' + gross);
    assert.equal(line.amountSpoken, `收入 ${gross} 金币`);
  }
});

test('ledger text: rework lowers the tier (ruling 2: max(1, base − rework))', () => {
  assert.equal(describeLedgerEntry(salary(3, 1), ctx()).detail, '难度 3 档 · 返工 1 次，按 2 档发');
  assert.equal(describeLedgerEntry(salary(3, 1), ctx()).title, '小林 完成了《修登录页》，得 200 金币；其中金库 20');
  assert.equal(describeLedgerEntry(salary(3, 2), ctx()).detail, '难度 3 档 · 返工 2 次，按 1 档发');
  assert.equal(describeLedgerEntry(salary(2, 5), ctx()).detail, '难度 2 档 · 返工 5 次，按 1 档发');
  assert.equal(describeLedgerEntry(salary(1, 1), ctx()).detail, '难度 1 档 · 返工 1 次，按 1 档发');
  assert.equal(salaryTierText({ baseTier: 2, reworkCount: Number.NaN, finalTier: 2 }), '难度 2 档');
});

test('ledger text: the multiplier of the position is named, except at 100 % and from an older kernel', () => {
  const at = (payMultiplierPct: number | undefined, baseTier: 1 | 2 | 3 = 3, rework = 0) => {
    const entry = salary(baseTier, rework);
    return describeLedgerEntry({ ...entry, salary: { ...entry.salary!, payMultiplierPct } }, ctx());
  };
  assert.equal(at(150).detail, '难度 3 档 · 工资系数 ×1.5');
  assert.equal(at(150, 3, 1).detail, '难度 3 档 · 返工 1 次，按 2 档发 · 工资系数 ×1.5');
  assert.match(at(150).spoken, /。薪水，难度 3 档 · 工资系数 ×1\.5。/);
  assert.deepEqual([50, 137, 299, 300].map((pct) => salaryMultiplierText({ payMultiplierPct: pct })), ['工资系数 ×0.5', '工资系数 ×1.37', '工资系数 ×2.99', '工资系数 ×3']);
  for (const pct of [100, undefined, Number.NaN]) assert.deepEqual(at(pct), describeLedgerEntry(salary(3, 0), ctx()), String(pct));
});

test('ledger text: the amount column follows the list (everything, the treasury, one member)', () => {
  const s = salary(3, 0);
  assert.equal(describeLedgerEntry(s, ctx({ view: 'all' })).amount, '+300');
  assert.equal(describeLedgerEntry(s, ctx({ view: 'member' })).amount, '+270');
  assert.equal(describeLedgerEntry(s, ctx({ view: 'treasury' })).amount, '+30');
  const p = purchase('apparel.head.cap-blue', 'a', 60);
  assert.equal(describeLedgerEntry(p, ctx({ view: 'all' })).amount, MINUS + '60');
  assert.equal(describeLedgerEntry(p, ctx({ view: 'member' })).amount, MINUS + '60');
  assert.equal(describeLedgerEntry(p, ctx({ view: 'member' })).amountSpoken, '支出 60 金币');
  const t = purchase('furniture.sofa', null, 600);
  assert.equal(describeLedgerEntry(t, ctx({ view: 'treasury' })).amount, MINUS + '600');
  assert.equal(ledgerDelta(t, 'all'), -600);
});

test('ledger text: purchases name the item and who paid', () => {
  const member = describeLedgerEntry(purchase('apparel.head.cap-blue', 'a', 60), ctx());
  assert.equal(member.title, '小林 买了 蓝色棒球帽，花 60 金币');
  assert.equal(member.detail, '个人钱包付款');
  assert.equal(member.kind, '购买');
  const treasury = describeLedgerEntry(purchase('furniture.sofa', null, 1200), ctx());
  assert.equal(treasury.title, '金库 买了 双人沙发，花 1,200 金币');
  assert.equal(treasury.detail, '金库付款');
});

test('ledger text: without the catalog, or for an item not in it, never the internal id', () => {
  const notLoaded = describeLedgerEntry(purchase('apparel.head.cap-blue', 'a', 60), ctx({ catalogLoaded: false, itemOf: () => null }));
  assert.equal(notLoaded.title, '小林 买了 一件商品，花 60 金币');
  const unknown = describeLedgerEntry(purchase('apparel.head.gone-forever', 'a', 60), ctx());
  assert.equal(unknown.title, '小林 买了 一件商品（商店里已经没有了），花 60 金币');
  for (const line of [notLoaded, unknown]) {
    assert.doesNotMatch(line.title + line.detail, /apparel\.|own_|req-/);
    // The id goes only to the hover title ("收进详情").
    assert.match(line.ids, /商品 apparel\.head\./);
  }
  assert.equal(itemName({ ...catalog.get('furniture.sofa')!, name: '  ' }, true), '一件商品（商店里已经没有了）');
});

test('ledger text: an uninstalled member keeps its name with a mark; a missing name falls back to the id', () => {
  assert.equal(describeLedgerEntry(salary(2, 0, 'gone'), ctx()).title, '老王（已卸载） 完成了《修登录页》，得 200 金币；其中金库 20');
  assert.equal(describeLedgerEntry(salary(2, 0, 'codex-cli'), ctx()).title.startsWith('codex-cli 完成了'), true);
  assert.equal(memberLabel('小林', false), '小林');
  assert.equal(memberLabel('小林', true), '小林（已卸载）');
});

test('ledger text: odd entries still read as sentences', () => {
  assert.equal(taskName(''), '一个任务');
  assert.equal(taskName('  标题  '), '《标题》');
  assert.equal(describeLedgerEntry(salary(1, 0, 'a', ''), ctx()).title, '小林 完成了一个任务，得 100 金币；其中金库 10');
  assert.equal(salarySentence('小林', { taskTitle: 'x' }, 5, 0), '小林 完成了《x》，得 5 金币', 'no treasury share: not mentioned');
  const noDetail: LedgerEntry = { ...salary(2, 0), salary: undefined };
  assert.equal(describeLedgerEntry(noDetail, ctx()).title, '小林 领到薪水 200 金币');
  const future = { ...salary(2, 0), kind: 'gift' } as unknown as LedgerEntry;
  assert.equal(describeLedgerEntry(future, ctx()).title, '小林 的一笔账目');
  // Kernel text is plain text: markup stays as characters (React escapes it).
  assert.equal(describeLedgerEntry(salary(1, 0, 'a', '<b>x</b>'), ctx()).title.includes('《<b>x</b>》'), true);
});

test('ledger time: relative words and the full local time', () => {
  const now = new Date(2026, 11, 18, 15, 0, 0).getTime();
  assert.equal(relativeTime(now - 5_000, now), '刚刚');
  assert.equal(relativeTime(now + 5_000, now), '刚刚', 'a clock a little ahead');
  assert.equal(relativeTime(now - 5 * 60_000, now), '5 分钟前');
  assert.equal(relativeTime(now - 3 * 3_600_000, now), '3 小时前');
  assert.equal(relativeTime(now - 30 * 3_600_000, now), '昨天');
  assert.equal(relativeTime(now - 4 * 86_400_000, now), '4 天前');
  assert.equal(relativeTime(new Date(2026, 11, 1, 9).getTime(), now), '12-01');
  assert.equal(relativeTime(new Date(2025, 11, 1, 9).getTime(), now), '2025-12-01');
  assert.equal(relativeTime(Number.NaN, now), '时间未知');
  assert.equal(fullTime(new Date(2026, 0, 2, 3, 4, 5).getTime()), '2026-01-02 03:04:05');
  assert.equal(fullTime(Number.NaN), '时间未知');
});
