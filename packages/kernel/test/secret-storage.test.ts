import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { initDatabase } from '../src/db/database.js';
import { openKernelDatabase } from '../src/db/kernel-database.js';
import { KernelRepository } from '../src/db/repository.js';
import { ProviderKeyRequiredError } from '../src/db/queries-settings.js';
import { snapshotBeforeWorkbench } from '../src/db/workbench-backup.js';
import { FileKeySource, KEY_FILE_NAME, MemoryKeySource, SECRET_V1_PREFIX, SecretBox } from '../src/db/secret-box.js';
import { appendKernelLog, getKernelLogFilePath } from '../src/utils/logger.js';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { ModelQuotaTracker } from '../src/scanner/model-quota-tracker.js';

const KEY = 'sk-test-0123456789abcdefPLAINTEXTMARKER';
const posix = process.platform !== 'win32';

function fixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), 'af-secrets-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = join(root, 'home');
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  const dataDir = join(root, 'data');
  return { root, dataDir, dbPath: join(dataDir, 'history.db'), keyFile: join(dataDir, KEY_FILE_NAME) };
}

const stored = (db: DatabaseSync, id: string) => String((db.prepare('SELECT api_key FROM providers WHERE id=?').get(id) as { api_key: unknown }).api_key);
const contains = (file: string) => existsSync(file) && readFileSync(file).includes(Buffer.from(KEY));
const mode = (file: string) => statSync(file).mode & 0o777;

function insertPlain(db: DatabaseSync, id: string, key = KEY, baseUrl = 'https://api.example.invalid/v1') {
  db.prepare('INSERT INTO providers (id,name,type,base_url,api_key,models_json,is_verified,updated_at) VALUES (?,?,?,?,?,?,?,?)')
    .run(id, 'legacy', 'openai-compatible', baseUrl, key, '[]', 1, Date.now());
}

test('secret box: round trip, fresh nonce per value, self-describing format, tamper and wrong key are refused', () => {
  const box = new SecretBox(new MemoryKeySource());
  const a = box.seal(KEY);
  const b = box.seal(KEY);
  assert.ok(a.startsWith(SECRET_V1_PREFIX));
  assert.notEqual(a, b);
  assert.ok(!a.includes(KEY));
  assert.deepEqual(box.open(a), { ok: true, value: KEY });
  assert.deepEqual(box.open('plain-legacy'), { ok: true, value: 'plain-legacy' });
  assert.equal(box.seal(''), '');
  // Flip one bit in the decoded bytes (nonce, tag, first and last ciphertext byte), so the
  // stored value always really changes; editing a base64 character could leave it as it was.
  const raw = Buffer.from(a.slice(SECRET_V1_PREFIX.length), 'base64url');
  for (const index of [0, 12, 28, raw.length - 1]) {
    const changed = Buffer.from(raw);
    changed[index] ^= 0x01;
    const tampered = SECRET_V1_PREFIX + changed.toString('base64url');
    assert.notEqual(tampered, a);
    assert.deepEqual(box.open(tampered), { ok: false, reason: 'corrupt' }, 'byte ' + index);
  }
  const truncated = SECRET_V1_PREFIX + raw.subarray(0, raw.length - 1).toString('base64url');
  assert.deepEqual(box.open(truncated), { ok: false, reason: 'corrupt' });
  assert.deepEqual(new SecretBox(new MemoryKeySource()).open(a), { ok: false, reason: 'no-key' });
  assert.deepEqual(box.open('afsec:v9:abc'), { ok: false, reason: 'unknown-format' });
});

