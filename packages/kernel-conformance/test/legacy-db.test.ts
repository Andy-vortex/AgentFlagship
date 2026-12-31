import assert from 'node:assert/strict';
import { execFile, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { packageDir, repoRoot } from '../src/contract.js';
import { approveAsShown, kernelLogTail, killLeftoverStubs, onlyMembers, seenOn, until, type Script, type StubCall } from '../src/flow.js';
import { readJsonLines } from '../src/json-lines.mjs';
import { kernelFeatures, kernelStartedIn, startKernel, type Kernel, type StartOptions } from '../src/kernel.js';
import { dbPath, LATEST_SCHEMA_VERSION, LOCAL_OBJECTS, LOCAL_TABLES, ORG_OBJECTS, ORG_TABLES, RUST_ONLY_STEPS, SCHEDULE_OBJECTS, SCHEDULE_TABLES, schema, splitV7, userVersion, V7_OBJECTS, V7_TABLES, WORLD_V9_OBJECTS, WORLD_V9_TABLES } from '../src/world-db.js';

// Frozen TypeScript-kernel (schema v6) fixtures generated at commit 5cd67ea before D1 removed
// packages/kernel. Each test copies a fixture into a fresh temp directory (never mutating the
// checked-in files) and verifies that the Rust kernel can open, upgrade, read, and carry on the
// legacy user data.
const FIXTURE_ROOT = path.join(packageDir, 'fixtures', 'ts-kernel-schema-v6-5cd67ea');
const FIXTURE_NAMES = ['basic', 'more', 'runs', 'usage', 'v120'] as const;
const features = kernelFeatures();

assert.ok(
  features.includes('world'),
  'AO_KERNEL_FEATURES must include "world" (e.g. AO_KERNEL_FEATURES=exit-when-stdin-closes,world,process-containment; scripts/kernel-rs.mjs sets this automatically)',
);
for (const name of FIXTURE_NAMES) {
  const fixtureDb = path.join(FIXTURE_ROOT, name, '.agenthub', 'history.db');
  assert.ok(
    existsSync(fixtureDb) && statSync(fixtureDb).size > 0,
    `样本缺失，检查 .gitignore：${fixtureDb}`,
  );
}

/** An older message row as step 12 leaves it: the two columns it adds, saying the user wrote it. */
const withColumnsOf12 = (row: string) => JSON.stringify({ ...JSON.parse(row), source_json: null, planning_open: 0 });

function stopOptions(): Pick<StartOptions, 'args' | 'stdinPipe'> {
  if (process.platform === 'win32' && features.includes('exit-when-stdin-closes')) {
    return { args: ['--exit-when-stdin-closes'], stdinPipe: true };
  }
  return {};
}

interface TempFolders {
  root: string;
  home: string;
  workspace: string;
}

function copyFixture(t: { after(fn: () => unknown): void }, name: string): TempFolders {
  // Use realpathSync.native so symlinks (macOS /var -> /private/var) AND Windows 8.3 short names
  // are resolved identically to Rust's std::fs::canonicalize() used by git_run::common_dir().
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), `af-legacy-${name}-`)));
  // A kernel started here with ownsRoot stops and then removes the folder itself. Without one (a
  // copy that is only read, or a test that failed while preparing the copy) this hook removes it.
  t.after(() => { if (!kernelStartedIn(root)) rmSync(root, { recursive: true, force: true }); });
  const home = path.join(root, 'home');
  const workspace = path.join(root, 'workspace');
  mkdirSync(home, { recursive: true });
  mkdirSync(workspace, { recursive: true });
  const srcHub = path.join(FIXTURE_ROOT, name, '.agenthub');
  cpSync(srcHub, path.join(home, '.agenthub'), { recursive: true });
  return { root, home, workspace };
}

function readMeta<T>(name: string): T {
  return JSON.parse(readFileSync(path.join(FIXTURE_ROOT, name, 'meta.json'), 'utf8')) as T;
}

function sortTableRows(table: string, items: string[]): string[] {
  if (table === 'schema_migrations') {
    return [...items].sort((a, b) => Number(JSON.parse(a).version) - Number(JSON.parse(b).version));
  }
  return [...items].sort();
}

function assertRustStepsThrough9(rustSteps: Array<{ version: number; name: string }>, latestVersion: number): void {
  assert.ok(latestVersion >= LATEST_SCHEMA_VERSION, `user_version ${latestVersion} >= ${LATEST_SCHEMA_VERSION}`);
  assert.equal(rustSteps.length, latestVersion - 6, 'one Rust migration step per version above 6');
  rustSteps.forEach((step, idx) => {
    assert.equal(step.version, 7 + idx, `Rust migration version at index ${idx} is contiguous`);
  });
  assert.deepEqual(
    rustSteps.slice(0, RUST_ONLY_STEPS.length).map(({ version, name }) => ({ version, name })),
    RUST_ONLY_STEPS,
  );
}

/**
 * Every row of the given tables (all tables but SQLite's own when none are given), sorted by their
 * text form (FTS5 shadow tables have no rowid to order by), except schema_migrations which is
 * sorted numerically by version.
 */
function rows(home: string, tables?: string[]): Record<string, string[]> {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const names = tables ?? (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    const text = (row: unknown) => JSON.stringify(row, (_, v) => (typeof v === 'bigint' ? v.toString() : v instanceof Uint8Array ? Buffer.from(v).toString('hex') : v));
    return Object.fromEntries(names.map(name => [name, sortTableRows(name, db.prepare(`SELECT * FROM "${name}"`).all().map(text))]));
  } finally { db.close(); }
}

/** Rows per table of the database (FTS shadow tables and the planner's statistics left out), read after the kernel stopped. */
function rowCounts(home: string): Record<string, number> {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB '*_fts_*' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    return Object.fromEntries(tables.map(name => [name, (db.prepare(`SELECT count(*) AS n FROM "${name}"`).get() as { n: number }).n]));
  } finally { db.close(); }
}

/** The app_settings keys, each cut at its first ':' (so one entry per kind of setting). */
function settingKinds(home: string): string[] {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    return [...new Set((db.prepare('SELECT key FROM app_settings').all() as { key: string }[]).map(r => r.key.split(':')[0]))].sort();
  } finally { db.close(); }
}

async function checkBasic(kernel: Kernel, { id, masked }: { id: string; masked: string }, workspace: string): Promise<void> {
  const found = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
  assert.equal(found.status, 200, kernel.output());
  assert.equal(found.body.session.session.title, '跨内核会话');
  assert.ok(found.body.session.messages.some((m: { content: string }) => m.content === '跨内核消息'));
  const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: workspace } });
  assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '跨内核记忆'));
  const sources = await kernel.api<any>('GET /api/external-sources');
  assert.equal(sources.body.sources.find((s: { id: string }) => s.id === 'codex').granted, true);
  const providers = await kernel.api<any>('GET /api/providers');
  const provider = providers.body.providers.find((p: { name: string }) => p.name === '跨内核服务商');
  assert.ok(provider, 'the provider is listed');
  assert.ok(masked.length > 0);
  assert.equal(provider.maskedApiKey, masked, 'the sealed key opens with the same key file');
}

describe('the copy of a frozen fixture', () => {
  it('is removed when the test ends before a kernel was started in it', () => {
    const hooks: Array<() => unknown> = [];
    const { root } = copyFixture({ after(fn) { hooks.push(fn); } }, 'basic');
    assert.ok(existsSync(path.join(root, 'home', '.agenthub', 'history.db')));
    for (const hook of hooks) hook();
    assert.equal(existsSync(root), false);
  });
});

const WORKING_SESSION_STATUSES = new Set(['PLANNING', 'EXECUTING']);

function recoveryNoteFor(status: string): string {
  return status === 'PLANNING'
    ? '上次软件关掉时，这个对话还显示在规划或回答，但现在没有在进行的规划，状态已放回。刚才发的话要是没有得到回答，请重新发一次。'
    : '上次软件关掉时，这个对话还显示“执行中”，但现在没有成员在做，状态已放回。刚才发的要求要是没有结果，请重新发一次。';
}

