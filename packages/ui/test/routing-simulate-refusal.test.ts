// Block R5A-2 / R5A2B: Routing simulation must NOT silently fall back to local estimation when the kernel
// explicitly refuses with a business error code (SUPERVISOR_NOT_PERMITTED, ORG_NO_WORKERS, ORG_UNREADABLE,
// ORG_NOT_READ, or any other coded 4xx). When the kernel did not answer (unreachable / network error /
// uncoded 5xx) or is an older kernel without the simulate route (uncoded 404 / 501), local estimation is
// used with a truthful banner matching the reason.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { User, openMiniPage, type PageElement } from './fixtures/miniPage.ts';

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
const { KernelError } = await load('/src/api/errors.ts');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));

const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN' } });

const { createRoot } = await import('react-dom/client');
const { RoutingPolicyTab } = await load('/src/components/RoutingPolicyTab.tsx');

let simReply: { status: number; body: unknown } | 'unreachable' = { status: 200, body: {} };
const { routingPolicy: basePolicy, routingPool: basePool } = useOfficeStore.getState();

Object.assign(globalThis, {
  fetch: async (path: string, init: RequestInit = {}) => {
    const json = (value: unknown, status = 200) =>
      new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
    if (path === '/api/health') return json({ ok: true, protocolVersion: PROTOCOL_VERSION });
    if (path === '/api/routing-policy/simulate' && init.method === 'POST') {
      if (simReply === 'unreachable') throw new TypeError('Failed to fetch');
      return json(simReply.body, simReply.status);
    }
    if (path === '/api/routing-policy') return json({ policy: basePolicy, pool: basePool });
    if (path.includes('/enabled-skills')) return json({ skills: [] });
    if (path.includes('/workspace-commands')) return json({ requests: [] });
    return json({});
  },
});

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const turn = async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); };
const user = new User(turn);

function findAll(node: PageElement, pred: (el: PageElement) => boolean, out: PageElement[] = []): PageElement[] {
  if (pred(node)) out.push(node);
  for (const child of node.childNodes) {
    if (child.nodeType === 1) findAll(child as PageElement, pred, out);
  }
  return out;
}
const byTestId = (id: string) => findAll(container, (el) => el.getAttribute('data-testid') === id);

afterEach(async () => {
  app.render(null);
  await turn();
});
after(async () => {
  app.unmount();
  await vite.close();
});

test('store: ORG_NO_WORKERS throws instead of falling back to local estimation', async () => {
  simReply = { status: 409, body: { code: 'ORG_NO_WORKERS', error: '组织架构里没有可以接活的成员。可以在“设置 → 团队 → 组织架构”里改。' } };
  await assert.rejects(
    () => useOfficeStore.getState().simulateRoutingPolicy(),
    (err: unknown) => err instanceof KernelError && (err as { code?: string }).code === 'ORG_NO_WORKERS',
    'ORG_NO_WORKERS must throw KernelError, not return local estimate',
  );
});

test('store: ORG_UNREADABLE and ORG_NOT_READ throw instead of falling back to local estimation', async () => {
  for (const code of ['ORG_UNREADABLE', 'ORG_NOT_READ'] as const) {
    simReply = { status: 409, body: { code, error: '组织架构的数据读不出来。' } };
    await assert.rejects(
      () => useOfficeStore.getState().simulateRoutingPolicy(),
      (err: unknown) => err instanceof KernelError && (err as { code?: string }).code === code,
      `${code} must throw KernelError, not return local estimate`,
    );
  }
});

test('store: SUPERVISOR_NOT_PERMITTED and any other coded 4xx throw instead of falling back to local estimation', async () => {
  for (const [status, code, error] of [
    [403, 'SUPERVISOR_NOT_PERMITTED', '当前主控职位不允许主持演练。'],
    [400, 'ROUTING_POLICY_INVALID', '调度策略参数不合法。'],
    [422, 'CUSTOM_POLICY_REFUSED', '该路由规则被内核拒绝。'],
  ] as const) {
    simReply = { status, body: { code, error } };
    await assert.rejects(
      () => useOfficeStore.getState().simulateRoutingPolicy(),
      (err: unknown) => err instanceof KernelError && (err as { code?: string }).code === code,
      `${status} ${code} must throw KernelError, not return local estimate`,
    );
  }
});

test('store: unreachable kernel (network error) falls back to local estimation with estimated=true and reason=unreachable', async () => {
  simReply = 'unreachable';
  const res = await useOfficeStore.getState().simulateRoutingPolicy();
  assert.equal(res.estimated, true, 'unreachable kernel should fall back with estimated=true');
  assert.equal(res.estimateReason, 'unreachable');
  assert.ok(res.report && Array.isArray(res.report.scenarios), 'local estimate returns a report');
});

test('store: uncoded 5xx falls back to local estimation with estimated=true and reason=unreachable', async () => {
  for (const status of [500, 502, 503] as const) {
    simReply = { status, body: { error: 'Internal Server Error' } };
    const res = await useOfficeStore.getState().simulateRoutingPolicy();
    assert.equal(res.estimated, true, `uncoded ${status} should fall back with estimated=true`);
    assert.equal(res.estimateReason, 'unreachable');
    assert.ok(res.report && Array.isArray(res.report.scenarios), 'local estimate returns a report');
  }
});

