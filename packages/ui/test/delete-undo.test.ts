// State-layer tests for 「删除对话 · 撤销」 (store/deleteUndo.ts) and for how failed actions reach the error bar.
// The real store and API client are compiled by Vite in this process; every request is answered here, no port is opened.
import assert from 'node:assert/strict';
import { after, afterEach, beforeEach, mock, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';

const root = fileURLToPath(new URL('../', import.meta.url));

// A page's localStorage, so a 「closed window」 can be simulated.
class MemoryStorage {
  data = new Map<string, string>();
  getItem(k: string) { return this.data.has(k) ? this.data.get(k)! : null; }
  setItem(k: string, v: string) { this.data.set(k, String(v)); }
  removeItem(k: string) { this.data.delete(k); }
  clear() { this.data.clear(); }
  key(i: number) { return [...this.data.keys()][i] ?? null; }
  get length() { return this.data.size; }
}
const storage = new MemoryStorage();
Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true, writable: true });

const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { useOfficeStore: store } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { setKernelSession } = await vite.ssrLoadModule('/src/api/session.ts');
const undo = await vite.ssrLoadModule('/src/store/deleteUndo.ts');
const { UNDO_DELETE_MS, DELETE_REQUEST_TIMEOUT_MS, RECHECK_DELETE_MS, UNDO_RESUME_MIN_MS, PENDING_DELETES_KEY } = undo;
setKernelSession('x'.repeat(43));

type Session = { id: string; title: string; workspacePath: string; supervisorAgentId: string; requirePlanApproval: boolean;
  planStatus: string; progress: number; createdAt: number; updatedAt: number };
const mk = (id: string, title = '对话 ' + id): Session => ({ id, title, workspacePath: '/work', supervisorAgentId: 'claude',
  requirePlanApproval: true, planStatus: 'IDLE', progress: 0, createdAt: 1, updatedAt: 1 });
const detail = (s: Session) => ({ session: s, messages: [], threads: [], memories: [] });
const state = store.getState;
const originalFetch = globalThis.fetch;
const ids = () => state().sessions.map((s: Session) => s.id);

type Handler = (method: string, path: string) => Response | Promise<Response>;
let requests: string[] = [];
let handler: Handler;
const deletes = () => requests.filter((r) => r.startsWith('DELETE '));

/** Everything else the store touches in passing (workbench, recoveries) gets an empty answer. */
function serve(custom: Handler) {
  handler = custom;
  globalThis.fetch = (async (input: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    const path = String(input);
    requests.push(method + ' ' + path.split('?')[0]);
    const answer = await handler(method, path);
    if (answer) return answer;
    if (path === '/api/health') return Response.json({ ok: true, protocolVersion: PROTOCOL_VERSION });
    if (path.startsWith('/api/workbench')) return Response.json({ projects: [], tabs: [] });
    if (path.includes('/recoveries')) return Response.json({ recoveries: [], deliveries: [] });
    return Response.json({});
  }) as typeof fetch;
}

/** Let promise chains (fetch → set) settle between timer ticks. */
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise<void>((r) => setImmediate(r)); };

const A = mk('a'), B = mk('b'), C = mk('c');
const existing = new Map<string, Session>();

// Fake clock for the whole file. Never reset: a real page never reuses timer ids either.
const freshTimers = () => mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
freshTimers();

beforeEach(() => {
  // What an earlier test left waiting must not do the work of this one.
  mock.timers.reset();
  freshTimers();
  storage.clear();
  requests = [];
  existing.clear();
  for (const s of [A, B, C]) existing.set(s.id, s);
  store.setState({ ...store.getInitialState(), sessions: [A, B, C], activeSession: C, workspacePath: '/work', wsStatus: 'connected' });
  // A kernel that really deletes: DELETE removes, GET answers 404 afterwards.
  serve((method, path) => {
    const id = decodeURIComponent(path.split('?')[0].split('/')[3] ?? '');
    if (method === 'DELETE' && path.startsWith('/api/sessions/')) {
      if (!existing.delete(id)) return Response.json({ error: '会话不存在', code: 'SESSION_NOT_FOUND' }, { status: 404 });
      return Response.json({ ok: true });
    }
    if (method === 'GET' && /^\/api\/sessions\/[^/?]+\?timeline=1$/.test(path)) {
      const s = existing.get(id);
      return s ? Response.json({ session: detail(s) }) : Response.json({ error: '会话不存在', code: 'SESSION_NOT_FOUND' }, { status: 404 });
    }
    return undefined as unknown as Response;
  });
});
afterEach(() => {
  state().holdDeletes(false);
  for (const p of state().pendingDeletes) state().undoDelete(p.session.id);
  globalThis.fetch = originalFetch;
});

