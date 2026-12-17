import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { DatabaseSync } from 'node:sqlite';
import { appendKernelLog } from '../utils/logger.js';
import { PRIVATE_FILE_MODE, makeFilePrivate } from '../utils/private-files.js';

/**
 * Stored secrets are self-describing: `afsec:v1:` + base64url(nonce | tag | ciphertext),
 * AES-256-GCM with a random 96-bit nonce per value. Anything without a known prefix
 * is a legacy plaintext value. A later format gets a new version tag.
 */
export const SECRET_V1_PREFIX = 'afsec:v1:';
const KEY_BYTES = 32;
const NONCE_BYTES = 12;
const TAG_BYTES = 16;
const AAD = Buffer.from('agentflagship/providers.api_key', 'utf8');

export const KEY_FILE_NAME = 'secret.key';

/** Source of the 32-byte master key. A keychain backend can implement this later. */
export interface MasterKeySource {
  /** The existing key, or null if there is none or it cannot be read. Never creates one. */
  getKey(): Buffer | null;
  /** The existing key, or a new one created now. Throws only if no key can be stored. */
  getOrCreateKey(): Buffer;
  readonly description: string;
}

/** Key for in-memory databases: lives and dies with the process. */
export class MemoryKeySource implements MasterKeySource {
  private key: Buffer | null = null;
  readonly description = '内存';
  getKey() { return this.key; }
  getOrCreateKey() { return (this.key ??= randomBytes(KEY_BYTES)); }
}

/** Key in its own owner-only file next to the database, outside the database and its backups. */
export class FileKeySource implements MasterKeySource {
  private cached: Buffer | null = null;
  private warned = false;
  constructor(readonly file: string) {}

  private warnOnce(message: string, detail?: unknown) {
    if (this.warned) return;
    this.warned = true;
    appendKernelLog('WARN', 'SECRETS', message, detail);
  }
  get description() { return this.file; }

  getKey(): Buffer | null {
    if (this.cached) return this.cached;
    let data: Buffer;
    try {
      data = fs.readFileSync(this.file);
    } catch (error) {
      if ((error as NodeJS.ErrnoException)?.code !== 'ENOENT') {
        this.warnOnce('无法读取密钥文件，已保存的 API Key 暂不可用: ' + this.file, error);
      }
      return null;
    }
    if (data.length !== KEY_BYTES) {
      this.warnOnce('密钥文件长度异常，已保存的 API Key 暂不可用: ' + this.file);
      return null;
    }
    makeFilePrivate(this.file, warn);
    return (this.cached = data);
  }

  getOrCreateKey(): Buffer {
    const existing = this.getKey();
    if (existing) return existing;
    if (fs.existsSync(this.file)) {
      // Unreadable or malformed: keep the bytes for manual recovery, never overwrite them.
      const aside = this.file + '.unusable-' + Date.now();
      fs.renameSync(this.file, aside);
      appendKernelLog('WARN', 'SECRETS', '原密钥文件不可用，已改名保留并生成新密钥: ' + aside);
    }
    fs.mkdirSync(path.dirname(this.file), { recursive: true, mode: 0o700 });
    // Write a complete file under a temporary name, then publish it with link(), which
    // fails if another process (the MCP child) published a key first.
    const temp = this.file + '.' + randomUUID() + '.tmp';
    try {
      fs.writeFileSync(temp, randomBytes(KEY_BYTES), { mode: PRIVATE_FILE_MODE, flag: 'wx' });
      makeFilePrivate(temp, warn);
      try {
        fs.linkSync(temp, this.file);
      } catch (error) {
        if ((error as NodeJS.ErrnoException)?.code !== 'EEXIST') throw error;
      }
    } finally {
      fs.rmSync(temp, { force: true });
    }
    const key = this.getKey();
    if (!key) throw new Error('无法创建 API Key 加密密钥文件');
    return key;
  }
}

function warn(message: string, detail?: unknown) {
  appendKernelLog('WARN', 'SECRETS', message, detail);
}

export type OpenResult = { ok: true; value: string } | { ok: false; reason: 'no-key' | 'corrupt' | 'unknown-format' };

export class SecretBox {
  constructor(readonly source: MasterKeySource) {}

  static isSealed(stored: string): boolean {
    return /^afsec:v\d+:/.test(stored);
  }

