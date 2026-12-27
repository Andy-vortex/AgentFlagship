import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { operation } from '../src/contract.js';
import { startKernel } from '../src/kernel.js';
import { LATEST_SCHEMA_VERSION } from '../src/world-db.js';

const posix = process.platform !== 'win32';
const mode = (file: string) => statSync(file).mode & 0o777;

describe('WebSocket subscription and resume', () => {
  it('SUBSCRIBE_SESSION with resume sends one SESSION_RESUMED snapshot to that socket only', async t => {
    const kernel = await startKernel(t);
    const boot = await kernel.api<any>('GET /api/bootstrap');
    const sessionId = boot.body.activeSession.session.id;
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '恢复测试' } });
    const resuming = await kernel.ws<any>();
    const bystander = await kernel.ws<any>();
    resuming.send({ type: 'SUBSCRIBE_SESSION', sessionId, resume: true });
    const resumed = await resuming.waitFor('SESSION_RESUMED');
    assert.equal(resumed.sessionId, sessionId);
    assert.equal(resumed.detail.session.id, sessionId);
    assert.ok(resumed.detail.messages.some((m: { id: string }) => m.id === sent.body.message.id));
    // Only the first resume on a socket gets a snapshot; a heartbeat re-subscribe does not.
    resuming.send({ type: 'SUBSCRIBE_SESSION', sessionId, resume: true });
    // Frames the kernel cannot use are ignored and the socket stays open.
    resuming.sendRawText('not json');
    resuming.sendRawText(JSON.stringify({ type: 'NO_SUCH_MESSAGE' }));
    resuming.send({ type: 'PTY_INPUT', threadId: 'no-such-thread', data: 'x' });
    resuming.send({ type: 'PTY_RESIZE', threadId: 'no-such-thread', cols: 80, rows: 24 });
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '广播' } });
    const id = created.body.session.session.id;
    await resuming.waitFor('SESSION_UPDATED', e => e.session.id === id);
    await bystander.waitFor('SESSION_UPDATED', e => e.session.id === id);
    assert.equal(resuming.events.filter(e => e.type === 'SESSION_RESUMED').length, 1);
    assert.equal(bystander.events.filter(e => e.type === 'SESSION_RESUMED').length, 0);
    assert.deepEqual([...resuming.invalid, ...bystander.invalid].map(e => e.message), []);
  });

  it('resume for an unknown session answers with detail null', async t => {
    const kernel = await startKernel(t);
    const socket = await kernel.ws<any>();
    socket.send({ type: 'SUBSCRIBE_SESSION', sessionId: 'no-such-session', resume: true });
    const resumed = await socket.waitFor('SESSION_RESUMED');
    assert.equal(resumed.detail, null);
  });
});

