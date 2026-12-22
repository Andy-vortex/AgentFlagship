import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { GOAL, TEST_SCRIPT, approveNextPlan, kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, waitForDelivery, type FlowKernel, type Script } from '../src/flow.js';
import { startKernel, type EventSocket, type Kernel } from '../src/kernel.js';

// Folders that are not Git repositories, opened as projects through an internal copy
// (docs/kernel-contract/README.md "Local folder projects"). Every response and event is checked
// against openapi.yaml and ws/server-events.schema.json by the launcher.

interface World { kernel: Kernel; events: EventSocket<any>; folder: string }

const textHash = createHash('sha256').update('the text the user saw').digest('hex');
const id = (project: { id: string }) => ({ params: { id: project.id } });

async function open(t: TestContext, files: Record<string, string>, env: Record<string, string> = {}): Promise<World> {
  const kernel = await startKernel(t, { env });
  const folder = path.join(kernel.root, '我的 资料');
  for (const [rel, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(folder, rel)), { recursive: true });
    writeFileSync(path.join(folder, rel), text);
  }
  return { kernel, events: await kernel.ws<any>(), folder };
}

/** Every entry of the folder with its size, modification time and content. */
function snapshot(folder: string): string[] {
  return (readdirSync(folder, { recursive: true }) as string[]).sort().map(rel => {
    const file = path.join(folder, rel);
    const stat = lstatSync(file);
    return [rel, stat.mtimeMs, stat.isFile() ? readFileSync(file, 'base64') : 'dir'].join('|');
  });
}

/** The next event that shows the project idle; call `w.events.clear()` before the request that starts the work. */
async function settled(w: World, projectId: string): Promise<any> {
  return (await w.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.id === projectId && e.project?.progress === null, 60_000)).project;
}

async function importFolder(w: World): Promise<any> {
  w.events.clear();
  const created = await w.kernel.api<any>('POST /api/local-projects', { body: { path: w.folder, consent: { accepted: true, textHash } } });
  assert.equal(created.status, 202, JSON.stringify(created.body));
  return settled(w, created.body.project.id);
}

const copyOf = (w: World, project: { id: string }) => path.join(w.kernel.home, '.agenthub', 'local', project.id);

interface Work extends World { kernel: FlowKernel; sessionId: string; mirror: string }

/** Every file of the folder with its text. */
const contents = (folder: string): Record<string, string> => Object.fromEntries((readdirSync(folder, { recursive: true }) as string[])
  .filter(rel => lstatSync(path.join(folder, rel)).isFile()).map(rel => [rel.replaceAll('\\', '/'), readFileSync(path.join(folder, rel), 'utf8')]));

const recoveryOf = async (p: Work, run: string): Promise<any> => until(async () =>
  ((await p.kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: p.sessionId } })).body as any[]).find(r => r.runId === run), 'recovery of ' + run);

/** An imported folder with a session, checks and reviews allowed, and its `test` command agreed to. */
async function openForWork(t: TestContext, files: Record<string, string>): Promise<Work> {
  const kernel = await startFlowKernel(t);
  const made = path.join(kernel.root, '我的 资料');
  mkdirSync(made);
  const folder = realpathSync.native(made);
  writeFileSync(path.join(folder, 'package.json'), JSON.stringify({ name: 'local', private: true, scripts: { test: TEST_SCRIPT } }));
  for (const [rel, text] of Object.entries(files)) writeFileSync(path.join(folder, rel), text);
  const w: World = { kernel, events: await kernel.ws<any>(), folder };
  const project = await importFolder(w);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(folder) })).status, 200);
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '写回', workspacePath: folder } });
  const p: Work = { ...w, kernel, sessionId: created.body.session.session.id, mirror: path.join(copyOf(w, project), 'mirror') };
  // The first run stops before the unknown command; it keeps the copy until it is ended.
  const before = contents(folder);
  const first = await deliver(p, { 'first.txt': '第一次\n' });
  await waitForDelivery(kernel, p.sessionId, first, ['CHECK_PERMISSION']);
  const asked = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: folder } })).body.requests.find((r: any) => r.status === 'pending');
  assert.ok(asked, 'the command was not asked about');
  assert.equal((await kernel.api('POST /api/workspace-commands/{id}/decision', { params: { id: asked.id }, body: { decision: 'approve', contentHash: asked.contentHash } })).status, 200);
  const shown = await recoveryOf(p, first);
  const ended = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: first },
    body: { action: 'end', revision: shown.revision, expectedSha: shown.expectedSha, idempotencyKey: 'end' } });
  assert.equal(ended.status, 200, JSON.stringify(ended.body));
  assert.deepEqual(contents(folder), before, 'a run that did not pass reached the folder');
  return p;
}

