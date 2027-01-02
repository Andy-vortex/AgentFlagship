import assert from 'node:assert/strict';
import test from 'node:test';
import type { ChatMessage, SessionSummary, ThreadNode, WsServerEvent } from '@agent-office/shared';
import {
  shouldRefreshRecoveryForWsEvent,
  shouldRefreshWorkbenchForWsEvent,
  type RecoveryRefreshContext,
} from '../src/store/wsRefreshPolicy.ts';

const ACTIVE_SESSION = 'sess-1';
const OTHER_SESSION = 'sess-2';

function makeSession(id = ACTIVE_SESSION): SessionSummary {
  return {
    id,
    title: '会话',
    workspacePath: '/tmp/repo',
    supervisorAgentId: 'claude',
    requirePlanApproval: true,
    createdAt: 1,
    updatedAt: 2,
  } as SessionSummary;
}

function makeMessage(overrides: Partial<ChatMessage>): ChatMessage {
  return {
    id: 'm-1',
    sessionId: ACTIVE_SESSION,
    senderId: 'user',
    type: 'USER_TEXT',
    content: 'hello',
    attachments: [],
    timestamp: 100,
    ...overrides,
  };
}

function makeThread(overrides: Partial<ThreadNode> = {}): ThreadNode {
  return {
    id: 't-1',
    sessionId: ACTIVE_SESSION,
    runId: 'run_plan_1',
    agentId: 'codex',
    agentName: 'Codex',
    title: '实现功能',
    status: 'RUNNING',
    progress: 10,
    executionSpec: 'spec',
    targetFiles: [],
    attachments: [],
    latestLine: '',
    logSnapshot: '',
    attempt: 1,
    maxAttempts: 3,
    createdAt: 1,
    updatedAt: 2,
    ...overrides,
  };
}

interface RefreshCase {
  name: string;
  event: WsServerEvent;
  ctx?: RecoveryRefreshContext;
  expectWorkbench: boolean;
  expectRecovery: boolean;
}