function assertMessagesAfterUpgrade(beforeRaw: string[], upgradedRaw: string[], stuckSessions: Array<{ id: string; plan_status: string; updated_at: number }>): void {
  const expectedOld = sortTableRows('messages', beforeRaw.map(withColumnsOf12));
  const remaining = new Map<string, number>();
  for (const row of upgradedRaw) remaining.set(row, (remaining.get(row) ?? 0) + 1);
  const keptOld: string[] = [];
  for (const row of expectedOld) {
    const count = remaining.get(row) ?? 0;
    if (count > 0) {
      keptOld.push(row);
      if (count === 1) remaining.delete(row);
      else remaining.set(row, count - 1);
    }
  }
  assert.deepEqual(keptOld, expectedOld, 'pre-upgrade rows of messages are unchanged');
  const extraRaw: string[] = [];
  for (const [row, count] of remaining) {
    for (let i = 0; i < count; i++) extraRaw.push(row);
  }
  assert.equal(extraRaw.length, stuckSessions.length, 'exactly one recovery message per stuck session');
  const oldIds = new Set(beforeRaw.map(row => (JSON.parse(row) as { id: string }).id));
  const extra = extraRaw
    .map(row => JSON.parse(row) as Record<string, unknown> & { id: string; session_id: string; timestamp: number })
    .sort((a, b) => a.session_id.localeCompare(b.session_id));
  const stuckSorted = [...stuckSessions].sort((a, b) => a.id.localeCompare(b.id));
  for (let i = 0; i < stuckSorted.length; i++) {
    const stuck = stuckSorted[i];
    const { id, timestamp, ...rest } = extra[i];
    assert.match(String(id), /^msg_/);
    assert.ok(!oldIds.has(String(id)), 'recovery message id is distinct from pre-upgrade rows');
    assert.ok(Number.isInteger(timestamp) && timestamp >= stuck.updated_at, `recovery message timestamp for ${stuck.id}`);
    assert.deepEqual(rest, {
      session_id: stuck.id,
      sender_id: 'system',
      sender_name: '恢复检查',
      type: 'SYSTEM_EVENT',
      content: recoveryNoteFor(stuck.plan_status),
      attachments_json: '[]',
      skill_used: null,
      plan_payload_json: null,
      linked_thread_id: null,
      source_json: null,
      planning_open: 0,
    }, `recovery message fields for ${stuck.id}`);
  }
}

function assertSessionsAfterUpgrade(beforeRaw: string[], upgradedRaw: string[], stuckById: Map<string, { id: string; plan_status: string; updated_at: number }>): void {
  const before = beforeRaw.map(row => JSON.parse(row) as Record<string, unknown> & { id: string; updated_at: number }).sort((a, b) => a.id.localeCompare(b.id));
  const after = upgradedRaw.map(row => JSON.parse(row) as Record<string, unknown> & { id: string; updated_at: number }).sort((a, b) => a.id.localeCompare(b.id));
  assert.equal(after.length, before.length, 'session row count is unchanged');
  for (let i = 0; i < before.length; i++) {
    const prev = before[i];
    const next = after[i];
    assert.equal(next.id, prev.id, 'session id preserved');
    if (!stuckById.has(prev.id)) {
      assert.deepEqual(next, prev, `rows of sessions (${prev.id}) are unchanged`);
    } else {
      assert.ok(Number.isInteger(next.updated_at) && next.updated_at >= prev.updated_at, `session ${prev.id} updated_at advanced`);
      assert.deepEqual(
        { ...next, updated_at: prev.updated_at },
        { ...prev, plan_status: 'IDLE', progress: 0 },
        `session ${prev.id} only reset plan_status, progress, updated_at`,
      );
    }
  }
}

describe('legacy TS v6 database opened by Rust kernel', () => {
  it('basic: Rust kernel reads everything the legacy TS kernel wrote and upgrades v6 to v7 without losing rows', { timeout: 120_000 }, async t => {
    const folders = copyFixture(t, 'basic');
    const meta = readMeta<{ workspace: string; written: { id: string; masked: string } }>('basic');
    const before = schema(folders.home);
    const data = rows(folders.home);
    assert.equal(userVersion(folders.home), 6);
    const two = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true, prepare: ({ bin }) => onlyMembers(bin, []) });
    await checkBasic(two, meta.written, meta.workspace);
    await two.stop();
    const after = schema(folders.home);
    const latest = userVersion(folders.home);
    assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
    assert.deepEqual(splitV7(before).added, [], 'the TypeScript kernel wrote no version 7 object');
    assert.deepEqual(splitV7(after).base, before, 'every version 6 object is unchanged');
    assert.deepEqual(splitV7(after).added, V7_OBJECTS, 'exactly the version 7 objects were added');
    assert.deepEqual(splitV7(after).local, LOCAL_OBJECTS, 'exactly the local folder objects were added');
    assert.deepEqual(splitV7(after).world9, WORLD_V9_OBJECTS, 'exactly the version 9 world objects were added');
    assert.deepEqual(splitV7(after).org, ORG_OBJECTS, 'exactly the organization objects were added');
    assert.deepEqual(splitV7(after).schedule, SCHEDULE_OBJECTS, 'exactly the scheduled task objects were added');
    const upgraded = rows(folders.home);
    const rustSteps = upgraded.schema_migrations.filter(row => !data.schema_migrations.includes(row)).map(row => JSON.parse(row));
    assertRustStepsThrough9(rustSteps, latest);
    data.schema_migrations.push(...rustSteps.map(row => JSON.stringify(row)));
    const stuckSessions = data.sessions
      .map(row => JSON.parse(row) as { id: string; plan_status: string; updated_at: number })
      .filter(s => WORKING_SESSION_STATUSES.has(s.plan_status));
    assert.ok(stuckSessions.length > 0, 'fixture basic has a session left in PLANNING/EXECUTING');
    const stuckById = new Map(stuckSessions.map(s => [s.id, s]));
    assertMessagesAfterUpgrade(data.messages, upgraded.messages, stuckSessions);
    assertSessionsAfterUpgrade(data.sessions, upgraded.sessions, stuckById);
    for (const [table, content] of Object.entries(data)) {
      if (table === 'messages' || table === 'sessions') continue;
      assert.deepEqual(upgraded[table], sortTableRows(table, content), `rows of ${table} are unchanged`);
    }
    assert.ok(existsSync(dbPath(folders.home) + '.schema-v6.bak'), 'the version 6 database was backed up');
  });

  it('basic: a second start on the upgraded database adds no recovery message and leaves sessions unchanged', { timeout: 120_000 }, async t => {
    const folders = copyFixture(t, 'basic');
    const first = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true, prepare: ({ bin }) => onlyMembers(bin, []) });
    await first.stop();
    const afterFirst = rows(folders.home);
    const second = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true });
    await second.stop();
    const afterSecond = rows(folders.home);
    assert.deepEqual(afterSecond.messages, afterFirst.messages, 'second start adds no recovery message');
    assert.deepEqual(afterSecond.sessions, afterFirst.sessions, 'second start leaves sessions unchanged');
  });

  // The panel sends back the hash the list gave it (scripts/verify-consent-ui.mjs), and so does this.
  it('commands waiting for the user before the upgrade are shown after it and can be allowed; an outdated hash is refused', { timeout: 120_000 }, async t => {
    const folders = copyFixture(t, 'basic');
    const changed = { id: 'changed-later', command: 'node other.js' };
    type Row = { id: string; workspace_key: string; content_hash: string; commands_json: string; status: string };
    const runs = new DatabaseSync(path.join(copyFixture(t, 'runs').home, '.agenthub', 'history.db'), { readOnly: true });
    const old = (() => {
      try { return runs.prepare('SELECT * FROM workspace_command_approvals').all() as unknown as Row[]; } finally { runs.close(); }
    })();
    const waiting = old.find(row => row.status === 'pending')!;
    const db = new DatabaseSync(dbPath(folders.home));
    try {
      // Byte for byte as the TS kernel stored them, its own path included: an upgrade in place.
      const add = (row: Row) => db.prepare(`INSERT INTO workspace_command_approvals (${Object.keys(row).join(', ')}) VALUES (${Object.keys(row).map(() => '?').join(', ')})`).run(...Object.values(row));
      for (const row of old) add(row);
      // One whose commands are no longer those its hash was made for.
      add({ ...waiting, id: changed.id, workspace_key: '/changed', commands_json: JSON.stringify([{ name: 'test', command: changed.command }]) });
    } finally { db.close(); }

    const kernel = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true, prepare: ({ bin }) => onlyMembers(bin, []) });
    const shown = async (workspacePath: string) => (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath } })).body.requests;
    const approve = (id: string, contentHash: string) => kernel.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id }, body: { decision: 'approve', contentHash } });
    const refusedAs = async (code: string, why: RegExp, id: string, contentHash: string) => {
      const refused = await approve(id, contentHash);
      assert.equal(refused.status, 409, JSON.stringify(refused.body));
      assert.equal(refused.body.code, code);
      assert.match(refused.body.error, why);
    };

    const [request, ...others] = await shown(waiting.workspace_key);
    assert.deepEqual(others, []);
    assert.deepEqual([request.id, request.status, request.commands, request.contentHash], [waiting.id, 'pending', JSON.parse(waiting.commands_json), waiting.content_hash]);
    await refusedAs('WORKSPACE_COMMANDS_CHANGED', /内容已经变化.*刷新.*重新查看/, request.id, old.find(row => row.id !== waiting.id)!.content_hash);
    assert.deepEqual(await shown(waiting.workspace_key), [request], 'a refused approval changes nothing');
    const allowed = await approve(request.id, request.contentHash);
    assert.equal(allowed.status, 200, JSON.stringify(allowed.body));
    assert.equal(allowed.body.request.status, 'approved');
    assert.equal((await shown(waiting.workspace_key))[0].status, 'approved');

    // Reading again would not help with this one, and the answer does not say so: it names the way out, which works.
    await refusedAs('WORKSPACE_COMMANDS_DAMAGED', /^这条记录对不上，不能允许。请点「撤销」，下次用到时会重新询问$/, changed.id, waiting.content_hash);
    const [untouched] = await shown('/changed');
    assert.deepEqual([untouched.status, untouched.commands[0].command], ['pending', changed.command]);
    assert.equal((await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: changed.id } })).status, 200);
    assert.deepEqual(await shown('/changed'), []);
    await kernel.stop();
  });

  it('fresh Rust kernel creates the same base schema as legacy TS v6 plus exactly the version 7 objects', { timeout: 120_000 }, async t => {
    const basicCopy = copyFixture(t, 'basic');
    const legacySchema = schema(basicCopy.home);
    const other = await startKernel(t, { ...stopOptions(), prepare: ({ bin }) => onlyMembers(bin, []) });
    await other.stop();
    assert.ok(userVersion(other.home) >= LATEST_SCHEMA_VERSION);
    assert.deepEqual(splitV7(schema(other.home)).base, legacySchema, 'the same schema apart from version 7');
    assert.deepEqual(splitV7(schema(other.home)).added, V7_OBJECTS, 'exactly the version 7 objects are extra');
    assert.deepEqual(splitV7(schema(other.home)).local, LOCAL_OBJECTS);
    assert.deepEqual(splitV7(schema(other.home)).world9, WORLD_V9_OBJECTS);
    assert.deepEqual(splitV7(schema(other.home)).org, ORG_OBJECTS);
    assert.deepEqual(splitV7(schema(other.home)).schedule, SCHEDULE_OBJECTS);
    assert.deepEqual(splitV7(legacySchema).added, []);
  });
});

