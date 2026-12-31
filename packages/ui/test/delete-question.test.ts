// WP2: the dialog before a conversation goes whose members left something, and what the toast says about 「撤销」. The real
// components and store, mounted by React on the small page of fixtures/miniPage.ts; every request is answered here.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { SessionHasWork, SessionSummary } from '@agent-office/shared';
import { PageEvent, User, openMiniPage, type PageElement } from './fixtures/miniPage.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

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
const { DeleteConversationDialog, READ_FIRST_MS } = await vite.ssrLoadModule('/src/components/DeleteConversationDialog.tsx');
const { UndoDeleteToast } = await vite.ssrLoadModule('/src/components/UndoDeleteToast.tsx');
const clock = installFakeClock();
const settle = () => clock.flush();

const h = React.createElement;
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
app.render(h('div', null, h('button', { id: 'opener' }, '别处'), h(UndoDeleteToast), h(DeleteConversationDialog)));
await settle();
after(async () => { app.unmount(); await settle(); clock.restore(); await vite.close(); });

const user = new User(settle);
const session = (id: string, title: string) => ({ id, title, workspacePath: '/work', createdAt: 1, updatedAt: 1 }) as unknown as SessionSummary;
const left = (more: Partial<SessionHasWork> = {}): SessionHasWork => ({
  error: '没有删', code: 'SESSION_HAS_WORK', seen: 's1', changed: false,
  members: [
    { thread: 'thr_1', name: '小林', title: '写登录页', path: '/w/thr_1', goes: ['有改过但没提交，或者没有记录过的文件：a.txt 等 3 个'], unclear: [], stays: ['分支 agentoffice/thr_1 留着（仓库：/work）'], whole: true },
    { thread: 'thr_2', name: '阿远', title: '', path: '/w/thr_2', goes: [], unclear: ['git 答不出里面有没有别处没有的成果（status）'], stays: ['有提交还没有合入：0a1b2c3d4e5f（在项目仓库的分支上，分支会留着）', '分支 agentoffice/thr_2 留着（仓库：/work）'], whole: true },
  ],
  ...more,
});
const part = (id: string) => document.querySelector(`[data-testid="${id}"]`);
const must = (id: string): PageElement => { const el = part(id); assert.ok(el, id); return el; };
const focused = () => document.activeElement.getAttribute('data-testid') ?? document.activeElement.getAttribute('id');
/** Agreed to by the user: [conversation, digest]. */
const agreed = () => store.getState().pendingDeletes.map((p: any) => [p.session.id, p.discard]);
const waiting = () => store.getState().deleteQuestions.length;
const pause = (ms: number) => clock.advance(ms);
/** Until its buttons take a press. */
const read = () => pause(READ_FIRST_MS + 50);
async function ask(...questions: { id: string; title: string; left: SessionHasWork }[]) {
  document.querySelector('[id="opener"]')!.focus();
  store.setState({ deleteQuestions: questions });
  await settle();
  await read();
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

/** Two conversations wait for an answer, and their dialogs have the same shape. */
const two = () => [{ id: 'a', title: '甲', left: left({ seen: 's1' }) }, { id: 'b', title: '乙', left: left({ seen: 's2' }) }];

for (const gap of [0, 60, 200, 450, 600]) {
  test(`the second click of a double click, ${gap} ms later, does not agree to the next question`, async () => {
    await ask(...two());
    await user.mouse(must('delete-confirm'));
    await pause(gap);
    assert.deepEqual([waiting(), agreed(), focused()], [1, [['a', 's1']], 'delete-keep']);
    await user.mouse(must('delete-confirm'));
    if (!gap) for (const id of ['delete-confirm', 'delete-keep']) await user.mouse(must(id));
    assert.deepEqual([waiting(), agreed(), focused()], [1, [['a', 's1']], 'delete-keep']);
    // Read, and then answered.
    await read();
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [0, [['a', 's1'], ['b', 's2']]]);
  });
}

