import assert from 'node:assert/strict';
import test from 'node:test';
import { cliRoles } from '../src/index.js';

const BUILTIN_CLI_IDS = [
  'claude',
  'codex',
  'opencode',
  'aider',
  'antigravity',
  'grok',
  'cursor',
  'codebuddy',
  'gemini',
  'qwen',
  'kimi',
  'copilot',
  'goose',
  'amp',
  'droid',
  'kiro',
  'cline',
  'kilo',
  'vibe',
  'auggie',
  'continue',
  'crush',
  'openhands',
  'rovodev',
] as const;

test('AF12: capability is never inferred from installation alone', () => {
  assert.equal(new Set(BUILTIN_CLI_IDS).size, 24);
  for (const id of BUILTIN_CLI_IDS) {
    const roles = cliRoles({ id, installed: false });
    assert.ok(!Object.values(roles).includes('已适配'));
    const scanned = cliRoles({ id, installed: true, scannedAt: 1, version: '0.0' });
    assert.equal(scanned.review === '已适配', id === 'claude');
    assert.equal(scanned.plan, scanned.review);
    assert.equal(scanned.check, scanned.write);
  }
  assert.equal(cliRoles({ id: 'goose', installed: true, scannedAt: 1 }).write, '未适配');
});