test('delete: the row disappears at once and nothing is sent during the undo window', async () => {
  await state().deleteSession('b');
  assert.deepEqual(ids(), ['a', 'c']);
  assert.equal(state().pendingDeletes.length, 1);
  mock.timers.tick(UNDO_DELETE_MS - 1);
  await settle();
  assert.deepEqual(deletes(), []);
  assert.deepEqual(JSON.parse(storage.getItem(PENDING_DELETES_KEY)!), [{ id: 'b', title: '对话 b' }]);
});

test('delete: 撤销 puts the row back in the same place and never sends the request', async () => {
  await state().deleteSession('b');
  state().undoDelete('b');
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.deepEqual(state().pendingDeletes, []);
  assert.equal(storage.getItem(PENDING_DELETES_KEY), null);
  mock.timers.tick(UNDO_DELETE_MS * 3);
  await settle();
  assert.deepEqual(deletes(), []);
  assert.ok(existing.has('b'));
});

test('delete: after the window the request is sent exactly once and the row stays gone', async () => {
  await state().deleteSession('b');
  await state().deleteSession('b'); // a second click while waiting changes nothing
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(deletes(), ['DELETE /api/sessions/b']);
  assert.ok(!existing.has('b'));
  assert.deepEqual(ids(), ['a', 'c']);
  assert.deepEqual(state().pendingDeletes, []);
  assert.equal(storage.getItem(PENDING_DELETES_KEY), null);
  assert.equal(state().errorBanner, null);
  state().undoDelete('b'); // too late: nothing to undo, nothing comes back
  assert.deepEqual(ids(), ['a', 'c']);
});

test('delete: while the request is in flight 撤销 is refused (the kernel cannot undo)', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  const inner = handler;
  serve(async (method, path) => { if (method === 'DELETE') await gate; return inner(method, path); });
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.equal(state().pendingDeletes[0].committing, true);
  state().undoDelete('b');
  assert.deepEqual(ids(), ['a', 'c']);
  release();
  await settle();
  assert.deepEqual(state().pendingDeletes, []);
  assert.ok(!existing.has('b'));
});

test('delete: the kernel refuses → the row comes back where it was and the error says so in Chinese', async () => {
  serve((method) => method === 'DELETE'
    ? Response.json({ error: 'SQLITE_BUSY: database is locked', code: 'INTERNAL_ERROR' }, { status: 500 })
    : undefined as unknown as Response);
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.equal(state().errorBanner, '删除对话失败：本地服务处理时出错了');
  assert.match(state().errorDetail.hint, /^对话没有删除，已放回列表。/);
  assert.match(state().errorDetail.raw, /HTTP 500 · INTERNAL_ERROR · SQLITE_BUSY/);
  assert.equal(storage.getItem(PENDING_DELETES_KEY), null);
});

test('delete: kernel offline when the window ends → back in the list, 「连不上本机内核」, outcome marked as unconfirmed', async () => {
  await state().deleteSession('b');
  serve(() => { throw new TypeError('Failed to fetch'); });
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.equal(state().errorBanner, '删除对话失败：连不上本地服务');
  assert.match(state().errorDetail.hint, /没能确认是否已经删除/);
  assert.equal(state().errorDetail.raw, 'TypeError · Failed to fetch');
  assert.deepEqual(requests.filter((r) => r.includes('/sessions/b')), ['DELETE /api/sessions/b', 'GET /api/sessions/b']);
});

test('delete: no answer but the kernel did delete it → re-checked, treated as deleted, no false error', async () => {
  const inner = handler;
  serve((method, path) => {
    if (method === 'DELETE') { inner(method, path); throw new TypeError('Failed to fetch'); } // deleted, answer lost
    return inner(method, path);
  });
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'c']);
  assert.equal(state().errorBanner, null);
  assert.deepEqual(state().pendingDeletes, []);
});