interface MoreData {
  sessionId: string;
  otherSessionId: string;
  messageId: string;
  attachment: { id: string; filename: string; originalName: string };
  draftRevision: number;
  skillId: string;
  importedSkillId: string;
  pluginId: string;
  agentName: string;
  contextPackId: string;
  repo: { fileCount: number; symbolCount: number; edgeCount: number };
  office: unknown;
  tabs: string[];
}

async function checkMore(kernel: Kernel, w: MoreData, workspace: string): Promise<void> {
  const out = kernel.output();
  const session = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: w.sessionId } });
  assert.equal(session.status, 200, out);
  assert.equal(session.body.session.session.title, '跨内核草稿会话');
  const search = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: w.sessionId }, query: { q: '琥珀色的灯塔', limit: '5' } });
  assert.equal(search.status, 200);
  assert.ok(search.body.results.some((r: { messageId: string }) => r.messageId === w.messageId), 'the full-text index finds the message');

  const download = await kernel.api<any>('GET /api/uploads/{sessionId}/{filename}', { params: { sessionId: w.sessionId, filename: w.attachment.filename } });
  assert.equal(download.status, 200);
  assert.equal(Buffer.from(download.body as ArrayBuffer).toString('utf8'), '跨内核上传的内容\n');
  const draft = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: w.sessionId } });
  assert.equal(draft.status, 200);
  assert.equal(draft.body.revision, w.draftRevision);
  assert.equal(draft.body.text, '跨内核草稿正文');
  assert.deepEqual(draft.body.attachments.map((a: { id: string; originalName: string }) => [a.id, a.originalName]), [[w.attachment.id, w.attachment.originalName]]);
  const next = await kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id: w.sessionId }, body: { revision: w.draftRevision, text: '续写', attachmentIds: [] } });
  assert.equal(next.status, 200, 'the stored draft revision is the current one');

  const skills = (await kernel.api<any>('GET /api/skills')).body.skills as Array<Record<string, unknown>>;
  const skill = skills.find(s => s.id === w.skillId);
  assert.ok(skill, 'the skill is listed: ' + JSON.stringify(skills.map(s => s.id)));
  assert.deepEqual([skill.name, skill.description, skill.triggers, skill.enabled, skill.isPrerequisite, skill.prerequisiteScope],
    ['cross-kernel-skill', '跨内核技能', ['跨内核'], true, true, 'worker']);
  assert.match(String(skill.content), /先读后写/);
  assert.ok(skills.some(s => s.id === w.importedSkillId), 'the imported skill is listed');
  const plugins = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: w.sessionId } });
  assert.equal(plugins.body.items.find((i: { id: string }) => i.id === w.pluginId)?.enabled, true, 'the project still grants the skill');
  const enabled = await kernel.api<any>('GET /api/sessions/{id}/enabled-skills', { params: { id: w.sessionId } });
  assert.ok(enabled.body.skills.some((s: { id: string }) => s.id === w.skillId), 'the granted skill is enabled for the session');

  const agents = (await kernel.api<any>('GET /api/agents')).body.agents as Array<Record<string, unknown>>;
  const agent = agents.find(a => a.name === w.agentName);
  assert.ok(agent, 'the custom agent is listed');
  assert.deepEqual([agent.displayName, agent.kind, agent.modelId, agent.roleTag], ['跨内核成员', 'api', 'm', '审阅']);

  const policy = (await kernel.api<any>('GET /api/routing-policy')).body.policy;
  assert.equal(policy.workerTimeoutSeconds, 777);
  assert.equal(policy.supervisorSystemPrompt, '跨内核主控提示');
  assert.deepEqual(policy.approvedVerificationChecksByWorkspace[workspace], ['test', 'build']);
  assert.equal(policy.cliReviewByWorkspace[workspace], true);
  assert.equal((await kernel.api<any>('GET /api/local-relays')).body.cliModelOverrides?.codex, 'cross-kernel-model');
  const office = await kernel.api<any>('GET /api/office3d/diy-config');
  assert.equal(office.body.config.lightingMode, 'off');
  assert.deepEqual(office.body.config.items, w.office);
  const workbench = await kernel.api<any>('GET /api/workbench');
  assert.equal(workbench.body.activeSessionId, w.otherSessionId);
  assert.deepEqual(workbench.body.tabs, w.tabs);

  const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: workspace } });
  assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '跨内核记忆二'));
  const packs = await kernel.api<any>('GET /api/sessions/{id}/context-packs', { params: { id: w.sessionId } });
  const pack = packs.body.packs.find((p: { id: string }) => p.id === w.contextPackId);
  assert.ok(pack, 'the context pack is listed');
  assert.equal(pack.taskTitle, '跨内核加法');
  assert.deepEqual(pack.targetFiles, ['src/math.ts']);
  for (const key of ['GET /api/sessions/{id}/project-insights', 'GET /api/sessions/{id}/timeline', 'GET /api/sessions/{id}/recoveries']) {
    assert.equal((await kernel.api<any>(key, { params: { id: w.sessionId } })).status, 200, key);
  }
  assert.equal((await kernel.api<any>('GET /api/telemetry/token-efficiency')).status, 200);
  assert.equal((await kernel.api<any>('GET /api/routing-policy/dispatch-logs')).status, 200);
}

