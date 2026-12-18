import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { Hono } from 'hono';
import type { ExternalSourceId, ExternalSourceInfo } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { ConsentStore } from '../src/db/consent-store.js';
import { LocalRelayScanner } from '../src/scanner/local-relay-scanner.js';
import { ModelQuotaTracker } from '../src/scanner/model-quota-tracker.js';
import { EXTERNAL_SOURCE_IDS } from '../src/scanner/external-sources.js';
import { registerConsentRoutes } from '../src/consent-routes.js';

const SECRET = 'sk-fixture-other-tool-SECRET-0123456789';

// A fake home holding other tools' configs. Nothing here touches the real home directory.
function fakeHome(t: TestContext) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'af-consent-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, 'home');
  const apps = join(root, 'Applications');
  mkdirSync(apps, { recursive: true });
  const put = (rel: string[], text: string) => {
    mkdirSync(join(home, ...rel.slice(0, -1)), { recursive: true });
    writeFileSync(join(home, ...rel), text);
  };
  put(['.claude', 'settings.json'], JSON.stringify({ model: 'fixture-claude-model',
    env: { ANTHROPIC_BASE_URL: 'https://relay.example.invalid', ANTHROPIC_AUTH_TOKEN: SECRET } }));
  put(['.codex', 'config.toml'], 'model = "fixture-codex-model"\n');
  put(['.config', 'opencode', 'opencode.json'], JSON.stringify({ model: 'fixture-opencode-model',
    provider: { magpie: { options: { baseURL: 'http://127.0.0.1:3425/v1', apiKey: SECRET } } } }));
  put(['.kimi', 'config.toml'], 'model = "fixture-kimi-model"\n');
  mkdirSync(join(home, '.cc-switch'), { recursive: true });
  const cc = new DatabaseSync(join(home, '.cc-switch', 'cc-switch.db'));
  cc.exec(`CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, is_current INTEGER, settings_config TEXT,
    sort_index INTEGER, created_at INTEGER)`);
  cc.prepare('INSERT INTO providers VALUES (?,?,?,?,?,?,?)').run('ch1', 'claude', 'Fixture channel', 1,
    JSON.stringify({ env: { ANTHROPIC_BASE_URL: 'https://channel.example.invalid', ANTHROPIC_AUTH_TOKEN: SECRET,
      ANTHROPIC_MODEL: 'fixture-channel-model' } }), 0, 0);
  cc.close();
  return { root, home, apps };
}

/** Records every file opened under the fake home, and every outgoing request. */
function watch(t: TestContext, home: string) {
  const opened: string[] = [];
  const original = fs.readFileSync;
  t.mock.method(fs, 'readFileSync', ((file: fs.PathOrFileDescriptor, ...rest: unknown[]) => {
    if (typeof file === 'string' && file.startsWith(home)) opened.push(file);
    return (original as (...a: unknown[]) => unknown)(file, ...rest);
  }) as typeof fs.readFileSync);
  const requests: Array<{ url: string; auth?: string }> = [];
  t.mock.method(globalThis, 'fetch', async (url: string | URL, init?: RequestInit) => {
    requests.push({ url: String(url), auth: new Headers(init?.headers).get('authorization') ?? undefined });
    return new Response(JSON.stringify({ data: [] }), { status: 200, headers: { 'content-type': 'application/json' } });
  });
  return { opened, requests };
}

// After hooks run in the order they were added, and Windows cannot remove an open database file,
// so every database is closed before its folder is removed, in one hook.
function tempDatabases(t: TestContext, prefix: string) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), prefix)));
  const open: DatabaseSync[] = [];
  t.after(() => {
    for (const db of open) if (db.isOpen) db.close();
    rmSync(root, { recursive: true, force: true });
  });
  return { root, open: (file: string) => { const db = initDatabase(join(root, file)); open.push(db); return db; } };
}

function gate(granted: ExternalSourceId[]) {
  const set = new Set(granted);
  return (id: ExternalSourceId) => set.has(id);
}