  seal(plain: string): string {
    if (!plain) return '';
    const key = this.source.getOrCreateKey();
    const nonce = randomBytes(NONCE_BYTES);
    const cipher = createCipheriv('aes-256-gcm', key, nonce);
    cipher.setAAD(AAD);
    const body = Buffer.concat([cipher.update(plain, 'utf8'), cipher.final()]);
    return SECRET_V1_PREFIX + Buffer.concat([nonce, cipher.getAuthTag(), body]).toString('base64url');
  }

  /** Legacy plaintext is returned as is; the startup pass encrypts it. */
  open(stored: string): OpenResult {
    if (!stored) return { ok: true, value: '' };
    if (!SecretBox.isSealed(stored)) return { ok: true, value: stored };
    if (!stored.startsWith(SECRET_V1_PREFIX)) return { ok: false, reason: 'unknown-format' };
    const key = this.source.getKey();
    if (!key) return { ok: false, reason: 'no-key' };
    try {
      const raw = Buffer.from(stored.slice(SECRET_V1_PREFIX.length), 'base64url');
      if (raw.length < NONCE_BYTES + TAG_BYTES) return { ok: false, reason: 'corrupt' };
      const decipher = createDecipheriv('aes-256-gcm', key, raw.subarray(0, NONCE_BYTES));
      decipher.setAAD(AAD);
      decipher.setAuthTag(raw.subarray(NONCE_BYTES, NONCE_BYTES + TAG_BYTES));
      const value = Buffer.concat([decipher.update(raw.subarray(NONCE_BYTES + TAG_BYTES)), decipher.final()]).toString('utf8');
      return { ok: true, value };
    } catch {
      return { ok: false, reason: 'corrupt' };
    }
  }
}

const boxes = new WeakMap<DatabaseSync, SecretBox>();

export function keyFileFor(dbPath: string): string {
  return path.join(path.dirname(path.resolve(dbPath)), KEY_FILE_NAME);
}

export function registerSecretBox(db: DatabaseSync, box: SecretBox): SecretBox {
  boxes.set(db, box);
  return box;
}

/** The box registered by openKernelDatabase; a database opened another way gets a process-local key. */
export function secretBoxFor(db: DatabaseSync): SecretBox {
  let box = boxes.get(db);
  if (!box) {
    box = new SecretBox(new MemoryKeySource());
    boxes.set(db, box);
  }
  return box;
}

const reported = new Set<string>();

/** Decrypt a stored provider key; any failure yields '' so the UI asks for the key again. */
export function openProviderKey(db: DatabaseSync, providerId: string, stored: string): string {
  const result = secretBoxFor(db).open(stored);
  if (result.ok) return result.value;
  const marker = providerId + ':' + result.reason;
  if (!reported.has(marker)) {
    reported.add(marker);
    const why = result.reason === 'no-key' ? '找不到密钥文件' : result.reason === 'corrupt' ? '密钥不匹配或数据损坏' : '未知的加密格式';
    appendKernelLog('WARN', 'SECRETS', `服务商 ${providerId} 的 API Key 无法解密（${why}），已按未填写处理，请重新输入`);
  }
  return '';
}

/**
 * Encrypt legacy plaintext provider keys. Idempotent and atomic; runs on every start so a
 * value written by an older build is picked up again. Values that are already sealed are
 * left untouched, including ones that cannot be opened now (the key file may come back).
 */
export function sealLegacyProviderKeys(db: DatabaseSync, box: SecretBox): number {
  const rows = db.prepare('SELECT id, api_key FROM providers').all() as Array<{ id: unknown; api_key: unknown }>;
  const legacy = rows.filter(r => typeof r.api_key === 'string' && r.api_key !== '' && !SecretBox.isSealed(r.api_key));
  if (!legacy.length) return 0;
  // Overwrite freed bytes so the replaced plaintext does not linger in free pages.
  db.exec('PRAGMA secure_delete = ON;');
  db.exec('BEGIN IMMEDIATE;');
  let changed = 0;
  try {
    const update = db.prepare('UPDATE providers SET api_key = ? WHERE id = ? AND api_key = ?');
    for (const row of legacy) {
      changed += Number(update.run(box.seal(String(row.api_key)), String(row.id), String(row.api_key)).changes);
    }
    db.exec('COMMIT;');
  } catch (error) {
    try { db.exec('ROLLBACK;'); } catch { /* already rolled back */ }
    throw error;
  }
  try {
    db.exec('PRAGMA wal_checkpoint(TRUNCATE);');
  } catch (error) {
    warn('加密旧 API Key 后整理 WAL 失败', error);
  }
  appendKernelLog('INFO', 'SECRETS', `已加密 ${changed} 个旧版明文 API Key`);
  return changed;
}
