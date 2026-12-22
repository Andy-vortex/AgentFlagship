import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { GOAL, requestPlan, startFlowKernel, task } from '../src/flow.js';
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