test('without consent no other tool config is opened and no key is used', async (t) => {
  const { root, home, apps } = fakeHome(t);
  const seen = watch(t, home);

  const tracker = new ModelQuotaTracker(join(root, 'quota.json'), { homeDir: home });
  tracker.probeLocalCliModels();
  assert.notEqual(tracker.getAgentModelId('claude'), 'fixture-claude-model');
  assert.notEqual(tracker.getAgentModelId('kimi'), 'fixture-kimi-model');

  const scanner = new LocalRelayScanner({ homeDir: home, applicationsDir: apps });
  const snapshot = await scanner.scan({ force: true });
  assert.deepEqual(seen.opened, []);
  assert.ok(snapshot.cliBindings.every((b) => !b.currentModel && !b.baseUrl));
  const cc = snapshot.relays.find((r) => r.kind === 'cc-switch')!;
  assert.equal(cc.installed, true, 'the app may still be shown as present');
  assert.deepEqual(cc.channels, []);
  assert.equal(await scanner.resolveImportPayload({ relayId: 'cc-switch', channelId: 'ch1' }), null);
  assert.ok(seen.requests.every((r) => r.auth !== `Bearer ${SECRET}`));
  assert.ok(!JSON.stringify(snapshot).includes(SECRET));
});

test('consent is per source: one granted source does not open the others', async (t) => {
  const { root, home, apps } = fakeHome(t);
  const seen = watch(t, home);
  const tracker = new ModelQuotaTracker(join(root, 'quota.json'), { homeDir: home, canRead: gate(['claude']) });
  tracker.probeLocalCliModels();
  assert.equal(tracker.getAgentModelId('claude'), 'fixture-claude-model');
  assert.notEqual(tracker.getAgentModelId('codex'), 'fixture-codex-model');
  assert.deepEqual([...new Set(seen.opened)], [join(home, '.claude', 'settings.json')]);

  const scanner = new LocalRelayScanner({ homeDir: home, applicationsDir: apps, canRead: gate(['claude']) });
  const snapshot = await scanner.scan({ force: true });
  assert.equal(snapshot.cliBindings.find((b) => b.agentId === 'claude')?.currentModel, 'fixture-claude-model');
  assert.equal(snapshot.cliBindings.find((b) => b.agentId === 'opencode')?.currentModel, undefined);
  assert.deepEqual(snapshot.relays.find((r) => r.kind === 'cc-switch')?.channels, []);
  assert.ok(seen.requests.every((r) => r.auth !== `Bearer ${SECRET}`), 'the OpenCode key stays unread');
});

test('granting a source reads it; withdrawing stops further reads and forgets cached keys', async (t) => {
  const { home, apps } = fakeHome(t);
  const seen = watch(t, home);
  const granted = new Set<ExternalSourceId>(['cc-switch', 'opencode']);
  const scanner = new LocalRelayScanner({ homeDir: home, applicationsDir: apps, canRead: (id) => granted.has(id) });

  const before = await scanner.scan({ force: true });
  assert.equal(before.relays.find((r) => r.kind === 'cc-switch')?.channels[0]?.hasCredential, true);
  assert.ok(!JSON.stringify(before).includes(SECRET), 'the scan result never carries the key');
  const payload = await scanner.resolveImportPayload({ relayId: 'cc-switch', channelId: 'ch1' });
  assert.equal(payload?.apiKey, SECRET, 'the key is taken only for an explicit import');
  assert.ok(seen.requests.some((r) => r.auth === `Bearer ${SECRET}`), 'the Magpie key is used once OpenCode is granted');

  granted.clear();
  scanner.forget();
  seen.opened.length = 0;
  seen.requests.length = 0;
  const after = await scanner.scan({ force: true });
  assert.deepEqual(seen.opened, []);
  assert.deepEqual(after.relays.find((r) => r.kind === 'cc-switch')?.channels, []);
  assert.equal(await scanner.resolveImportPayload({ relayId: 'cc-switch', channelId: 'ch1' }), null);
  assert.equal(await scanner.resolveImportPayload({ relayId: 'magpie' }), null);
  assert.ok(seen.requests.every((r) => r.auth !== `Bearer ${SECRET}`), 'the forgotten key is not used again');
});

