// An undo of a write-back that stopped in the middle and cannot be done again (`crates/kernel/src/local/lost.rs`): the
// receipt has the way on, which the user takes only on purpose; and what 结束 says of a result that is not confirmed.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { WriteBack } from '@agent-office/shared';
import { User, installGuardClock, openMiniPage, settle } from './fixtures/miniPage.ts';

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
const guard = installGuardClock(document);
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
const labelOf = (b: { querySelector(s: string): { textContent: string } | null; textContent: string }) =>
  (b.querySelector('[data-guard-ready]')?.textContent ?? b.textContent).trim();
const labels = () => document.body.querySelectorAll('button').map(labelOf);

test('an undo that cannot be done can be tried again, or left after a second click; any other one has no such way', async () => {
  const sent: object[] = [];
  let refusal: Error | null = null;
  apiClient.undoWriteBack = async (_s: string, _r: string, payload: object) => { sent.push(payload); if (refusal) throw refusal; return { ok: true }; };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 'other' } });
  const user = new User();
  const item = (undo: WriteBack['undo']) =>
    ({ sessionId: 's', runId: 'r', revision: 7, writeBack: { id: 'wb-1', state: 'written', message: '已写回你的文件夹', undoAvailable: true, undo } });
  const press = async (label: string) => {
    const btn = document.body.querySelectorAll('button').find((b) => labelOf(b) === label)!;
    if (btn.hasAttribute('data-agrees-to')) {
      await guard.key(btn, 'Enter');
    } else {
      btn.focus();
      await user.tap('Enter');
      await settle();
    }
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

// The buttons of the question and those that open it take each other's place: without a word of it the focus falls to
// the page. Here only the first button gets it by hand; from there on the keys go where the component leaves the focus.
test('the focus stays in the result, on a button that changes nothing', async () => {
  const sent: object[] = [];
  let answer: () => Promise<object> = async () => ({ ok: true });
  apiClient.undoWriteBack = async (_s: string, _r: string, payload: object) => { sent.push(payload); return answer(); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 'other' } });
  const user = new User();
  const at = () => document.activeElement === document.body ? '(page)' : document.activeElement.getAttribute('aria-label') ?? labelOf(document.activeElement);
  const enter = async () => {
    if (document.activeElement.hasAttribute('data-agrees-to')) {
      await guard.key(document.activeElement, 'Enter');
    } else {
      await user.tap('Enter');
      await settle();
    }
  };
  const button = (label: string) => document.body.querySelectorAll('button').find((b) => labelOf(b) === label)!;
  const item = { sessionId: 's', runId: 'r', revision: 7, writeBack: { id: 'wb-1', state: 'written', message: '已写回', undoAvailable: true,
    undo: { id: 'un-2', state: 'writing', message: '不在原处', mayLeave: true } } };
  await mounted(React.createElement(WriteBackResult, { item }), async () => {
    assert.equal(at(), '(page)', 'it takes the focus without being asked');
    for (const [opens, does] of [['再撤销一次', '确认撤销'], ['就按现在的样子继续', '我看过了，就这样继续']]) {
      button(opens).focus();
      await enter();
      assert.equal(at(), '取消', opens);
      await enter();
      assert.deepEqual([at(), sent], [opens, []], 'after 取消');
      // Done, and refused: the question is over, and the button that asked it is there again.
      for (const outcome of [async () => ({ ok: true }), async () => { throw new Error('状态已变化'); }]) {
        answer = outcome;
        await enter();
        button(does).focus();
        await enter();
        assert.equal(at(), opens, does);
      }
      assert.equal(sent.splice(0).length, 2);
    }
    // The user goes somewhere else before the answer is there.
    let come = () => {};
    answer = () => new Promise((done) => { come = () => done({ ok: true }); });
    const elsewhere = document.createElement('button');
    elsewhere.textContent = '别处';
    document.body.appendChild(elsewhere);
    await enter();
    button('我看过了，就这样继续').focus();
    await enter();
    elsewhere.focus();
    come();
    await settle();
    assert.deepEqual([labels().includes('取消'), at()], [false, '别处']);
    document.body.removeChild(elsewhere);
  });
  // Undone, there is nothing left to click: the result itself has it, for what it says now.
  let show = (_: object) => {};
  const Shown = () => { const [now, set] = React.useState<object>(item); show = set; return React.createElement(WriteBackResult, { item: now }); };
  await mounted(React.createElement(Shown), async () => {
    answer = async () => { show({ ...item, writeBack: { ...item.writeBack, undoAvailable: false, undo: { id: 'un-3', state: 'undone', message: '已撤销' } } }); return { ok: true }; };
    button('再撤销一次').focus();
    await enter();
    button('确认撤销').focus();
    await enter();
    assert.deepEqual([labels(), at()], [[], '写回结果']);
  });
});