async function checkMoreCodeIndex(kernel: Kernel, w: MoreData, expectedWorkspace: string): Promise<void> {
  const status = await kernel.api<any>('GET /api/repo/status', { query: { sessionId: w.sessionId } });
  const { fileCount, symbolCount, edgeCount } = status.body.stats;
  assert.deepEqual({ fileCount, symbolCount, edgeCount }, w.repo, 'the code index is read as stored');
  const found = await kernel.api<any>('GET /api/repo/symbols/search', { query: { sessionId: w.sessionId, q: 'addNumbers' } });
  assert.equal(found.status, 200);
  assert.equal(found.body.workspacePath, expectedWorkspace, 'code index resolves the relocated workspace path');
  assert.match(JSON.stringify(found.body), /addNumbers/);
  assert.equal((await kernel.api<any>('GET /api/repo/blueprint', { query: { sessionId: w.sessionId } })).status, 200);
}

/**
 * Rewrites the frozen workspace prefix in the code-index copy so `code_index::normalize_root`
 * resolves the session's workspace to the exact same native absolute path on Windows, Linux, and
 * macOS. Plugin grants are intentionally not verified on this copy because rewriting workspace_path
 * invalidates the workspace-bound grant hash.
 */
function relocateMoreCodeIndexCopy(folders: TempFolders, origWorkspace: string): string {
  const targetWorkspace = path.resolve(folders.root, 'indexed-project');
  const db = new DatabaseSync(dbPath(folders.home));
  try {
    const rewrite = (value: string) => rewritePathPrefix(value, origWorkspace, targetWorkspace, false);
    db.exec('PRAGMA foreign_keys = OFF; BEGIN;');
    try {
      for (const row of db.prepare('SELECT id, workspace_path FROM sessions WHERE workspace_path IS NOT NULL').all() as Array<{ id: string; workspace_path: string }>) {
        const next = rewrite(row.workspace_path);
        if (next !== row.workspace_path) db.prepare('UPDATE sessions SET workspace_path = ? WHERE id = ?').run(next, row.id);
      }
      for (const table of ['repo_files', 'repo_symbols', 'repo_edges', 'project_blueprints'] as const) {
        for (const row of db.prepare(`SELECT DISTINCT workspace_path FROM ${table}`).all() as Array<{ workspace_path: string }>) {
          const next = rewrite(row.workspace_path);
          if (next !== row.workspace_path) {
            db.prepare(`UPDATE ${table} SET workspace_path = ? WHERE workspace_path = ?`).run(next, row.workspace_path);
          }
        }
      }
      db.exec('COMMIT;');
    } catch (err) {
      db.exec('ROLLBACK;');
      throw err;
    } finally {
      db.exec('PRAGMA foreign_keys = ON;');
    }
    assert.deepEqual(db.prepare('PRAGMA foreign_key_check').all(), [], 'relocated code-index copy preserves foreign key integrity');
  } finally { db.close(); }
  return targetWorkspace;
}

const FILLED_TABLES = ['app_settings', 'attachments', 'context_packs', 'custom_agents', 'external_source_consents', 'messages', 'project_blueprints',
  'project_memories', 'providers', 'repo_edges', 'repo_files', 'repo_symbols', 'repo_symbols_fts', 'messages_fts', 'schema_migrations', 'sessions'];

/** Rows of `world_milestones` other than the team ones, which a machine with enough CLIs reaches at once. */
const withoutTeam = (table: string, found: unknown[]) => table !== 'world_milestones' ? found
  : found.filter(row => { const { milestone_id, agent_id } = JSON.parse(String(row)); return !(['team-5', 'team-12'].includes(milestone_id) && agent_id === ''); });

function checkWorldUpgraded(home: string): void {
  const latest = userVersion(home);
  assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
  const allWorldTables = [...V7_TABLES, ...WORLD_V9_TABLES];
  const world = rows(home, allWorldTables);
  assert.ok(existsSync(dbPath(home) + '.schema-v6.bak'), 'the version 6 database was backed up');
  assert.equal(world.world_profile.length, 1, 'the upgrade writes the office profile');
  for (const table of allWorldTables.filter(name => name !== 'world_profile')) assert.deepEqual(withoutTeam(table, world[table]), [], `${table} starts empty`);
}

describe('legacy TS v6 database: drafts, uploads, skills, settings, code index', () => {
  it('everything the legacy TS kernel stored is listed and readable by the Rust kernel', { timeout: 120_000 }, async t => {
    const folders = copyFixture(t, 'more');
    const meta = readMeta<{ workspace: string; basic: { id: string; masked: string }; more: MoreData; settingKinds: string[]; skillMtimeSeconds: number }>('more');
    // Git does not preserve file mtimes across clones, while the TS kernel computed its plugin
    // grant hash from the skill file's exact whole-second mtime (`skillMtimeSeconds`). Restore
    // only the file's mtime on the temp copy — never mutate the TS-written grant hash in SQLite.
    const skillFile = path.join(folders.home, '.agenthub', 'skills', 'cross-kernel-skill.md');
    utimesSync(skillFile, meta.skillMtimeSeconds, meta.skillMtimeSeconds);
    {
      const db = new DatabaseSync(dbPath(folders.home), { readOnly: true });
      try {
        const row = db.prepare("SELECT value_json FROM app_settings WHERE key LIKE 'plugins:v1:%'").get() as { value_json: string } | undefined;
        assert.ok(row, 'the TS kernel persisted a plugins:v1 grant row');
        const state = JSON.parse(row.value_json) as { grants: Record<string, string> };
        const storedHash = state.grants[meta.more.pluginId];
        assert.match(storedHash ?? '', /^[0-9a-f]{64}$/, 'the TS kernel persisted the skill grant hash');
        const rawSkill = readFileSync(skillFile, 'utf8');
        const expectedHash = createHash('sha256')
          .update(JSON.stringify([meta.workspace, meta.more.pluginId, meta.skillMtimeSeconds * 1000, rawSkill, true, 'worker']))
          .digest('hex');
        assert.equal(storedHash, expectedHash, 'the TS-written grant hash matches the formula with meta.skillMtimeSeconds');
      } finally { db.close(); }
    }
    const counts = rowCounts(folders.home);
    for (const table of FILLED_TABLES) assert.ok(counts[table] > 0, `${table} holds rows: ${JSON.stringify(counts)}`);
    assert.equal(userVersion(folders.home), 6);
    const two = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true });
    await checkBasic(two, meta.basic, meta.workspace);
    await checkMore(two, meta.more, meta.workspace);
    await two.stop();
    for (const kind of meta.settingKinds) assert.ok(settingKinds(folders.home).includes(kind), `the setting kind ${kind} is kept`);
    checkWorldUpgraded(folders.home);
  });

  it('code index stored by the legacy TS kernel is readable after relocating the workspace path', { timeout: 120_000 }, async t => {
    const folders = copyFixture(t, 'more');
    const meta = readMeta<{ workspace: string; more: MoreData }>('more');
    const targetWorkspace = relocateMoreCodeIndexCopy(folders, meta.workspace);
    assert.equal(userVersion(folders.home), 6);
    const two = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true, prepare: ({ bin }) => onlyMembers(bin, []) });
    await checkMoreCodeIndex(two, meta.more, targetWorkspace);
    await two.stop();
    checkWorldUpgraded(folders.home);
  });
});

// ---------------------------------------------------------------------------------------------
// Supervised runs frozen mid-flight by the legacy TS kernel, then opened and carried on by Rust.
// ---------------------------------------------------------------------------------------------

