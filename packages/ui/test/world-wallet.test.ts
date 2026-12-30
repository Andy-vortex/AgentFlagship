// Block B14: coin formatting, the treasury count-up, when the wallet shows, and the wallet list.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { WorldMemberProfile } from '@agent-office/shared';
import type { WorldApiError } from '../src/world/api.ts';
import {
  COUNT_UP_MS,
  DEFAULT_CURRENCY,
  MINUS,
  currencyName,
  formatCoinAmount,
  formatCoinDelta,
  formatCoins,
  speakCoinDelta,
  tweenCoins,
} from '../src/components/world/walletFormat.ts';
import {
  PAY_RULE,
  emptyLedgerText,
  filterQuery,
  ledgerCountText,
  memberUninstalled,
  walletMemberRows,
  walletVisible,
} from '../src/components/world/walletModel.ts';
import { ledgerFeedKey } from '../src/world/model.ts';

function profile(agentId: string, patch: Partial<WorldMemberProfile> = {}): WorldMemberProfile {
  return {
    agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '',
    equipment: {}, revision: 0, updatedAt: null, known: true, ...patch,
  };
}

test('wallet format: thousands separators, no currency symbol, never NaN', () => {
  assert.equal(formatCoins(0), '0');
  assert.equal(formatCoins(999), '999');
  assert.equal(formatCoins(1240), '1,240');
  assert.equal(formatCoins(1234567), '1,234,567');
  assert.equal(formatCoins(-200), MINUS + '200');
  assert.equal(formatCoins(-1500), MINUS + '1,500');
  assert.equal(formatCoins(12.9), '12', 'whole coins only');
  assert.equal(formatCoins(Number.NaN), '0');
  assert.equal(formatCoins(Number.POSITIVE_INFINITY), '0');
  assert.equal(formatCoinAmount(1240), '1,240 金币');
  assert.equal(formatCoinAmount(30, '贝壳'), '30 贝壳');
  assert.doesNotMatch(formatCoinAmount(1240), /[¥$]/);
});

test('wallet format: signed changes and what a screen reader hears', () => {
  assert.equal(formatCoinDelta(270), '+270');
  assert.equal(formatCoinDelta(-60), MINUS + '60');
  assert.equal(formatCoinDelta(0), '0');
  assert.equal(formatCoinDelta(1200), '+1,200');
  assert.equal(speakCoinDelta(270), '收入 270 金币');
  assert.equal(speakCoinDelta(-1200), '支出 1,200 金币');
  assert.equal(speakCoinDelta(0), '没有变化');
});

test('wallet format: the currency name comes from the catalog, 金币 otherwise (ruling 11)', () => {
  assert.equal(DEFAULT_CURRENCY, '金币');
  assert.equal(currencyName(null), '金币');
  assert.equal(currencyName(undefined), '金币');
  assert.equal(currencyName({ currency: { name: '金币' } }), '金币');
  assert.equal(currencyName({ currency: { name: '  ' } }), '金币');
  assert.equal(currencyName({ currency: { name: 7 } }), '金币');
  assert.equal(currencyName({ currency: { name: '星币' } }), '星币');
});