test('a new list for the same conversation is read first too, by the keyboard as well', async () => {
  await ask({ id: 'b', title: '乙', left: left() });
  store.setState({ deleteQuestions: [{ id: 'b', title: '乙', left: left({ seen: 's2', changed: true }) }] });
  await settle();
  must('delete-confirm').focus();
  for (const key of ['Enter', ' ']) await user.tap(key);
  // Pressed too early and let go in time is too early.
  await user.down(' ');
  await read();
  await user.keep(' ', true);
  await user.up(' ');
  assert.deepEqual([waiting(), agreed(), must('delete-confirm').getAttribute('aria-disabled')], [1, [], 'false']);
  await user.tap('Enter');
  assert.deepEqual(agreed(), [['b', 's2']]);
});

test('in a window that nobody sees the time to read does not pass', async () => {
  const look = async (state: string) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: state });
    document.dispatchEvent(new PageEvent('visibilitychange'));
    await settle();
  };
  await look('hidden');
  try {
    await ask({ id: 'b', title: '乙', left: left() });
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [1, []], 'not shown yet');
    await look('visible');
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [1, []], 'only just shown');
    // Out of sight again, the time does not go on, and what was shown before does not count.
    await pause(READ_FIRST_MS / 2);
    await look('hidden');
    await read();
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [1, []], 'hidden again');
    await look('visible');
    await pause(READ_FIRST_MS / 2);
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [1, []], 'shown again for half the time');
    await read();
    await user.mouse(must('delete-confirm'));
    assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]]);
  } finally { await look('visible'); }
});

/** What a browser sends for a finger: it makes up the events of a mouse only when the finger goes up. */
const finger = {
  async down(at: PageElement, pointerId = 7) {
    at.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'touch', pointerId }));
    await settle();
  },
  async up(at: PageElement, from = at, pointerId = 7) {
    from.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'touch', pointerId }));
    if (at.dispatchEvent(new PageEvent('mousedown', { detail: 1, button: 0 }))) at.focus();
    at.dispatchEvent(new PageEvent('mouseup', { detail: 1, button: 0 }));
    await user.mouseUp(at);
  },
};
/** The question comes up now, and its buttons take nothing yet. */
async function show() {
  store.setState({ deleteQuestions: [] });
  await settle();
  document.querySelector('[id="opener"]')!.focus();
  store.setState({ deleteQuestions: [{ id: 'b', title: '乙', left: left() }] });
  await settle();
}

test('neither the mouse nor a key agrees 1 ms before the read-first threshold, and both agree once it is reached', async () => {
  assert.equal(READ_FIRST_MS, 1000);
  // Mouse: 1 ms before READ_FIRST_MS is ignored; at READ_FIRST_MS it agrees.
  await show();
  await pause(READ_FIRST_MS - 1);
  await user.mouse(must('delete-confirm'));
  assert.deepEqual([waiting(), agreed()], [1, []], 'mouse 1 ms before threshold');
  await pause(1);
  await user.mouse(must('delete-confirm'));
  assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]], 'mouse at threshold');

  // Keyboard: 1 ms before READ_FIRST_MS is ignored; at READ_FIRST_MS it agrees.
  store.getState().undoDelete('b');
  await settle();
  await show();
  await pause(READ_FIRST_MS - 1);
  must('delete-confirm').focus();
  await user.tap('Enter');
  assert.deepEqual([waiting(), agreed()], [1, []], 'keyboard 1 ms before threshold');
  await pause(1);
  await user.tap('Enter');
  assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]], 'keyboard at threshold');
});

test('a finger that came down too early is too early, whenever it goes up', async () => {
  await show();
  for (const id of ['delete-confirm', 'delete-keep']) {
    await finger.down(must(id));
    if (id === 'delete-confirm') await read();
    await finger.up(must(id));
    assert.deepEqual([waiting(), agreed()], [1, []], id);
    if (id === 'delete-confirm') await show();
  }
  await read();
  await finger.down(must('delete-confirm'));
  await finger.up(must('delete-confirm'));
  assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]], 'a touch of its own is a yes');
});

test('a finger or a button that was down before the question came up does not answer it', async () => {
  const opener = document.querySelector('[id="opener"]')!;
  await finger.down(opener);
  await show();
  await read();
  await finger.up(must('delete-confirm'), opener);
  assert.deepEqual([waiting(), agreed()], [1, []]);
});