const RUN_AGENTS = ['claude', 'codex', 'qwen'] as const;
type RunAgent = typeof RUN_AGENTS[number];
const WORKSPACES = ['main', 'gate', 'plan', 'second', 'dirty'] as const;
type WorkspaceName = typeof WORKSPACES[number];
const wsPath = (root: string, name: WorkspaceName) => path.join(root, 'ws-' + name);
const scriptedStub = path.join(packageDir, 'stubs', 'scripted-cli.mjs');

function pointStub(bin: string, name: string, target: string, scriptFile: string): void {
  const env = `process.env.AF_SCRIPT = ${JSON.stringify(scriptFile)};\n`;
  if (process.platform === 'win32') {
    writeFileSync(path.join(bin, 'node_modules', 'af-stubs', name + '.mjs'),
      `import { pathToFileURL } from 'node:url';\n${env}await import(pathToFileURL(${JSON.stringify(target)}).href);\n`);
  } else {
    writeFileSync(path.join(bin, name), `#!${process.execPath}\n${env}import(${JSON.stringify(pathToFileURL(target).href)});\n`);
  }
}

function gitIn(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 30_000 }).trim();
}

function restoreDotGit(dir: string): void {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.name === '_git') {
      renameSync(full, path.join(dir, '.git'));
    } else if (entry.isDirectory()) {
      restoreDotGit(full);
    }
  }
}

/** Replaces a frozen Windows/POSIX absolute prefix inside text or JSON strings with the current temp path. */
function rewritePathPrefix(text: string, fromDir: string, toDir: string, useForwardSlash = false): string {
  const toNorm = useForwardSlash ? toDir.replace(/\\/g, '/') : toDir;
  const fromSlash = fromDir.replace(/\\/g, '/');
  const fromBack = fromDir.replace(/\//g, '\\');
  const fromJsonBack = fromBack.replace(/\\/g, '\\\\');
  const toJson = toNorm.replace(/\\/g, '\\\\');
  const driveVariants = (p: string): string[] => {
    if (!/^[A-Za-z]:/.test(p)) return [p];
    const flipped = (p[0] === p[0].toUpperCase() ? p[0].toLowerCase() : p[0].toUpperCase()) + p.slice(1);
    return [p, flipped];
  };
  const rewriteSubpath = (tail: string) => (useForwardSlash ? tail.replace(/\\/g, '/') : tail.replace(/[\\/]/g, path.sep));
  const replaceRaw = (input: string, needle: string, target: string, jsonMode: boolean): string => {
    if (!input.includes(needle)) return input;
    const sepRe = jsonMode ? '(?:\\\\\\\\|/)' : '[\\\\/]';
    const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return input.replace(new RegExp(`${escaped}((?:${sepRe}[^"'\\r\\n\\0]*)*)`, 'g'), (_m, tail: string) => {
      if (jsonMode) {
        const cleanTail = tail.replace(/\\\\/g, '\\');
        const mapped = rewriteSubpath(cleanTail);
        return target + mapped.replace(/\\/g, '\\\\');
      }
      return target + rewriteSubpath(tail);
    });
  };
  let out = text;
  if (fromJsonBack !== fromBack) {
    for (const v of driveVariants(fromJsonBack)) out = replaceRaw(out, v, toJson, true);
  }
  for (const v of driveVariants(fromBack)) out = replaceRaw(out, v, toNorm, false);
  for (const v of driveVariants(fromSlash)) out = replaceRaw(out, v, toNorm, false);
  return out;
}

const execFileAsync = promisify(execFile);

/**
 * Relocates frozen git worktree pointers (including candidate checkouts under tmp/) and SQLite path strings in the temp copy (never in the repo).
 * Returns, for each record of workspace commands, the hash the TS kernel stored and the one it has in the copy.
 */
async function relocateRunsCopy(folders: TempFolders, origRoot: string, origHome: string): Promise<Map<string, { stored: string; moved: string }>> {
  const hashes = new Map<string, { stored: string; moved: string }>();
  const targetTmp = path.join(folders.root, 'tmp');
  const srcTmp = path.join(FIXTURE_ROOT, 'runs', 'tmp');
  assert.ok(existsSync(srcTmp), 'runs fixture must include frozen candidate worktrees under runs/tmp');
  cpSync(srcTmp, targetTmp, { recursive: true });
  for (const w of WORKSPACES) {
    cpSync(path.join(FIXTURE_ROOT, 'runs', 'ws-' + w), wsPath(folders.root, w), { recursive: true });
  }
  restoreDotGit(folders.root);
  // Rewrite gitdir files in ws-*/.git/worktrees/*/gitdir and .git pointer files in .agenthub/worktrees/* and tmp/agentoffice-run-*/checkout/.git
  const rewriteGitPointers = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        rewriteGitPointers(full);
      } else if (entry.name === 'gitdir' || entry.name === '.git') {
        const raw = readFileSync(full, 'utf8');
        let next = rewritePathPrefix(raw, origHome, folders.home, true);
        next = rewritePathPrefix(next, origRoot, folders.root, true);
        if (next !== raw) {
          // On Windows, a copied .git pointer file may keep FILE_ATTRIBUTE_HIDDEN, causing EPERM on in-place overwrite.
          rmSync(full, { force: true });
          writeFileSync(full, next, 'utf8');
        }
      }
    }
  };
  rewriteGitPointers(folders.root);

  // The frozen embedded git index files hold the file sizes and times of the machine that recorded
  // them, not those of this copy. Refresh the stat entries of worktrees whose tracked files have no
  // change (line endings aside) so `git status` does not report false-positive modifications (never
  // touching untracked files such as dirty's src/dirty.ts).
  const refreshCleanIndex = async (wtDir: string) => {
    if (!existsSync(path.join(wtDir, '.git'))) return;
    const { stdout: diff } = await execFileAsync('git', ['-C', wtDir, '-c', 'core.autocrlf=false', 'diff', '--ignore-cr-at-eol'], { encoding: 'utf8', windowsHide: true });
    if (diff.length === 0) {
      await execFileAsync('git', ['-C', wtDir, '-c', 'core.autocrlf=false', 'checkout', '--', '.'], { windowsHide: true });
    }
  };
  const repoKeyOf = (wtDir: string): string => {
    const dotGit = path.join(wtDir, '.git');
    if (statSync(dotGit).isDirectory()) return path.resolve(dotGit);
    const m = readFileSync(dotGit, 'utf8').match(/^gitdir:\s*(.+)$/m);
    if (!m) return path.resolve(wtDir);
    const resolved = path.resolve(wtDir, m[1].trim());
    const parent = path.dirname(resolved);
    return path.basename(parent) === 'worktrees' ? path.dirname(parent) : resolved;
  };
  // Group worktrees by their common .git directory so independent repositories refresh in parallel
  // while worktrees sharing a repository never run concurrent writing git commands.
  const byRepo = new Map<string, { main?: string; linked: string[] }>();
  const addWorktree = (wtDir: string, isMain: boolean) => {
    if (!existsSync(path.join(wtDir, '.git'))) return;
    const key = repoKeyOf(wtDir);
    let group = byRepo.get(key);
    if (!group) {
      group = { linked: [] };
      byRepo.set(key, group);
    }
    if (isMain) group.main = wtDir;
    else group.linked.push(wtDir);
  };
  for (const w of WORKSPACES) {
    addWorktree(wsPath(folders.root, w), true);
  }
  for (const entry of readdirSync(targetTmp, { withFileTypes: true })) {
    if (entry.isDirectory()) addWorktree(path.join(targetTmp, entry.name, 'checkout'), false);
  }
  const threadWorktreesRoot = path.join(folders.home, '.agenthub', 'worktrees');
  if (existsSync(threadWorktreesRoot)) {
    for (const sess of readdirSync(threadWorktreesRoot, { withFileTypes: true })) {
      if (!sess.isDirectory()) continue;
      for (const thr of readdirSync(path.join(threadWorktreesRoot, sess.name), { withFileTypes: true })) {
        if (thr.isDirectory()) addWorktree(path.join(threadWorktreesRoot, sess.name, thr.name), false);
      }
    }
  }
  for (const [key, group] of byRepo) {
    assert.ok(group.main, `orphan worktree group ${key}: linked=${JSON.stringify(group.linked)}`);
  }
  assert.equal(byRepo.size, WORKSPACES.length, `expected ${WORKSPACES.length} repo groups, got ${byRepo.size}`);
  await Promise.all([...byRepo.values()].map(async group => {
    if (group.main) {
      await execFileAsync('git', ['-C', group.main, 'config', 'core.autocrlf', 'false'], { windowsHide: true });
      await refreshCleanIndex(group.main);
    }
    for (const wt of group.linked) {
      await refreshCleanIndex(wt);
    }
  }));

  const db = new DatabaseSync(dbPath(folders.home));
  try {
    const rewriteValue = (v: string) => {
      let s = rewritePathPrefix(v, origHome, folders.home, false);
      s = rewritePathPrefix(s, origRoot, folders.root, false);
      return s;
    };
    for (const row of db.prepare('SELECT id, workspace_path FROM sessions WHERE workspace_path IS NOT NULL').all() as Array<{ id: string; workspace_path: string }>) {
      const next = rewriteValue(row.workspace_path);
      if (next !== row.workspace_path) db.prepare('UPDATE sessions SET workspace_path = ? WHERE id = ?').run(next, row.id);
    }
    for (const row of db.prepare('SELECT key, value_json FROM app_settings').all() as Array<{ key: string; value_json: string }>) {
      const next = rewriteValue(row.value_json);
      if (next !== row.value_json) db.prepare('UPDATE app_settings SET value_json = ? WHERE key = ?').run(next, row.key);
    }
    for (const row of db.prepare('SELECT id, worktree_path, receipt_json FROM thread_nodes').all() as Array<{ id: string; worktree_path: string | null; receipt_json: string | null }>) {
      const wt = row.worktree_path ? rewriteValue(row.worktree_path) : null;
      const rc = row.receipt_json ? rewriteValue(row.receipt_json) : null;
      if (wt !== row.worktree_path || rc !== row.receipt_json) {
        db.prepare('UPDATE thread_nodes SET worktree_path = ?, receipt_json = ? WHERE id = ?').run(wt, rc, row.id);
      }
    }
    for (const row of db.prepare('SELECT id, workspace_key, source, commands_json, status, content_hash FROM workspace_command_approvals WHERE workspace_key IS NOT NULL').all() as Array<{ id: string; workspace_key: string; source: string; commands_json: string; status: string; content_hash: string }>) {
      const next = rewriteValue(row.workspace_key);
      const pairs = (JSON.parse(row.commands_json) as Array<{ name: string; command: string }>).map(c => [c.name, c.command]);
      const hashFor = (workspaceKey: string) => createHash('sha256')
        .update(JSON.stringify(['agentoffice-workspace-commands/v1', workspaceKey, row.source, pairs])).digest('hex');
      // Before touching the row: this formula must reproduce the hash the TS kernel itself stored for
      // the original path. Only then is recomputing it for the relocated path a faithful move of the
      // user's approval rather than a hash this test made up.
      assert.equal(hashFor(row.workspace_key), row.content_hash, `approval ${row.id}: the hash stored by the TS kernel`);
      // command_hash binds workspace_key, so every row gets the hash of its new path, pending ones too:
      // both kernels write key and hash together and never change either, so no user has a row whose
      // hash is of another path. A pending row that kept its old hash was one only this copy could make.
      hashes.set(row.id, { stored: row.content_hash, moved: hashFor(next) });
      if (next !== row.workspace_key) {
        db.prepare('UPDATE workspace_command_approvals SET workspace_key = ?, content_hash = ? WHERE id = ?').run(next, hashFor(next), row.id);
      }
    }
  } finally { db.close(); }
  return hashes;
}

