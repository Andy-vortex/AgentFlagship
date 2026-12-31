// AP1: an older kernel does not look at what an approval says the user was shown. So nothing that changes anything is sent
// to a kernel of another version, whoever asks; the cards say so, and their buttons are off.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { renderToString } from 'react-dom/server';
import type { ChatMessage, PlanPayload, RecoveryPreview } from '@agent-office/shared';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.assign(globalThis, { localStorage: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { kernelVersion, setKernelSession } = await vite.ssrLoadModule('/src/api/session.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { describeFailure } = await vite.ssrLoadModule('/src/api/errors.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { PlanApprovalCard } = await vite.ssrLoadModule('/src/components/PlanCards.tsx');
const { RecoveryCard } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
setKernelSession('x'.repeat(43));

let sent: string[] = [];
let health: () => Response | Promise<Response>;
const speaks = (protocolVersion?: unknown) => () => Response.json({ ok: true, protocolVersion });
globalThis.fetch = (async (path: string, init: RequestInit = {}) => {
  if (path === '/api/health') { sent.push('health'); return health(); }
  sent.push(`${init.method ?? 'GET'} ${path}`);
  return Response.json({});
}) as typeof fetch;
beforeEach(() => { sent = []; kernelVersion.forget(); });

const yes = () => apiClient.approvePlan('s', { planId: 'p', messageId: 'm', shown: 'd' });

test('the UI, the kernel and the contract name the same version', () => {
  const read = (file: string, number: RegExp) => Number(number.exec(readFileSync(join(root, '../..', file), 'utf8'))?.[1]);
  assert.deepEqual([
    PROTOCOL_VERSION,
    read('crates/kernel/src/server.rs', /pub const PROTOCOL_VERSION: i64 = (\d+);/),
    read('docs/kernel-contract/openapi.yaml', /^info:\r?\n(?: {2}.*\r?\n)*? {2}version: "(\d+)"/m),
  ], [3, 3, 3]);
});

test('a kernel of the same version is asked once, then everything is sent', async () => {
  health = speaks(PROTOCOL_VERSION);
  await yes();
  await yes();
  assert.deepEqual(sent, ['health', 'POST /api/sessions/s/plan/approve', 'POST /api/sessions/s/plan/approve']);
  assert.equal(kernelVersion.isOther(), false);
});

test('nothing the user agrees to is sent to a kernel of another version, or to one that names none', async () => {
  for (const version of [PROTOCOL_VERSION - 1, PROTOCOL_VERSION + 1, String(PROTOCOL_VERSION), undefined]) {
    sent = [];
    kernelVersion.forget();
    health = speaks(version);
    const changes = [
      yes, () => apiClient.sendMessage('s', { content: '确认方案' }), () => apiClient.undoWriteBack('s', 'r', {}),
      () => apiClient.changePlugin('s', {}), () => apiClient.interveneThread('t', { action: 'resume' }), () => apiClient.interveneThread('t', { action: 'retry' }),
    ];
    for (const change of changes) {
      const refused = await change().then(() => undefined, (err: unknown) => err);
      const { headline, hint } = describeFailure('approvePlan', refused);
      assert.deepEqual([headline, hint], ['确认方案失败：本地服务和界面不是同一版，什么都没有做', '请重启应用。'], String(change));
    }
    assert.deepEqual(sent, ['health'], String(version));
  }
});

test('stopping what runs, keeping what was typed and reading work with any kernel', async () => {
  health = speaks(1);
  await yes().catch(() => {});
  sent = [];
  await assert.doesNotReject(async () => {
    await apiClient.stopAll('s');
    await apiClient.interveneThread('t', { action: 'abort' });
    await apiClient.interveneThread('t', { action: 'pause' });
    await apiClient.saveDraft('s', { text: '草稿', revision: 0, attachmentIds: [] });
  });
  await apiClient.getSession('s').catch(() => {});
  assert.deepEqual(sent.map((x) => x.split('?')[0]), ['POST /api/sessions/s/stop-all', 'POST /api/threads/t/intervene', 'POST /api/threads/t/intervene', 'PUT /api/sessions/s/draft', 'GET /api/sessions/s']);
});

test('when the version cannot be read nothing is sent, and the next try asks again', async () => {
  const unread = '没有读到本地服务的版本，什么都没有做';
  for (const [fails, says] of [
    [() => new Response('', { status: 500 }), unread], [() => new Response('<html>', { status: 200 }), unread], [() => Response.json({}), unread],
    [() => new Response('', { status: 401 }), '本机会话已失效'], [() => Promise.reject(new TypeError('fetch failed')), '连不上本地服务'],
  ] as const) {
    sent = [];
    health = fails;
    const refused = await yes().then(() => undefined, (err: unknown) => err);
    assert.equal(describeFailure('approvePlan', refused).headline, '确认方案失败：' + says);
    health = speaks(PROTOCOL_VERSION);
    await assert.doesNotReject(yes());
    assert.deepEqual(sent, ['health', 'health', 'POST /api/sessions/s/plan/approve']);
    kernelVersion.forget();
  }
});

test('a new connection is a new question, also for a yes that waited for the answer of the old one', async () => {
  let answer: (res: Response) => void = () => {};
  health = () => new Promise<Response>((resolve) => { answer = resolve; });
  const waiting = yes().then(() => 'sent', () => 'refused');
  await new Promise((resolve) => setImmediate(resolve));
  kernelVersion.forget();
  health = speaks(1);
  answer(speaks(PROTOCOL_VERSION)());
  assert.equal(await waiting, 'refused');
  assert.deepEqual(sent, ['health', 'health']);
  assert.equal(kernelVersion.isOther(), true);
});

test('the page asks when it is connected, and again after the connection was lost', async () => {
  const sockets: { onopen(): void; onclose(): void }[] = [];
  class Socket { static OPEN = 1; static CONNECTING = 0; readyState = 1; constructor() { sockets.push(this as never); } send() {} close() {} }
  Object.assign(globalThis, {
    WebSocket: Socket,
    window: { location: { protocol: 'http:', host: 'x' }, setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {} },
  });
  try {
    health = speaks(1);
    useOfficeStore.setState({ activeSession: null });
    useOfficeStore.getState().connectWs();
    sockets[0].onopen();
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual([sent, kernelVersion.isOther()], [['health', 'GET /api/worktree-leftovers'], true], 'told before the user does anything');
    sockets[0].onclose();
    health = speaks(PROTOCOL_VERSION);
    await assert.doesNotReject(yes());
    assert.deepEqual([sent.slice(2), kernelVersion.isOther()], [['health', 'POST /api/sessions/s/plan/approve'], false]);
  } finally {
    delete (globalThis as { window?: unknown }).window;
  }
});

test('the plan card and the recovery list say it in words, and their buttons are off', async () => {
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING',
    proposedTasks: [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }] } as unknown as PlanPayload;
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const preview = { runId: 'r', revision: 1, goal: '改说明', workspace: '/w', expectedSha: '', phase: 'REVIEWED', reason: '', actions: ['publish'], tasks: [] } as unknown as RecoveryPreview;
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '' } });
  const off = (html: string, label: string) => {
    const button = html.split('<button').find((b) => b.includes(label))!;
    return /^[^>]*disabled=""/.test(button);
  };
  // The server renderer reads the first state of a store: what the hook answers there is what the cards show.
  for (const [version, says] of [[1, true], [PROTOCOL_VERSION, false]] as const) {
    kernelVersion.forget();
    health = speaks(version);
    await kernelVersion.matches();
    useOfficeStore.getInitialState().wsStatus = 'connected';
    for (const [node, label] of [
      [React.createElement(PlanApprovalCard, { message, plan }), '确认方案，立即派发'], [React.createElement(RecoveryCard, { preview }), '合入候选提交'],
    ] as const) {
      const html = renderToString(node);
      assert.equal(html.includes('本地服务和界面不是同一版，请重启应用'), says, label);
      assert.equal(off(html, label), says, label);
    }
  }
});