test('a press beside the buttons takes nothing from a click that has no press, as a screen reader makes it', async () => {
  await show();
  await finger.down(must('delete-members'));
  await finger.up(must('delete-members'));
  await read();
  await user.mouseUp(must('delete-confirm'));
  assert.deepEqual([waiting(), agreed()], [0, [['b', 's1']]]);
});

test('a second press does not make up for the first that came too early', async () => {
  await show();
  const confirm = must('delete-confirm');
  await finger.down(confirm, 1);
  await read();
  await finger.down(confirm, 2);
  await finger.up(confirm, confirm, 1);
  assert.deepEqual([waiting(), agreed()], [1, []], 'two fingers');
  document.querySelector('[id="opener"]')!.dispatchEvent(new PageEvent('pointercancel', { pointerType: 'touch', pointerId: 2 }));
  await show();
  must('delete-confirm').focus();
  await user.down(' ');
  await read();
  await finger.down(must('delete-confirm'), 3);
  await user.up(' ');
  assert.deepEqual([waiting(), agreed()], [1, []], 'the space bar and a finger');
});

test('a folder that was not seen as a whole is not said to be empty, nor to go', async () => {
  const [first, second] = left().members;
  const blind = { ...second, goes: ['有改过但没提交，或者没有记录过的文件：b.txt'], unclear: [], stays: ['成员的文件夹 /w/thr_2：里面没能看全（x），会留着不删'], whole: false };
  await ask({ id: 'b', title: '乙', left: left({ members: [blind] }) });
  let said = must('delete-conversation-dialog').textContent;
  for (const words of ['「乙」没能看全，里面可能有没保存的成果', '文件夹里可能有别处没有的东西', '阿远（没能看全）', '已经看到这些别处没有，可能还有别的：', 'b.txt', '会留着不删']) assert.ok(said.includes(words), words);
  assert.ok(!said.includes('会一起删，里面没有别处没有的东西') && !said.includes('找不回来'), said);
  assert.equal(focused(), 'delete-keep');
  // With one that goes.
  await ask({ id: 'b', title: '乙', left: left({ seen: 's3', members: [first, blind] }) });
  said = must('delete-conversation-dialog').textContent;
  assert.ok(said.includes('看全了的工作文件夹会一起删') && part('delete-unseen') !== null && said.includes('不要这些成果'), said);
});

test('while the kernel deletes, the toast says so and offers no way back', async () => {
  store.setState({ pendingDeletes: [{ session: session('b', '乙'), index: 0, deadline: 0, wasActive: false, committing: true, following: true }] });
  await settle();
  assert.match(must('undo-delete-toast').textContent, /正在删除「乙」.*本地服务还在删，没有做完，现在拦不住了/);
  assert.equal(part('undo-delete') === null, true);
  // It did not answer when it was asked again: that it still deletes is not known then.
  store.setState({ pendingDeletes: store.getState().pendingDeletes.map((p: any) => ({ ...p, silent: true })) });
  await settle();
  assert.match(must('undo-delete-following').textContent, /现在问不到它，不知道删完没有/);
  assert.doesNotMatch(must('undo-delete-following').textContent, /还在删，没有做完/);
  store.setState({ pendingDeletes: [] });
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
  assert.match(must('undo-delete-toast').textContent, /将删除「乙」/);
  assert.match(must('undo-delete-truth').textContent, /5 秒后才真的删，现在撤销什么都不会少；删掉以后不能撤销/);
  store.setState({ pendingDeletes: store.getState().pendingDeletes.map((p: any) => ({ ...p, committing: true })) });
  await settle();
  assert.equal(part('undo-delete-truth') === null && part('undo-delete') === null, true, 'too late: no promise any more');
  store.setState({ pendingDeletes: [], deletedLeft: [{ id: 'b', title: '乙', stays: ['分支 agentoffice/thr_1、agentoffice/thr_2 留着（仓库：/work）'] }] });
  await settle();
  assert.match(must('deleted-left').textContent, /「乙」已经删掉。成员留下的：.*agentoffice\/thr_2 留着/);
  await user.mouse(must('deleted-left-ok'));
  assert.equal(part('deleted-left') === null, true);
});