interface RunKernel extends Kernel {
  setScript(name: RunAgent, script: Script): void;
  calls(): StubCall[];
}

async function startRunKernel(t: { after(fn: () => unknown): void }, folders: TempFolders): Promise<RunKernel> {
  const kernel = await startKernel(t, {
    scripted: RUN_AGENTS, ...stopOptions(), reuse: folders, ownsRoot: true,
    prepare(f) {
      for (const name of RUN_AGENTS) {
        writeFileSync(path.join(f.root, `script-${name}.json`), '{}');
        pointStub(f.bin, name, scriptedStub, path.join(f.root, `script-${name}.json`));
      }
      const npm = [path.dirname(process.execPath), ...(process.env.PATH ?? '').split(path.delimiter)]
        .map(dir => path.join(dir, 'npm')).find(file => existsSync(file));
      if (npm && process.platform !== 'win32' && !existsSync(path.join(f.bin, 'npm'))) symlinkSync(npm, path.join(f.bin, 'npm'));
    },
  });
  const log = path.join(folders.root, 'stub-calls.log');
  return Object.assign(kernel, {
    setScript(name: RunAgent, script: Script) { writeFileSync(path.join(folders.root, `script-${name}.json`), JSON.stringify(script)); },
    calls: () => readJsonLines<StubCall>(log),
  });
}

type Preview = { runId: string; phase: string; revision: number; expectedSha: string; actions: string[]; reason?: string; tasks: Array<{ id: string; status: string }> };
type Receipt = { runId: string; reason: string; integration: string; review: string; execution: string; revision: number; candidate?: string; verified: string[] };
interface RunSession { sessionId: string; runId: string; planId: string; messageId: string }
interface Driven {
  merged: RunSession & { gated: RunSession };
  rework: RunSession;
  gate: RunSession & { request: { id: string; contentHash: string } };
  pending: RunSession;
  reviewing: RunSession;
  second: RunSession;
  dirty: RunSession;
  rested: Record<string, Array<{ runId: string; phase: string; actions: string[]; tasks: Array<[string, string]> }>>;
  threads: Record<string, Array<[string, string]>>;
}

async function previews(kernel: Kernel, sessionId: string): Promise<Preview[]> {
  const r = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
  assert.equal(r.status, 200, kernel.output());
  return r.body as Preview[];
}
async function receipt(kernel: Kernel, sessionId: string, runId: string): Promise<Receipt | undefined> {
  const r = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
  assert.equal(r.status, 200, kernel.output());
  return (r.body.deliveries as Receipt[]).find(d => d.runId === runId);
}
const shape = (p: Preview) => ({ runId: p.runId, phase: p.phase, actions: [...p.actions].sort(), tasks: p.tasks.map(t => [t.id, t.status]) });

async function approve(kernel: Kernel, run: RunSession): Promise<void> {
  const approved = await approveAsShown(kernel, run.sessionId, { planId: run.planId, messageId: run.messageId });
  assert.equal(approved.status, 200, JSON.stringify(approved.body));
}

async function threadsOf(kernel: Kernel, sessionId: string): Promise<Array<{ id: string; status: string; agentId: string; title: string }>> {
  const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
  assert.equal(detail.status, 200, kernel.output());
  return detail.body.session.threads;
}

const doneThread = (kernel: Kernel, sessionId: string, title: string) =>
  until(async () => (await threadsOf(kernel, sessionId)).find(th => th.title === title && th.status === 'DONE'), `thread ${title} DONE`, 120_000)
    .catch(async error => { throw new Error((error as Error).message + JSON.stringify(await threadsOf(kernel, sessionId)) + kernelLogTail(kernel)); });

type Outcome = { state: string; phase: string; actions: string[]; tasks: string; result: string };