/** The answer is lost; from the `after`-th time it is asked for, the conversation is gone and this of its members stays. */
const lost = (after: number, body: object) => {
  let asked = 0;
  serve((method, path) => {
    if (method === 'DELETE') throw new TypeError('Failed to fetch');
    if (method === 'GET' && path.startsWith('/api/sessions/b?')) {
      asked += 1;
      return asked < after ? Response.json({ session: detail(B) })
        : Response.json({ error: '会话不存在', code: 'SESSION_NOT_FOUND', ...body }, { status: 404 });
    }
    return undefined as unknown as Response;
  });
};

test('delete: the answer is lost → what the members left is told all the same, and that it may not be all', async () => {
  lost(1, { left: ['t1：成员的文件夹 D:/w/t1 还在：有程序正在用它'], leftUnsure: '这次启动还没有查完' });
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  const [left] = state().deletedLeft;
  assert.equal(left.stays[0], 't1：成员的文件夹 D:/w/t1 还在：有程序正在用它');
  assert.match(left.stays[1], /没能确认成员的文件夹是不是都删掉了：这次启动还没有查完/);
  // Nothing known to be left, but nobody has looked: that is not nothing.
  state().dismissDeletedLeft('b');
  store.setState({ sessions: [A, B, C] });
  lost(1, { left: [], leftUnsure: '清单读不了' });
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.match(state().deletedLeft[0].stays.join(), /没能确认.*清单读不了/);
});

test('delete: no answer and still there → asked again; when it goes after all, so does the row, and what stays is told', async () => {
  lost(3, { left: ['t1：成员的文件夹 D:/w/t1 还在：x'] });
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.match(state().errorDetail.hint, /没能确认是否已经删除.*残留清单/);
  mock.timers.tick(RECHECK_DELETE_MS);
  await settle();
  assert.deepEqual([ids(), state().deletedLeft], [['a', 'b', 'c'], []]);
  mock.timers.tick(RECHECK_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'c']);
  assert.deepEqual(state().deletedLeft[0].stays, ['t1：成员的文件夹 D:/w/t1 还在：x']);
  assert.equal(deletes().length, 1, 'asked for, never deleted again');
});

const pass = async (ms: number) => { mock.timers.tick(ms); await settle(); };
/** What the kernel says in turn: to the deletion, and each time it is asked for the conversation (the last one goes on). */
const says = (answer: Response | null, ...then: (boolean | 'gone' | 'silent')[]) => serve((method, path) => {
  if (method === 'DELETE') { if (answer) return answer; throw new TypeError('Failed to fetch'); }
  if (method !== 'GET' || !path.startsWith('/api/sessions/b?')) return undefined as unknown as Response;
  const now = then.length > 1 ? then.shift() : then[0];
  if (now === 'silent') throw new TypeError('Failed to fetch');
  return now === 'gone' ? Response.json({ error: 'x', code: 'SESSION_NOT_FOUND', left: ['t1：x'] }, { status: 404 })
    : Response.json({ session: detail(B), deleting: now });
});
const busy = () => Response.json({ error: '正在删', code: 'SESSION_BEING_DELETED' }, { status: 409 });

test('delete: the kernel looks for up to 30 s and then deletes; the page waits longer than that', () => {
  assert.equal(DELETE_REQUEST_TIMEOUT_MS, 120_000);
});

for (const [how, answer, first] of [['no answer came', null, [true]], ['another request was first', busy(), []]] as const) {
  test(`delete: ${how}, and it is being deleted → the row stays away, nobody is asked, and what stays is told at the end`, async () => {
    says(answer, ...first, true, true, 'gone');
    await state().deleteSession('b');
    await pass(UNDO_DELETE_MS);
    for (let n = 0; n < 2; n++) {
      assert.deepEqual([ids(), state().pendingDeletes.map((p: any) => p.following), state().deleteQuestions, state().errorBanner], [['a', 'c'], [true], [], null]);
      // Neither undone nor asked for again.
      state().undoDelete('b');
      await state().deleteSession('b');
      await pass(RECHECK_DELETE_MS);
    }
    await pass(RECHECK_DELETE_MS * 2);
    assert.deepEqual([ids(), state().pendingDeletes, state().deletedLeft[0].stays], [['a', 'c'], [], ['t1：x']]);
    assert.equal(deletes().length, 1);
  });
}

test('delete: it was being deleted and was not → only then is the row back, and it is said', async () => {
  says(null, true, true, false);
  await state().deleteSession('b');
  await pass(UNDO_DELETE_MS);
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual([ids(), state().errorBanner], [['a', 'c'], null]);
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual([ids(), state().pendingDeletes, storage.getItem(PENDING_DELETES_KEY)], [['a', 'b', 'c'], [], null]);
  assert.match(state().errorBanner + state().errorDetail.hint, /本地服务没有删掉它.*有的成员文件夹可能已经删了/);
});

