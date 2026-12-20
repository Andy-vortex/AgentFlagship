import assert from 'node:assert/strict';
import test from 'node:test';
import { createStore } from 'zustand/vanilla';
import type { SessionSummary, UpdateSessionRequest } from '@agent-office/shared';
import {
  SESSION_TITLE_MAX,
  checkSessionTitle,
  createSessionRenameSlice,
  renameOutlives,
  type RenameApi,
  type RenameHost,
} from '../src/store/sessionRename.ts';
import { kernelHttpError } from '../src/api/errors.ts';

const invalidSession = () => kernelHttpError(400, { error: '会话标题不合规', code: 'INVALID_SESSION' }, '');

function session(id: string, title: string, extra: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id, title, workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true,
    planStatus: 'IDLE', progress: 0, createdAt: 1, updatedAt: 1, ...extra,
  } as SessionSummary;
}

/** A fake kernel: each PATCH waits until the test settles it, so the order of replies and pushes is explicit. */
function fakeKernel() {
  const calls: Array<{ id: string; payload: UpdateSessionRequest; resolve: (s: SessionSummary) => void; reject: (e: Error) => void }> = [];
  const api: RenameApi = {
    updateSession: (id, payload) => new Promise((resolve, reject) => calls.push({ id, payload, resolve, reject })),
  };
  return { api, calls };
}

function makeStore(api: RenameApi, sessions = [session('a', '旧标题'), session('b', '另一段')]) {
  return createStore<RenameHost>()((set, get, store) => ({
    sessions,
    activeSession: sessions[0],
    errorBanner: null,
    errorDetail: null,
    ...createSessionRenameSlice<RenameHost>(api)(set, get, store),
  }));
}

const flush = () => new Promise((r) => setImmediate(r));
const titleOf = (store: ReturnType<typeof makeStore>, id: string) => store.getState().sessions.find((s) => s.id === id)?.title;

// ── 校验 ──

test('title check: trims and accepts 1 to 100 characters', () => {
  assert.deepEqual(checkSessionTitle('  修登录页  '), { ok: true, title: '修登录页' });
  assert.deepEqual(checkSessionTitle('x'), { ok: true, title: 'x' });
  assert.equal(SESSION_TITLE_MAX, 100);
});

test('title check: exactly 100 characters passes, 101 is refused with the count', () => {
  assert.equal(checkSessionTitle('字'.repeat(100)).ok, true);
  const over = checkSessionTitle('字'.repeat(101));
  assert.equal(over.ok, false);
  assert.match(!over.ok ? over.reason : '', /最多 100 个字，现在是 101 个/);
  // surrounding blanks do not count
  assert.equal(checkSessionTitle('  ' + 'a'.repeat(100) + '\n').ok, true);
});

test('title check: a surrogate pair counts as one character (code points, as the kernel counts)', () => {
  const emoji = '😀';
  assert.equal(emoji.length, 2);
  assert.equal(checkSessionTitle(emoji.repeat(100)).ok, true);
  assert.equal(checkSessionTitle(emoji.repeat(101)).ok, false);
  assert.equal(checkSessionTitle('a'.repeat(99) + emoji).ok, true);
});

test('title check: a combining mark is its own code point', () => {
  const composed = 'e\u0301'; // é written as e + U+0301
  assert.equal(checkSessionTitle(composed.repeat(50)).ok, true); // 100 code points
  assert.equal(checkSessionTitle(composed.repeat(50) + 'x').ok, false); // 101
  assert.equal(checkSessionTitle('\u0301').ok, true); // a lone mark is not blank and not a control character
});

test('title check: empty and blank-only titles are refused', () => {
  for (const blank of ['', ' ', '   ', '\t', '\n', '\u3000', ' \u00a0 ']) {
    const r = checkSessionTitle(blank);
    assert.equal(r.ok, false, JSON.stringify(blank));
    assert.match(!r.ok ? r.reason : '', /不能是空的/);
  }
});

test('title check: control characters inside the title are refused', () => {
  for (const bad of ['a\nb', 'a\tb', 'a\rb', 'a\u0000b', 'a\u001bb', 'a\u007fb', 'a\u0085b', 'a\u009fb']) {
    const r = checkSessionTitle(bad);
    assert.equal(r.ok, false, JSON.stringify(bad));
    assert.match(!r.ok ? r.reason : '', /控制字符/);
  }
  // ordinary punctuation, CJK and emoji are fine
  assert.equal(checkSessionTitle('修复 #12：登录页「记住我」😀').ok, true);
});

// ── 乐观更新与回滚 ──

test('rename: shows the new title at once, then keeps what the kernel saved', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '  新标题 ');
  assert.equal(titleOf(store, 'a'), '新标题');
  assert.equal(store.getState().activeSession?.title, '新标题');
  assert.deepEqual(kernel.calls.map((c) => [c.id, c.payload]), [['a', { title: '新标题' }]]);
  kernel.calls[0].resolve(session('a', '新标题', { updatedAt: 5 }));
  assert.equal(await done, true);
  assert.equal(titleOf(store, 'a'), '新标题');
  assert.equal(store.getState().sessions[0].updatedAt, 5);
  assert.deepEqual(store.getState().renamePending, {});
  assert.equal(store.getState().renameStatus?.kind, 'saved');
  assert.equal(store.getState().renameStatus?.text, '已改名为「新标题」');
  assert.equal(store.getState().errorBanner, null);
});