test('consent routes list every source as not agreed, and grant and withdraw per source', async (t) => {
  const { home } = fakeHome(t);
  const db = tempDatabases(t, 'af-consent-state-').open('state.sqlite');
  const store = new ConsentStore(db);
  const changed: ExternalSourceId[] = [];
  const app = new Hono();
  registerConsentRoutes(app, { consents: store, homeDir: home, onSourcesChanged: (id) => changed.push(id) });

  const list = async () => (await (await app.request('/api/external-sources')).json()) as { sources: ExternalSourceInfo[] };
  const first = await list();
  assert.deepEqual(first.sources.map((s) => s.id), [...EXTERNAL_SOURCE_IDS]);
  assert.ok(first.sources.every((s) => !s.granted));
  for (const s of first.sources) {
    // The whole file is read and then picked from; the description must not claim otherwise.
    assert.doesNotMatch(s.reads, /不读取/, s.id);
    if (!s.reads.startsWith('取')) assert.match(s.reads, /^读入整个文件，只取用/, s.id);
  }
  const cc = first.sources.find((s) => s.id === 'cc-switch')!;
  assert.deepEqual(cc.paths, [join(home, '.cc-switch', 'cc-switch.db')]);
  assert.equal(cc.includesSecrets, true);
  assert.match(cc.reads, /导入/);

  const put = (id: string, body: unknown) => app.request('/api/external-sources/' + id, {
    method: 'PUT', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  assert.equal((await put('cc-switch', { granted: true })).status, 200);
  assert.equal(store.isSourceGranted('cc-switch'), true);
  assert.equal(store.isSourceGranted('claude'), false);
  assert.ok((await list()).sources.find((s) => s.id === 'cc-switch')?.grantedAt);
  assert.equal((await put('cc-switch', { granted: false })).status, 200);
  assert.equal(store.isSourceGranted('cc-switch'), false);
  assert.deepEqual(changed, ['cc-switch', 'cc-switch']);

  assert.equal((await put('not-a-source', { granted: true })).status, 404);
  assert.equal((await put('claude', { granted: 'yes' })).status, 400);
  assert.equal(store.isSourceGranted('claude'), false);
});

test('migration 6 adds the consent tables to an existing database, starting with nothing agreed', (t) => {
  const dbs = tempDatabases(t, 'af-consent-db-');
  const file = 'history.db';
  // Build a database as version 5 left it: the full schema without the version 6 tables.
  const old = dbs.open(file);
  old.exec(`DROP TABLE external_source_consents; DROP TABLE workspace_command_approvals;
    DELETE FROM schema_migrations WHERE version = 6; PRAGMA user_version = 5;`);
  old.prepare("INSERT INTO app_settings (key, value_json, updated_at) VALUES ('kept', '\"yes\"', 1)").run();
  old.close();

  const db = dbs.open(file);
  assert.equal(Number((db.prepare('PRAGMA user_version').get() as { user_version: number }).user_version), 6);
  assert.equal((db.prepare("SELECT value_json FROM app_settings WHERE key = 'kept'").get() as { value_json: string }).value_json, '"yes"');
  const store = new ConsentStore(db);
  assert.equal(store.sourceGrants().size, 0);
  assert.deepEqual(store.listCommandRequests(), []);
  for (const id of EXTERNAL_SOURCE_IDS) assert.equal(store.isSourceGranted(id), false);
  db.close();
  // Reopening is a no-op and keeps what was stored.
  const again = dbs.open(file);
  new ConsentStore(again).setSourceGranted('codex', true);
  again.close();
  const third = dbs.open(file);
  assert.equal(new ConsentStore(third).isSourceGranted('codex'), true);
  third.close();
});
