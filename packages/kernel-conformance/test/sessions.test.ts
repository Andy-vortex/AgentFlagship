import assert from 'node:assert/strict';
import { before, describe, it } from 'node:test';
import { suiteKernel, type EventSocket, type Kernel } from '../src/kernel.js';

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

  it('POST /api/sessions/{id}/stop-all answers ok', async () => {
    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
    assert.equal(stopped.status, 200);
    assert.equal(stopped.body.ok, true);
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
