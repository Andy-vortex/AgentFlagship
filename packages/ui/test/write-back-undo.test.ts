// An undo of a write-back that stopped in the middle and cannot be done again (`crates/kernel/src/local/lost.rs`): the
// receipt has the way on, which the user takes only on purpose; and what 结束 says of a result that is not confirmed.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { WriteBack } from '@agent-office/shared';
import { User, openMiniPage, settle } from './fixtures/miniPage.ts';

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
const { createRoot } = await import('react-dom/client');
const { WriteBackResult } = await vite.ssrLoadModule('/src/components/DeliveryBoard.tsx');
const { RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');

async function mounted(node: React.ReactNode, run: () => Promise<void>) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  app.render(node);
  await settle();
  try { await run(); } finally { app.unmount(); await settle(); document.body.removeChild(container); }
}
const labels = () => document.body.querySelectorAll('button').map((b) => b.textContent);

test('an undo that cannot be done can be tried again, or left after a second click; any other one has no such way', async () => {
  const sent: object[] = [];
  let refusal: Error | null = null;
  apiClient.undoWriteBack = async (_s: string, _r: string, payload: object) => { sent.push(payload); if (refusal) throw refusal; return { ok: true }; };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 'other' } });
  const user = new User();
  const item = (undo: WriteBack['undo']) =>
    ({ sessionId: 's', runId: 'r', revision: 7, writeBack: { id: 'wb-1', state: 'written', message: '已写回你的文件夹', undoAvailable: true, undo } });
  const press = async (label: string) => {
    document.body.querySelectorAll('button').find((b) => b.textContent === label)!.focus();
    await user.tap('Enter');
    await settle();
  };
  const lost = { id: 'un-2', state: 'writing', message: '这些文件现在不在原处：甲.txt。', mayLeave: true } as const;
  await mounted(React.createElement(WriteBackResult, { item: item(lost) }), async () => {
    assert.match(document.body.textContent, /现在不在原处：甲\.txt/);
    assert.deepEqual(labels(), ['再撤销一次', '就按现在的样子继续']);
    await press('就按现在的样子继续');
    assert.match(document.body.textContent, /程序不改这些文件，新的任务就从现在的样子开始/);
    assert.deepEqual([labels(), sent], [['取消', '我看过了，就这样继续'], []]);
    await press('取消');
    assert.deepEqual([labels(), sent], [['再撤销一次', '就按现在的样子继续'], []]);
    refusal = new Error('状态已变化，请刷新');
    await press('就按现在的样子继续');
    await press('我看过了，就这样继续');
    assert.match(document.querySelector('[role="alert"]')!.textContent, /状态已变化/);
    refusal = null;
    await press('再撤销一次');
    assert.deepEqual(labels(), ['取消', '确认撤销']);
    await press('确认撤销');
    assert.deepEqual(sent, [{ revision: 7, writeBackId: 'wb-1', leaveUndo: 'un-2' }, { revision: 7, writeBackId: 'wb-1' }]);
  });
  for (const [undo, buttons] of [
    [null, ['撤销这次写回']],
    [{ id: 'un-2', state: 'writing', message: '停在了半路' }, ['撤销这次写回']],
    [{ id: 'un-2', state: 'writing', message: '你已经确认', left: true }, ['再撤销一次']],
  ] as const) {
    await mounted(React.createElement(WriteBackResult, { item: item(undo) }), async () => assert.deepEqual(labels(), buttons));
  }
});

test('结束 promises to put half-written files back only where there may be some', async () => {
  const preview = (writeBack?: object) => ({ sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'REVIEWED', revision: 1, expectedSha: '', reason: '',
    actions: ['end'], tasks: [], targetKind: 'localFolder', writeBack });
  for (const [writeBack, says] of [
    [{ state: 'unfinished' }, true], [{ state: 'unfinished', unconfirmed: true }, false], [{ state: 'conflict' }, false], [undefined, false],
  ] as const) {
    await mounted(React.createElement(RecoveryConfirmation, { preview: preview(writeBack), action: 'end', onCancel() {}, disabled: false }), async () => {
      assert.match(document.body.textContent, /保留现有提交和工作树/);
      assert.equal(document.body.textContent.includes('写到一半的文件，会先把内容恢复成写回之前的'), says, JSON.stringify(writeBack));
    });
  }
});