// What was asked about is not what is there any more: no yes to that, and always one button that only closes.
test('a question that is overtaken by what happens can only be closed', async () => {
  const sent: object[] = [];
  let come = () => {};
  apiClient.undoWriteBack = (_s: string, _r: string, payload: object) => { sent.push(payload); return new Promise((done) => { come = () => done({ ok: true }); }); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 'other' } });
  const user = new User();
  const at = () => document.activeElement.getAttribute('aria-label') ?? labelOf(document.activeElement);
  const enter = async () => {
    if (document.activeElement.hasAttribute('data-agrees-to')) {
      await guard.key(document.activeElement, 'Enter');
    } else {
      await user.tap('Enter');
      await settle();
    }
  };
  const button = (label: string) => document.body.querySelectorAll('button').find((b) => labelOf(b) === label)!;
  const writeBack = { id: 'wb-1', state: 'written', message: '已写回', undoAvailable: true };
  const lost = { id: 'un-2', state: 'writing', message: '不在原处：甲.txt', mayLeave: true };
  const item = (writeBack?: object) => ({ sessionId: 's', runId: 'r', revision: 7, writeBack });
  const open = item({ ...writeBack, undo: lost });
  const overtaken = [
    item({ ...writeBack, undo: { ...lost, mayLeave: undefined } }),
    item({ ...writeBack, undo: { ...lost, message: '不在原处：甲.txt、乙.txt' } }),
    item({ ...writeBack, undo: { ...lost, id: 'un-3' } }),
    item({ ...writeBack, undoAvailable: false, undo: { id: 'un-2', state: 'undone', message: '已撤销' } }),
    item(undefined),
  ];
  const off = (b: { getAttribute(name: string): string | null }) => b.getAttribute('disabled') !== null;
  let show = (_: object) => {};
  const Shown = () => { const [now, set] = React.useState<object>(open); show = set; return React.createElement(WriteBackResult, { item: now }); };
  for (const [opens, does] of [['再撤销一次', '确认撤销'], ['就按现在的样子继续', '我看过了，就这样继续']]) {
    for (const then of overtaken) {
      await mounted(React.createElement(Shown), async () => {
        button(opens).focus();
        await enter();
        const yes = button(does);
        yes.focus();
        show(then);
        await settle();
        assert.deepEqual([labels(), at()], [['好的'], '好的'], JSON.stringify(then));
        assert.match(document.body.textContent, /情况变了，请重新看/);
        await enter();
        assert.equal(labels().includes('好的') || labels().includes(does), false);
        // Without a result there is nothing left to have it.
        if (then.writeBack) assert.notEqual(document.activeElement, document.body, 'the focus is on the page');
      });
    }
    // While the answer is awaited nothing can be asked twice, and the question can be closed all the same.
    await mounted(React.createElement(Shown), async () => {
      button(opens).focus();
      await enter();
      button(does).focus();
      await enter();
      assert.equal(at(), '关闭');
      assert.equal(off(button('关闭')), false);
      await enter();
      assert.deepEqual([at(), labels()], ['写回结果', ['再撤销一次', '就按现在的样子继续']]);
      assert.deepEqual(document.body.querySelectorAll('button').map(off), [true, true]);
      come();
      await settle();
      assert.deepEqual(document.body.querySelectorAll('button').map(off), [false, false]);
    });
    assert.equal(sent.splice(0).length, 1);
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
