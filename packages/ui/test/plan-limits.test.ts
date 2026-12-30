// Block R5A-2: PlanCards displays PlanCardShown.limits before approval (all categories including P12),
// disables approve when blocked, collapses long lists, refreshes on ORG_UPDATED without reopening,
// and meets colorblind shape + text + contrast requirements.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { ChatMessage, PlanCardShown, PlanLimits, PlanPayload } from '@agent-office/shared';
import { contrastRatio, hexToRgb } from '../src/office3d/logic/contrast.ts';
import { User, openMiniPage, type PageElement } from './fixtures/miniPage.ts';
import { classifyLimitRule, FALLBACK_LIMIT_REASON, formatPlanLimits, ruleLabelOf } from '../src/utils/planLimits.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const load = (path: string) => vite.ssrLoadModule(path);
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { useOrgStore, routeOrgEvent } = await load('/src/org/store.ts');
const { kernelVersion, setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));

const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN' } });

const { createRoot } = await import('react-dom/client');
const { PlanApprovalCard } = await load('/src/components/PlanCards.tsx');

let cardResponse: PlanCardShown = {
  digest: 'd-init',
  kind: 'git',
  project: null,
  volume: { writeBack: 'yes', fileSystem: null },
  cost: { workerConcurrency: 3 },
  routes: {},
  limits: null,
};
let cardCalls = 0;

Object.assign(globalThis, {
  fetch: async (path: string) => {
    const json = (value: unknown, status = 200) =>
      new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
    if (path === '/api/health') return json({ ok: true, protocolVersion: PROTOCOL_VERSION });
    if (path.includes('/card?')) {
      cardCalls += 1;
      return json(cardResponse);
    }
    if (path.includes('/teams')) return json({ templates: [] });
    if (path.includes('/dispatch-preview')) return json({ stamp: 's', suggestions: [], basedOn: { runs: 0 } });
    return json({});
  },
});

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const turn = async () => { for (let n = 0; n < 10; n++) await new Promise((done) => setImmediate(done)); };
const user = new User(turn);

function findAll(node: PageElement, pred: (el: PageElement) => boolean, out: PageElement[] = []): PageElement[] {
  if (pred(node)) out.push(node);
  for (const child of node.childNodes) {
    if (child.nodeType === 1) findAll(child as PageElement, pred, out);
  }
  return out;
}
const byTestId = (id: string) => findAll(container, (el) => el.getAttribute('data-testid') === id);
const textOf = (el: PageElement) => el.textContent ?? '';

function makePlan(tasks: { id: string; title: string; agentId?: string }[], planId = 'plan-1'): { message: ChatMessage; plan: PlanPayload } {
  const plan: PlanPayload = {
    planId,
    status: 'PENDING',
    revisionCount: 0,
    planMarkdown: '',
    proposedTasks: tasks.map((t) => ({
      id: t.id,
      title: t.title,
      agentId: t.agentId ?? 'codex',
      agentName: t.agentId ?? 'codex',
      role: 'implement',
      targetFiles: [],
      executionSpec: '',
    })),
  };
  const message: ChatMessage = {
    id: `msg-${planId}`,
    sessionId: 's1',
    senderId: 'claude',
    senderName: 'Claude',
    type: 'PLAN_APPROVAL_CARD',
    content: '',
    attachments: [],
    timestamp: 1000,
    planPayload: plan,
  };
  return { message, plan };
}