/** One approved plan whose member writes `files`; `meanwhile` runs while the member works. Returns the run id. */
async function deliver(p: Work, files: Record<string, string>, meanwhile?: () => Promise<void>): Promise<string> {
  const [first] = Object.keys(files);
  const scope = [...new Set(Object.keys(files).map(f => f.includes('/') ? f.slice(0, f.indexOf('/')) : f))];
  const script: Script = {
    plan: { tasks: [task('one', first, { writeScope: scope })] }, review: { verdict: 'PASS' },
    workers: [{ match: '任务标题: 写入 ' + first, write: files, lines: ['已写入'], ...(meanwhile ? { waitForFile: 'go' } : {}) }],
  };
  p.kernel.setScript(script);
  const calls = p.kernel.calls().filter(c => c.event === 'worker').length;
  const run = await approveNextPlan(p.kernel, p.events, p.sessionId);
  if (meanwhile) {
    await until(() => p.kernel.calls().filter(c => c.event === 'worker').length > calls, 'the member to start');
    await meanwhile();
    writeFileSync(path.join(p.kernel.root, 'go'), '');
  }
  return run;
}

describe('local folder projects', () => {
  it('inspects, imports, ticks a sensitive file, refreshes and deletes without touching the folder', async t => {
    const w = await open(t, { '说明.txt': 'hello\r\n', 'src/a.js': 'a', '.env': 'KEY=1', 'my-secret-notes.txt': 'note' });
    const before = snapshot(w.folder);
    const seen = await w.kernel.api<any>('POST /api/local-projects/inspect', { body: { path: w.folder } });
    assert.deepEqual([seen.status, seen.body.kind, seen.body.gitAvailable, seen.body.project], [200, 'localFolder', true, null]);
    assert.deepEqual([seen.body.volume.writeBack, seen.body.volume.freeBytes, seen.body.volume.enough], ['unknown', null, null]);
    assert.ok(!existsSync(path.join(w.kernel.home, '.agenthub', 'local')), 'inspecting writes nothing');

    const project = await importFolder(w);
    assert.deepEqual([project.status, project.hasCopy, project.path], ['READY', true, realpathSync.native(w.folder)]);
    const mirror = path.join(copyOf(w, project), 'mirror');
    assert.equal(readFileSync(path.join(mirror, '说明.txt'), 'utf8'), 'hello\r\n');
    assert.ok(!existsSync(path.join(mirror, '.env')) && !existsSync(path.join(mirror, 'my-secret-notes.txt')));
    const detail = await w.kernel.api<any>('GET /api/local-projects/{id}', id(project));
    assert.deepEqual(detail.body.report.leftOut.sensitive, { total: 2, items: [{ path: '.env' }, { path: 'my-secret-notes.txt' }], include: 'tick' });
    const again = await w.kernel.api<any>('POST /api/local-projects/inspect', { body: { path: w.folder } });
    assert.equal(again.body.project.id, project.id);

    const patched = await w.kernel.api<any>('PATCH /api/local-projects/{id}', { ...id(project), body: { include: ['my-secret-notes.txt'] } });
    assert.deepEqual([patched.status, patched.body.project.include], [200, ['my-secret-notes.txt']]);
    // The PATCH announces the project once; wait for that, so the next idle event is the refresh's.
    await w.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.project?.include.length === 1);
    w.events.clear();
    assert.equal((await w.kernel.api('POST /api/local-projects/{id}/refresh', id(project))).status, 202);
    assert.equal((await settled(w, project.id)).status, 'READY');
    assert.equal(readFileSync(path.join(mirror, 'my-secret-notes.txt'), 'utf8'), 'note');
    assert.ok(!existsSync(path.join(mirror, '.env')));

    const listed = await w.kernel.api<any>('GET /api/local-projects');
    assert.deepEqual(listed.body.projects.map((p: { id: string }) => p.id), [project.id]);
    assert.equal((await w.kernel.api('POST /api/local-projects/{id}/cancel', id(project))).status, 200);
    assert.equal((await w.kernel.api('DELETE /api/local-projects/{id}', id(project))).status, 200);
    await w.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.id === project.id && e.project === null);
    assert.ok(!existsSync(copyOf(w, project)));
    assert.equal((await w.kernel.api('GET /api/local-projects/{id}', id(project))).status, 404);
    assert.deepEqual(snapshot(w.folder), before);
  });

  it('asks before a large folder, takes one answer for its size, asks again when it grew, and refuses one past the limits', async t => {
    const w = await open(t, { 'a.txt': 'a', 'b.txt': 'b' }, { AGENTHUB_LOCAL_TEST_FILE_LIMITS: '1,4' });
    const project = await importFolder(w);
    assert.deepEqual([project.status, project.ask.files, existsSync(copyOf(w, project))], ['NEEDS_APPROVAL', 2, false]);
    const answer = (ask: { id: string }) =>
      w.kernel.api<any>('POST /api/local-projects/{id}/answer', { ...id(project), body: { askId: ask.id, accepted: true, textHash } });
    assert.equal((await answer({ id: 'made-up' })).body.code, 'LOCAL_PROJECT_ASK_GONE');
    w.events.clear();
    assert.equal((await answer(project.ask)).status, 202);
    assert.equal((await settled(w, project.id)).status, 'READY');
    const used = await answer(project.ask);
    assert.deepEqual([used.status, used.body.code], [409, 'LOCAL_PROJECT_ASK_GONE']);

    const refresh = async () => {
      w.events.clear();
      assert.equal((await w.kernel.api('POST /api/local-projects/{id}/refresh', id(project))).status, 202);
      return settled(w, project.id);
    };
    writeFileSync(path.join(w.folder, 'a.txt'), 'A');
    const same = await refresh();
    assert.deepEqual([same.status, same.ask], ['READY', null], 'no larger than what the user agreed to');
    assert.equal(readFileSync(path.join(copyOf(w, project), 'mirror', 'a.txt'), 'utf8'), 'A');
    writeFileSync(path.join(w.folder, 'c.txt'), 'c');
    const grown = await refresh();
    assert.deepEqual([grown.status, grown.ask.files], ['NEEDS_APPROVAL', 3]);

    writeFileSync(path.join(w.folder, 'd.txt'), 'd');
    writeFileSync(path.join(w.folder, 'e.txt'), 'e');
    const refused = await refresh();
    assert.deepEqual([refused.status, refused.ask, refused.problem.code], ['TOO_LARGE', null, 'LOCAL_PROJECT_TOO_LARGE']);
  });

  it('plans in the internal copy: the supervisor never works in the folder, and the copy is brought up to date first', async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] }, reply: { text: '你好。' } } });
    const folder = path.join(kernel.root, '我的 资料');
    mkdirSync(folder);
    writeFileSync(path.join(folder, 'a.txt'), 'a');
    writeFileSync(path.join(folder, '.env'), 'KEY=1');
    const w: World = { kernel, events: await kernel.ws<any>(), folder };
    const project = await importFolder(w);
    writeFileSync(path.join(folder, 'a.txt'), 'written after the import');
    const before = snapshot(folder);
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '规划', workspacePath: folder } });
    assert.equal(created.status, 201);
    const sessionId = created.body.session.session.id;

    const card = await requestPlan(kernel, w.events, sessionId, GOAL);
    const mirror = path.join(copyOf(w, project), 'mirror');
    assert.equal(readFileSync(path.join(mirror, 'a.txt'), 'utf8'), 'written after the import');
    const { planId } = card.message.planPayload;
    w.events.clear();
    const revised = await kernel.api('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId }, body: { planId, messageId: card.message.id, feedback: '拆得更细一些' } });
    assert.ok(revised.status < 300, JSON.stringify(revised.body));
    await w.events.waitFor('MESSAGE_UPDATED', e => e.message.planPayload?.revisionCount === 1 && e.message.planPayload.status === 'PENDING', 60_000);

    const supervisors = kernel.calls().filter(c => c.role === 'supervisor' && c.event === 'plan');
    assert.equal(supervisors.length, 2, JSON.stringify(kernel.calls()));
    for (const call of supervisors) assert.equal(realpathSync.native(String(call.cwd)), realpathSync.native(mirror));
    assert.deepEqual(kernel.calls().filter(c => path.resolve(String(c.cwd)) === path.resolve(folder)), []);
    assert.ok(!existsSync(path.join(mirror, '.env')));
    assert.deepEqual(snapshot(folder), before);
  });

  it('compacts a conversation from the internal copy, never in the folder', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { reply: { text: '你好。' } } });
    const folder = path.join(kernel.root, '我的 资料');
    mkdirSync(folder);
    writeFileSync(path.join(folder, 'a.txt'), 'a');
    const w: World = { kernel, events: await kernel.ws<any>(), folder };
    const project = await importFolder(w);
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '压缩', workspacePath: folder } });
    const sessionId = created.body.session.session.id;
    for (const content of ['你好', '再问候一次', '第三次问候', '第四次问候']) {
      const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content } });
      await w.events.waitFor('MESSAGE_UPDATED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK' &&
        e.message.streaming === false && e.message.timestamp >= sent.body.message.timestamp, 60_000);
    }
    const checkpoint = '## 1. 用户目标与关键请求\n- 指挥官多次问候主控\n## 5. 待跟进事项\n- 暂无';
    kernel.setScript({ reply: { text: checkpoint } });
    const before = kernel.calls().length;
    const compacted = await kernel.api<any>('POST /api/sessions/{id}/compact', { params: { id: sessionId } });
    assert.deepEqual([compacted.status, compacted.body.compacted, compacted.body.rollingSummary], [200, true, checkpoint]);
    const calls = kernel.calls().slice(before);
    assert.ok(calls.some(c => c.role === 'supervisor'), JSON.stringify(calls));
    const mirror = realpathSync.native(path.join(copyOf(w, project), 'mirror'));
    for (const call of calls) assert.equal(realpathSync.native(String(call.cwd)), mirror);
  });

  it('writes a passed result into the folder after the approval, and takes it back on the user\'s click', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\r\n', '别的.txt': '别的\n' });
    const before = contents(p.folder);
    const written = { '说明.txt': '成员写的\r\n', 'src/新.txt': '新建的\n' };
    const run = await deliver(p, written, async () => { writeFileSync(path.join(p.folder, '别的.txt'), '用户同期改的\n'); });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED', 'AWAITING_MERGE', 'REWORK', 'INTERRUPTED']) as any;
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt) + kernelLogTail(p.kernel));
    const now = { ...before, ...written, '别的.txt': '用户同期改的\n' };
    assert.deepEqual(contents(p.folder), now);
    assert.deepEqual([receipt.targetKind, receipt.canCheck, receipt.writeBack.state, receipt.writeBack.undoAvailable], ['localFolder', false, 'written', true]);
    assert.deepEqual(receipt.writeBack.userChangedElsewhere, ['别的.txt']);
    assert.match(receipt.writeBack.message, /^已写回你的文件夹：改了 1 个文件、新建 1 个。/u);
    assert.equal(readFileSync(path.join(p.mirror, '说明.txt'), 'utf8'), '成员写的\r\n');

    const undo = (body: Record<string, unknown>) =>
      p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo', { params: { id: p.sessionId, runId: run }, body });
    const stale = await undo({ revision: receipt.revision, writeBackId: 'wb-other' });
    assert.deepEqual([stale.status, stale.body.code], [409, 'WRITEBACK_UNDO_FAILED']);
    const undone = await undo({ revision: receipt.revision, writeBackId: receipt.writeBack.id });
    assert.deepEqual([undone.status, undone.body.duplicate, undone.body.writeBack?.undo?.state], [200, false, 'undone'], JSON.stringify(undone.body));
    assert.deepEqual(contents(p.folder), { ...before, '别的.txt': '用户同期改的\n' });
    assert.ok(!existsSync(path.join(p.folder, 'src')));
    assert.deepEqual(p.events.invalid.map(e => e.message), []);
  });

  it('never writes over a file the user changed too; the user may choose the member\'s version', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const run = await deliver(p, { '说明.txt': '成员写的\n' }, async () => { writeFileSync(path.join(p.folder, '说明.txt'), '用户写的\n'); });
    await waitForDelivery(p.kernel, p.sessionId, run, ['AWAITING_MERGE', 'TARGET_CHANGED', 'MERGED']);
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    const shown = await recoveryOf(p, run);
    assert.deepEqual([shown.targetKind, shown.writeBack.state, shown.writeBack.conflicts], ['localFolder', 'conflict', [{ path: '说明.txt', text: '你也改了它' }]]);
    assert.ok(shown.actions.includes('publish') && shown.actions.includes('overwrite'), JSON.stringify(shown.actions));
    const click = async (action: 'publish' | 'overwrite') => {
      const preview = await recoveryOf(p, run);
      return p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
        body: { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: action + preview.revision } });
    };
    const refused = await click('publish');
    assert.deepEqual([refused.status, refused.body.code], [409, 'WRITEBACK_CONFLICT']);
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    // The result waits, so the project cannot be deleted in passing.
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const deleting = await p.kernel.api<any>('DELETE /api/local-projects/{id}', id(project));
    assert.deepEqual([deleting.status, deleting.body.code], [409, 'LOCAL_PROJECT_UNMERGED']);
    assert.equal((await click('overwrite')).status, 200);
    assert.equal(contents(p.folder)['说明.txt'], '成员写的\n');
    const merged = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
    assert.ok(readdirSync(merged.writeBack.replaced, { recursive: true }).length > 0, 'the user\'s version was kept');
  });

  it('finishes a write-back that was killed in the middle at the next start', { timeout: 900_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const many = Object.fromEntries(Array.from({ length: 150 }, (_, i) => [`src/f${i}.txt`, `第 ${i} 个\n`]));
    const run = await deliver(p, { '说明.txt': '成员写的\n', ...many });
    const there = () => existsSync(path.join(p.folder, 'src')) ? readdirSync(path.join(p.folder, 'src')).filter(f => /^f\d+\.txt$/u.test(f)).length : 0;
    const journals = path.join(p.mirror, '..', 'journal');
    const open = () => existsSync(journals) && readdirSync(journals).length > 0;
    // No pause between the looks: the kernel is killed while it writes.
    const deadline = Date.now() + 300_000;
    while (!(open() && there() > 0)) {
      if (Date.now() > deadline) throw new Error('nothing was written' + kernelLogTail(p.kernel));
      await new Promise(resolve => setImmediate(resolve));
    }
    process.kill(p.kernel.pid, 'SIGKILL');
    await p.kernel.exited;
    const half = there();
    assert.ok(half < 150 && open(), `killed too late: ${half} files`);

    const second = await startFlowKernel(t, { reuse: { root: p.kernel.root, home: p.kernel.home, workspace: p.kernel.workspace } });
    const receipt = await waitForDelivery(second, p.sessionId, run, ['MERGED']) as any;
    assert.deepEqual(contents(p.folder), { 'package.json': contents(p.folder)['package.json'], '说明.txt': '成员写的\n', ...many });
    assert.deepEqual([receipt.writeBack.state, receipt.writeBack.completedAfterRestart, open()], ['written', true, false]);
    assert.match(receipt.writeBack.message, /上次写回被中断/u);
    assert.equal(readFileSync(path.join(p.mirror, 'src', 'f149.txt'), 'utf8'), '第 149 个\n');
    const undone = await second.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo', { params: { id: p.sessionId, runId: run },
      body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual([contents(p.folder)['说明.txt'], there()], ['第一版\n', 0]);
  });

  it('leaves Git projects alone', async t => {
    const w = await open(t, { '.git/HEAD': 'ref: refs/heads/main\n', 'sub/a.txt': 'a' });
    for (const folder of [w.folder, path.join(w.folder, 'sub')]) {
      assert.equal((await w.kernel.api<any>('POST /api/local-projects/inspect', { body: { path: folder } })).body.kind, 'git');
      const refused = await w.kernel.api<any>('POST /api/local-projects', { body: { path: folder, consent: { accepted: true, textHash } } });
      assert.deepEqual([refused.status, refused.body.code], [409, 'LOCAL_FOLDER_IS_GIT']);
    }
    assert.ok(!existsSync(path.join(w.kernel.home, '.agenthub', 'local')));
  });
});