test('rename: a session that is not the open one can be renamed too', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('b', '后台那段');
  assert.equal(titleOf(store, 'b'), '后台那段');
  assert.equal(store.getState().activeSession?.title, '旧标题');
  kernel.calls[0].resolve(session('b', '后台那段'));
  assert.equal(await done, true);
});

test('rename: a refused request rolls back and says why', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '新标题');
  assert.equal(titleOf(store, 'a'), '新标题');
  kernel.calls[0].reject(invalidSession());
  assert.equal(await done, false);
  assert.equal(titleOf(store, 'a'), '旧标题');
  assert.equal(store.getState().activeSession?.title, '旧标题');
  assert.equal(store.getState().errorBanner, '修改对话标题失败：会话标题不合规');
  assert.equal(store.getState().renameStatus?.kind, 'failed');
  // next step after the reason, as the shared error copy has it
  assert.equal(store.getState().errorDetail?.hint, '标题已恢复为「旧标题」。检查填写的内容后再试。');
  assert.deepEqual(store.getState().renamePending, {});
});

test('rename: an invalid title never reaches the kernel', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  for (const bad of ['', '   ', 'a\nb', 'x'.repeat(101)]) {
    assert.equal(await store.getState().renameSession('a', bad), false);
  }
  assert.equal(kernel.calls.length, 0);
  assert.equal(titleOf(store, 'a'), '旧标题');
  assert.match(store.getState().errorBanner ?? '', /^修改对话标题失败：/);
  assert.match(store.getState().errorDetail?.hint ?? '', /标题没有改/);
});

test('rename: the same title sends nothing', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  assert.equal(await store.getState().renameSession('a', ' 旧标题 '), true);
  assert.equal(kernel.calls.length, 0);
});

// ── 并发：推送、连续改名 ──

test('rename: a push for the same session while saving keeps the new title but takes the other fields', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '新标题');
  // e.g. the supervisor changed elsewhere; the push still carries the old title
  const pushed = store.getState().absorbSessionUpdate(session('a', '旧标题', { supervisorAgentId: 'codex' }));
  assert.equal(pushed.title, '新标题');
  assert.equal(pushed.supervisorAgentId, 'codex');
  kernel.calls[0].resolve(session('a', '新标题'));
  await done;
  // once the reply is in, pushes pass through untouched
  assert.equal(store.getState().absorbSessionUpdate(session('a', '别处改的')).title, '别处改的');
});

test('rename: if another window renamed it meanwhile and ours fails, roll back to their title', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '我的标题');
  store.getState().absorbSessionUpdate(session('a', '另一个窗口的标题'));
  kernel.calls[0].reject(new Error('HTTP 500'));
  await done;
  assert.equal(titleOf(store, 'a'), '另一个窗口的标题');
});

test('rename: two renames in a row, the first reply arriving late does not undo the second', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const first = store.getState().renameSession('a', '第一次');
  const second = store.getState().renameSession('a', '第二次');
  assert.equal(titleOf(store, 'a'), '第二次');
  kernel.calls[0].resolve(session('a', '第一次'));
  await first;
  assert.equal(titleOf(store, 'a'), '第二次');
  kernel.calls[1].resolve(session('a', '第二次'));
  await second;
  assert.equal(titleOf(store, 'a'), '第二次');
  assert.deepEqual(store.getState().renamePending, {});
});

test('rename: second rename fails after the first succeeded — roll back to the first, not the original', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const first = store.getState().renameSession('a', '第一次');
  const second = store.getState().renameSession('a', '第二次');
  kernel.calls[0].resolve(session('a', '第一次'));
  await first;
  kernel.calls[1].reject(invalidSession());
  assert.equal(await second, false);
  assert.equal(titleOf(store, 'a'), '第一次');
});

test('rename: the first fails after a second was started — the second decides, no rollback, no message', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const first = store.getState().renameSession('a', '第一次');
  const second = store.getState().renameSession('a', '第二次');
  kernel.calls[0].reject(new Error('timeout'));
  assert.equal(await first, false);
  assert.equal(titleOf(store, 'a'), '第二次');
  assert.equal(store.getState().errorBanner, null);
  kernel.calls[1].reject(invalidSession());
  await second;
  assert.equal(titleOf(store, 'a'), '旧标题');
  assert.equal(store.getState().errorBanner, '修改对话标题失败：会话标题不合规');
});

test('rename: a session deleted while saving is not brought back', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('b', '新标题');
  store.setState({ sessions: store.getState().sessions.filter((s) => s.id !== 'b') });
  kernel.calls[0].reject(new Error('会话不存在'));
  await done;
  await flush();
  assert.deepEqual(store.getState().sessions.map((s) => s.id), ['a']);
});

