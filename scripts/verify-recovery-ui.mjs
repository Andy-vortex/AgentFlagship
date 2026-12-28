import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { after, afterEach, beforeEach, test } from 'node:test';

// 只用 Vite 转译实际的客户端、store 和 JSX，不监听端口。请求均在进程内应答。
const root = fileURLToPath(new URL('../packages/ui/', import.meta.url));
const ui = createRequire(`${root}package.json`);
const { createElement } = ui('react');
const { renderToStaticMarkup } = ui('react-dom/server');
// A module address, not a file path: a Windows drive letter would read as a URL scheme.
const { createServer } = await import(new URL('../packages/ui/node_modules/vite/dist/node/index.js', import.meta.url).href);
const vite = await createServer({
  root, configFile: false, esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { useOfficeStore: store } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { setKernelSession } = await vite.ssrLoadModule('/src/api/session.ts');
setKernelSession('x'.repeat(43));
const session = { id: 's/1', workspacePath: '/work' };
const codex = { agentId: 'codex', agentName: 'Codex', targetKind: 'cli', modelId: 'gpt-5-mini', tier: 'cheap' };
const backup = { agentId: 'new', agentName: '备用成员', targetKind: 'cli', modelId: 'gpt-5-pro', tier: 'flagship' };
const task = {
  id: 'B', agentId: 'old', attempts: 1, remaining: 2, title: '前端', status: 'retry',
  reason: '已停止', worktree: '/work/tmp', files: ['app.ts'], diff: '+<body>',
};
const preview = {
  sessionId: session.id, workspace: session.workspacePath, runId: 'r#1', goal: '设置页',
  phase: 'INTERRUPTED', revision: 2, expectedSha: 'b'.repeat(40), reason: '上次执行中断',
  tasks: [{ ...task, id: 'A', title: '接口', status: 'reuse', sha: 'a'.repeat(40) }, task],
  actions: ['resume', 'end'], shown: 'seen-resume',
};
const suggestion = {
  kind: 'offline', reason: '原成员离线', taskId: 'B', affected: ['B', 'C'], preserved: ['A'],
  alternatives: [{ id: 'new', name: '备用成员', routes: [backup], shown: 'seen-new' }],
};
const proposed = { ...preview, actions: ['reassign', 'dismiss'], suggestion };
const state = store.getState;
const originalFetch = globalThis.fetch;
const tick = () => new Promise(resolve => setImmediate(resolve));
// 应答请求的是和界面同一版的内核：版本由它如实回答，其余请求由各条测试给 globalThis.fetch 赋的函数应答。
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
let answer;
const kernel = async (url, init) => (url === '/api/health' ? Response.json({ ok: true, protocolVersion: PROTOCOL_VERSION }) : answer(url, init));
beforeEach(() => {
  store.setState({ ...store.getInitialState(), activeSession: session, workspacePath: '/work', wsStatus: 'connected' });
  Object.defineProperty(globalThis, 'fetch', { configurable: true, get: () => kernel, set: (next) => { answer = next; } });
  globalThis.fetch = async () => { throw new Error('未声明的请求'); };
});
afterEach(() => { Object.defineProperty(globalThis, 'fetch', { configurable: true, writable: true, value: originalFetch }); });

test('会话仅用于本机 API，保留请求头，禁止跳转；实时连接不把凭据写入 URL', async t => {
  const { kernelFetch, connectKernelSocket } = await vite.ssrLoadModule('/src/api/session.ts');
  let count = 0;
  globalThis.fetch = async (path, init) => {
    count++;
    assert.equal(path, '/api/sessions');
    assert.equal(init.headers.get('Authorization'), 'Bearer ' + 'x'.repeat(43));
    assert.equal(init.headers.get('X-Delivery-View'), '1');
    assert.equal(init.redirect, 'error');
    assert.equal(init.mode, 'same-origin');
    return Response.json([]);
  };
  await kernelFetch('/api/sessions', { headers: { 'X-Delivery-View': '1' } });
  await assert.rejects(kernelFetch('https://example.invalid/'));
  assert.equal(count, 1);
  const original = globalThis.WebSocket;
  t.after(() => { globalThis.WebSocket = original; });
  globalThis.WebSocket = class {
    constructor(url, protocols) {
      assert.equal(url, 'ws://localhost:3001/ws');
      assert.deepEqual(protocols, ['agentflagship.v1', 'auth.' + 'x'.repeat(43)]);
    }
  };
  connectKernelSocket('ws://localhost:3001/ws');
});

test('切换会话后忽略迟到快照和其他工作区、会话的结果', async () => {
  const first = Promise.withResolvers();
  const second = { id: 's2', workspacePath: '/work2' };
  const current = { ...preview, sessionId: 's2', workspace: '/work2' };
  globalThis.fetch = async url => {
    if (url === '/api/sessions/s%2F1/recoveries') return first.promise;
    if (url === '/api/sessions/s2?timeline=1') return Response.json({ session: second, threads: [], messages: [], memories: [] });
    if (url === '/api/sessions/s2/recoveries') return Response.json([preview, { ...preview, sessionId: 's2' }, current]);
    throw new Error(url);
  };
  const load = state().refreshRecoveries();
  await state().switchSession('s2');
  await tick();
  first.resolve(Response.json([preview]));
  await load;
  assert.deepEqual(state().recoveries, [current]);
});

test('手动核对优先于旧请求，失效的预览无法提交', async () => {
  const stale = Promise.withResolvers();
  const updated = { ...preview, revision: 3, actions: ['publish'] };
  let calls = 0;
  globalThis.fetch = async () => [Response.json([preview]), stale.promise, Response.json([updated])][calls++];
  await state().refreshRecoveries();
  const previous = state().recoveries[0];
  const checking = state().refreshRecoveries();
  await state().refreshRecoveries();
  stale.resolve(Response.json([preview]));
  await checking;
  await state().confirmRecovery(previous, 'resume');
  await state().confirmRecovery(state().recoveries[0], 'resume');
  assert.equal(calls, 3);
  assert.deepEqual(state().recoveries, [updated]);
});

test('跨视图双击只提交一次，确认原修订号、精确 SHA，成功后重新读取', async () => {
  const requests = [];
  const pending = Promise.withResolvers();
  globalThis.fetch = async (url, init) => {
    if (init.method !== 'POST') return Response.json(requests.length ? [] : [preview]);
    requests.push({ url, body: JSON.parse(init.body) });
    return pending.promise;
  };
  await state().refreshRecoveries();
  const item = state().recoveries[0];
  const posts = [state().confirmRecovery(item, 'resume'), state().confirmRecovery(item, 'end')];
  pending.resolve(Response.json({ ok: true, duplicate: false }));
  await Promise.all(posts);
  assert.equal(requests.length, 1);
  const { url, body: { idempotencyKey, ...body } } = requests[0];
  assert.ok(idempotencyKey.length >= 8);
  assert.equal(url, '/api/sessions/s%2F1/recoveries/r%231');
  assert.deepEqual(body, { action: 'resume', revision: 2, expectedSha: 'b'.repeat(40), shown: 'seen-resume' });
  assert.deepEqual(state().recoveries, []);
});

test('改派只接受建议内的成员，拒绝建议不携带改派，冲突后刷新', async () => {
  const requests = [];
  globalThis.fetch = async (_, init) => {
    if (init.method !== 'POST') return Response.json([{ ...proposed, expectedSha: '', revision: 2 + requests.length }]);
    requests.push(JSON.parse(init.body));
    return Response.json({ error: '快照已变化' }, { status: 409 });
  };
  await state().refreshRecoveries();
  await state().confirmRecovery(state().recoveries[0], 'reassign', 'outsider');
  await state().confirmRecovery(state().recoveries[0], 'reassign', 'new');
  assert.equal(state().recoveries[0].revision, 3);
  assert.match(state().recoveryError, /快照已变化/);
  await state().confirmRecovery(state().recoveries[0], 'dismiss');
  assert.deepEqual(requests.map(({ idempotencyKey, ...body }) => body), [
    { action: 'reassign', revision: 2, expectedSha: '', taskId: 'B', agentId: 'new', shown: 'seen-new' },
    { action: 'dismiss', revision: 3, expectedSha: '', taskId: 'B' },
  ]);
});

test('只读现场显示文件和转义的差异，不显示未授权操作', async () => {
  const { RecoveryCard } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const html = renderToStaticMarkup(createElement(RecoveryCard, { preview: { ...preview, actions: [] } }));
  for (const text of ['前端', '接口', '/work/tmp', 'app.ts', '+&lt;body&gt;', '重新核对']) assert.ok(html.includes(text), text);
  assert.doesNotMatch(html, /继续剩余任务|确认合入|保留现场并结束|改派成员/);
});

test('离线建议展示受影响和保留任务、可选成员，合入需另行确认', async () => {
  const { RecoveryCard } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const render = item => renderToStaticMarkup(createElement(RecoveryCard, { preview: item }));
  const html = render(proposed);
  for (const text of ['原成员离线', '前端、C', '保留', '备用成员', '改派', '不采纳']) assert.ok(html.includes(text), text);
  assert.doesNotMatch(html, /继续剩余任务|确认合入/);
  const publish = render({ ...preview, actions: ['publish'] });
  assert.match(publish, /合入/);
  assert.doesNotMatch(publish, /继续剩余任务/);
});

test('重连拉取快照，合并加载期间的更新，忽略旧连接的迟到结果', async t => {
  const originalSocket = globalThis.WebSocket;
  let ws;
  globalThis.window = {
    location: { protocol: 'https:', host: 'offline.invalid' },
    setTimeout: () => 1, setInterval: () => 1, clearTimeout() {}, clearInterval() {},
  };
  globalThis.WebSocket = class {
    static OPEN = 1;
    readyState = 1;
    constructor() { ws = this; }
    send() {}
  };
  t.after(() => { ws?.onclose?.(); globalThis.WebSocket = originalSocket; delete globalThis.window; });
  const stale = Promise.withResolvers();
  const current = { ...preview, revision: 4 };
  let reads = 0;
  // 推送来的任务没带轮次：另外整读一次会话去核对（store/runPlaces.ts），和恢复记录的次数分开数。
  let whole = 0;
  globalThis.fetch = async (path) => {
    if (String(path).endsWith('/recoveries')) return ++reads === 1 ? stale.promise : Response.json([current]);
    assert.equal(path, '/api/sessions/s%2F1?timeline=1');
    whole++;
    return Response.json({ session: { session, messages: [], memories: [], threads: [{ id: 'tid', sessionId: session.id, status: 'RUNNING', runId: 'r#1' }] } });
  };
  state().connectWs();
  ws.onopen();
  assert.equal(reads, 1);
  ws.onclose();
  state().connectWs();
  ws.onopen();
  await tick();
  stale.resolve(Response.json([preview]));
  await tick();
  assert.deepEqual(state().recoveries, [current]);
  const dispatch = event => ws.onmessage({ data: JSON.stringify(event) });
  dispatch({ type: 'SESSION_UPDATED', session: { ...session, id: 's2' } });
  dispatch({ type: 'MESSAGE_ADDED', message: { id: 'msg1', sessionId: session.id } });
  dispatch({ type: 'THREAD_UPDATED', thread: { id: 'tid', sessionId: session.id, status: 'DONE' } });
  dispatch({ type: 'SESSION_UPDATED', session });
  assert.equal(state().recoveryLoading, true);
  await new Promise(resolve => setTimeout(resolve, 500));
  assert.equal(reads, 3);
  assert.equal(state().recoveryLoading, false);
  assert.equal(whole, 1);
  assert.deepEqual(state().threads.map(t => [t.id, t.runId, t.status]), [['tid', 'r#1', 'DONE']]);
});

test('续做确认展示复用提交、重试成员和预算，改派确认展示原成员和拟派成员', async () => {
  const { RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const render = props => renderToStaticMarkup(createElement(RecoveryConfirmation, props));
  const resume = render({ preview, action: 'resume' });
  for (const text of ['接口', '前端', 'old', 'aaaaaaaa', '剩余 2 次', '确认继续']) assert.ok(resume.includes(text), text);
  assert.doesNotMatch(resume, /确认合入/);
  const reassign = render({ preview: proposed, action: 'reassign', agentId: 'new' });
  for (const text of ['old', '备用成员', '确认改派']) assert.ok(reassign.includes(text), text);
  assert.doesNotMatch(reassign, /确认继续|确认合入/);
});

test('继续和改派都写明用谁、什么模型、有没有后备；和上次同意的不一样时先说原来的', async () => {
  const { RecoveryCard, RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const render = (tasks, props) => renderToStaticMarkup(createElement(RecoveryConfirmation, { preview: { ...preview, ...props, tasks }, action: 'resume' }));
  const same = render([{ ...task, routes: [codex, backup] }]);
  for (const text of ['执行：Codex · gpt-5-mini（便宜档）', '后备 1 个', '备用成员 · gpt-5-pro（旗舰档）']) assert.ok(same.includes(text), text);
  assert.doesNotMatch(same, /和你上次同意的不一样|没有后备/);
  const other = render([{ ...task, routes: [backup], agreed: [codex] }]);
  assert.match(other, /和你上次同意的不一样：原来是 Codex · gpt-5-mini（便宜档）。现在换成：/);
  assert.match(other, /执行：备用成员 · gpt-5-pro（旗舰档）.*没有后备：在忙就等它，不可用时会停下来问你。/);
  const given = renderToStaticMarkup(createElement(RecoveryConfirmation, { preview: proposed, action: 'reassign', agentId: 'new' }));
  assert.match(given, /执行：备用成员 · gpt-5-pro（旗舰档）/);
  assert.match(renderToStaticMarkup(createElement(RecoveryCard, { preview: proposed })), /<option value="new">[^<]*gpt-5-pro（旗舰档）/);
});

test('改派确认解释运行中将立即调度，中断批次仍需确认续做', async () => {
  const { RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const render = phase => renderToStaticMarkup(createElement(RecoveryConfirmation, {
    preview: { ...proposed, phase }, action: 'reassign', agentId: 'new',
  }));
  assert.match(render('RUNNING'), /立即继续调度/);
  assert.match(render('INTERRUPTED'), /另行确认续做/);
});

test('刷新期间不能提交，上次读取失败后清除旧操作', async () => {
  const check = Promise.withResolvers();
  let reads = 0;
  globalThis.fetch = async () => ++reads === 1 ? Response.json([preview]) : check.promise;
  await state().refreshRecoveries();
  const item = state().recoveries[0];
  const pending = state().refreshRecoveries();
  const post = state().confirmRecovery(item, 'resume');
  check.resolve(Response.json({ error: '无法核对' }, { status: 500 }));
  await Promise.all([post, pending]);
  assert.equal(reads, 2);
  assert.deepEqual(state().recoveries, []);
  assert.match(state().recoveryError, /无法核对/);
});

test('同一批次未变化时保留确认，修订号相同但可选成员变化时废止旧确认', async () => {
  let next = proposed;
  globalThis.fetch = async () => Response.json([next]);
  await state().refreshRecoveries();
  const initial = state().recoveries[0];
  await state().refreshRecoveries();
  assert.equal(state().recoveries[0], initial);
  next = { ...proposed, suggestion: { ...suggestion, alternatives: [] } };
  await state().refreshRecoveries();
  assert.notEqual(state().recoveries[0], initial);
});

test('快速切换时最后选择生效，旧会话已提交的结果不能刷新新会话', async () => {
  const first = Promise.withResolvers();
  const post = Promise.withResolvers();
  const second = { id: 's2', workspacePath: '/work2' };
  const current = { ...preview, sessionId: 's2', workspace: '/work2' };
  let reads = 0;
  globalThis.fetch = async (url, init) => {
    if (init.method === 'POST') return post.promise;
    if (url === '/api/sessions/s%2F1/recoveries') return Response.json([preview]);
    if (url === '/api/sessions/s%2F1?timeline=1') return first.promise;
    if (url === '/api/sessions/s2?timeline=1') return Response.json({ session: second, messages: [], threads: [], memories: [] });
    if (url === '/api/sessions/s2/recoveries') { reads++; return Response.json([current]); }
    throw new Error(url);
  };
  await state().refreshRecoveries();
  const submission = state().confirmRecovery(state().recoveries[0], 'end');
  const switching = state().switchSession(session.id);
  await state().switchSession('s2');
  await tick();
  first.resolve(Response.json({ session, messages: [], threads: [], memories: [] }));
  post.resolve(Response.json({ error: '过期' }, { status: 409 }));
  await Promise.all([switching, submission]);
  assert.equal(reads, 1);
  assert.deepEqual(state().recoveries, [current]);
  assert.equal(state().recoveryError, null);
});

test('交付快照按会话、批次、修订去重，迟到快照不回退已合入状态',async()=>{
  const merged = {sessionId:session.id,runId:'run_plan_1',reason:'MERGED',revision:8};
  const pending = {...merged,reason:'AWAITING_MERGE',revision:5};
  let deliveries = [pending,merged,pending,{...merged,sessionId:'other'}];
  globalThis.fetch = async ()=>Response.json({recoveries:[],deliveries});
  await state().refreshRecoveries();
  assert.deepEqual(state().deliveries,[merged]);
  deliveries = [pending];
  await state().refreshRecoveries();
  assert.deepEqual(state().deliveries,[merged]);
  state().resetRecoveries();
  assert.deepEqual(state().deliveries,[]);
});

test('旧页请求晚于会话切换时不得覆盖新会话内容', async () => {
  const pending = Promise.withResolvers();
  const history = { start: 100, total: 101, ids: ['old'], versions: {} };
  const second = { id: 's2', workspacePath: '/work2' };
  const messages = [{ id: 'new', sessionId: second.id }];
  store.setState({ history, messages: [{ id: 'old', sessionId: session.id }] });
  let pageCalls = 0;
  globalThis.fetch = async url => {
    if (url === '/api/sessions/s%2F1/timeline?before=old') { pageCalls++; return pending.promise; }
    if (url === '/api/sessions/s2?timeline=1') return Response.json({ session: second, messages, threads: [], memories: [] });
    if (url === '/api/sessions/s2/recoveries') return Response.json([]);
    throw new Error(url);
  };
  const page = state().turnPage('older');
  await state().switchSession(second.id);
  pending.resolve(Response.json({sessionId: session.id, messages: [], history}));
  await page;
  assert.equal(pageCalls, 1);
  assert.equal(state().activeSession.id, second.id);
  assert.deepEqual(state().messages, messages);
  assert.equal(state().history, undefined);
});

test('CLI 断点接力：退出码、接手人、剩余次数与二次确认；耗尽后无续做或改派',async()=>{
  const { RecoveryCard, RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const row={...task, checkpoint:{agentId:'old',exitCode:17}, agentId:'new'};
  const item={...preview,tasks:[preview.tasks[0],row]};
  const render=p=>renderToStaticMarkup(createElement(RecoveryCard,{preview:p}));
  const html=render(item);
  for(const label of ['断点接力','已核对 1 项','待执行 1 项','old 退出码 17','接手人 new','剩余 2 次','草稿不带入']) assert.ok(html.includes(label),label);
  const confirm=renderToStaticMarkup(createElement(RecoveryConfirmation,{preview:item,action:'resume'}));
  for(const label of ['换人不重置次数','可能计费','合入需要单独确认','确认继续']) assert.ok(confirm.includes(label),label);
  const end=render({...item,tasks:[{...row,remaining:0,attempts:3,status:'blocked'}],actions:['end']});
  assert.match(end,/已用尽 3 次尝试/);
  assert.doesNotMatch(end,/继续剩余任务|改派成员|确认继续/);
});

test('调度策略保存失败时抛出错误，界面与本地缓存保持上次已保存的值', async () => {
  const saved = { ...state().routingPolicy, workerConcurrency: 2, updatedAt: 1 };
  store.setState({ routingPolicy: saved });
  globalThis.fetch = async (url, init) => {
    assert.equal(url, '/api/routing-policy');
    assert.equal(init.method, 'PUT');
    return Response.json({ error: '数据库写入失败' }, { status: 500 });
  };
  await assert.rejects(state().updateRoutingPolicy({ workerConcurrency: 5 }), /数据库写入失败/);
  assert.equal(state().routingPolicy, saved);
  const next = { ...saved, workerConcurrency: 5, updatedAt: 2 };
  globalThis.fetch = async () => Response.json({ policy: next, pool: state().routingPool });
  assert.deepEqual(await state().updateRoutingPolicy({ workerConcurrency: 5 }), next);
  assert.deepEqual(state().routingPolicy, next);
});

test('HTML 预览默认只显示源码，点击运行后才在受限沙箱中执行，且预览文档禁止联网', async () => {
  const { createFeedbackMarkdownComponents, buildPreviewSrcDoc } = await vite.ssrLoadModule('/src/components/ChatMarkdown.tsx');
  const { PREVIEW_CSP } = await vite.ssrLoadModule('/src/utils/previewCsp.ts');
  const { pre } = createFeedbackMarkdownComponents({});
  const code = '<!doctype html><html><body><script>fetch("https://example.com")</script></body></html>';
  const html = renderToStaticMarkup(pre({ children: createElement('code', { className: 'language-html' }, code) }));
  assert.doesNotMatch(html, /<iframe/);
  assert.ok(html.includes('运行预览'));
  assert.ok(html.includes('fetch(&quot;https://example.com&quot;)'));
  for (const [source, lang] of [[code, 'html'], ['<svg><circle r="1"/></svg>', 'svg'], ['<div>片段</div>', 'html'],
    ['<HTML><head><meta charset="utf-8"></head><body></body></HTML>', 'html'], ['<!DOCTYPE html><p>无 head</p>', 'html']]) {
    const doc = buildPreviewSrcDoc(source, lang);
    const meta = doc.indexOf('http-equiv="Content-Security-Policy"');
    assert.ok(meta >= 0, source);
    assert.ok(meta < doc.toLowerCase().search(/<script|<body|<p>|<svg/), 'CSP 必须先于内容: ' + source);
  }
  for (const directive of ["default-src 'none'", "connect-src 'none'", "form-action 'none'"]) assert.ok(PREVIEW_CSP.includes(directive), directive);
  assert.doesNotMatch(PREVIEW_CSP, /https?:|\*/);
});

test('HTML 预览：提示如实说明跳转防不住，不再提供新窗口；预览宿主页移除 WebRTC', async () => {
  const { createFeedbackMarkdownComponents, PREVIEW_RUN_HINT, PREVIEW_LEFT_NOTICE } = await vite.ssrLoadModule('/src/components/ChatMarkdown.tsx');
  const { pre } = createFeedbackMarkdownComponents({});
  const html = renderToStaticMarkup(pre({ children: createElement('code', { className: 'language-html' }, '<!doctype html><p>x</p>') }));
  assert.doesNotMatch(html, /已禁止联网|新窗口/);
  assert.ok(html.includes(`title="${PREVIEW_RUN_HINT}"`));
  assert.match(PREVIEW_RUN_HINT, /不能直接联网/);
  assert.match(PREVIEW_RUN_HINT, /无法完全阻止/);
  assert.match(PREVIEW_LEFT_NOTICE, /已停止显示/);
  const { readFileSync } = await import('node:fs');
  const frame = readFileSync(new URL('../packages/ui/public/preview-frame.html', import.meta.url), 'utf8');
  const hostScript = frame.slice(frame.indexOf('<script>'), frame.indexOf('</script>'));
  assert.match(hostScript, /\(webkit\)\?RTC/);
  assert.ok(hostScript.indexOf('delete window[name]') < hostScript.indexOf('document.write'), 'WebRTC 必须在内容运行前移除');
});

test('HTML 预览：只在第一次加载时投递一次；之后再加载（自行跳转、刷新）判为离开，不再投递', async () => {
  const { handlePreviewFrameLoad } = await vite.ssrLoadModule('/src/components/ChatMarkdown.tsx');
  const sent = [];
  const target = { postMessage: (data, origin) => sent.push([data, origin]) };
  const state = { loads: 0 };
  assert.equal(handlePreviewFrameLoad(state, null, '<p>a</p>'), 'no-window');
  assert.equal(state.loads, 0);
  assert.equal(handlePreviewFrameLoad(state, target, '<p>a</p>'), 'delivered');
  assert.deepEqual(sent, [[{ type: 'af-preview', html: '<p>a</p>' }, '*']]);
  // document.close() 在宿主页里会再触发一次 load
  assert.equal(handlePreviewFrameLoad(state, target, '<p>a</p>'), 'rendered');
  assert.equal(handlePreviewFrameLoad(state, target, '<p>a</p>'), 'left');
  assert.equal(handlePreviewFrameLoad(state, target, '<p>a</p>'), 'left');
  assert.equal(sent.length, 1, '离开后不能把内容再发给新加载的页面');
});

test('HTML 预览：只运行用户点过的那份内容；内容变化（流式输出）后回到“运行预览”', async () => {
  const { isPreviewApproved, buildPreviewSrcDoc } = await vite.ssrLoadModule('/src/components/ChatMarkdown.tsx');
  const first = buildPreviewSrcDoc('<p>一</p>', 'html');
  const streamed = buildPreviewSrcDoc('<p>一</p><script>x()</script>', 'html');
  assert.equal(isPreviewApproved(null, first), false);
  assert.equal(isPreviewApproved(first, first), true);
  assert.equal(isPreviewApproved(first, streamed), false);
  assert.equal(isPreviewApproved('', ''), true);
});

test('清空备用模型保存失败时恢复表单原值；成功时保持清空', async () => {
  const { clearFallbackDraft } = await vite.ssrLoadModule('/src/components/RoutingPolicyTab.tsx');
  const run = async save => {
    const events = [];
    let draft = { modelId: 'gpt-x', label: '备用' };
    await clearFallbackDraft({
      draft, save,
      setDraft: d => { draft = d; events.push(['draft', d.modelId]); },
      setSaving: v => events.push(['saving', v]),
      setSavedNotice: v => events.push(['notice', v]),
      setSaveError: v => events.push(['error', v]),
    });
    return { draft, events };
  };
  const failed = await run(async () => { throw new Error('数据库写入失败'); });
  assert.deepEqual(failed.draft, { modelId: 'gpt-x', label: '备用' });
  assert.deepEqual(failed.events.find(e => e[0] === 'error' && e[1]), ['error', '未保存，仍按上次的设置运行：数据库写入失败']);
  assert.deepEqual(failed.events.at(-1), ['saving', false]);
  const ok = await run(async () => ({}));
  assert.deepEqual(ok.draft, { modelId: '', label: '' });
  assert.ok(ok.events.some(e => e[0] === 'notice' && e[1] === '已清除备用模型'));
  assert.ok(!ok.events.some(e => e[0] === 'error' && e[1]));
});

test('安装确认弹层：Tab 在弹层内循环，外面的点击才关闭，触发按钮标明弹出对话框', async () => {
  const { trapTabTarget, isOutsidePress, CliInstallButton } = await vite.ssrLoadModule('/src/components/CliInstallButton.tsx');
  assert.equal(trapTabTarget(3, 2, false), 0);
  assert.equal(trapTabTarget(3, 0, true), 2);
  assert.equal(trapTabTarget(3, 1, false), null);
  assert.equal(trapTabTarget(3, 1, true), null);
  assert.equal(trapTabTarget(3, -1, false), 0);
  assert.equal(trapTabTarget(3, -1, true), 2);
  assert.equal(trapTabTarget(0, -1, false), null);
  const node = name => ({ name, contains: n => n === name || n === name + '-child' });
  const panel = node('panel'), trigger = node('trigger');
  assert.equal(isOutsidePress('panel-child', [panel, trigger]), false);
  assert.equal(isOutsidePress('trigger', [panel, trigger]), false);
  assert.equal(isOutsidePress('elsewhere', [panel, trigger]), true);
  assert.equal(isOutsidePress('elsewhere', [null, trigger]), true);
  const item = { id: 'codex', displayName: 'Codex', installMode: 'in-app', installCommand: 'npm i -g x' };
  const html = renderToStaticMarkup(createElement(CliInstallButton, { item, onInstall() {} }));
  assert.match(html, /aria-haspopup="dialog"/);
  assert.match(html, /aria-expanded="false"/);
});

test('模型输出里的图片和文件地址只在两个前缀下才带令牌去取', async () => {
  const { isTokenAssetPath, previewAsset } = await vite.ssrLoadModule('/src/components/LocalPreview.tsx');
  const { buildWorkspaceAssetUrl } = await vite.ssrLoadModule('/src/components/ChatMarkdown.tsx');
  const rel = buildWorkspaceAssetUrl('out/a.png', 's/1', 't1');
  assert.equal(rel, '/api/workspace/asset?path=out%2Fa.png&sessionId=s%2F1&threadId=t1');
  assert.equal(isTokenAssetPath(rel), true);
  assert.equal(buildWorkspaceAssetUrl('../a.png'), null);
  assert.equal(buildWorkspaceAssetUrl('/etc/passwd'), null);
  assert.equal(buildWorkspaceAssetUrl('file:///c:/a.png'), null);
  assert.equal(buildWorkspaceAssetUrl('http://127.0.0.1:3001/api/workspace/index'), 'http://127.0.0.1:3001/api/workspace/index');
  for (const ok of ['/api/uploads/s1/a.png', '/api/uploads/s%2F1/a%20b.png', '/api/workspace/asset?path=a.png']) {
    assert.equal(isTokenAssetPath(ok), true, ok);
  }
  for (const bad of [
    '/api/workspace/index', '/api/relay/probe', '/api/sessions', '/api/workspace/asset', '/api/workspace/asset?',
    '/api/uploads/', '/api/uploads/s1', '/api/uploads/s1/a/b', '/api/uploads/../sessions/x', '/api/uploads/s1/..',
    '/api/workspace/asset/../index?x=1', '/api/uploads/%2e%2e/x', '/api/uploads/s1/%2E%2E', '/api/./workspace/asset?path=a',
    '/api/uploads/s1/a.png#x', '/api/uploads/s1\\a.png', '/api/uploads/s1/a%5c.png', '//evil.example/api/uploads/s/a',
    '/API/uploads/s1/a.png', 'http://127.0.0.1:3001/api/uploads/s1/a.png', '/api/uploads/s1/a b.png',
  ]) assert.equal(isTokenAssetPath(bad), false, bad);
  // 不在两个前缀下的 /api/ 链接：拦下默认跳转，也不带令牌去取
  let calls = 0;
  globalThis.fetch = async () => { calls++; return Response.json({}); };
  let prevented = false;
  await previewAsset({ preventDefault() { prevented = true; }, currentTarget: { getAttribute: () => '/api/workspace/index?rebuild=1' } });
  assert.equal(prevented, true);
  assert.equal(calls, 0);
});
