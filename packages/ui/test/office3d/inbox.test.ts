import assert from 'node:assert/strict';
import test from 'node:test';
import type { ChatMessage, DeliveryReceipt, ThreadNode } from '@agent-office/shared';
import { batchNames, moreLabel } from '../../src/office3d/logic/inbox.ts';

const S = 'session-1';
const receipt = (runId: string, sessionId = S): DeliveryReceipt => ({
  sessionId, runId, revision: 1, reason: 'REWORK', execution: 'returned', review: 'rework', integration: 'none',
  completed: 2, total: 2, authorized: [], verified: [], canCheck: false, attention: true,
}) as DeliveryReceipt;
const plan = (runId: string, titles: string[]): ChatMessage => ({
  id: 'm-' + runId, sessionId: S, type: 'PLAN_APPROVAL_CARD',
  planPayload: { planId: 'p-' + runId, runId, status: 'APPROVED', planMarkdown: '', proposedTasks: titles.map((title, i) => ({ id: 't' + i, title })) },
}) as unknown as ChatMessage;
const thread = (id: string, runId: string, title: string, createdAt: number): ThreadNode => ({
  id, sessionId: S, runId, agentId: 'codex', agentName: 'Codex CLI', title, status: 'DONE', createdAt, updatedAt: createdAt,
}) as unknown as ThreadNode;

test('a batch is named by its plan, its threads or its place; never by pieces of its run id', () => {
  // The kernel lists receipts newest first; the screenshot fixture's runs are private-0 … private-5.
  const deliveries = ['private-5', 'private-2', 'run_plan_demo', 'run-threads', 'private-0'].map(r => receipt(r));
  const names = batchNames(S, [...deliveries, receipt('other', 'session-2')], [plan('run_plan_demo', ['实现预约接口', '编写帮助文档'])],
    [thread('a', 'run-older', '修登录页', 100), thread('b', 'run-threads', '同步按钮状态', 200)]);
  assert.equal(names.get('run_plan_demo'), '「实现预约接口」等 2 件');
  assert.equal(names.get('run-threads'), '第 2 轮「同步按钮状态」');
  assert.equal(names.get('private-5'), '第 5 批');
  assert.equal(names.get('private-2'), '第 4 批');
  assert.equal(names.get('private-0'), '第 1 批');
  assert.equal(names.has('other'), false, 'another session is not named here');
  for (const name of names.values()) assert.doesNotMatch(name, /rivate|run_|run-/);
});

test('a long plan title is cut, and a session without receipts names nothing', () => {
  const names = batchNames(S, [receipt('r')], [plan('r', ['把登录表单改成手机号验证码登录并补齐测试'])], []);
  assert.equal(names.get('r'), '「把登录表单改成手…」');
  assert.equal(batchNames(undefined, [receipt('r')], [], []).size, 0);
});

test('the overflow button says how many items it hides, and how to fold them back', () => {
  assert.equal(moreLabel(3, false), '还有 3 项');
  assert.equal(moreLabel(3, true), '收起');
});