test('rename: only one inline editor at a time', () => {
  const store = makeStore(fakeKernel().api);
  store.getState().startRename('a', 'header');
  store.getState().startRename('b', 'rail');
  assert.deepEqual(store.getState().renaming, { sessionId: 'b', surface: 'rail' });
  store.getState().stopRename();
  assert.equal(store.getState().renaming, null);
});

// ── 可撤销删除（P3）：等待删除的对话只在暂存里 ──

type PendingHost = RenameHost & { pendingDeletes: Array<{ session: SessionSummary; index: number }> };

function storeWithPendingDelete(api: RenameApi) {
  const a = session('a', '旧标题');
  const b = session('b', '另一段');
  return createStore<PendingHost>()((set, get, store) => ({
    sessions: [a, b],
    activeSession: a,
    errorBanner: null,
    errorDetail: null,
    pendingDeletes: [],
    ...createSessionRenameSlice<PendingHost>(api)(set, get, store),
  }));
}

/** What deleteUndo.ts does: hide the row now, keep the copy for undo. */
function hide(store: ReturnType<typeof storeWithPendingDelete>, id: string) {
  const s = store.getState();
  const index = s.sessions.findIndex((x) => x.id === id);
  store.setState({ sessions: s.sessions.filter((x) => x.id !== id), pendingDeletes: [...s.pendingDeletes, { session: s.sessions[index], index }] });
}

test('rename + pending delete: a failure while the row waits to be deleted rolls back the kept copy', async () => {
  const kernel = fakeKernel();
  const store = storeWithPendingDelete(kernel.api);
  const done = store.getState().renameSession('b', '新标题');
  hide(store, 'b');
  assert.equal(store.getState().pendingDeletes[0].session.title, '新标题');
  kernel.calls[0].reject(invalidSession());
  await done;
  // undo puts back the kept copy, which must carry the title the kernel has
  assert.equal(store.getState().pendingDeletes[0].session.title, '另一段');
  assert.deepEqual(store.getState().sessions.map((s) => s.id), ['a']);
});

test('rename + pending delete: a success while the row waits keeps the saved title for undo', async () => {
  const kernel = fakeKernel();
  const store = storeWithPendingDelete(kernel.api);
  const done = store.getState().renameSession('b', '新标题');
  hide(store, 'b');
  kernel.calls[0].resolve(session('b', '新标题', { updatedAt: 9 }));
  await done;
  assert.equal(store.getState().pendingDeletes[0].session.title, '新标题');
  assert.equal(store.getState().pendingDeletes[0].session.updatedAt, 9);
});

test('rename + pending delete: a push absorbed while the rename is in flight still shows the new title', () => {
  const kernel = fakeKernel();
  const store = storeWithPendingDelete(kernel.api);
  void store.getState().renameSession('b', '新标题');
  hide(store, 'b');
  // useOfficeStore absorbs first, then stores the result on the pending copy
  assert.equal(store.getState().absorbSessionUpdate(session('b', '另一段', { progress: 50 })).title, '新标题');
});

// ── P1: the list fetched again (start-up, the bootstrap after a reconnect) ──

test('rename + whole list fetched again: the session being saved keeps its new title, the others take the kernel\'s', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '新标题');
  // The bootstrap after a reconnect brings every session, still with the old title for 'a'.
  const list = store.getState().absorbSessionList([session('a', '旧标题', { progress: 40 }), session('b', '别处改过')]);
  assert.equal(list[0].title, '新标题');
  assert.equal(list[0].progress, 40);
  assert.equal(list[1].title, '别处改过');
  kernel.calls[0].resolve(session('a', '新标题'));
  assert.equal(await done, true);
  assert.equal(titleOf(store, 'a'), '新标题');
});

test('rename + whole list fetched again, then the rename fails: back to the title the list carried', async () => {
  const kernel = fakeKernel();
  const store = makeStore(kernel.api);
  const done = store.getState().renameSession('a', '新标题');
  store.getState().absorbSessionList([session('a', '别的窗口改的'), session('b', '另一段')]);
  kernel.calls[0].reject(invalidSession());
  assert.equal(await done, false);
  assert.equal(titleOf(store, 'a'), '别的窗口改的');
});

test('rename + whole list fetched again: with nothing in flight the list is passed through as it is', () => {
  const store = makeStore(fakeKernel().api);
  const list = [session('a', '旧标题'), session('b', '另一段')];
  assert.equal(store.getState().absorbSessionList(list), list);
  assert.deepEqual(store.getState().renamePending, {});
});

// ── P1: an editor that went away without blur ──

test('rename record: dropped when its surface closes or its session leaves the list, kept otherwise', () => {
  const drawer = { sessionId: 'a', surface: 'drawer' as const };
  assert.equal(renameOutlives(drawer, 'drawer', true, ['a', 'b']), false);
  assert.equal(renameOutlives(drawer, 'drawer', false, ['a', 'b']), true); // the drawer closed
  assert.equal(renameOutlives(drawer, 'drawer', true, ['b']), true); // deleted, or waiting to be deleted
  // Another surface's record is not this surface's to drop.
  assert.equal(renameOutlives({ sessionId: 'a', surface: 'header' }, 'drawer', false, []), false);
  assert.equal(renameOutlives(null, 'drawer', false, []), false);
});
