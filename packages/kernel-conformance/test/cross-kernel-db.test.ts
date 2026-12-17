import assert from 'node:assert/strict';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { kernelCommand, startKernel, type Kernel } from '../src/kernel.js';

// Both kernels must be able to open the other's database. AO_KERNEL_CMD_B names the second
// kernel the same way as AO_KERNEL_CMD (a JSON array of argv); without it this file is skipped.
// Example: the TypeScript kernel as A (AO_KERNEL_CMD unset) and the Rust kernel as B.
function commandB(): { argv: string[] } | undefined {
  const raw = process.env.AO_KERNEL_CMD_B;
  if (!raw) return undefined;
  const argv: unknown = JSON.parse(raw);
  if (!Array.isArray(argv) || argv.length === 0 || argv.some(a => typeof a !== 'string')) {
    throw new Error('AO_KERNEL_CMD_B must be a JSON array of strings, for example ["/path/to/kernel"]');
  }
  return { argv: argv as string[] };
}

const b = commandB();
const skip = b ? false : 'AO_KERNEL_CMD_B is not set';

/**
 * The schema as sqlite_master lists it, with whitespace runs in the SQL folded. The planner's
 * statistics tables (sqlite_stat1/2/3/4, written by PRAGMA optimize) are left out: which of them
 * exist depends on how SQLite was compiled, and builds without one ignore it.
 */
function schema(home: string): string[] {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    return (db.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT GLOB 'sqlite_stat*' ORDER BY type, name").all() as { type: string; name: string; tbl_name: string; sql: string | null }[])
      .map(r => [r.type, r.name, r.tbl_name, (r.sql ?? '').replace(/\s+/g, ' ').trim()].join(' | '));
  } finally { db.close(); }
}

async function fill(kernel: Kernel): Promise<{ id: string; masked: string }> {
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '跨内核会话' } });
  assert.equal(created.status, 201);
  const id = created.body.session.session.id;
  const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id }, body: { content: '跨内核消息' } });
  assert.equal(sent.status, 201);
  await kernel.api<any>('POST /api/memories', { body: { workspacePath: kernel.workspace, ruleSummary: '跨内核记忆' } });
  await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'codex' }, body: { granted: true } });
  await kernel.api<any>('POST /api/providers', { body: { name: '跨内核服务商', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', apiKey: 'sk-cross-kernel-0123456789', models: ['m'] } });
  const providers = await kernel.api<any>('GET /api/providers');
  const masked = providers.body.providers.find((p: { name: string }) => p.name === '跨内核服务商').maskedApiKey;
  return { id, masked };
}

async function check(kernel: Kernel, { id, masked }: { id: string; masked: string }): Promise<void> {
  const found = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
  assert.equal(found.status, 200, kernel.output());
  assert.equal(found.body.session.session.title, '跨内核会话');
  assert.ok(found.body.session.messages.some((m: { content: string }) => m.content === '跨内核消息'));
  const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: kernel.workspace } });
  assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '跨内核记忆'));
  const sources = await kernel.api<any>('GET /api/external-sources');
  assert.equal(sources.body.sources.find((s: { id: string }) => s.id === 'codex').granted, true);
  const providers = await kernel.api<any>('GET /api/providers');
  const provider = providers.body.providers.find((p: { name: string }) => p.name === '跨内核服务商');
  assert.ok(provider, 'the provider is listed');
  assert.ok(masked.length > 0);
  assert.equal(provider.maskedApiKey, masked, 'the sealed key opens with the same key file');
}

describe('switching kernels on one data directory', { skip }, () => {
  for (const [label, first, second] of [['A then B', 'A', 'B'], ['B then A', 'B', 'A']] as const) {
    it(`${label}: the second kernel reads everything the first wrote, schema unchanged`, async t => {
      const pick = (which: 'A' | 'B') => (which === 'A' ? kernelCommand() : b!);
      const one = await startKernel(t, { command: pick(first) });
      const written = await fill(one);
      const code = await one.stop();
      if (process.platform !== 'win32') assert.equal(code, 0, one.output());
      const before = schema(one.home);
      const two = await startKernel(t, { command: pick(second), reuse: { root: one.root, home: one.home, workspace: one.workspace } });
      await check(two, written);
      await two.stop();
      assert.deepEqual(schema(one.home), before, 'opening the database does not change its schema');
    });
  }

  it('both kernels create the same schema from scratch', async t => {
    const a = await startKernel(t, { command: kernelCommand() });
    await a.stop();
    const other = await startKernel(t, { command: b! });
    await other.stop();
    assert.deepEqual(schema(other.home), schema(a.home));
  });
});
