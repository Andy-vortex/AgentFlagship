import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { workerEnv } from '../src/pty/worker-env.js';
import { PtyManager } from '../src/pty/pty-manager.js';

test('执行成员环境去掉内核专用变量，保留用户 Shell 导出的变量', () => {
  const env = workerEnv({
    PATH: '/usr/bin', HOME: '/home/u', LANG: 'zh_CN.UTF-8', HTTPS_PROXY: 'http://proxy:8080',
    ANTHROPIC_API_KEY: 'user-key', OPENAI_BASE_URL: 'https://example.test', XDG_CONFIG_HOME: '/home/u/.config',
    NODE_OPTIONS: '--max-old-space-size=4096', CODEX_HOME: '/home/u/.codex', UNSET: undefined,
    HOST: '127.0.0.1', PORT: '3001', AGENT_OFFICE_WORKSPACE: '/w', AGENT_OFFICE_UI_DIST: '/ui', AGENT_OFFICE_HOST: '0.0.0.0',
    ELECTRON_RUN_AS_NODE: '1', NODE_CHANNEL_FD: '3', NODE_CHANNEL_SERIALIZATION_MODE: 'json', AF_UNIT_PRICES: '{}', AF_SHADOW_DIFF: '1',
  }, { AGENT_OFFICE_ROLE: 'worker', LANG: 'C', HOME: undefined });
  assert.deepEqual(env, {
    PATH: '/usr/bin', LANG: 'C', HTTPS_PROXY: 'http://proxy:8080', ANTHROPIC_API_KEY: 'user-key',
    OPENAI_BASE_URL: 'https://example.test', XDG_CONFIG_HOME: '/home/u/.config', NODE_OPTIONS: '--max-old-space-size=4096',
    CODEX_HOME: '/home/u/.codex', AGENT_OFFICE_ROLE: 'worker',
  });
});

test('终端进程实际收到的环境不含内核专用变量', {timeout:5000}, async t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-env-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const out = path.join(dir, 'env.json');
  const saved = { PORT: process.env.PORT, ELECTRON_RUN_AS_NODE: process.env.ELECTRON_RUN_AS_NODE, AF_ENV_PROBE: process.env.AF_ENV_PROBE };
  t.after(() => { for (const [k, v] of Object.entries(saved)) { if (v === undefined) delete process.env[k]; else process.env[k] = v; } });
  process.env.PORT = '45678';
  process.env.AF_ENV_PROBE = 'kept';
  const exit = Promise.withResolvers<void>();
  process.env.ELECTRON_RUN_AS_NODE = '1';
  await new PtyManager().spawnProcess({command:process.execPath, cwd:dir, closeStdin:true,
    args:['-e', 'require("fs").writeFileSync(process.argv[1], JSON.stringify(process.env))', out],
    env:{ AGENT_OFFICE_ROLE: 'worker' }, onData(){}, onExit:() => exit.resolve()});
  await exit.promise;
  const seen = JSON.parse(readFileSync(out, 'utf8')) as Record<string, string>;
  assert.equal(seen.PORT, undefined);
  assert.equal(seen.ELECTRON_RUN_AS_NODE, undefined);
  assert.equal(seen.AF_ENV_PROBE, 'kept');
  assert.equal(seen.AGENT_OFFICE_ROLE, 'worker');
});
