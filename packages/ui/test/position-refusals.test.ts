// Whom a position keeps from a task is said where the user chooses: in dispatch advice, in the team templates and in the
// recovery list, as text beside a sign, so neither colour nor a tooltip is needed; and no yes there is one key away.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { PlanPayload, RecoveryPreview } from '@agent-office/shared';
import { PageEvent, User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
Object.defineProperty(Element.prototype, 'parentElement', { configurable: true, get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; } });
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { DispatchAdvice } = await vite.ssrLoadModule('/src/components/DispatchAdvice.tsx');
const { TeamTemplates } = await vite.ssrLoadModule('/src/components/TeamTemplates.tsx');
const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { ERROR_COPY, kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { kernelVersion, setKernelSession } = await vite.ssrLoadModule('/src/api/session.ts');
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');

const why = (member: string, what: string) => `“${member}”的职位“员工”${what}。要改，请到“设置 → 团队 → 组织架构”。`;

async function mounted(node: React.ReactNode, run: (page: PageElement) => Promise<void>) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  app.render(node);
  await settle();
  try { await run(container); } finally { app.unmount(); await settle(); document.body.removeChild(container); }
}
const button = (page: PageElement, label: string) => page.querySelectorAll('button').find((b) => b.textContent === label);
/** The words of the refusals, each with a sign that a reader is not told of, and nothing of them in a tooltip. */
function refusals(page: PageElement): string[] {
  return page.querySelectorAll('[data-testid="position-refusals"]').map((box) => {
    assert.equal(box.querySelectorAll('svg[aria-hidden="true"]').length, 1, 'the sign');
    assert.equal(box.querySelectorAll('[title]').length, 0, 'only in a tooltip');
    return [box.querySelector('p')!.textContent, ...box.querySelectorAll('li').map((li) => li.textContent)].join('|');
  });
}

test('dispatch advice names under each task whom a position keeps from it, apart from having nobody free', async () => {
  const hint = { samples: [], reason: '样本不足。' };
  const hints = [
    { ...hint, taskId: 'a', candidates: ['gemini'] },
    { ...hint, taskId: 'b', candidates: [], reason: '有空闲的成员，但按组织架构都不能推荐给这个任务。', refused: [{ member: 'gemini', message: why('gemini', '不参与派工建议') }, { member: 'kimi', message: why('kimi', '只允许改指定的文件夹') }] },
    { ...hint, taskId: 'c', candidates: [], reason: '没有空闲且额度可用的工作区 CLI。' },
  ];
  apiClient.dispatchPreview = async () => ({ stamp: 'one', hints });
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/w' }, memories: [] });
  const plan = { planId: 'p', proposedTasks: ['a', 'b', 'c'].map((id) => ({ id, title: '改 ' + id })) } as unknown as PlanPayload;
  await mounted(React.createElement(DispatchAdvice, { sessionId: 's', plan, onChange() {}, onLapsed() {}, disabled: false }), async (page) => {
    await new User().mouse(button(page, '刷新建议')!);
    assert.deepEqual(refusals(page), [`被职位挡住，不能推荐给这个任务|${why('gemini', '不参与派工建议')}|${why('kimi', '只允许改指定的文件夹')}`]);
    assert.match(page.textContent, /有空闲的成员，但按组织架构都不能推荐给这个任务。.*没有空闲且额度可用的工作区 CLI。/);
  });
});

test('a template that positions refuse says why beside a sign, and is not taken', async () => {
  const template = { version: 1, name: '单人', routing: 'by-role', members: [{ id: 'gemini', roles: ['implement'] }], acceptance: { independent: true, checks: [] } };
  apiClient.teamCatalog = async () => ({ reviewer: 'claude', checks: [], candidates: ['gemini'], builtins: [{ name: '单人', template }] });
  const said = '这个模板现在用不了。' + why('gemini', '不允许改文件');
  apiClient.teamPreview = async () => { throw kernelHttpError(409, { error: said, code: 'ORG_ASSIGNMENT_REFUSED', refusals: [] }, ''); };
  const chosen: unknown[] = [];
  const props = { sessionId: 's', planId: 'p', onChange: (v: unknown) => chosen.push(v), disabled: false, onBusy() {}, onEditing() {} };
  await mounted(React.createElement(TeamTemplates, props), async (page) => {
    const user = new User();
    await user.mouse(button(page, '刷新成员')!);
    await user.mouse(button(page, '单人')!);
    const told = page.querySelector('[role="alert"]')!;
    assert.ok(told.textContent.includes(said), told.textContent);
    assert.equal(told.querySelectorAll('svg[aria-hidden="true"]').length, 1, 'the sign');
    assert.ok(chosen.every((v) => v === undefined), 'taken all the same');
  });
});