test('delete: it was being deleted and the kernel is silent → nobody says that it was not deleted', async () => {
  says(null, true, 'silent');
  await state().deleteSession('b');
  await pass(UNDO_DELETE_MS);
  const silent = () => state().pendingDeletes.map((p: any) => !!p.silent);
  assert.deepEqual(silent(), [false]);
  for (let n = 0; n < 2; n++) await pass(RECHECK_DELETE_MS);
  assert.deepEqual([ids(), state().errorBanner, silent()], [['a', 'c'], null, [true]], 'asked more than once');
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.match(state().errorDetail.hint, /没能确认是否已经删除/);
});

test('delete: it answers again that it is being deleted → what is said is no longer that nobody knows', async () => {
  says(null, true, 'silent', true, 'gone');
  await state().deleteSession('b');
  await pass(UNDO_DELETE_MS);
  const silent = () => state().pendingDeletes.map((p: any) => !!p.silent);
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual(silent(), [true]);
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual(silent(), [false], 'it said that it deletes');
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual([ids(), state().pendingDeletes], [['a', 'c'], []]);
});

test('delete: no answer, and the kernel says that it is not deleting → that is said, and it is asked again', async () => {
  says(null, false, 'gone');
  await state().deleteSession('b');
  await pass(UNDO_DELETE_MS);
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.match(state().errorDetail.hint, /没有等到回话.*对话还在，现在没有在删/);
  await pass(RECHECK_DELETE_MS);
  assert.deepEqual([ids(), state().deletedLeft[0].stays], [['a', 'c'], ['t1：x']]);
});

test('delete: the window closed while the request was out → the next start asks the kernel before it says anything', async () => {
  for (const [known, rows, left, asks] of [[true, ['a', 'c'], 0, 0], ['gone', ['a', 'c'], 1, 0], [false, ['a', 'b', 'c'], 0, 1]] as const) {
    let answer: (r: Response) => void = () => {};
    serve((method) => (method === 'DELETE' ? new Promise<Response>((r) => { answer = r; }) : undefined as unknown as Response));
    store.setState({ ...store.getInitialState(), sessions: [A, B, C], activeSession: C });
    await state().deleteSession('b');
    await pass(UNDO_DELETE_MS);
    assert.deepEqual(JSON.parse(storage.getItem(PENDING_DELETES_KEY)!), [{ id: 'b', title: '对话 b', sent: true }]);
    const kept = storage.getItem(PENDING_DELETES_KEY)!;
    store.setState({ ...store.getInitialState(), sessions: [A, B, C], activeSession: C });
    says(null, known);
    storage.setItem(PENDING_DELETES_KEY, kept);
    state().restoreInterruptedDeletes([A, B, C]);
    assert.deepEqual(state().interruptedDeletes, [], 'nothing is said yet');
    await settle();
    assert.deepEqual([ids(), state().deletedLeft.length, state().interruptedDeletes.length], [rows, left, asks], String(known));
    assert.equal(deletes().length, 1);
    requests = [];
    storage.clear();
    void answer;
  }
});

test('delete: already deleted elsewhere (404) counts as done', async () => {
  existing.delete('b');
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'c']);
  assert.equal(state().errorBanner, null);
});

test('delete: window closed or reloaded during the undo window → nothing deleted, next start asks', async () => {
  await state().deleteSession('b');
  await state().deleteSession('a');
  // The page goes away: a fresh page has nothing pending; the kernel still has everything.
  store.setState({ ...store.getInitialState(), sessions: [A, B, C], activeSession: C });
  existing.delete('a'); // …except 'a', whose request did go out just before the window closed
  state().restoreInterruptedDeletes([B, C]);
  assert.deepEqual(state().interruptedDeletes, [{ id: 'b', title: '对话 b' }]);
  assert.deepEqual(JSON.parse(storage.getItem(PENDING_DELETES_KEY)!), [{ id: 'b', title: '对话 b' }]);
  mock.timers.tick(UNDO_DELETE_MS * 2);
  await settle();
  assert.deepEqual(deletes(), [], 'a closed window must not delete anything by itself');

  // 「保留」: forgotten for good.
  state().keepInterruptedDeletes();
  assert.deepEqual(state().interruptedDeletes, []);
  assert.equal(storage.getItem(PENDING_DELETES_KEY), null);
  state().restoreInterruptedDeletes([B, C]);
  assert.deepEqual(state().interruptedDeletes, []);
});