const CASES: RefreshCase[] = [
  // —— 普通聊天与高频流式：不触发工作台与恢复区重拉 ——
  {
    name: 'MESSAGE_ADDED: 普通用户聊天 USER_TEXT',
    event: { type: 'MESSAGE_ADDED', message: makeMessage({ type: 'USER_TEXT', content: '你好' }) },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_UPDATED: 普通用户聊天 USER_TEXT',
    event: { type: 'MESSAGE_UPDATED', message: makeMessage({ type: 'USER_TEXT', content: '你好呀' }) },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_ADDED: 主控纯聊天流式起笔 EXECUTION_FEEDBACK(streaming=true, 无 linkedThreadId)',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'EXECUTION_FEEDBACK', streaming: true, content: '正' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_UPDATED: 主控纯聊天流式中间帧 EXECUTION_FEEDBACK(streaming=true, 无 linkedThreadId)',
    event: {
      type: 'MESSAGE_UPDATED',
      message: makeMessage({ type: 'EXECUTION_FEEDBACK', streaming: true, content: '正在回答' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_ADDED: 流式规划占位 SUPERVISOR_PLAN(streaming=true, 无 planPayload)',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'SUPERVISOR_PLAN', streaming: true, content: '思考中' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_UPDATED: 流式规划中间帧 SUPERVISOR_PLAN(streaming=true, 无 planPayload)',
    event: {
      type: 'MESSAGE_UPDATED',
      message: makeMessage({ type: 'SUPERVISOR_PLAN', streaming: true, content: '继续思考' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_STREAM_DELTA: 流式字符增量',
    event: {
      type: 'MESSAGE_STREAM_DELTA',
      sessionId: ACTIVE_SESSION,
      messageId: 'm-1',
      delta: 'abc',
      timestamp: 100,
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'PTY_DATA: 终端实时输出',
    event: {
      type: 'PTY_DATA',
      threadId: 't-1',
      sessionId: ACTIVE_SESSION,
      data: 'compiling...',
      timestamp: 100,
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },

  // —— 方案卡、批准、修订、取消、执行反馈落盘、系统事件：必须触发 ——
  {
    name: 'MESSAGE_ADDED: 方案审批卡片 PLAN_APPROVAL_CARD',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({
        type: 'PLAN_APPROVAL_CARD',
        planPayload: { planId: 'p-1', status: 'PENDING', planMarkdown: '', proposedTasks: [], revisionCount: 0 },
      }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_UPDATED: 方案审批卡片状态变化（批准/取消/修订）',
    event: {
      type: 'MESSAGE_UPDATED',
      message: makeMessage({
        type: 'PLAN_APPROVAL_CARD',
        planPayload: { planId: 'p-1', status: 'APPROVED', planMarkdown: '', proposedTasks: [], revisionCount: 0 },
      }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 带 planPayload 的 SUPERVISOR_PLAN',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({
        type: 'SUPERVISOR_PLAN',
        planPayload: { planId: 'p-2', status: 'PENDING', planMarkdown: '', proposedTasks: [], revisionCount: 0 },
      }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_UPDATED: SUPERVISOR_PLAN 写入 planPayload（方案落盘）',
    event: {
      type: 'MESSAGE_UPDATED',
      message: makeMessage({
        type: 'SUPERVISOR_PLAN',
        streaming: false,
        planPayload: { planId: 'p-2', status: 'PENDING', planMarkdown: '', proposedTasks: [], revisionCount: 0 },
      }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 非流式执行反馈 EXECUTION_FEEDBACK(streaming=false)',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'EXECUTION_FEEDBACK', streaming: false, content: '已完成' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 关联线程的执行反馈 EXECUTION_FEEDBACK(linkedThreadId)',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'EXECUTION_FEEDBACK', streaming: true, linkedThreadId: 't-1' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_UPDATED: 关联线程的执行反馈流式结束',
    event: {
      type: 'MESSAGE_UPDATED',
      message: makeMessage({ type: 'EXECUTION_FEEDBACK', streaming: false, linkedThreadId: 't-1' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 系统事件 SYSTEM_EVENT（合入/写回/撤销/中止等）',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'SYSTEM_EVENT', content: '已合入目标分支' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 线程卡片 THREAD_CARD',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'THREAD_CARD', linkedThreadId: 't-1' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'MESSAGE_ADDED: 重复消息不重复触发恢复区',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({ type: 'SYSTEM_EVENT', content: '重复' }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION, duplicateMessage: true },
    expectWorkbench: true,
    expectRecovery: false,
  },
  {
    name: 'MESSAGE_ADDED: 非当前会话的方案卡触发工作台、不触发当前会话恢复区',
    event: {
      type: 'MESSAGE_ADDED',
      message: makeMessage({
        sessionId: OTHER_SESSION,
        type: 'PLAN_APPROVAL_CARD',
        planPayload: { planId: 'p-other', status: 'PENDING', planMarkdown: '', proposedTasks: [], revisionCount: 0 },
      }),
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: false,
  },

  // —— 会话、线程、交接、批次复核事件 ——
  {
    name: 'SESSION_RESUMED: 重连恢复触发工作台',
    event: { type: 'SESSION_RESUMED', sessionId: ACTIVE_SESSION, detail: null },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: false,
  },
  {
    name: 'SESSION_UPDATED: 当前会话摘要变化同时触发工作台与恢复区',
    event: { type: 'SESSION_UPDATED', session: makeSession(ACTIVE_SESSION) },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'SESSION_UPDATED: 其他会话摘要变化触发工作台、不触发当前恢复区',
    event: { type: 'SESSION_UPDATED', session: makeSession(OTHER_SESSION) },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: false,
  },
  {
    name: 'THREAD_UPDATED: 状态变化（RUNNING -> DONE）同时触发工作台与恢复区',
    event: { type: 'THREAD_UPDATED', thread: makeThread({ status: 'DONE' }) },
    ctx: { activeSessionId: ACTIVE_SESSION, threadStatusChanged: true },
    expectWorkbench: true,
    expectRecovery: true,
  },
  {
    name: 'THREAD_UPDATED: 状态未变（仅进度/日志更新）触发工作台、不触发恢复区',
    event: { type: 'THREAD_UPDATED', thread: makeThread({ status: 'RUNNING', progress: 50 }) },
    ctx: { activeSessionId: ACTIVE_SESSION, threadStatusChanged: false },
    expectWorkbench: true,
    expectRecovery: false,
  },
  {
    name: 'THREAD_HANDOFF: 线程交接触发当前会话恢复区',
    event: {
      type: 'THREAD_HANDOFF',
      sessionId: ACTIVE_SESSION,
      runId: 'run_plan_1',
      fromThreadId: 't-1',
      toThreadId: 't-2',
      timestamp: 200,
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: true,
  },
  {
    name: 'BATCH_REVIEW_UPDATED: 批次复核状态变化同时触发工作台与恢复区',
    event: {
      type: 'BATCH_REVIEW_UPDATED',
      sessionId: ACTIVE_SESSION,
      runId: 'run_plan_1',
      status: 'PASSED',
      timestamp: 200,
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: true,
    expectRecovery: true,
  },

  // —— 其他非重拉事件 ——
  {
    name: 'AGENTS_UPDATED: 不触发工作台与恢复区',
    event: { type: 'AGENTS_UPDATED', agents: [], cliStore: [] },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'CLI_INSTALL_PROGRESS: 不触发工作台与恢复区',
    event: {
      type: 'CLI_INSTALL_PROGRESS',
      payload: { cliId: 'codex', status: 'INSTALLING', progress: 50, logLine: 'installing' },
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'MEMORY_ADDED: 不触发工作台与恢复区',
    event: {
      type: 'MEMORY_ADDED',
      memory: { id: 'mem-1', workspacePath: '/tmp/repo', ruleSummary: 'r', category: 'preference', pinned: false, updatedAt: 1 },
    },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'SKILLS_UPDATED: 不触发工作台与恢复区',
    event: { type: 'SKILLS_UPDATED', skills: [] },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'PROVIDERS_UPDATED: 不触发工作台与恢复区',
    event: { type: 'PROVIDERS_UPDATED', providers: [], customAgents: [] },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
  {
    name: 'ERROR: 不触发工作台与恢复区',
    event: { type: 'ERROR', sessionId: ACTIVE_SESSION, message: 'err' },
    ctx: { activeSessionId: ACTIVE_SESSION },
    expectWorkbench: false,
    expectRecovery: false,
  },
];

test('table-driven: every WS event type refreshes workbench and recovery only when expected', () => {
  for (const row of CASES) {
    assert.equal(
      shouldRefreshWorkbenchForWsEvent(row.event),
      row.expectWorkbench,
      `workbench mismatch for [${row.name}]`,
    );
    assert.equal(
      shouldRefreshRecoveryForWsEvent(row.event, row.ctx),
      row.expectRecovery,
      `recovery mismatch for [${row.name}]`,
    );
  }
});