async function carryOn(kernel: RunKernel, state: string, run: RunSession, taskIds: string[], expectedActions: readonly string[], beforeResume: () => void,
  carriedOn: () => Promise<unknown>, initial?: Preview): Promise<Outcome> {
  const preview = initial ?? await until(async () => (await previews(kernel, run.sessionId)).find(p => p.runId === run.runId),
    `${state}: a recovery entry`, 30_000).catch(async error => { throw new Error((error as Error).message + kernelLogTail(kernel)); });
  assert.equal(preview.phase, 'INTERRUPTED', `${state}: ${JSON.stringify(preview)}`);
  assert.deepEqual(preview.tasks.map(t => t.id), taskIds, state);
  assert.ok(preview.actions.includes('end'), `${state}: an interrupted run can always be ended; ${JSON.stringify(preview)}`);
  assert.deepEqual([...preview.actions].sort(), [...expectedActions].sort(), `${state}: expected recovery actions ${JSON.stringify(expectedActions)}; got ${JSON.stringify(preview)}`);
  assert.match(preview.expectedSha, /^[0-9a-f]{40}$/);
  const outcome: Outcome = { state, phase: preview.phase, actions: [...preview.actions].sort(), tasks: preview.tasks.map(t => `${t.id}=${t.status}`).join(' '), result: '' };
  const action = expectedActions.includes('resume') ? 'resume' : 'end';
  if (action === 'resume') beforeResume();
  const body = { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: `cross-${action}-${run.runId}`, ...seenOn(preview, action) };
  const done = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: run.sessionId, runId: run.runId }, body });
  assert.equal(done.status, 200, `${state}: ${action} ${JSON.stringify(done.body)}` + kernelLogTail(kernel));
  assert.deepEqual(done.body, { ok: true, duplicate: false });
  if (action === 'resume') {
    await carriedOn();
    outcome.result = 'resumed and carried on';
  } else {
    await until(async () => !(await previews(kernel, run.sessionId)).some(p => p.runId === run.runId && p.actions.includes('end')), `${state}: the ended run closed`);
    outcome.result = 'ended';
  }
  return outcome;
}

describe('legacy TS v6 database in the middle of supervised runs', () => {
  it('Rust kernel lists every legacy run and carries the interrupted ones on', { timeout: 600_000 }, async t => {
    const folders = copyFixture(t, 'runs');
    const meta = readMeta<{ origRoot: string; origHome: string; driven: Driven }>('runs');
    const hashes = await relocateRunsCopy(folders, meta.origRoot, meta.origHome);
    const d = meta.driven;
    const two = await startRunKernel(t, folders);
    const events = await two.ws<any>();

    for (const [sessionId, before] of Object.entries(d.threads)) {
      const after = new Map((await threadsOf(two, sessionId)).map(th => [th.id, th.status]));
      for (const [id, status] of before) {
        assert.ok(after.has(id), `thread ${id} is listed`);
        if (status === 'DONE') assert.equal(after.get(id), 'DONE', `thread ${id}`);
      }
    }
    const initialPreviews = new Map<string, Preview[]>();
    for (const [sessionId, before] of Object.entries(d.rested)) {
      const rested = before.filter(p => p.phase !== 'RUNNING');
      const found = await previews(two, sessionId);
      initialPreviews.set(sessionId, found);
      const after = found.map(shape).filter(p => rested.some(r => r.runId === p.runId));
      assert.deepEqual(after, rested, `recovery choices of session ${sessionId}`);
    }
    assert.ok(d.rested[d.rework.sessionId].some(p => p.runId === d.rework.runId), 'the reworked run offered a recovery choice before the switch');

    const merged = await receipt(two, d.merged.sessionId, d.merged.runId);
    assert.deepEqual([merged?.reason, merged?.integration, merged?.review, merged?.verified], ['MERGED', 'merged', 'passed', ['test']]);
    const check = await two.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
      params: { id: d.merged.sessionId, runId: d.merged.runId }, body: { revision: merged!.revision, candidate: merged!.candidate } });
    assert.equal(check.status, 200, JSON.stringify(check.body));
    assert.deepEqual(check.body, { ok: true, duplicate: true });
    assert.equal(gitIn(wsPath(two.root, 'main'), 'show', 'HEAD:src/merged.ts'), 'export const merged = 1;');
    assert.equal((await receipt(two, d.merged.sessionId, d.merged.gated.runId))?.reason, 'CHECK_PERMISSION');

    assert.equal((await receipt(two, d.gate.sessionId, d.gate.runId))?.reason, 'CHECK_PERMISSION');
    const requests = await two.api<any>('GET /api/workspace-commands', { query: { workspacePath: wsPath(two.root, 'gate') } });
    const request = requests.body.requests.find((r: { id: string }) => r.id === d.gate.request.id);
    assert.equal(hashes.get(d.gate.request.id)?.stored, d.gate.request.contentHash, 'the request the TS kernel showed');
    assert.deepEqual([request?.status, request?.contentHash], ['pending', hashes.get(d.gate.request.id)?.moved]);
    const decided = await two.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: request.id }, body: { decision: 'approve', contentHash: request.contentHash } });
    assert.equal(decided.status, 200);
    assert.equal(decided.body.request?.status, 'approved');

    const pendingSession = (await two.api<any>('GET /api/sessions/{id}', { params: { id: d.pending.sessionId } })).body.session;
    assert.equal(pendingSession.session.planStatus, 'AWAITING_PLAN_APPROVAL');
    const card = pendingSession.messages.find((m: { id: string }) => m.id === d.pending.messageId);
    assert.deepEqual([card?.type, card?.planPayload?.planId, card?.planPayload?.status], ['PLAN_APPROVAL_CARD', d.pending.planId, 'PENDING']);
    two.setScript('codex', { workers: [{ match: '[执行单] pending ', write: { 'src/pending.ts': 'export const pending = 1;\n' } }] });
    await approve(two, d.pending);
    await doneThread(two, d.pending.sessionId, '写入 src/pending.ts');

    const reviews = () => two.calls().filter(c => c.event === 'review').length;
    const reviewsBefore = reviews();
    const initialPreviewOf = (run: RunSession) => initialPreviews.get(run.sessionId)?.find(p => p.runId === run.runId);
    // The three interrupted runs live in disjoint workspaces (ws-main / ws-second / ws-dirty),
    // disjoint sessions, and distinct stub script files (claude / codex / qwen), so they can resume
    // in parallel without sharing mutable state.
    const outcomes: Outcome[] = await Promise.all([
      carryOn(two, 'reviewing', d.reviewing, ['reviewed'], ['end', 'resume'], () => two.setScript('claude', { review: { verdict: 'PASS' } }), async () => {
        await until(async () => (await receipt(two, d.reviewing.sessionId, d.reviewing.runId))?.review === 'passed', 'the resumed review passing', 120_000);
        assert.ok(reviews() > reviewsBefore, 'the review ran again');
      }, initialPreviewOf(d.reviewing)),
      carryOn(two, 'second task running', d.second, ['first', 'later'], ['end', 'resume'],
        () => two.setScript('codex', { workers: [{ match: '[执行单] later ', write: { 'src/later.ts': 'export const later = 1;\n' } }] }),
        () => doneThread(two, d.second.sessionId, '写入 src/later.ts'), initialPreviewOf(d.second)),
      // Baseline (5cd67ea cross-kernel-db.test.ts): TS clean shutdown terminates the hanging qwen worker and records exitedAt, so Rust inspects the dirty worktree and offers ['end', 'resume'] (dirty=retry) rather than blocking.
      carryOn(two, 'running with a change in the work tree', d.dirty, ['dirty'], ['end', 'resume'],
        () => two.setScript('qwen', { workers: [{ write: { 'src/dirty.ts': 'export const dirty = 1;\n' } }] }),
        () => doneThread(two, d.dirty.sessionId, '写入 src/dirty.ts'), initialPreviewOf(d.dirty)),
    ]);
    for (const o of outcomes) t.diagnostic(`TS->Rust · ${o.state}: phase ${o.phase}, actions [${o.actions.join(', ')}], tasks ${o.tasks} → ${o.result}`);

    await two.stop();
    await killLeftoverStubs(path.join(folders.root, 'stub-calls.log'), folders.root);
    assert.deepEqual(events.invalid.map(e => e.message), []);
    checkWorldUpgraded(folders.home);
  });
});

// ---------------------------------------------------------------------------------------------
// A v1.2.0 database (schema v4) upgraded by Rust matches the frozen TS v6 upgrade table by table.
// ---------------------------------------------------------------------------------------------

const V120 = path.join(repoRoot, 'packages', 'desktop', 'test', 'history-v1.2.0.sql');
const V120_WORKSPACE = '/fixture/v1.2.0';