test('delete: 「删除」 on the leftover notice goes through the same undoable path', async () => {
  storage.setItem(PENDING_DELETES_KEY, JSON.stringify([{ id: 'b', title: '旧标题' }]));
  state().restoreInterruptedDeletes([A, B, C]);
  assert.deepEqual(state().interruptedDeletes, [{ id: 'b', title: '对话 b' }]);
  state().finishInterruptedDeletes();
  await settle();
  assert.deepEqual(ids(), ['a', 'c']);
  assert.deepEqual(state().interruptedDeletes, []);
  state().undoDelete('b');
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  mock.timers.tick(UNDO_DELETE_MS * 2);
  await settle();
  assert.deepEqual(deletes(), []);
});

test('delete: deleting the open conversation moves to the next one; 撤销 comes back to it', async () => {
  await state().deleteSession('c');
  await settle();
  assert.equal(state().activeSession.id, 'a');
  assert.deepEqual(state().pendingDeletes[0].fallbackId, 'a');
  state().undoDelete('c');
  await settle();
  assert.equal(state().activeSession.id, 'c');
  assert.deepEqual(ids(), ['a', 'b', 'c']);
});

test('delete: pointer or focus on the toast stops the clock; leaving leaves at least a short window', async () => {
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS - 500);
  state().holdDeletes(true);
  mock.timers.tick(UNDO_DELETE_MS * 10);
  await settle();
  assert.deepEqual(deletes(), []);
  state().holdDeletes(false);
  mock.timers.tick(UNDO_RESUME_MIN_MS - 1);
  await settle();
  assert.deepEqual(deletes(), []);
  mock.timers.tick(1);
  await settle();
  assert.deepEqual(deletes(), ['DELETE /api/sessions/b']);
});

test('delete: a live update for a hidden conversation does not bring it back; 撤销 restores the latest version', async () => {
  await state().deleteSession('b');
  state().handleWsEvent({ type: 'SESSION_UPDATED', session: { ...B, title: '改过的标题' } });
  assert.deepEqual(ids(), ['a', 'c']);
  state().undoDelete('b');
  assert.equal(state().sessions[1].title, '改过的标题');
});

test('delete: sessions reloaded from the kernel stay hidden while waiting', async () => {
  await state().deleteSession('b');
  assert.deepEqual(undo.withoutPending([A, B, C], state().pendingDeletes).map((s: Session) => s.id), ['a', 'c']);
});

test('errors: a failed action names itself in the error bar; write failures still reach the caller', async () => {
  serve(() => { throw new TypeError('Failed to fetch'); });
  await assert.rejects(state().sendMessage({ content: 'hi' }), /连不上本地服务/);
  assert.equal(state().errorBanner, '发送消息失败：连不上本地服务');
  assert.match(state().errorDetail.hint, /稍后再试/);
  state().clearError();
  assert.equal(state().errorBanner, null);
  assert.equal(state().errorDetail, null);

  // The routing policy save keeps failing loudly with the kernel's own words and changes nothing locally.
  const saved = state().routingPolicy;
  serve(() => Response.json({ error: '数据库写入失败' }, { status: 500 }));
  await assert.rejects(state().updateRoutingPolicy({ workerConcurrency: 5 }), /数据库写入失败/);
  assert.equal(state().routingPolicy, saved);

  serve(() => Response.json({ error: '会话不存在', code: 'SESSION_NOT_FOUND' }, { status: 404 }));
  await state().switchSession('zzz');
  assert.equal(state().errorBanner, '打开对话失败：这段对话已经不存在（可能在别处删掉了）');
  // Something else setting a plain string: the old detail is not shown under it.
  state().setError('重连后找不到原会话，请切换会话。');
  assert.equal(state().errorDetail, null);
});

test('delete: holding the clock with nothing waiting does not pause a later delete', async () => {
  state().holdDeletes(true); // pointer on the 「上次没删完」 notice, no delete waiting
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(deletes(), ['DELETE /api/sessions/b']);
});

