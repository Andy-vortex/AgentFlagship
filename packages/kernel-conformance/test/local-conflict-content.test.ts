import assert from 'node:assert/strict';
import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { id, openForWork, settled } from './local.js';
import { click, conflictContent, deliverWhile, memberIn, tree, tried } from './local-platform.js';

// Read-only conflict-content route: present, member-deleted, user-deleted and sensitive files,
// refusal of non-conflict paths and cross-session runs, and byte-for-byte immutability.

const SEEN_HEX = /^[0-9a-f]{64}$/;

describe('local folder projects: conflict-content read-only view', () => {
  it('returns both sides and seen for present, member-deleted, user-deleted and sensitive files, rejects misses, and never mutates the folder', { timeout: 300_000 }, traced(async t => {
    const p = await openForWork(t, {
      '冲突.txt': '第一版\n',
      '成员删了.txt': '原内容\n',
      '用户删了.txt': '原内容\n',
      '旁观.txt': '不动\n',
      'my-secret-notes.txt': 'note-old\n',
    });

    // Tick `my-secret-notes.txt` into the local project copy so a member can edit it and produce a sensitive conflict.
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const patched = await p.kernel.api<any>('PATCH /api/local-projects/{id}', { ...id(project), body: { include: ['my-secret-notes.txt'] } });
    assert.equal(patched.status, 200, JSON.stringify(patched.body));
    await p.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.project?.include?.includes('my-secret-notes.txt'));
    p.events.clear();
    assert.equal((await p.kernel.api('POST /api/local-projects/{id}/refresh', id(project))).status, 202);
    assert.equal((await settled(p, project.id)).status, 'READY');

    const run = await deliverWhile(p, {
      '冲突.txt': '成员版\n',
      '成员删了.txt': '待删\n',
      '用户删了.txt': '成员改了\n',
      'my-secret-notes.txt': 'note-member\n',
    }, async () => {
      rmSync(path.join(memberIn(p), '成员删了.txt'));
      writeFileSync(path.join(p.folder, '冲突.txt'), '用户版\n');
      writeFileSync(path.join(p.folder, '成员删了.txt'), '用户改了\n');
      rmSync(path.join(p.folder, '用户删了.txt'));
      writeFileSync(path.join(p.folder, 'my-secret-notes.txt'), 'note-user\n');
    });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.writeBack.state, 'conflict', JSON.stringify(receipt.writeBack));

    const before = tree(p.folder);

    // 1. Both sides present (plain UTF-8 text).
    const both = await conflictContent(p, run, '冲突.txt');
    assert.equal(both.status, 200, JSON.stringify(both.body));
    assert.equal(both.headers.get('cache-control'), 'no-store');
    assert.equal(both.body.path, '冲突.txt');
    assert.equal(both.body.canUseMember, true);
    assert.match(String(both.body.seen), SEEN_HEX);
    assert.equal(both.body.seenUnavailableReason, null);
    assert.deepEqual(both.body.user, {
      status: 'present',
      size: Buffer.byteLength('用户版\n'),
      content: '用户版\n',
      truncated: false,
      reason: null,
    });
    assert.deepEqual(both.body.member, {
      status: 'present',
      size: Buffer.byteLength('成员版\n'),
      content: '成员版\n',
      truncated: false,
      reason: null,
    });

    // 2. Member deleted, user modified.
    const memberGone = await conflictContent(p, run, '成员删了.txt');
    assert.equal(memberGone.status, 200, JSON.stringify(memberGone.body));
    assert.equal(memberGone.body.canUseMember, true);
    assert.match(String(memberGone.body.seen), SEEN_HEX);
    assert.equal(memberGone.body.user.status, 'present');
    assert.equal(memberGone.body.user.content, '用户改了\n');
    assert.equal(memberGone.body.member.status, 'absent');
    assert.equal(memberGone.body.member.content, null);
    assert.ok(memberGone.body.member.reason);

    // 3. User deleted, member modified.
    const userGone = await conflictContent(p, run, '用户删了.txt');
    assert.equal(userGone.status, 200, JSON.stringify(userGone.body));
    assert.equal(userGone.body.canUseMember, true);
    assert.match(String(userGone.body.seen), SEEN_HEX);
    assert.equal(userGone.body.user.status, 'absent');
    assert.equal(userGone.body.user.content, null);
    assert.ok(userGone.body.user.reason);
    assert.equal(userGone.body.member.status, 'present');
    assert.equal(userGone.body.member.content, '成员改了\n');

    // 4. Sensitive file: contents omitted, reason shown, seen still issued.
    const sensitive = await conflictContent(p, run, 'my-secret-notes.txt');
    assert.equal(sensitive.status, 200, JSON.stringify(sensitive.body));
    assert.equal(sensitive.body.canUseMember, true);
    assert.match(String(sensitive.body.seen), SEEN_HEX);
    assert.equal(sensitive.body.user.status, 'present');
    assert.equal(sensitive.body.user.content, null);
    assert.match(String(sensitive.body.user.reason), /不在这里显示/);
    assert.equal(sensitive.body.member.status, 'present');
    assert.equal(sensitive.body.member.content, null);
    assert.match(String(sensitive.body.member.reason), /不在这里显示/);

    // 5. Paths not on the conflict list -> 404 CONFLICT_FILE_NOT_FOUND.
    for (const badPath of ['旁观.txt', '../outside']) {
      const miss = await conflictContent(p, run, badPath);
      assert.deepEqual([miss.status, miss.body.code], [404, 'CONFLICT_FILE_NOT_FOUND'], `${badPath}: ${JSON.stringify(miss.body)}`);
    }

    // 6. Run accessed through another session -> 404 RUN_NOT_FOUND.
    const otherSession = (await p.kernel.api<any>('POST /api/sessions', { body: { title: '另一个会话', workspacePath: p.folder } })).body.session.session.id;
    const wrongSession = await p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}/conflict-content',
      { params: { id: otherSession, runId: run }, body: { path: '冲突.txt' } });
    assert.deepEqual([wrongSession.status, wrongSession.body.code], [404, 'RUN_NOT_FOUND'], JSON.stringify(wrongSession.body));

    // User folder bytes are completely unchanged after all read-only calls.
    assert.deepEqual(tree(p.folder), before);
    assert.equal((await click(p, run, 'end')).status, 200);
  }));
});