function writeV120(home: string): void {
  mkdirSync(path.join(home, '.agenthub'), { recursive: true });
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'));
  try {
    db.exec(readFileSync(V120, 'utf8'));
    db.prepare(`INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at, rolling_summary, summarized_count)
      VALUES ('old', '旧版会话', ?, 'claude', 1, 2, '旧摘要', 1)`).run(V120_WORKSPACE);
    db.exec(`INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, timestamp) VALUES
        ('m1', 'old', 'user', '我', 'USER_TEXT', '旧版历史消息：青铜色的风铃', 10),
        ('m2', 'old', 'system', '系统', 'SYSTEM_EVENT', '旧版系统消息', 11);
      INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, progress, created_at, updated_at)
        VALUES ('th1', 'old', 'codex', 'Codex', '旧版任务', 'DONE', 100, 12, 13);`);
    db.prepare(`INSERT INTO project_memories (id, workspace_path, rule_summary, updated_at, category, pinned) VALUES ('mem1', ?, '旧版记忆', 14, 'experience', 1)`).run(V120_WORKSPACE);
    db.exec(`INSERT INTO app_settings (key, value_json, updated_at) VALUES ('office3d_diy_config', '{"lightingMode":"on","items":[]}', 15)`);
  } finally { db.close(); }
}

function contents(home: string): Record<string, unknown[]> {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB '*_fts_*' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    return Object.fromEntries(tables.map(name => {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all() as Record<string, unknown>[];
      const cleaned = rows.map(row => name === 'schema_migrations' ? { ...row, applied_at: undefined } : row).map(row => JSON.stringify(row));
      return [name, sortTableRows(name, cleaned)];
    }));
  } finally { db.close(); }
}

describe('a v1.2.0 database upgraded by Rust vs frozen legacy TS v6 upgrade', () => {
  it('Rust upgrades v1.2.0 to the same version 6 schema and rows (plus version 7) and keeps its history readable', { timeout: 120_000 }, async t => {
    const frozenTsCopy = copyFixture(t, 'v120');
    const frozenTsHome = frozenTsCopy.home;
    const kernel = await startKernel(t, { ...stopOptions(), prepare: ({ home, bin }) => { writeV120(home); onlyMembers(bin, []); } });
    const old = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'old' } });
    assert.equal(old.status, 200, kernel.output());
    assert.deepEqual(old.body.session.messages.filter((m: { id: string }) => ['m1', 'm2'].includes(m.id)).map((m: { content: string }) => m.content),
      ['旧版历史消息：青铜色的风铃', '旧版系统消息']);
    const found = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: 'old' }, query: { q: '青铜色的风铃' } });
    assert.ok(found.body.results.some((r: { messageId: string }) => r.messageId === 'm1'), 'the upgraded full-text index finds the old message');
    const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: V120_WORKSPACE } });
    assert.ok(memories.body.memories.some((m: { id: string }) => m.id === 'mem1'), JSON.stringify(memories.body));
    await kernel.stop();

    assert.equal(userVersion(frozenTsHome), 6);
    const latest = userVersion(kernel.home);
    assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
    assert.deepEqual(splitV7(schema(frozenTsHome)).added, []);
    assert.deepEqual(splitV7(schema(kernel.home)).base, schema(frozenTsHome), 'the same schema apart from version 7');
    assert.deepEqual(splitV7(schema(kernel.home)).added, V7_OBJECTS, 'exactly the version 7 objects are extra');
    assert.deepEqual(splitV7(schema(kernel.home)).local, LOCAL_OBJECTS);
    assert.deepEqual(splitV7(schema(kernel.home)).world9, WORLD_V9_OBJECTS);
    assert.deepEqual(splitV7(schema(kernel.home)).org, ORG_OBJECTS);
    assert.deepEqual(splitV7(schema(kernel.home)).schedule, SCHEDULE_OBJECTS);
    assert.ok(existsSync(dbPath(kernel.home) + '.schema-v4.bak'), 'the Rust kernel backed up the version 4 database');
    const ca = contents(frozenTsHome);
    const cb = contents(kernel.home);
    const world = [...V7_TABLES.filter(name => !name.startsWith('sqlite_')), ...WORLD_V9_TABLES];
    assert.deepEqual(Object.keys(cb).filter(name => !(name in ca)).sort(), [...world, ...LOCAL_TABLES, ...ORG_TABLES, ...SCHEDULE_TABLES].sort(), 'the only extra tables are the world tables, the local folder tables, the organization and the scheduled tasks');
    const rustSteps = cb.schema_migrations.filter(row => !ca.schema_migrations.includes(row)).map(row => JSON.parse(String(row)));
    assertRustStepsThrough9(rustSteps, latest);
    for (const table of Object.keys(ca)) {
      const expected: unknown[] = table === 'schema_migrations'
        ? sortTableRows(table, [...(ca[table] as string[]), ...rustSteps.map(r => JSON.stringify(r))])
        // Version 12 adds two columns: everything said so far is the user's own, and nothing is being planned.
        : table === 'messages' ? ca[table].map(row => withColumnsOf12(String(row)))
        : ca[table];
      assert.deepEqual(cb[table], expected, `rows of ${table}`);
    }
    const profile = cb.world_profile.map(row => JSON.parse(String(row)));
    assert.equal(profile.length, 1);
    assert.deepEqual([profile[0].id, profile[0].display_name, profile[0].revision], [1, '我的办公室', 1]);
    assert.ok(profile[0].economy_started_at > 0 && profile[0].economy_started_at === profile[0].updated_at);
    for (const table of world.filter(name => name !== 'world_profile')) assert.deepEqual(withoutTeam(table, cb[table]), [], `${table} starts empty`);
    for (const table of [...LOCAL_TABLES, ...SCHEDULE_TABLES]) assert.deepEqual(cb[table], [], `${table} starts empty`);
  });
});

// ---------------------------------------------------------------------------------------------
// Usage written by the legacy TS kernel and read by Rust: telemetry, dispatch transcripts, quota-usage.json.
// ---------------------------------------------------------------------------------------------

describe('legacy TS v6 database: usage recorded by the legacy TS kernel', () => {
  it('telemetry, dispatch transcripts and quota usage are read by the Rust kernel', { timeout: 240_000 }, async t => {
    const folders = copyFixture(t, 'usage');
    const meta = readMeta<{
      sessionId: string;
      written: { recent: Array<Record<string, unknown>>; workerTokens: number; planningTokens: number };
      transcript: Record<string, unknown> & { id: string };
      codex: { usedTokens: number };
    }>('usage');
    const usageFile = path.join(folders.home, '.agenthub', 'quota-usage.json');
    const two = await startKernel(t, { ...stopOptions(), reuse: folders, ownsRoot: true });
    const read = (await two.api<any>('GET /api/telemetry/token-efficiency', { query: { sessionId: meta.sessionId } })).body;
    const ids = (list: Array<{ id: string }>) => list.map(r => r.id).sort();
    for (const row of meta.written.recent as Array<{ id: string }>) {
      assert.ok(ids(read.recent).includes(row.id), `telemetry row ${row.id} is read`);
    }
    const byId = new Map((read.recent as Array<Record<string, unknown>>).map(r => [r.id, r]));
    for (const row of meta.written.recent) assert.deepEqual(byId.get(String(row.id)), row, 'the row reads the same');
    assert.ok(read.workerTokens >= meta.written.workerTokens && read.planningTokens >= meta.written.planningTokens);
    const readLogs = (await two.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId: meta.sessionId } })).body.logs as Array<{ id: string }>;
    assert.deepEqual(readLogs.find(l => l.id === meta.transcript.id), meta.transcript, 'the dispatch transcript reads the same');
    const quota = (await two.api<any>('GET /api/agents')).body.agents.find((a: { id: string }) => a.id === 'codex')?.quota;
    const stored = JSON.parse(readFileSync(usageFile, 'utf8')).codex;
    assert.ok(meta.codex.usedTokens >= 2468 && stored.usedTokens >= meta.codex.usedTokens, JSON.stringify(stored));
    assert.equal(quota?.usedTokens, stored.usedTokens, 'quota-usage.json is read as written');
    assert.equal(quota?.modelId, 'stub-codex-7');
    assert.equal(quota?.source, 'pty-parsed');
    await two.stop();
  });
});