/** What the kernel answers when the members left something. */
const hasWork = (seen: string, changed = false) => Response.json({
  error: '成员的工作树里有别处没有的成果，没有删', code: 'SESSION_HAS_WORK', seen, changed,
  members: [{ thread: 'thr_1', name: '小林', title: '写登录页', path: '/w/thr_1', goes: ['有改过但没提交，或者没有记录过的文件：a.txt'], unclear: [], stays: ['分支 agentoffice/thr_1 留着（仓库：/work）'], whole: true }],
}, { status: 409 });

test('delete: the members left something → nothing is lost, the row is back, the user is asked; no is final', async () => {
  serve((method) => (method === 'DELETE' ? hasWork('s1') : undefined as unknown as Response));
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.deepEqual(state().deleteQuestions.map((q: any) => [q.id, q.title, q.left.members[0].name]), [['b', '对话 b', '小林']]);
  assert.equal(state().errorBanner, null, 'a question, not a failure');
  assert.equal(storage.getItem(PENDING_DELETES_KEY), null);
  state().answerDelete('b', false);
  mock.timers.tick(UNDO_DELETE_MS * 3);
  await settle();
  assert.deepEqual([state().deleteQuestions, ids(), deletes()], [[], ['a', 'b', 'c'], ['DELETE /api/sessions/b']]);
});

test('delete: a yes takes back exactly what was shown; what changed since is asked again, and 撤销 still works', async () => {
  const asked: string[] = [];
  let now = 's1';
  serve((method, path) => {
    if (method !== 'DELETE') return undefined as unknown as Response;
    const discard = new URL(path, 'http://x').searchParams.get('discard');
    asked.push(String(discard));
    return discard === now ? Response.json({ ok: true, stays: ['分支 agentoffice/thr_1 留着（仓库：/work）'] }) : hasWork(now, discard !== null);
  });
  const pass = async () => { mock.timers.tick(UNDO_DELETE_MS); await settle(); };
  await state().deleteSession('b');
  await pass();
  now = 's2'; // the member's folder was written to while the user was reading
  state().answerDelete('b', true);
  await settle();
  assert.deepEqual(ids(), ['a', 'c']);
  assert.deepEqual(asked, ['null'], 'the yes too waits for its window');
  await pass();
  assert.deepEqual(asked, ['null', 's1']);
  assert.deepEqual(state().deleteQuestions.map((q: any) => [q.left.seen, q.left.changed]), [['s2', true]]);
  assert.deepEqual(ids(), ['a', 'b', 'c']);

  state().answerDelete('b', true);
  await settle();
  state().undoDelete('b');
  await pass();
  assert.deepEqual(asked, ['null', 's1'], 'undone: nothing sent');
  // A new click is a new question: the old yes is not kept.
  await state().deleteSession('b');
  await pass();
  assert.deepEqual(asked, ['null', 's1', 'null']);
  state().answerDelete('b', true);
  await pass();
  assert.deepEqual(asked, ['null', 's1', 'null', 's2']);
  assert.deepEqual(ids(), ['a', 'c']);
  assert.deepEqual(state().deletedLeft, [{ id: 'b', title: '对话 b', stays: ['分支 agentoffice/thr_1 留着（仓库：/work）'] }]);
  state().dismissDeletedLeft('b');
  assert.deepEqual(state().deletedLeft, []);
});

test('delete: the open conversation is back on screen when it is asked about; a member at work is said in words', async () => {
  serve((method, path) => {
    if (method === 'DELETE') return hasWork('s1');
    const at = /^\/api\/sessions\/([^/?]+)\?timeline=1$/.exec(path);
    return at ? Response.json({ session: detail(existing.get(at[1])!) }) : undefined as unknown as Response;
  });
  await state().deleteSession('c');
  await settle();
  assert.equal(state().activeSession.id, 'a');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.equal(state().activeSession.id, 'c');

  serve((method) => (method === 'DELETE'
    ? Response.json({ error: '还有成员在干活，或者这一轮还没结束，这段对话没有删', code: 'SESSION_AT_WORK' }, { status: 409 }) : undefined as unknown as Response));
  await state().deleteSession('b');
  mock.timers.tick(UNDO_DELETE_MS);
  await settle();
  assert.deepEqual(ids(), ['a', 'b', 'c']);
  assert.equal(state().errorBanner, '删除对话失败：还有成员在干活，或者这一轮还没结束');
  assert.match(state().errorDetail.hint, /对话没有删除，已放回列表。最好等这一轮结束再删。.*「全部停止」，但成员手上还没交付的改动会一起丢掉/);
});