describe('process and data directory', () => {
  it('ready file is owner-only; data directory and database are private; SIGTERM ends the process', async t => {
    const kernel = await startKernel(t);
    await kernel.api<any>('POST /api/providers', { body: { name: '密钥', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', apiKey: 'sk-at-rest', models: ['m'] } });
    const data = path.join(kernel.home, '.agenthub');
    assert.ok(existsSync(path.join(data, 'history.db')));
    assert.ok(existsSync(path.join(data, 'secret.key')), 'a stored API key creates the key file');
    const readyFiles = readdirSync(path.join(kernel.root, 'ready'));
    assert.equal(readyFiles.length, 1);
    if (posix) {
      assert.equal(mode(path.join(kernel.root, 'ready', readyFiles[0])), 0o600);
      assert.equal(mode(data), 0o700);
      assert.equal(mode(path.join(data, 'history.db')), 0o600);
      assert.equal(mode(path.join(data, 'secret.key')), 0o600);
    }
    const code = await kernel.stop();
    if (posix) assert.equal(code, 0, 'SIGTERM is a clean shutdown\n' + kernel.output());
    const db = new DatabaseSync(path.join(data, 'history.db'), { readOnly: true });
    try {
      const row = db.prepare("SELECT api_key FROM providers WHERE name = '密钥'").get() as { api_key: string };
      assert.match(row.api_key, /^afsec:v1:[A-Za-z0-9_-]+$/, 'keys are sealed at rest');
      assert.ok(!row.api_key.includes('sk-at-rest'));
    } finally { db.close(); }
  });

  it('a second start on the same home keeps sessions and memories, at the documented schema version', async t => {
    const first = await startKernel(t);
    const created = await first.api<any>('POST /api/sessions', { body: { title: '重启后仍在' } });
    const id = created.body.session.session.id;
    await first.api<any>('POST /api/memories', { body: { workspacePath: first.workspace, ruleSummary: '重启记忆' } });
    await first.api<any>('PUT /api/external-sources/{id}', { params: { id: 'codex' }, body: { granted: true } });
    await first.stop();
    const db = new DatabaseSync(path.join(first.home, '.agenthub', 'history.db'), { readOnly: true });
    try {
      assert.equal(Number((db.prepare('PRAGMA user_version').get() as { user_version: number }).user_version), LATEST_SCHEMA_VERSION);
      const versions = db.prepare('SELECT version FROM schema_migrations ORDER BY version').all().map(r => Number((r as { version: number }).version));
      assert.deepEqual(versions, Array.from({ length: LATEST_SCHEMA_VERSION }, (_, i) => i + 1));
      const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all().map(r => (r as { name: string }).name);
      const world = ['world_profile', 'member_profiles', 'world_ledger', 'world_balances', 'world_owned_items', 'member_equipment'];
      for (const table of ['external_source_consents', 'workspace_command_approvals']) assert.ok(tables.includes(table), table);
      for (const table of world) assert.equal(tables.includes(table), true, table);
      assert.ok(tables.includes('local_projects'), 'local_projects');
      assert.ok(tables.includes('world_quarantine'), 'world_quarantine');
    } finally { db.close(); }
    const second = await startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
    const found = await second.api<any>('GET /api/sessions/{id}', { params: { id } });
    assert.equal(found.status, 200);
    assert.equal(found.body.session.session.title, '重启后仍在');
    const memories = await second.api<any>('GET /api/memories', { query: { workspacePath: first.workspace } });
    assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '重启记忆'));
    const sources = await second.api<any>('GET /api/external-sources');
    assert.equal(sources.body.sources.find((s: { id: string }) => s.id === 'codex').granted, true, 'consent survives a restart');
    assert.notEqual(second.token, first.token, 'every start has a new session token');
  });

  it('what a member left in its work tree outlives a lost database, and a start deletes no work tree', async t => {
    const first = await startKernel(t);
    await first.stop();
    const reuse = { root: first.root, home: first.home, workspace: first.workspace };
    const data = path.join(first.home, '.agenthub');
    const git = (cwd: string, ...args: string[]) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false', ...args], { cwd, stdio: 'pipe', windowsHide: true });
    const repo = path.join(first.root, 'member-project');
    mkdirSync(repo);
    git(repo, 'init', '-q', '-b', 'main');
    writeFileSync(path.join(repo, 'a.txt'), 'a\n');
    git(repo, 'add', '-A');
    git(repo, 'commit', '-q', '-m', 'first');
    const member = (session: string, thread: string) => {
      const dir = path.join(data, 'worktrees', session, thread);
      git(repo, 'worktree', 'add', '-q', '-b', 'agentoffice/' + thread, dir, 'HEAD');
      return dir;
    };
    const worked = member('gone', 'thr_worked');
    const untouched = member('gone', 'thr_untouched');
    const stopped = member('gone', 'thr_stopped');
    // As a stop in the middle of a look at it leaves it.
    renameSync(stopped, stopped + '.af-probe-1-0');
    writeFileSync(path.join(worked, 'result.txt'), 'not committed\n');
    type Entry = { path: string; nowAt?: string; state: string; why: string; foundAt: number };
    const list = path.join(data, 'worktree-leftovers.json');
    const all = () => (existsSync(list) ? (JSON.parse(readFileSync(list, 'utf8')).entries as Entry[]) : []);
    const entry = (dir: string) => all().find(e => path.normalize(e.path) === path.normalize(dir));
    // The line comes last, when the list is written.
    const told = async (kernel: Awaited<ReturnType<typeof startKernel>>, many: number) => {
      const deadline = Date.now() + 60_000;
      while (Date.now() < deadline) {
        const lines = (await kernel.api<any>('GET /api/logs/recent')).body.lines.map((line: string) => JSON.parse(line));
        const line = lines.find((l: any) => l.pid === kernel.pid && l.component === 'WORKTREE' && l.message.includes('不再使用的成员工作目录'));
        if (line) return assert.ok(line.message.startsWith(`发现 ${many} 个不再使用的成员工作目录，没有动它们，清单在 `), line.message);
        await new Promise(done => setTimeout(done, 100));
      }
      return assert.fail('the log says nothing about left-over work trees');
    };
    const branches = () => execFileSync('git', ['worktree', 'list', '--porcelain'], { cwd: repo, encoding: 'utf8', windowsHide: true });
    const before = branches();

    for (const name of readdirSync(data).filter(n => n.startsWith('history.db'))) rmSync(path.join(data, name));
    const second = await startKernel(t, { reuse });
    await told(second, 3);
    for (const dir of [worked, untouched]) assert.match(entry(dir)!.why, /数据库可能丢了或换过/);
    assert.ok(existsSync(path.join(worked, 'result.txt')) && existsSync(untouched));
    const found = entry(worked)!.foundAt;
    const session = (await second.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    await second.stop();

    // Now the database knows a session with a work tree: the folders of the others are left over still.
    const known = member(session, 'thr_known');
    const third = await startKernel(t, { reuse });
    await told(third, 3);
    assert.equal(all().length, 3, 'each of them once');
    assert.equal(entry(worked)!.why, '数据库里没有它的对话');
    assert.equal(entry(worked)!.foundAt, found);
    assert.equal(path.normalize(entry(stopped)!.nowAt!), path.normalize(stopped + '.af-probe-1-0'));
    assert.ok(existsSync(path.join(worked, 'result.txt')));
    assert.ok(existsSync(untouched), 'nobody said that it may go');
    assert.ok(existsSync(stopped + '.af-probe-1-0'));
    for (const line of before.trim().split(/\r?\n/)) assert.ok(branches().includes(line), line);
    assert.ok(existsSync(known));
  });
});

describe('static UI', () => {
  it('serves index.html with its CSP, the preview page with its own CSP, and never serves /api or /ws', async t => {
    const ui = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-ui-')));
    t.after(() => rmSync(ui, { recursive: true, force: true }));
    const inline = 'window.__boot = 1;';
    writeFileSync(path.join(ui, 'index.html'), `<!doctype html><html><head><script>${inline}</script><script src="/app.js"></script></head><body></body></html>`);
    writeFileSync(path.join(ui, 'preview-frame.html'), '<!doctype html><html><body></body></html>');
    writeFileSync(path.join(ui, 'app.js'), 'console.log(1);');
    mkdirSync(path.join(ui, 'assets'));
    assert.deepEqual(operation('GET /{uiPath}').op.security, [], 'the UI is served without the session token');
    const kernel = await startKernel(t, { uiDist: ui });
    const hash = "'sha256-" + createHash('sha256').update(inline, 'utf8').digest('base64') + "'";

    const index = await fetch(kernel.base + '/');
    assert.equal(index.status, 200);
    assert.match(index.headers.get('content-type') ?? '', /^text\/html/);
    const csp = index.headers.get('content-security-policy') ?? '';
    assert.ok(csp.includes("script-src 'self' " + hash), csp);
    for (const part of ["default-src 'self'", "object-src 'none'", "base-uri 'none'", "form-action 'none'", "frame-ancestors 'none'", "img-src 'self' data: blob:", "connect-src 'self' blob: data:;"]) {
      assert.ok(csp.includes(part), part);
    }
    assert.equal(index.headers.get('cache-control'), 'no-cache, no-store, must-revalidate');

    const fallback = await fetch(kernel.base + '/some/client/route');
    assert.equal(fallback.status, 200);
    assert.equal(await fallback.text(), await (await fetch(kernel.base + '/index.html')).text());

    const preview = await fetch(kernel.base + '/preview-frame.html');
    const previewCsp = preview.headers.get('content-security-policy') ?? '';
    assert.ok(previewCsp.startsWith("default-src 'none'"), previewCsp);
    assert.ok(previewCsp.endsWith("frame-ancestors 'self'"), previewCsp);
    assert.ok(previewCsp.includes("connect-src 'none'"));

    const script = await fetch(kernel.base + '/app.js');
    assert.equal(script.status, 200);
    assert.match(script.headers.get('content-type') ?? '', /^application\/javascript/);
    assert.equal(script.headers.get('cache-control'), 'public, max-age=31536000, immutable');

    assert.equal((await fetch(kernel.base + '/missing.js')).status, 404);
    assert.equal((await fetch(kernel.base + '/%E0%A4%A')).status, 400);
    assert.equal((await fetch(kernel.base + '/api/not-a-route')).status, 401);
    assert.equal((await fetch(kernel.base + '/api/not-a-route', { headers: { Authorization: 'Bearer ' + kernel.token } })).status, 404);
    assert.equal((await fetch(kernel.base + '/ws')).status, 404);
  });
});