test('the recovery list names who may not take over; no yes there is where a key falls', async () => {
  globalThis.fetch = (async () => Response.json({ ok: true, protocolVersion: PROTOCOL_VERSION })) as typeof fetch;
  setKernelSession('x'.repeat(43));
  await kernelVersion.matches();
  const task = { id: 'a', title: '改 a', agentId: 'codex', status: 'retry', reason: '', attempts: 1, remaining: 2, files: [], diff: '' };
  const barred = [{ id: 'qwen', name: 'qwen', message: why('qwen', '不允许接手中断的任务') }];
  const preview = (over: object, actions: string[], reason: string) => ({
    sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'INTERRUPTED', revision: 1, expectedSha: '', reason, actions, shown: 'x', tasks: [task],
    suggestion: { kind: 'exit', reason, taskId: 'a', affected: ['a'], preserved: [], alternatives: [], ...over },
  }) as unknown as RecoveryPreview;
  const sent: unknown[] = [];
  apiClient.confirmRecovery = async (_s: string, _r: string, body: { action: string; agentId?: string }) => { sent.push([body.action, body.agentId]); };
  apiClient.listRecoveries = async () => [];
  const show = (p: RecoveryPreview) => useOfficeStore.setState({ wsStatus: 'connected', workspacePath: '/w', activeSession: { id: 's', workspacePath: '/w' }, deliveries: [], recoveries: [p], recoveriesKnown: true, recoveryLoading: false, recoveryPending: null });

  const halted = '现在继续不了：“改 a”按组织架构不能派工。要继续，请先改派给下面的成员。';
  show(preview({ refused: barred, alternatives: [{ id: 'gemini', name: 'gemini', shown: 'y', routes: [] }] }, ['reassign', 'end'], halted));
  await mounted(React.createElement(RecoveryPanel), async (page) => {
    assert.deepEqual(refusals(page), [`被职位挡住，不能接手|${barred[0].message}`]);
    assert.ok(page.textContent.includes(halted));
    assert.equal(button(page, '继续剩余任务'), undefined, 'cannot be pressed');
    assert.deepEqual(page.querySelectorAll('option').map((o) => o.getAttribute('value')), ['', 'gemini'], 'who is refused is no choice');
    const select = page.querySelector('select')!;
    select.value = 'gemini';
    select.dispatchEvent(new PageEvent('change'));
    await settle();
    // Enter on the first button, held down: the question stands there, unanswered, and is not where the next Enter falls.
    const user = new User();
    button(page, '改派成员')!.focus();
    await user.down('Enter');
    await user.keep('Enter', true);
    await user.keep('Enter', false);
    await user.up('Enter');
    const yes = button(page, '确认改派')!;
    assert.equal(document.activeElement === yes, false, 'the focus is on the yes');
    await user.tap('Enter');
    assert.deepEqual(sent, []);
    // Held on the yes itself, it is one yes.
    yes.focus();
    await user.down('Enter');
    await user.keep('Enter', true);
    assert.deepEqual(sent, [['reassign', 'gemini']]);
    await user.up('Enter');
  });

  show(preview({}, ['resume', 'end'], '可继续。'));
  await mounted(React.createElement(RecoveryPanel), async (page) => {
    assert.deepEqual(refusals(page), [], 'nothing is said where nobody is refused');
    assert.ok(button(page, '继续剩余任务'));
  });

  // When a recovery click is refused with ORG_ASSIGNMENT_REFUSED, RecoveryPanel shows the position refusal by code (shape + text).
  // A plain RECOVERY_CONFLICT does not show the position-refusals block even if its text mentions a position.
  const pRefused = preview({ alternatives: [{ id: 'gemini', name: 'gemini', shown: 'y', routes: [] }] }, ['reassign', 'end'], '可改派。');
  apiClient.listRecoveries = async () => [pRefused];
  const refusedMsg = '没有改派。' + why('gemini', '不允许接手中断的任务');
  apiClient.confirmRecovery = async () => { throw kernelHttpError(409, { error: refusedMsg, code: 'ORG_ASSIGNMENT_REFUSED' }, ''); };
  show(pRefused);
  await mounted(React.createElement(RecoveryPanel), async (page) => {
    await useOfficeStore.getState().confirmRecovery(pRefused, 'reassign', 'gemini');
    await settle();
    const alert = page.querySelector('[role="alert"]')!;
    assert.ok(alert, 'alert shown');
    assert.equal(alert.querySelectorAll('[data-testid="position-refusals"]').length, 1, 'shown by code');
    assert.equal(alert.querySelectorAll('svg[aria-hidden="true"]').length, 1, 'shape beside text');
    assert.ok(alert.textContent.includes(refusedMsg), alert.textContent);
  });

  apiClient.confirmRecovery = async () => { throw kernelHttpError(409, { error: refusedMsg, code: 'RECOVERY_CONFLICT' }, ''); };
  show(pRefused);
  await mounted(React.createElement(RecoveryPanel), async (page) => {
    await useOfficeStore.getState().confirmRecovery(pRefused, 'reassign', 'gemini');
    await settle();
    const alert = page.querySelector('[role="alert"]')!;
    assert.ok(alert, 'alert shown');
    assert.equal(alert.querySelectorAll('[data-testid="position-refusals"]').length, 0, 'not shown for RECOVERY_CONFLICT');
  });

  // When org data cannot be read (ORG_UNREADABLE / ORG_NOT_READ), RecoveryPanel does not show "被职位限制拒绝";
  // it shows the same copy as ERROR_COPY (used by plan approval and org settings) with a shape icon + text.
  for (const code of ['ORG_UNREADABLE', 'ORG_NOT_READ'] as const) {
    apiClient.confirmRecovery = async () => { throw kernelHttpError(409, { error: '内核原始说明', code }, ''); };
    show(pRefused);
    await mounted(React.createElement(RecoveryPanel), async (page) => {
      await useOfficeStore.getState().confirmRecovery(pRefused, 'reassign', 'gemini');
      await settle();
      const alert = page.querySelector('[role="alert"]')!;
      assert.ok(alert, `${code}: alert shown`);
      assert.equal(alert.querySelectorAll('[data-testid="position-refusals"]').length, 0, `${code}: not position-refusals`);
      assert.equal(alert.querySelectorAll('svg[aria-hidden="true"]').length, 1, `${code}: shape beside text`);
      assert.ok(!alert.textContent.includes('被职位限制拒绝'), `${code}: ${alert.textContent}`);
      assert.ok(alert.textContent.includes(ERROR_COPY[code].reason!), `${code}: missing reason in ${alert.textContent}`);
      assert.ok(alert.textContent.includes(ERROR_COPY[code].hint), `${code}: missing hint in ${alert.textContent}`);
    });
  }
});
