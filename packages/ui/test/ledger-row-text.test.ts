// Block P3c: a ledger row shows who, for what, what the member got and the treasury's share in full, and the
// number on the right says which amount it is. Amounts come from the kernel's fields as they are
// (gross, memberDelta, treasuryDelta); the screen never adds them up.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry } from '@agent-office/shared';
import { describeLedgerEntry, type LedgerTextContext } from '../src/components/world/ledgerText.ts';
import { MINUS } from '../src/components/world/walletFormat.ts';

const names: Record<string, string> = { a: '小林', c: 'Claude Code', gone: '老王' };
function ctx(patch: Partial<LedgerTextContext> = {}): LedgerTextContext {
  return {
    nameOf: (id) => names[id] ?? id,
    isUninstalled: (id) => id === 'gone',
    itemOf: () => null,
    catalogLoaded: false,
    view: 'all',
    ...patch,
  };
}

/** Deliberately uneven numbers, so a row that adds or subtracts on its own would show the wrong one. */
const salary: LedgerEntry = {
  id: 1, kind: 'salary', createdAt: 0, agentId: 'c', gross: 300, memberDelta: 271, treasuryDelta: 29,
  salary: { runId: 'r', taskId: 't', sessionId: 's', taskTitle: '处理并发写入', baseTier: 3, reworkCount: 0, finalTier: 3 },
};

test('ledger row: who and why on the first line, the member\'s take and the treasury\'s share on the second', () => {
  const line = describeLedgerEntry(salary, ctx());
  assert.equal(line.headline, 'Claude Code 完成了《处理并发写入》');
  assert.equal(line.money, '到手 271 · 进金库 29 · 共 300 金币');
  const zh = describeLedgerEntry({ ...salary, agentId: 'a' }, ctx());
  assert.equal(zh.headline, '小林完成了《处理并发写入》');
  const gone = describeLedgerEntry({ ...salary, agentId: 'gone' }, ctx());
  assert.equal(gone.headline, '老王（已卸载）完成了《处理并发写入》');
});

test('ledger row: no treasury share, no 进金库 part', () => {
  const line = describeLedgerEntry({ ...salary, memberDelta: 300, treasuryDelta: 0 }, ctx());
  assert.equal(line.money, '到手 300 金币');
});

test('ledger row: the right-hand number is labelled with what it is, per list', () => {
  const all = describeLedgerEntry(salary, ctx({ view: 'all' }));
  assert.deepEqual([all.amountLabel, all.amount], ['共计', '+300']);
  const member = describeLedgerEntry(salary, ctx({ view: 'member' }));
  assert.deepEqual([member.amountLabel, member.amount], ['到手', '+271']);
  const treasury = describeLedgerEntry(salary, ctx({ view: 'treasury' }));
  assert.deepEqual([treasury.amountLabel, treasury.amount], ['进金库', '+29']);
});

test('ledger row: a purchase says who bought what and what it cost', () => {
  const p: LedgerEntry = {
    id: 2, kind: 'purchase', createdAt: 0, agentId: 'c', gross: 60, memberDelta: -60, treasuryDelta: 0,
    purchase: { itemId: 'x', ownedId: 'o', requestId: 'q' },
  };
  const line = describeLedgerEntry(p, ctx({ view: 'member' }));
  assert.equal(line.headline, 'Claude Code 买了一件商品');
  assert.equal(line.money, '花 60 金币');
  assert.deepEqual([line.amountLabel, line.amount], ['花费', MINUS + '60']);
  const byTreasury = describeLedgerEntry({ ...p, agentId: null, memberDelta: 0, treasuryDelta: -60 }, ctx({ view: 'treasury' }));
  assert.equal(byTreasury.headline, '金库买了一件商品');
});

test('ledger row: a screen reader hears the whole row as one sentence, the right-hand number named', () => {
  const line = describeLedgerEntry(salary, ctx({ view: 'all' }));
  assert.equal(line.spoken, 'Claude Code 完成了《处理并发写入》，到手 271 · 进金库 29 · 共 300 金币。薪水，难度 3 档。右边一栏是共计 300 金币');
});
