import fs from 'node:fs';
import path from 'node:path';
import type { DatabaseSync } from 'node:sqlite';
import { appendKernelLog } from '../utils/logger.js';
import { ensurePrivateDir, makeFilePrivate, tightenDataDir } from '../utils/private-files.js';
import { getHistoryDbPath, initDatabase } from './database.js';
import { FileKeySource, MemoryKeySource, SecretBox, keyFileFor, registerSecretBox, sealLegacyProviderKeys } from './secret-box.js';

/**
 * Open the kernel's database with local storage protection: owner-only data directory and
 * files, the secret box for stored keys, and legacy plaintext keys sealed on every start.
 * Kernel code opens the database only here; database.ts stays free of local imports because
 * desktop packaging loads it on its own (see test/database-entry.test.ts).
 */
export function openKernelDatabase(dbPath: string = getHistoryDbPath()): DatabaseSync {
  const inMemory = dbPath === ':memory:';
  const warn = (message: string, detail?: unknown) => appendKernelLog('WARN', 'DB', message, detail);
  if (!inMemory) {
    const dir = path.dirname(dbPath);
    ensurePrivateDir(dir, warn);
    tightenDataDir(dir, ['logs', 'uploads', 'mcp'], warn);
    // Create the file owner-only before SQLite opens it; -wal and -shm inherit its mode.
    if (!fs.existsSync(dbPath)) fs.writeFileSync(dbPath, '', { mode: 0o600, flag: 'wx' });
  }

  const db = initDatabase(dbPath);

  if (!inMemory) {
    for (const file of [dbPath, dbPath + '-wal', dbPath + '-shm']) makeFilePrivate(file, warn);
  }
  // Not a schema version: a data pass that runs on every start, so plaintext written by an
  // older build after a downgrade is encrypted again. See docs/SECRETS.md.
  const secrets = registerSecretBox(db, new SecretBox(inMemory ? new MemoryKeySource() : new FileKeySource(keyFileFor(dbPath))));
  try {
    sealLegacyProviderKeys(db, secrets);
  } catch (error) {
    appendKernelLog('ERROR', 'SECRETS', '加密旧版明文 API Key 失败，本次启动保持原样', error);
  }
  return db;
}