function setupStore() {
  useOfficeStore.setState({
    wsStatus: 'connected',
    activeSession: {
      id: 's1', title: '测试对话', workspacePath: '/repo', supervisorAgentId: 'claude',
      requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE',
    },
    sessions: [],
    agents: [
      { id: 'claude', name: 'claude', displayName: 'Claude', kind: 'cli', installed: true, isSupervisor: true, status: 'IDLE' },
      { id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli', installed: true, isSupervisor: false, status: 'IDLE' },
      { id: 'gemini', name: 'gemini', displayName: 'Gemini', kind: 'cli', installed: true, isSupervisor: false, status: 'IDLE' },
    ],
  });
  useOrgStore.getState().reset();
}

afterEach(async () => {
  app.render(null);
  await turn();
  cardCalls = 0;
});
after(async () => {
  app.unmount();
  await vite.close();
});

test('shows every category of PlanCardShown.limits (cannot_take, narrow_scope, stricter_cap, quota_full P12) before approval and disables approve button', async () => {
  setupStore();
  await kernelVersion.matches();
  const limits: PlanLimits = {
    refused: [
      { taskId: 't1', agentId: 'codex', rule: 'P3', positionId: 'pos.staff', message: '“Codex”的职位“员工”不允许接要改文件的任务。' },
      { taskId: 't2', agentId: 'codex', rule: 'P10', positionId: 'pos.staff', message: '“Codex”的职位“员工”只允许改指定的文件夹，这项任务超出了范围。' },
      { taskId: 't3', agentId: 'codex', rule: 'P11', positionId: 'pos.staff', message: '“Codex”的职位“员工”单任务时限更严。' },
      { taskId: 't4', agentId: 'gemini', rule: 'P12', positionId: 'pos.staff', message: '“Gemini”的职位“员工”限制了每轮能接几项任务，这一轮已经满了。' },
    ],
    nobody: [
      { taskId: 't5', message: '组织架构里没有可以接活的成员。' },
    ],
  };
  cardResponse = {
    digest: 'd-limits-all',
    kind: 'git',
    project: null,
    volume: { writeBack: 'yes', fileSystem: null },
    cost: { workerConcurrency: 3 },
    routes: { t1: [], t2: [], t3: [], t4: [], t5: [] },
    limits,
  };
  const { message, plan } = makePlan([
    { id: 't1', title: '任务一：改文件' },
    { id: 't2', title: '任务二：跨目录' },
    { id: 't3', title: '任务三：长任务' },
    { id: 't4', title: '任务四：超名额', agentId: 'gemini' },
    { id: 't5', title: '任务五：无人可接' },
  ], 'plan-all');

  app.render(React.createElement(PlanApprovalCard, { message, plan }));
  await turn();

  const text = textOf(container);
  // Every limit reason from kernel is shown before clicking approve
  assert.ok(text.includes('不允许接要改文件的任务'), `missing P3 limit text in: ${text}`);
  assert.ok(text.includes('只允许改指定的文件夹'), `missing P10 limit text in: ${text}`);
  assert.ok(text.includes('单任务时限更严'), `missing P11 limit text in: ${text}`);
  assert.ok(text.includes('限制了每轮能接几项任务，这一轮已经满了'), `missing P12 quota limit text before approval in: ${text}`);
  assert.ok(text.includes('组织架构里没有可以接活的成员'), `missing nobody limit text in: ${text}`);

  // Distinct category labels (shape + text, not color-only)
  const notices = byTestId('plan-task-limit');
  assert.equal(notices.length, 5, `expected 5 task limit notices, got ${notices.length}`);
  const kinds = notices.map((el) => el.getAttribute('data-limit-kind'));
  assert.deepEqual(kinds, ['cannot_take', 'narrow_scope', 'stricter_cap', 'quota_full', 'cannot_take']);
  // Each notice has an accessible label and an SVG shape icon
  for (const el of notices) {
    assert.ok(el.getAttribute('aria-label'), 'limit notice must have aria-label');
    assert.ok(findAll(el, (c) => c.tagName.toLowerCase() === 'svg').length >= 1, 'limit notice must include shape icon');
  }

  // Approve button is disabled before clicking
  const approveBtn = findAll(container, (el) => el.tagName === 'BUTTON' && textOf(el).includes('确认方案，立即派发'))[0];
  assert.ok(approveBtn, 'approve button exists');
  assert.equal(approveBtn.hasAttribute('disabled'), true, 'approve button must be disabled when limits block tasks');

  // Long list (> 3) is collapsed in summary and can be expanded
  const toggle = byTestId('plan-limits-toggle')[0];
  assert.ok(toggle, 'long limits summary should have expand/collapse toggle');
  assert.equal(toggle.getAttribute('aria-expanded'), 'false');
  await user.mouse(toggle);
  assert.equal(byTestId('plan-limits-toggle')[0]?.getAttribute('aria-expanded'), 'true');
});

test('empty kernel reason falls back to 「受职位限制」 without guessing', async () => {
  setupStore();
  await kernelVersion.matches();
  cardResponse = {
    digest: 'd-empty-reason',
    kind: 'git',
    project: null,
    volume: { writeBack: 'yes', fileSystem: null },
    cost: { workerConcurrency: 3 },
    routes: { t1: [] },
    limits: {
      refused: [{ taskId: 't1', agentId: 'codex', rule: 'P4', positionId: null, message: '   ' }],
      nobody: [],
    },
  };
  const { message, plan } = makePlan([{ id: 't1', title: '任务一' }], 'plan-empty-reason');
  app.render(React.createElement(PlanApprovalCard, { message, plan }));
  await turn();

  const notice = byTestId('plan-task-limit')[0];
  assert.ok(notice, 'task limit notice rendered');
  assert.ok(textOf(notice).includes('受职位限制'), `expected fallback 「受职位限制」, got: ${textOf(notice)}`);
});

test('fixing position in org (ORG_UPDATED) re-fetches plan card and clears limits without reopening conversation', async () => {
  setupStore();
  await kernelVersion.matches();
  cardResponse = {
    digest: 'd-blocked',
    kind: 'git',
    project: null,
    volume: { writeBack: 'yes', fileSystem: null },
    cost: { workerConcurrency: 3 },
    routes: { t1: [] },
    limits: {
      refused: [{ taskId: 't1', agentId: 'codex', rule: 'P12', positionId: 'pos.staff', message: '每轮上限已满。' }],
      nobody: [],
    },
  };
  const { message, plan } = makePlan([{ id: 't1', title: '任务一' }], 'plan-refresh');
  app.render(React.createElement(PlanApprovalCard, { message, plan }));
  await turn();
  assert.equal(byTestId('plan-task-limit').length, 1);
  const callsBefore = cardCalls;

  // User fixes position in settings -> kernel broadcasts ORG_UPDATED -> card re-fetches with empty limits
  cardResponse = {
    digest: 'd-cleared',
    kind: 'git',
    project: null,
    volume: { writeBack: 'yes', fileSystem: null },
    cost: { workerConcurrency: 3 },
    routes: { t1: [{ agentId: 'codex', agentName: 'Codex', targetKind: 'cli', modelId: 'gpt-5', tier: 'cheap' }] },
    limits: { refused: [], nobody: [] },
  };
  routeOrgEvent({
    type: 'ORG_UPDATED',
    org: { enforced: true, rules: { subtreeDispatch: false, reviewerOutranks: false }, revision: 2, updatedAt: 2000, positions: [], departments: [], members: [], diagnostics: [] },
  });
  await turn();

  assert.ok(cardCalls > callsBefore, 'ORG_UPDATED should trigger plan card re-fetch');
  assert.equal(byTestId('plan-task-limit').length, 0, 'limits should clear after re-fetch');
  const approveBtn = findAll(container, (el) => el.tagName === 'BUTTON' && textOf(el).includes('确认方案，立即派发'))[0];
  assert.equal(approveBtn?.hasAttribute('disabled'), false, 'approve button should re-enable once limits clear');
});

test('pure formatPlanLimits classifies every OrgRefusalRule and preserves verbatim kernel reasons', () => {
  assert.equal(classifyLimitRule('P3'), 'cannot_take');
  assert.equal(classifyLimitRule('G1'), 'cannot_take');
  assert.equal(classifyLimitRule('P10'), 'narrow_scope');
  assert.equal(classifyLimitRule('P14'), 'narrow_scope');
  assert.equal(classifyLimitRule('P11'), 'stricter_cap');
  assert.equal(classifyLimitRule('P13'), 'stricter_cap');
  assert.equal(classifyLimitRule('P12'), 'quota_full');
  assert.ok(ruleLabelOf('P12').includes('P12'));
  assert.equal(ruleLabelOf(undefined), '职位限制');

  const out = formatPlanLimits(
    {
      refused: [
        { taskId: 'a', agentId: 'codex', rule: 'P12', positionId: 'pos.staff', message: '' },
        { taskId: 'b', agentId: 'gemini', rule: 'P10', positionId: 'pos.staff', message: '超出范围' },
      ],
      nobody: [{ taskId: 'c', message: '' }],
    },
    [{ id: 'a', title: '甲' }, { id: 'b', title: '乙' }, { id: 'c', title: '丙' }],
  );
  assert.equal(out.items.length, 3);
  assert.equal(out.items[0].category, 'quota_full');
  assert.equal(out.items[0].borderStyle, 'double');
  assert.equal(out.items[0].reason, FALLBACK_LIMIT_REASON);
  assert.equal(out.items[1].category, 'narrow_scope');
  assert.equal(out.items[1].borderStyle, 'dashed');
  assert.equal(out.items[1].reason, '超出范围');
  assert.equal(out.items[2].category, 'cannot_take');
  assert.equal(out.items[2].borderStyle, 'solid');
  assert.equal(out.items[2].reason, FALLBACK_LIMIT_REASON);
});

test('plan limits text and graphics contrast >= 4.5 (text) and >= 3 (graphics) in light and dark themes', () => {
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
  const themes = {
    light: css.slice(css.indexOf(':root'), css.indexOf("[data-theme='dark']")),
    dark: css.slice(css.indexOf("[data-theme='dark']")),
  };
  const token = (block: string, name: string) => {
    const m = block.match(new RegExp('--' + name + ':\\s*([^;]+);'));
    assert.ok(m, `missing --${name}`);
    return m[1].trim();
  };
  for (const [name, block] of Object.entries(themes)) {
    for (const bgName of ['ao-bg-surface', 'ao-bg-subtle']) {
      const bg = hexToRgb(token(block, bgName));
      const primary = contrastRatio(hexToRgb(token(block, 'ao-text-primary')), bg);
      const secondary = contrastRatio(hexToRgb(token(block, 'ao-text-secondary')), bg);
      assert.ok(primary >= 4.5, `${name} primary on ${bgName}: ${primary.toFixed(2)}:1 < 4.5`);
      assert.ok(secondary >= 4.5, `${name} secondary on ${bgName}: ${secondary.toFixed(2)}:1 < 4.5`);
      assert.ok(secondary >= 3.0, `${name} graphics/border on ${bgName}: ${secondary.toFixed(2)}:1 < 3.0`);
    }
  }
});