test('saved keys are encrypted in the column and readable through the repository; in-memory databases work', t => {
  const { dbPath, keyFile } = fixture(t);
  for (const file of [':memory:', dbPath]) {
    const db = openKernelDatabase(file);
    const repo = new KernelRepository(db);
    const saved = repo.upsertProvider({ name: 'p', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1', apiKey: KEY });
    assert.ok(saved.apiKey.includes('****'));
    assert.ok(stored(db, saved.id).startsWith(SECRET_V1_PREFIX));
    assert.ok(!stored(db, saved.id).includes(KEY));
    assert.equal(repo.getProviderRawById(saved.id)?.apiKey, KEY);
    assert.equal(repo.listProviders(false)[0].apiKey, KEY);
    assert.equal(repo.listProviders(true)[0].apiKey, saved.apiKey);
    // A masked or empty key on edit keeps the stored value as it is.
    repo.upsertProvider({ id: saved.id, name: 'renamed', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1/', apiKey: saved.apiKey });
    assert.equal(repo.getProviderRawById(saved.id)?.apiKey, KEY);
    db.close();
  }
  assert.ok(existsSync(keyFile));
  assert.equal(readFileSync(keyFile).length, 32);
  if (posix) assert.equal(mode(keyFile), 0o600);
});

test('moving a saved key to another Base URL requires typing the key again', t => {
  fixture(t);
  const db = openKernelDatabase(':memory:');
  t.after(() => db.close());
  const repo = new KernelRepository(db);
  const saved = repo.upsertProvider({ name: 'p', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1', apiKey: KEY });
  for (const apiKey of ['', saved.apiKey]) {
    assert.throws(() => repo.upsertProvider({ id: saved.id, name: 'p', type: 'openai-compatible', baseUrl: 'https://other.example.invalid/v1', apiKey }), ProviderKeyRequiredError);
  }
  assert.equal(repo.getProviderRawById(saved.id)?.baseUrl, 'https://api.example.invalid/v1');
  repo.upsertProvider({ id: saved.id, name: 'p', type: 'openai-compatible', baseUrl: 'https://other.example.invalid/v1', apiKey: 'sk-new' });
  assert.equal(repo.getProviderRawById(saved.id)?.apiKey, 'sk-new');
});

test('legacy plaintext rows are encrypted on start, idempotently, and leave no plaintext in the file or a later backup', async t => {
  const { dbPath } = fixture(t);
  const first = openKernelDatabase(dbPath);
  insertPlain(first, 'prov_legacy');
  insertPlain(first, 'prov_empty', '');
  first.close();
  assert.ok(contains(dbPath) || contains(dbPath + '-wal'));

  const db = openKernelDatabase(dbPath);
  const sealed = stored(db, 'prov_legacy');
  assert.ok(sealed.startsWith(SECRET_V1_PREFIX));
  assert.equal(stored(db, 'prov_empty'), '');
  assert.equal(new KernelRepository(db).getProviderRawById('prov_legacy')?.apiKey, KEY);
  db.close();

  const again = openKernelDatabase(dbPath);
  assert.equal(stored(again, 'prov_legacy'), sealed, 'a second start does not re-encrypt');
  again.close();
  assert.ok(!contains(dbPath), 'no plaintext left in the database file');
  assert.ok(!contains(dbPath + '-wal'), 'no plaintext left in the WAL');

  await snapshotBeforeWorkbench(dbPath);
  const backup = dbPath + '.pre-1.7.0.bak';
  assert.ok(existsSync(backup));
  assert.ok(!contains(backup), 'a backup made after the migration holds no plaintext key');
  assert.ok(readFileSync(backup).includes(Buffer.from(SECRET_V1_PREFIX)));
  assert.ok(!readFileSync(backup).includes(readFileSync(join(dbPath, '..', KEY_FILE_NAME))), 'the master key is not in the backup');
});

test('a missing or wrong key file yields an absent key, not a crash or garbage', t => {
  const { dbPath, keyFile } = fixture(t);
  const db = openKernelDatabase(dbPath);
  const id = new KernelRepository(db).upsertProvider({ name: 'p', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1', apiKey: KEY }).id;
  db.close();

  rmSync(keyFile);
  let reopened = openKernelDatabase(dbPath);
  let repo = new KernelRepository(reopened);
  assert.equal(repo.getProviderRawById(id)?.apiKey, '');
  assert.equal(repo.listProviders(true)[0].apiKey, '');
  assert.ok(stored(reopened, id).startsWith(SECRET_V1_PREFIX), 'the unreadable value is kept, not overwritten');
  reopened.close();

  writeFileSync(keyFile, Buffer.alloc(32, 7), { mode: 0o600 });
  reopened = openKernelDatabase(dbPath);
  repo = new KernelRepository(reopened);
  assert.equal(repo.getProviderRawById(id)?.apiKey, '');
  // Typing the key again stores it under the current key.
  repo.upsertProvider({ id, name: 'p', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1', apiKey: KEY });
  assert.equal(repo.getProviderRawById(id)?.apiKey, KEY);
  reopened.close();

  writeFileSync(keyFile, 'short');
  const source = new FileKeySource(keyFile);
  assert.equal(source.getKey(), null);
  assert.equal(source.getOrCreateKey().length, 32, 'a malformed key file is set aside, not overwritten');
  assert.ok(readdirSync(join(keyFile, '..')).some(name => name.startsWith(KEY_FILE_NAME + '.unusable-')));
  const log = readFileSync(getKernelLogFilePath(), 'utf8');
  assert.match(log, /无法解密/);
  assert.ok(!log.includes(KEY), 'the log never contains the secret');
});

test('data directory, database, WAL, backup, key and log files are owner-only on POSIX', { skip: !posix && 'POSIX modes only' }, async t => {
  const { dataDir, dbPath, keyFile } = fixture(t);
  mkdirSync(dataDir, { recursive: true, mode: 0o755 });
  chmodSync(dataDir, 0o755);
  writeFileSync(join(dataDir, 'quota-usage.json'), '{}', { mode: 0o644 });
  chmodSync(join(dataDir, 'quota-usage.json'), 0o644);
  const db = openKernelDatabase(dbPath);
  new KernelRepository(db).upsertProvider({ name: 'p', type: 'openai-compatible', baseUrl: 'https://api.example.invalid/v1', apiKey: KEY });
  assert.equal(mode(dataDir), 0o700);
  for (const file of [dbPath, dbPath + '-wal', dbPath + '-shm', keyFile, join(dataDir, 'quota-usage.json')]) {
    assert.equal(mode(file), 0o600, file);
  }
  db.close();
  await snapshotBeforeWorkbench(dbPath);
  assert.equal(mode(dbPath + '.pre-1.7.0.bak'), 0o600);

  // Files left loose by an older build are tightened on the next start.
  chmodSync(dataDir, 0o755);
  chmodSync(dbPath + '.pre-1.7.0.bak', 0o644);
  openKernelDatabase(dbPath).close();
  assert.equal(mode(dataDir), 0o700);
  assert.equal(mode(dbPath + '.pre-1.7.0.bak'), 0o600);

  appendKernelLog('INFO', 'TEST', 'line');
  assert.equal(mode(join(getKernelLogFilePath(), '..')), 0o700);
  assert.equal(mode(getKernelLogFilePath()), 0o600);
});

test('a real kernel start applies the protection: owner-only files and legacy keys sealed', async t => {
  const { root, dataDir, dbPath, keyFile } = fixture(t);
  // An older build left a plaintext key behind.
  const old = initDatabase(dbPath);
  insertPlain(old, 'prov_legacy');
  old.close();
  if (posix) chmodSync(dataDir, 0o755);
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  t.mock.method(ModelQuotaTracker.prototype, 'refreshAll', async () => {});
  const workspace = join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath });
  assert.equal(kernel.repo.getProviderRawById('prov_legacy')?.apiKey, KEY);
  await kernel.close();
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    assert.ok(stored(db, 'prov_legacy').startsWith(SECRET_V1_PREFIX));
  } finally { db.close(); }
  assert.ok(!contains(dbPath));
  assert.equal(readFileSync(keyFile).length, 32);
  if (posix) {
    assert.equal(mode(dataDir), 0o700);
    for (const file of [dbPath, keyFile]) assert.equal(mode(file), 0o600, file);
  }
});
