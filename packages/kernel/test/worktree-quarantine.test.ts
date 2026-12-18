import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { initDatabase } from '../src/db/database.js';
import { getKernelLogFilePath } from '../src/utils/logger.js';
import {
  QUARANTINE_SETTINGS_KEY, WorktreeQuarantine, appSettingsQuarantineStore, type QuarantineStore,
} from '../src/pty/worktree-quarantine.js';

/** 把内核日志重定向到临时主目录，返回读取本测试期间新增日志行的函数。 */
function captureKernelLog(t: TestContext): () => string[] {
  const home = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-quarantine-log-'));
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key]; else process.env[key] = value;
    }
    rmSync(home, { recursive: true, force: true });
  });
  return () => {
    const file = getKernelLogFilePath();
    return existsSync(file) ? readFileSync(file, 'utf8').split('\n').filter(line => line.startsWith('[')) : [];
  };
}

const valid = { path: path.join(os.tmpdir(), 'q-valid'), workspacePath: os.tmpdir(), reason: '测试', pids: [1], at: 1 };

test('隔离清单存储的 JSON 损坏：不抛错，按空清单处理，并写一条内核日志', t => {
  const logs = captureKernelLog(t);
  const db = initDatabase(':memory:');
  t.after(() => db.close());
  db.prepare('INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)')
    .run(QUARANTINE_SETTINGS_KEY, '{not json', Date.now());
  const quarantine = new WorktreeQuarantine(appSettingsQuarantineStore(db));

  assert.deepEqual(quarantine.list(), []);
  assert.equal(quarantine.has(valid.path), false);
  const lines = logs().filter(line => line.includes('[WORKTREE]') && line.includes('隔离清单'));
  assert.equal(lines.length, 1, `同一损坏只记一条日志：${lines.join(' | ')}`);
  assert.match(lines[0], /\[WARN\].*读取失败或内容损坏，按空清单处理/);

  // 损坏不影响继续使用：新的隔离条目覆盖损坏内容，之后读取恢复正常。
  quarantine.add(valid);
  assert.deepEqual(quarantine.list().map(e => e.path), [path.resolve(valid.path)]);
});

test('隔离清单读取异常、非数组、含无效条目：均降级处理并各记一条日志', t => {
  const logs = captureKernelLog(t);
  let value: unknown = { not: 'an array' };
  let fail = false;
  const store: QuarantineStore = {
    read: () => { if (fail) throw new Error('store offline'); return value; },
    write: entries => { value = entries; },
  };
  const quarantine = new WorktreeQuarantine(store);
  const count = (pattern: RegExp) => logs().filter(line => pattern.test(line)).length;

  assert.deepEqual(quarantine.list(), []);
  assert.deepEqual(quarantine.list(), []);
  assert.equal(count(/内容不是数组（object）/), 1, '同一问题连续出现只记一次');

  fail = true;
  assert.doesNotThrow(() => quarantine.list());
  assert.deepEqual(quarantine.list(), []);
  assert.equal(count(/读取失败或内容损坏/), 1);
  assert.match(readFileSync(getKernelLogFilePath(), 'utf8'), /store offline/, '日志带上读取异常的原因');

  fail = false;
  value = [valid, { path: '', reason: 1 }, 'junk'];
  assert.deepEqual(quarantine.list().map(e => e.path), [valid.path], '只保留有效条目');
  assert.equal(count(/丢弃 2 条无效条目，保留 1 条/), 1);

  value = [valid];
  quarantine.list();
  const before = logs().length;
  quarantine.list();
  assert.equal(logs().length, before, '读取正常时不写日志');
});