test('wallet count-up: starts at the old value, eases, always ends exactly on the new one', () => {
  assert.equal(tweenCoins(100, 400, 0), 100);
  const mid = tweenCoins(100, 400, COUNT_UP_MS / 2);
  assert.ok(mid > 250 && mid < 400, String(mid)); // ease-out: past halfway at half time
  assert.equal(tweenCoins(100, 400, COUNT_UP_MS), 400);
  assert.equal(tweenCoins(100, 400, COUNT_UP_MS * 5), 400);
  assert.equal(tweenCoins(400, 100, COUNT_UP_MS / 2) < 250, true, 'counts down too');
  let last = 100;
  for (let t = 0; t <= COUNT_UP_MS; t += 16) {
    const v = tweenCoins(100, 400, t);
    assert.ok(Number.isInteger(v) && v >= last, `monotone whole coins at ${t}`);
    last = v;
  }
  for (const bad of [Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.equal(tweenCoins(bad, 400, 10), 400);
    assert.equal(tweenCoins(100, 400, bad), 400);
    assert.equal(tweenCoins(100, 400, 10, bad), 400);
  }
  assert.equal(tweenCoins(100, 400, 10, 0), 400, 'no duration: jump (reduced motion uses this)');
  assert.equal(tweenCoins(100, 400, -50), 100);
});

test('wallet visibility: hidden while unknown and on a kernel without world routes', () => {
  const network: WorldApiError = { kind: 'network', message: 'Failed to fetch' };
  const unavailable: WorldApiError = { kind: 'unavailable', status: 404, message: '404' };
  assert.equal(walletVisible('idle', null), false, 'nobody asked: no chip, nothing flashes');
  assert.equal(walletVisible('loading', null), false, 'first answer not in yet');
  assert.equal(walletVisible('unavailable', unavailable), false);
  assert.equal(walletVisible('loading', unavailable), false);
  assert.equal(walletVisible('ready', null), true);
  assert.equal(walletVisible('ready', network), true, 'stale data after a failed refresh');
  assert.equal(walletVisible('error', network), true, 'a real failure shows "—"');
  assert.equal(walletVisible('loading', network), true, 'retrying after a failure keeps the chip');
});

test('wallet list: every member with a profile or a wallet, richest first, uninstalled marked', () => {
  const members = {
    a: profile('a', { displayName: '小林' }),
    b: profile('b'),
    gone: profile('gone', { known: false, displayName: '老王' }),
    goneBroke: profile('goneBroke', { known: false }),
  };
  const balances = { treasury: 90, members: { a: 270, b: 540, gone: 30, orphan: 12 } };
  const agents = [{ id: 'a', displayName: 'Claude' }, { id: 'b', displayName: 'Codex' }];
  const rows = walletMemberRows(members, balances, agents);
  assert.deepEqual(rows.map((r) => [r.agentId, r.name, r.uninstalled, r.balance]), [
    ['b', 'Codex', false, 540],
    ['a', '小林', false, 270],
    ['gone', '老王', true, 30],
    ['orphan', 'orphan', true, 12],
  ]);
  assert.equal(rows.some((r) => r.agentId === 'goneBroke'), false, 'gone and nothing left: not listed');
  // Same balance: by name.
  const tie = walletMemberRows({ x: profile('x', { displayName: '乙' }), y: profile('y', { displayName: '甲' }) }, { treasury: 0, members: {} }, []);
  assert.equal(tie.length, 2);
  assert.equal(tie[0].balance, 0);
  assert.equal(memberUninstalled('a', members, agents), false);
  assert.equal(memberUninstalled('gone', members, agents), true);
  assert.equal(memberUninstalled('nobody', {}, agents), true);
  assert.equal(memberUninstalled('a', {}, agents), false);
});

test('wallet filters: the three ledger queries of B11, one feed each', () => {
  assert.deepEqual(filterQuery({ kind: 'all' }), {});
  assert.deepEqual(filterQuery({ kind: 'treasury' }), { account: 'treasury' });
  assert.deepEqual(filterQuery({ kind: 'member', agentId: 'a' }), { agentId: 'a' });
  assert.deepEqual(
    [filterQuery({ kind: 'all' }), filterQuery({ kind: 'treasury' }), filterQuery({ kind: 'member', agentId: 'a' })].map((q) => ledgerFeedKey(q)),
    ['all', 'treasury', 'agent:a'],
  );
  assert.equal(emptyLedgerText({ kind: 'all' }, ''), `还没有入账。${PAY_RULE}`);
  assert.match(emptyLedgerText({ kind: 'member', agentId: 'a' }, '小林'), /^小林 还没有流水/);
  assert.match(emptyLedgerText({ kind: 'treasury' }, ''), /金库/);
  assert.equal(ledgerCountText(50, true), '已加载 50 条，还有更早的');
  assert.equal(ledgerCountText(7, false), '共 7 条');
});

test('wallet empty treasury text: states the 20% treasury share verbatim', () => {
  assert.equal(emptyLedgerText({ kind: 'treasury' }, ''), `金库还没有进出。成员领薪水时，每笔抽两成进金库。${PAY_RULE}`);
});