test('store: old kernel without simulate route (uncoded 404 / 501) falls back to local estimation with estimated=true and reason=unsupported', async () => {
  for (const status of [404, 501] as const) {
    simReply = { status, body: { error: 'Not Found' } };
    const res = await useOfficeStore.getState().simulateRoutingPolicy();
    assert.equal(res.estimated, true, `uncoded ${status} should fall back with estimated=true`);
    assert.equal(res.estimateReason, 'unsupported');
    assert.ok(res.report && Array.isArray(res.report.scenarios), 'local estimate returns a report');
  }
});

test('RoutingPolicyTab: shows refusal on coded errors, original two-line banner when unreachable/5xx, and unsupported-route banner on 404', async () => {
  useOfficeStore.setState({
    agents: [
      { id: 'claude', name: 'claude', displayName: 'Claude', kind: 'cli', installed: true, isSupervisor: true, status: 'IDLE' },
      { id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli', installed: true, isSupervisor: false, status: 'IDLE' },
    ],
  });
  app.render(React.createElement(RoutingPolicyTab));
  await turn();

  // 1. ORG_NO_WORKERS -> shows error, no fake results
  simReply = { status: 409, body: { code: 'ORG_NO_WORKERS', error: '组织架构里没有可以接活的成员。' } };
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  const err1 = byTestId('routing-simulation-error')[0];
  assert.ok(err1, 'simulation error shown for ORG_NO_WORKERS');
  assert.ok((err1.textContent ?? '').includes('没有可以接活的成员'), `unexpected text: ${err1.textContent}`);
  assert.ok((err1.textContent ?? '').includes('组织架构'), `should show where to change: ${err1.textContent}`);
  assert.equal(byTestId('routing-simulation-results').length, 0, 'no fake results on ORG_NO_WORKERS');

  // 2. ORG_UNREADABLE -> shows error, no fake results
  simReply = { status: 409, body: { code: 'ORG_UNREADABLE', error: '组织架构的数据读不出来。' } };
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  const err2 = byTestId('routing-simulation-error')[0];
  assert.ok(err2, 'simulation error shown for ORG_UNREADABLE');
  assert.ok((err2.textContent ?? '').includes('组织架构的数据读不出来'), `unexpected text: ${err2.textContent}`);
  assert.equal(byTestId('routing-simulation-results').length, 0, 'no fake results on ORG_UNREADABLE');

  // 3. Other coded 4xx -> shows error, no fake results
  simReply = { status: 400, body: { code: 'ROUTING_POLICY_INVALID', error: '调度策略参数不合法。' } };
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  const err3 = byTestId('routing-simulation-error')[0];
  assert.ok(err3, 'simulation error shown for coded 4xx');
  assert.ok((err3.textContent ?? '').includes('调度策略参数不合法'), `unexpected text: ${err3.textContent}`);
  assert.equal(byTestId('routing-simulation-results').length, 0, 'no fake results on coded 4xx');

  // 4. Unreachable kernel -> local estimation with exact original two-line banner
  simReply = 'unreachable';
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  assert.equal(byTestId('routing-simulation-error').length, 0);
  assert.equal(byTestId('routing-simulation-results').length, 1);
  const estUnreachable = byTestId('routing-simulation-estimated')[0];
  assert.ok(estUnreachable, 'local estimation banner shown when unreachable');
  assert.ok(
    (estUnreachable.textContent ?? '').includes('没有问到本地服务，下面是这个页面自己估算的'),
    `unexpected unreachable headline: ${estUnreachable.textContent}`,
  );
  assert.ok(
    (estUnreachable.textContent ?? '').includes('真正派工时选谁、花不花钱，以本地服务的结果为准。稍后再演练一次。'),
    `unexpected unreachable hint: ${estUnreachable.textContent}`,
  );

  // 5. Uncoded 5xx -> local estimation with exact original two-line banner
  simReply = { status: 502, body: { error: 'Bad Gateway' } };
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  assert.equal(byTestId('routing-simulation-error').length, 0);
  assert.equal(byTestId('routing-simulation-results').length, 1);
  const est5xx = byTestId('routing-simulation-estimated')[0];
  assert.ok(est5xx, 'local estimation banner shown on uncoded 5xx');
  assert.ok(
    (est5xx.textContent ?? '').includes('没有问到本地服务，下面是这个页面自己估算的'),
    `unexpected 5xx headline: ${est5xx.textContent}`,
  );
  assert.ok(
    (est5xx.textContent ?? '').includes('真正派工时选谁、花不花钱，以本地服务的结果为准。稍后再演练一次。'),
    `unexpected 5xx hint: ${est5xx.textContent}`,
  );

  // 6. Old kernel 404 -> local estimation with unsupported-route banner
  simReply = { status: 404, body: { error: 'Not Found' } };
  await user.mouse(byTestId('simulate-routing-btn')[0]);
  assert.equal(byTestId('routing-simulation-error').length, 0);
  assert.equal(byTestId('routing-simulation-results').length, 1);
  const est404 = byTestId('routing-simulation-estimated')[0];
  assert.ok(est404, 'local estimation banner shown on 404');
  assert.ok(
    (est404.textContent ?? '').includes('当前本地服务不支持演练接口'),
    `404 banner should say 当前本地服务不支持演练接口, got: ${est404.textContent}`,
  );
});
