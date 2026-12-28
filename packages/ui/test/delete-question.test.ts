// WP2: the dialog before a conversation goes whose members left something, and what the toast says about 「撤销」. The real
// components and store, mounted by React on the small page of fixtures/miniPage.ts; every request is answered here.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { SessionHasWork, SessionSummary } from '@agent-office/shared';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
// Before there is a page: loading it puts the theme on one, which the small page has no place for.
const { useOfficeStore: store } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
Object.assign(globalThis, { CSS: { escape: (s: string) => s } });
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { DeleteConversationDialog } = await vite.ssrLoadModule('/src/components/DeleteConversationDialog.tsx');
const { UndoDeleteToast } = await vite.ssrLoadModule('/src/components/UndoDeleteToast.tsx');

const h = React.createElement;
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
app.render(h('div', null, h('button', { id: 'opener' }, '别处'), h(UndoDeleteToast), h(DeleteConversationDialog)));
await settle();
after(async () => { app.unmount(); await settle(); await vite.close(); });

const user = new User();
const session = (id: string, title: string) => ({ id, title, workspacePath: '/work', createdAt: 1, updatedAt: 1 }) as unknown as SessionSummary;
const left = (more: Partial<SessionHasWork> = {}): SessionHasWork => ({
  error: '没有删', code: 'SESSION_HAS_WORK', seen: 's1', changed: false,
  members: [
    { thread: 'thr_1', name: '小林', title: '写登录页', path: '/w/thr_1', goes: ['有改过但没提交，或者没有记录过的文件：a.txt 等 3 个'], unclear: [], stays: ['分支 agentoffice/thr_1 留着（仓库：/work）'] },
    { thread: 'thr_2', name: '阿远', title: '', path: '/w/thr_2', goes: [], unclear: ['git 答不出里面有没有别处没有的成果（status）'], stays: ['有提交还没有合入：0a1b2c3d4e5f（在项目仓库的分支上，分支会留着）', '分支 agentoffice/thr_2 留着（仓库：/work）'] },
  ],
  ...more,
});
const part = (id: string) => document.querySelector(`[data-testid="${id}"]`);
const must = (id: string): PageElement => { const el = part(id); assert.ok(el, id); return el; };
const focused = () => document.activeElement.getAttribute('data-testid') ?? document.activeElement.getAttribute('id');
/** Agreed to by the user: [conversation, digest]. */
const agreed = () => store.getState().pendingDeletes.map((p: any) => [p.session.id, p.discard]);
const waiting = () => store.getState().deleteQuestions.length;
async function ask(...questions: { id: string; title: string; left: SessionHasWork }[]) {
  document.querySelector('[id="opener"]')!.focus();
  store.setState({ deleteQuestions: questions });
  await settle();
}

beforeEach(async () => {
  for (const key of ['Enter', ' ', 'Escape']) await user.up(key);
  for (const p of store.getState().pendingDeletes) store.getState().undoDelete(p.session.id);
  store.setState({ sessions: [session('a', '甲'), session('b', '乙')], activeSession: null, deleteQuestions: [], deletedLeft: [], interruptedDeletes: [] });
  await settle();
});

test('it names each member, what is lost and what stays, in words, with an icon and no colour of its own', async () => {
  await ask({ id: 'b', title: '乙', left: left() });
  const said = must('delete-conversation-dialog').textContent;
  for (const words of ['「乙」里有没保存的成果，还要删吗？', '小林：写登录页', '/w/thr_1', '删掉就找不回来：', 'a.txt 等 3 个', '阿远',
    '看不清还有没有别的，也会一起删：', 'git 答不出里面有没有', '删掉对话也会留下：', '有提交还没有合入', '分支 agentoffice/thr_1 留着', '分支 agentoffice/thr_2 留着']) assert.ok(said.includes(words), words);
  assert.equal(part('delete-changed') === null, true);
  const classes = must('delete-members').querySelectorAll('[class]').map((el) => el.getAttribute('class')).join(' ');
  assert.doesNotMatch(classes, /red|green|amber|emerald/);
});

test('only what stays: nothing is called lost', async () => {
  const [, second] = left().members;
  await ask({ id: 'b', title: '乙', left: left({ members: [{ ...second, unclear: [] }] }) });
  const said = must('delete-conversation-dialog').textContent;
  assert.ok(said.includes('「乙」的成员留下了东西') && said.includes('删除对话，留下这些'));
  assert.ok(!said.includes('找不回来') && !said.includes('看不清'), said);
});

test('what could not be told is not taken for nothing', async () => {
  const [, second] = left().members;
  await ask({ id: 'b', title: '乙', left: left({ members: [second] }) });
  const said = must('delete-conversation-dialog').textContent;
  assert.ok(said.includes('「乙」里有没保存的成果') && said.includes('不要这些成果，删除对话'), said);
});

