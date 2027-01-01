import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { before, describe, it } from 'node:test';
import { suiteKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

describe('sessions, messages and uploads', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  let events: EventSocket<any>;
  let sessionId: string;
  before(async () => {
    kernel = ref.kernel;
    events = await kernel.ws<any>();
  });

  it('GET /api/bootstrap returns the active session for the configured workspace', async () => {
    const { status, body } = await kernel.api<any>('GET /api/bootstrap');
    assert.equal(status, 200);
    assert.equal(body.workspacePath, kernel.workspace);
    assert.equal(body.activeSession.session.workspacePath, kernel.workspace);
    assert.ok(body.agents.some((a: { id: string }) => a.id === 'claude'), 'stub claude is found on PATH');
    const timeline = await kernel.api<any>('GET /api/bootstrap', { query: { timeline: '1' } });
    assert.equal(timeline.status, 200);
  });

  it('POST /api/sessions creates a session (201) and broadcasts SESSION_UPDATED', async () => {
    const { status, body } = await kernel.api<any>('POST /api/sessions', { body: { title: '契约测试', workspacePath: kernel.workspace } });
    assert.equal(status, 201);
    sessionId = body.session.session.id;
    assert.equal(body.session.session.title, '契约测试');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId);
    const list = await kernel.api<any>('GET /api/sessions');
    assert.equal(list.status, 200);
    assert.ok(list.body.sessions.some((s: { id: string }) => s.id === sessionId));
  });

  it('GET /api/sessions/{id} returns the detail; unknown ids are 404 SESSION_NOT_FOUND', async () => {
    const found = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(found.status, 200);
    assert.equal(found.body.session.session.id, sessionId);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId }, query: { timeline: '1' } })).status, 200);
    const missing = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'no-such-session' } });
    assert.equal(missing.status, 404);
    assert.equal(missing.body.code, 'SESSION_NOT_FOUND');
  });

  it('PATCH /api/sessions/{id} renames and broadcasts; moving the workspace is 409', async () => {
    const renamed = await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { title: '改名' } });
    assert.equal(renamed.status, 200);
    assert.equal(renamed.body.session.title, '改名');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.title === '改名');
    const moved = await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { workspacePath: kernel.root } });
    assert.equal(moved.status, 409);
    assert.equal((await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id: 'no-such-session' }, body: { title: 'x' } })).status, 404);
  });

  it('PATCH /api/sessions/{id} title: trimmed, 1-100 code points, no control character, else 400 INVALID_SESSION', async () => {
    const patch = (title: unknown, id = sessionId) => kernel.api<any>('PATCH /api/sessions/{id}', { params: { id }, body: { title } });
    const saved = await patch('  标题校验 \t');
    assert.equal(saved.status, 200);
    assert.equal(saved.body.session.title, '标题校验');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.title === '标题校验');
    const updates = () => events.events.filter(e => e.type === 'SESSION_UPDATED' && e.session.id === sessionId).length;
    const before = updates();

    const refused: Array<[string, unknown]> = [
      ['empty', ''],
      ['only spaces', '   '],
      ['101 code points', 'a'.repeat(101)],
      ['101 emoji', '😀'.repeat(101)],
      ['line feed', '第一行\n第二行'],
      ['tab', 'a\tb'],
      ['U+0085', 'a\u0085b'],
      ['U+0085 at the end (not trimmed)', 'a\u0085'],
      ['U+007F', 'a\u007Fb'],
      ['U+0000', 'a\u0000b'],
    ];
    for (const [name, title] of refused) {
      const answer = await patch(title);
      assert.equal(answer.status, 400, name);
      assert.equal(answer.body.code, 'INVALID_SESSION', name);
      assert.ok(typeof answer.body.error === 'string' && answer.body.error.length > 0, name);
    }
    // Refused before the session is looked up.
    assert.equal((await patch('a\nb', 'no-such-session')).status, 400);
    const current = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(current.body.session.session.title, '标题校验', 'a refused title leaves the old one');

    const accepted: Array<[string, string, string]> = [
      ['exactly 100 code points', 'b'.repeat(100), 'b'.repeat(100)],
      ['100 code points after trimming', ` ${'c'.repeat(100)}\n`, 'c'.repeat(100)],
      ['100 emoji (200 UTF-16 units)', '😀'.repeat(100), '😀'.repeat(100)],
      ['U+FEFF and U+3000 at the ends are trimmed', '\uFEFF\u3000标题\uFEFF', '标题'],
    ];
    for (const [name, title, stored] of accepted) {
      const answer = await patch(title);
      assert.equal(answer.status, 200, name);
      assert.equal(answer.body.session.title, stored, name);
    }
    // The socket is ordered: once the last accepted rename has arrived, any event of a refused one would have too.
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.title === '标题');
    assert.equal(updates(), before + accepted.length, 'refused titles send no SESSION_UPDATED');
    const back = await patch('改名');
    assert.equal(back.status, 200);
  });

  it('POST /api/sessions title: an invalid title is 400 INVALID_SESSION; absent or blank keeps the default title', async () => {
    const count = (await kernel.api<any>('GET /api/sessions')).body.sessions.length;
    for (const title of ['a'.repeat(101), 'a\nb', 'a\u007F']) {
      const refused = await kernel.api<any>('POST /api/sessions', { body: { title, workspacePath: kernel.workspace } });
      assert.equal(refused.status, 400, JSON.stringify(title));
      assert.equal(refused.body.code, 'INVALID_SESSION');
    }
    assert.equal((await kernel.api<any>('GET /api/sessions')).body.sessions.length, count, 'nothing was created');
    const trimmed = await kernel.api<any>('POST /api/sessions', { body: { title: '  新会话\t', workspacePath: kernel.workspace } });
    assert.equal(trimmed.status, 201);
    assert.equal(trimmed.body.session.session.title, '新会话');
    const absent = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace } });
    const blank = await kernel.api<any>('POST /api/sessions', { body: { title: '   ', workspacePath: kernel.workspace } });
    assert.equal(absent.status, 201);
    assert.equal(blank.status, 201);
    assert.ok(absent.body.session.session.title.length > 0);
    assert.equal(blank.body.session.session.title, absent.body.session.session.title);
    for (const created of [trimmed, absent, blank]) {
      assert.equal((await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id: created.body.session.session.id } })).status, 200);
    }
  });

  it('draft: GET returns revision 0, PUT with the current revision saves, a stale revision is 409', async () => {
    const draft = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: sessionId } });
    assert.equal(draft.status, 200);
    const saved = await kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id: sessionId }, body: { revision: draft.body.revision, text: '草稿', attachmentIds: [] } });
    assert.equal(saved.status, 200);
    assert.equal(saved.body.revision, draft.body.revision + 1);
    const again = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: sessionId } });
    assert.equal(again.body.text, '草稿');
    const stale = await kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id: sessionId }, body: { revision: draft.body.revision, text: 'x', attachmentIds: [] } });
    assert.equal(stale.status, 409);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: 'no-such-session' } })).status, 404);
  });

  let messageId: string;
  it('POST /api/sessions/{id}/messages stores the user message (201) and broadcasts MESSAGE_ADDED', async () => {
    const empty = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '  ' } });
    assert.equal(empty.status, 400);
    assert.equal(empty.body.code, 'INVALID_MESSAGE');
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '你好，契约' } });
    assert.equal(sent.status, 201);
    messageId = sent.body.message.id;
    assert.equal(sent.body.message.type, 'USER_TEXT');
    await events.waitFor('MESSAGE_ADDED', e => e.message.id === messageId);
    const missing = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: 'no-such-session' }, body: { content: 'x' } });
    assert.equal(missing.status, 404);
  });

  it('timeline, original instruction, history search and message detail', async () => {
    const page = await kernel.api<any>('GET /api/sessions/{id}/timeline', { params: { id: sessionId } });
    assert.equal(page.status, 200);
    const both = await kernel.api<any>('GET /api/sessions/{id}/timeline', { params: { id: sessionId }, query: { before: 'a', after: 'b' } });
    assert.equal(both.status, 400);
    const instruction = await kernel.api<any>('GET /api/sessions/{id}/original-instruction', { params: { id: sessionId }, query: { runId: 'no-run' } });
    assert.equal(instruction.status, 200);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/original-instruction', { params: { id: sessionId } })).status, 400);
    const search = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: sessionId }, query: { q: '契约', limit: '5' } });
    assert.equal(search.status, 200);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: 'no-such-session' } })).status, 404);
    const longQ = 'ab'.repeat(26_000);
    const long = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: sessionId }, query: { q: longQ, limit: '5' } });
    assert.equal(long.status, 200);
    assert.equal(typeof long.body.total, 'number');
    const detail = await kernel.api<any>('GET /api/messages/{id}/detail', { params: { id: messageId }, query: { radius: '1' } });
    assert.equal(detail.status, 200);
    const unknown = await kernel.api<any>('GET /api/messages/{id}/detail', { params: { id: 'no-such-message' } });
    assert.equal(unknown.status, 404);
    assert.equal(unknown.body.code, 'MESSAGE_NOT_FOUND');
  });

  it('context packs, recoveries, project insights, pending deliveries, enabled skills', async () => {
    const packs = await kernel.api<any>('GET /api/sessions/{id}/context-packs', { params: { id: sessionId }, query: { limit: '5' } });
    assert.equal(packs.status, 200);
    assert.equal(packs.body.total, packs.body.packs.length);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/context-packs', { params: { id: 'no-such-session' } })).status, 404);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).status, 200);
    const withDeliveries = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    assert.equal(withDeliveries.status, 200);
    assert.ok(Array.isArray(withDeliveries.body.deliveries));
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: 'no-such-session' } })).status, 404);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/project-insights', { params: { id: sessionId } })).status, 200);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/project-insights', { params: { id: 'no-such-session' } })).status, 404);
    const pending = await kernel.api<any>('GET /api/deliveries/pending');
    assert.equal(pending.status, 200);
    assert.ok(Array.isArray(pending.body));
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/enabled-skills', { params: { id: sessionId } })).status, 200);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/enabled-skills', { params: { id: 'no-such-session' } })).status, 404);
  });

  it('uploads: multipart upload (201), download of the stored file, unknown file 404', async () => {
    const form = new FormData();
    form.append('file', new Blob(['hello contract\n'], { type: 'text/plain' }), 'note.txt');
    const uploaded = await kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id: sessionId }, rawBody: form });
    assert.equal(uploaded.status, 201);
    const attachment = uploaded.body.attachment;
    assert.equal(attachment.originalName, 'note.txt');
    assert.deepEqual(uploaded.body.attachments, [attachment]);
    const download = await kernel.api<any>('GET /api/uploads/{sessionId}/{filename}', { params: { sessionId, filename: attachment.filename } });
    assert.equal(download.status, 200);
    assert.equal(Buffer.from(download.body as ArrayBuffer).toString('utf8'), 'hello contract\n');
    const missing = await kernel.api<any>('GET /api/uploads/{sessionId}/{filename}', { params: { sessionId, filename: 'nothing.txt' } });
    assert.equal(missing.status, 404);
    assert.equal(missing.body.code, 'FILE_NOT_FOUND');
    const notForm = await kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id: sessionId }, rawBody: 'x', headers: { 'Content-Type': 'text/plain' } });
    assert.equal(notForm.status, 400);
  });

  it('POST /api/sessions/{id}/compact answers for an existing session, 404 otherwise', async () => {
    const compact = await kernel.api<any>('POST /api/sessions/{id}/compact', { params: { id: sessionId } });
    assert.equal(compact.status, 200);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/compact', { params: { id: 'no-such-session' } })).status, 404);
  });

  it('POST /api/sessions/{id}/stop-all answers ok and writes nothing when nothing is active', async () => {
    const before = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages.length;
    const from = events.events.length;
    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
    assert.equal(stopped.status, 200);
    assert.equal(stopped.body.ok, true);
    const after = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages;
    assert.equal(after.length, before, 'an idle stop-all writes no conversation message');
    const added = events.events.slice(from).filter(e => e.type === 'MESSAGE_ADDED' && e.message?.sessionId === sessionId);
    assert.equal(added.length, 0, 'an idle stop-all emits no MESSAGE_ADDED');
  });

  it('POST /api/sessions/{id}/stop-all resets stale EXECUTING with nothing active to IDLE without writing a message', async () => {
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '陈旧执行态', workspacePath: kernel.workspace } });
    assert.equal(created.status, 201);
    const staleId = created.body.session.session.id;
    const db = new DatabaseSync(dbPath(kernel.home));
    try {
      db.prepare("UPDATE sessions SET plan_status = 'EXECUTING' WHERE id = ?").run(staleId);
    } finally {
      db.close();
    }
    const beforeDetail = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: staleId } })).body.session;
    assert.equal(beforeDetail.session.planStatus, 'EXECUTING');
    const from = events.events.length;
    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: staleId } });
    assert.equal(stopped.status, 200);
    assert.equal(stopped.body.ok, true);
    await events.waitFor('SESSION_UPDATED', e => e.session.id === staleId && e.session.planStatus === 'IDLE');
    const afterDetail = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: staleId } })).body.session;
    assert.equal(afterDetail.session.planStatus, 'IDLE');
    assert.equal(afterDetail.messages.length, beforeDetail.messages.length, 'must write no stop message');
    const added = events.events.slice(from).filter(e => e.type === 'MESSAGE_ADDED' && e.message?.sessionId === staleId);
    assert.equal(added.length, 0, 'must emit no MESSAGE_ADDED');
    assert.equal((await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id: staleId } })).status, 200);
  });

  it('DELETE /api/sessions/{id} removes it; a second delete is 404', async () => {
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '待删除' } });
    const id = created.body.session.session.id;
    const deleted = await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id } });
    assert.equal(deleted.status, 200);
    assert.equal(deleted.body.ok, true);
    assert.equal((await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id } })).status, 404);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).status, 404);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