for (const key of ['Enter', ' ']) {
  const name = key === ' ' ? 'Space' : key;

  test(`the focus is on 先不删, and ${name} keeps the conversation`, async () => {
    await ask({ id: 'b', title: '乙', left: left() });
    assert.equal(focused(), 'delete-keep');
    assert.deepEqual([must('delete-confirm').type, must('delete-confirm').closest('form') === null], ['button', true], 'no Enter elsewhere sends it');
    await user.tap(key);
    assert.deepEqual([waiting(), agreed()], [0, []]);
    assert.equal(part('delete-conversation-dialog') === null, true);
  });

  test(`${name} held from before, or repeating on the button, deletes nothing`, async () => {
    // Held while the dialog comes up, and taken along to the other button.
    document.querySelector('[id="opener"]')!.focus();
    await user.down(key);
    await ask({ id: 'b', title: '乙', left: left() });
    must('delete-confirm').focus();
    for (const says of [true, false]) await user.keep(key, says);
    await user.up(key);
    assert.deepEqual([waiting(), agreed()], [1, []]);
    // A press of its own is one yes: held on, it does not agree to the next question too.
    store.setState({ deleteQuestions: [...store.getState().deleteQuestions, { id: 'a', title: '甲', left: left({ seen: 's9' }) }] });
    await settle();
    must('delete-confirm').focus();
    await user.down(key);
    await user.keep(key, true);
    await user.up(key);
    assert.deepEqual(agreed(), [['b', 's1']]);
    assert.ok(store.getState().deleteQuestions.some((q: any) => q.id === 'a'), 'the other one still waits for an answer');
  });
}

test('Enter deletes only on the button itself: nowhere else in the dialog does it reach 删除', async () => {
  await ask({ id: 'b', title: '乙', left: left() });
  const confirm = must('delete-confirm');
  assert.equal(confirm.getAttribute('data-autofocus') === null, true);
  assert.equal(must('delete-conversation-dialog').querySelectorAll('form').length, 0);
  assert.deepEqual(must('delete-conversation-dialog').querySelectorAll('button').filter((b) => b.type === 'submit').length, 0);
  must('delete-conversation-dialog').focus();
  assert.equal(focused(), 'delete-conversation-dialog');
  await user.tap('Enter');
  await user.keep('Enter', true);
  await user.up('Enter');
  assert.deepEqual([waiting(), agreed()], [1, []]);
});

test('Escape and a click beside it keep the conversation', async () => {
  await ask({ id: 'b', title: '乙', left: left() });
  await user.tap('Escape');
  assert.deepEqual([waiting(), agreed()], [0, []]);
  await ask({ id: 'b', title: '乙', left: left() });
  await user.mouse(must('delete-conversation-dialog-backdrop'));
  assert.deepEqual([waiting(), agreed()], [0, []]);
});

test('the yes goes with what was shown; a list that changed is said to have, with the focus on 先不删 again', async () => {
  await ask({ id: 'b', title: '乙', left: left() });
  await user.mouse(must('delete-confirm'));
  assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]]);
  assert.match(must('undo-delete-truth').textContent, /连同成员没保存的成果一起删，现在撤销什么都不会少；删掉以后找不回来/);
  store.getState().undoDelete('b');
  await ask({ id: 'b', title: '乙', left: left({ seen: 's2', changed: true }) });
  assert.match(must('delete-changed').textContent, /内容又变了，所以没有删/);
  assert.equal(focused(), 'delete-keep');
});

test('the toast says what 撤销 can do while it can, and where the work is afterwards', async () => {
  await store.getState().deleteSession('b');
  await settle();
  assert.match(must('undo-delete-toast').textContent, /已删除「乙」/);
  assert.match(must('undo-delete-truth').textContent, /5 秒后才真的删，现在撤销什么都不会少；删掉以后不能撤销/);
  store.setState({ pendingDeletes: store.getState().pendingDeletes.map((p: any) => ({ ...p, committing: true })) });
  await settle();
  assert.equal(part('undo-delete-truth') === null && part('undo-delete') === null, true, 'too late: no promise any more');
  store.setState({ pendingDeletes: [], deletedLeft: [{ id: 'b', title: '乙', stays: ['分支 agentoffice/thr_1、agentoffice/thr_2 留着（仓库：/work）'] }] });
  await settle();
  assert.match(must('deleted-left').textContent, /「乙」已经删掉，成员的这些还留着：.*agentoffice\/thr_2 留着/);
  await user.mouse(must('deleted-left-ok'));
  assert.equal(part('deleted-left') === null, true);
});
