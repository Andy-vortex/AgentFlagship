import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, type FlowKernel, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// The review's evidence about the candidate itself: the coverage of its diff with integrity blocks
// when the diff is too large to read (AF_SHADOW_DIFF), the lock-file preflight, and the offline
// preparation a user can approve when only a declared dependency is missing.

const CHUNK = 32 * 1024;
const big = 'new data\n'.repeat(12_000);

interface Block { sha: string; index: number; bytes: number; digest: string; files?: number[] }
interface Receipt {
  runId: string; reason: string; revision: number; baseline?: string; candidate?: string;
  coverage?: { sha: string; bytes?: number; files: Array<{ name: string; binary: boolean; removed: boolean; bytes?: number }>;
    inventoryComplete: boolean; readable: boolean; blocks: Block[]; expected: number };
  preflight?: { sha: string; manager: string; locks: string[]; scripts: string[]; eligible: boolean; note: string; lockHash?: string;
    results?: Array<{ name: string; exitCode: number | null; status: string }> };
}
type Recovery = { runId: string; revision: number; expectedSha: string; actions: string[]; reason?: string };

async function session(kernel: FlowKernel): Promise<string> {
  return (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
}

/**
 * Polls a kernel route once a second: reading recoveries inspects every run with git, so a tight
 * loop would slow down the very run the test waits for.
 */
async function poll<T>(read: () => Promise<T | undefined>, label: string, timeoutMs = 60_000): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await read();
    if (value) return value;
    if (Date.now() > deadline) throw new Error('timed out waiting for ' + label);
    await new Promise(resolve => setTimeout(resolve, 1000));
  }
}

async function receiptOf(kernel: FlowKernel, sessionId: string, runId: string, label: string): Promise<Receipt> {
  return poll(async () => {
    const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    return (view.body.deliveries as Receipt[]).find(d => d.runId === runId && !['ACTIVE', 'RETURNED'].includes(d.reason));
  }, label, 60_000);
}

/** Plans, approves and waits for the run's result message; returns the run id. */
async function runOnce(kernel: FlowKernel, events: EventSocket<any>, sessionId: string): Promise<string> {
  const card = await requestPlan(kernel, events, sessionId);
  const planId = card.message.planPayload.planId;
  const runId = 'run_' + planId;
  const seen = events.events.filter(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK').length;
  const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.message.id } });
  assert.equal(approved.status, 200);
  await until(() => events.events.filter(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK').length > seen,
    'the result of ' + runId, 150_000);
  return runId;
}

/** The candidate's diff exactly as the review reads it. */
function candidateDiff(kernel: FlowKernel, base: string, sha: string): Buffer {
  return execFileSync('git', ['diff', '--src-prefix=a/', '--dst-prefix=b/', '--no-ext-diff', '--no-textconv', '--no-color',
    '--submodule=short', '--find-renames', base, sha, '--'], { cwd: kernel.workspace, maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] });
}

const bigScript: Script = {
  plan: { tasks: [task('api', 'api.txt')] },
  workers: [{ match: '[执行单] api ', write: { 'api.txt': big }, lines: ['已写入 api.txt'] }],
};

describe('an unreadable diff: integrity blocks a reader can recompute; a pnpm lock is not eligible', () => {
  let kernel: FlowKernel;
  let receipt: Receipt;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: bigScript,
      prepare({ workspace }) {
        writeFileSync(path.join(workspace, 'pnpm-lock.yaml'), "lockfileVersion: '9.0'\n");
        execFileSync('git', ['add', '.'], { cwd: workspace });
        execFileSync('git', ['commit', '-q', '-m', 'pnpm lock'], { cwd: workspace });
      },
    });
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('a worker writing about 100 KB leaves a complete inventory, an unreadable diff and one block per 32 KiB', { timeout: 200_000 }, async () => {
    const events = await kernel.ws<any>();
    const sessionId = await session(kernel);
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false }) })).status, 200);
    const runId = await runOnce(kernel, events, sessionId);
    receipt = await receiptOf(kernel, sessionId, runId, 'the receipt of the large run');
    const coverage = receipt.coverage;
    assert.ok(coverage, 'coverage in the receipt: ' + JSON.stringify(receipt) + kernelLogTail(kernel));
    assert.equal(coverage.sha, receipt.candidate);
    assert.equal(coverage.readable, false);
    assert.equal(coverage.inventoryComplete, true);
    assert.deepEqual(coverage.files.map(f => [f.name, f.bytes, f.binary, f.removed]), [['api.txt', big.length, false, false]]);
    const data = candidateDiff(kernel, receipt.baseline!, receipt.candidate!);
    assert.equal(coverage.bytes, data.length);
    assert.equal(coverage.expected, Math.ceil(data.length / CHUNK));
    assert.equal(coverage.blocks.length, coverage.expected);
    coverage.blocks.forEach((block, index) => {
      const part = data.subarray(index * CHUNK, (index + 1) * CHUNK);
      const digest = createHash('sha256').update(JSON.stringify([receipt.candidate, index])).update(part).digest('hex');
      assert.deepEqual(block, { sha: receipt.candidate, index, bytes: part.length, digest, files: [0] }, 'block ' + index);
    });
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  it('the preflight names the pnpm lock and does not offer an offline preparation', () => {
    const plan = receipt.preflight;
    assert.ok(plan, JSON.stringify(receipt));
    assert.equal(plan.sha, receipt.candidate);
    assert.equal(plan.manager, 'pnpm');
    assert.deepEqual(plan.locks, ['pnpm-lock.yaml']);
    assert.deepEqual(plan.scripts, ['test']);
    assert.equal(plan.eligible, false);
    assert.equal(plan.lockHash, undefined);
    assert.equal(plan.note, '仅支持单包 npm、唯一 package-lock v3，其他项目需人工准备');
  });
});

describe('AF_SHADOW_DIFF=0: an unreadable diff gets no blocks', () => {
  let kernel: FlowKernel;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, { script: bigScript, env: { AF_SHADOW_DIFF: '0' } });
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('the coverage keeps its size and inventory, without blocks', { timeout: 200_000 }, async () => {
    const events = await kernel.ws<any>();
    const sessionId = await session(kernel);
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false }) })).status, 200);
    const runId = await runOnce(kernel, events, sessionId);
    const receipt = await receiptOf(kernel, sessionId, runId, 'the receipt of the large run');
    const coverage = receipt.coverage;
    assert.ok(coverage, JSON.stringify(receipt));
    assert.equal(coverage.readable, false);
    assert.equal(coverage.inventoryComplete, true);
    assert.ok(coverage.expected >= 3, 'expected ' + coverage.expected);
    assert.deepEqual(coverage.blocks, []);
    // The plain fixture has no lock file: nothing to prepare.
    assert.equal(receipt.preflight?.manager, '未知或冲突');
    assert.equal(receipt.preflight?.eligible, false);
  });

  it('a recovery request that is malformed JSON or a falsy value is 400; any other value is checked (409)', async () => {
    const sessionId = await session(kernel);
    const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    const runId: string = view.body.deliveries[0].runId;
    const post = (rawBody: string) => kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId }, rawBody, headers: { 'Content-Type': 'application/json' } });
    for (const raw of ['not json', 'null', 'false', '0', '""']) {
      const res = await post(raw);
      assert.equal(res.status, 400, raw + ': ' + JSON.stringify(res.body));
    }
    for (const raw of ['{}', '{"action":"end"}']) {
      const res = await post(raw);
      assert.equal(res.status, 409, raw + ': ' + JSON.stringify(res.body));
    }
  });
});

/** npm's own entry script next to this Node, so it runs as `node npm-cli.js` on every system. */
function npmCli(): string | undefined {
  const dir = path.dirname(process.execPath);
  return [path.join(dir, 'node_modules', 'npm', 'bin', 'npm-cli.js'), path.join(dir, '..', 'lib', 'node_modules', 'npm', 'bin', 'npm-cli.js')]
    .find(existsSync);
}

/** Folders named node_modules under `dir`, leaving out the stub CLIs' own folder in bin. */
function nodeModules(dir: string, skip: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (!entry.isDirectory() || full === skip || entry.name === '.git') continue;
    if (entry.name === 'node_modules') found.push(full);
    else found.push(...nodeModules(full, skip));
  }
  return found;
}

const cli = npmCli();
const PACKAGE = 'af-fixture-only';
const TARBALL = PACKAGE + '-1.0.0.tgz';

describe('prepare: a declared dependency is missing, the user approves an offline npm ci, the same commit passes', { skip: cli ? false : 'npm not found next to Node' }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let runId: string;
  let base: string;
  let receipt: Receipt;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: { plan: { tasks: [task('api', 'api.txt')] }, workers: [{ match: '[执行单] api ', write: { 'api.txt': 'ok\n' }, lines: ['已写入 api.txt'] }] },
      prepare({ root, home, workspace }) {
        // A local package in the kernel user's npm cache (<home>/.npm), and a v3 lock that points at
        // the registry with its sha512, as an `npm install` from the registry would have written it.
        const pack = path.join(root, 'pack');
        mkdirSync(pack);
        writeFileSync(path.join(pack, 'package.json'), JSON.stringify({ name: PACKAGE, version: '1.0.0' }));
        writeFileSync(path.join(pack, 'index.js'), 'module.exports = true;\n');
        const npm = (cache: string, ...args: string[]) => execFileSync(process.execPath, [cli!, ...args], { cwd: pack, encoding: 'utf8', windowsHide: true, env: {
          PATH: process.env.PATH, SYSTEMROOT: process.env.SYSTEMROOT, HOME: home, USERPROFILE: home, npm_config_cache: cache,
          npm_config_offline: 'true', npm_config_ignore_scripts: 'true', npm_config_update_notifier: 'false', npm_config_audit: 'false', npm_config_fund: 'false' } });
        npm(path.join(home, '.npm'), 'pack', '--silent');
        // Where the kernel looks for the user's npm cache differs on Windows: the Rust kernel uses
        // <home>/.npm everywhere, this repository's TypeScript kernel npm's own Windows default,
        // %LOCALAPPDATA%\npm-cache (<home>\npm-cache here, as the kernel runs without LOCALAPPDATA).
        // The package is in both, so either kernel finds it.
        for (const cache of process.platform === 'win32' ? ['.npm', 'npm-cache'] : ['.npm']) npm(path.join(home, cache), 'cache', 'add', './' + TARBALL);
        const integrity = 'sha512-' + createHash('sha512').update(readFileSync(path.join(pack, TARBALL))).digest('base64');
        const manifest = { name: 'prepared', private: true, scripts: { test: 'node check.cjs' }, devDependencies: { [PACKAGE]: '1.0.0' } };
        writeFileSync(path.join(workspace, 'package.json'), JSON.stringify(manifest, null, 2) + '\n');
        writeFileSync(path.join(workspace, 'package-lock.json'), JSON.stringify({ name: 'prepared', lockfileVersion: 3, requires: true, packages: {
          '': { name: 'prepared', devDependencies: manifest.devDependencies },
          ['node_modules/' + PACKAGE]: { version: '1.0.0', resolved: 'https://registry.npmjs.org/' + PACKAGE + '/-/' + TARBALL, integrity, dev: true },
        } }, null, 2) + '\n');
        writeFileSync(path.join(workspace, '.gitignore'), 'node_modules/\n');
        writeFileSync(path.join(workspace, 'check.cjs'), `require('node:assert/strict').equal(require('${PACKAGE}'), true);\n`);
        execFileSync('git', ['add', '.'], { cwd: workspace });
        execFileSync('git', ['commit', '-q', '-m', 'prepared checks'], { cwd: workspace });
      },
    });
    events = await kernel.ws<any>();
    sessionId = await session(kernel);
    base = kernel.git('rev-parse', 'HEAD');
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('the first run stops at the workspace-command gate; the user approves the test script', { timeout: 200_000 }, async () => {
    const first = await runOnce(kernel, events, sessionId);
    assert.equal((await receiptOf(kernel, sessionId, first, 'the gated run')).reason, 'CHECK_PERMISSION');
    const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    const pending = (commands.body.requests ?? []).filter((r: { status: string }) => r.status === 'pending');
    assert.deepEqual(pending.map((r: { commands: unknown }) => r.commands), [[{ name: 'test', command: 'node check.cjs' }]]);
    const decided = await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending[0].id }, body: { decision: 'approve', contentHash: pending[0].contentHash } });
    assert.equal(decided.status, 200);
  });

  it('the second run finds the dependency missing, keeps the candidate and offers prepare', { timeout: 200_000 }, async () => {
    runId = await runOnce(kernel, events, sessionId);
    receipt = await receiptOf(kernel, sessionId, runId, 'the run missing a dependency');
    assert.equal(receipt.reason, 'MISSING_DEPENDENCY', JSON.stringify(receipt) + kernelLogTail(kernel));
    const plan = receipt.preflight!;
    assert.equal(plan.eligible, true, JSON.stringify(plan));
    assert.equal(plan.manager, 'npm');
    assert.deepEqual(plan.locks, ['package-lock.json']);
    const lock = execFileSync('git', ['show', base + ':package-lock.json'], { cwd: kernel.workspace });
    assert.equal(plan.lockHash, createHash('sha256').update(lock).digest('hex'));
    assert.deepEqual(plan.results, [{ name: 'test', exitCode: 1, status: 'missing' }]);
    assert.equal(kernel.calls().filter(c => c.event === 'review').length, 0, 'no review without a valid check');
    const preview = await poll(async () => {
      const list = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      return (list.body as Recovery[]).find(r => r.runId === runId);
    }, 'the recovery entry');
    assert.ok(preview.actions.includes('prepare'), JSON.stringify(preview) + kernelLogTail(kernel));
    assert.equal(preview.expectedSha, receipt.candidate);
  });

  it('prepare with a stale commit is refused; with the candidate it checks the same commit and passes', { timeout: 300_000 }, async () => {
    const preview = ((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body as Recovery[]).find(r => r.runId === runId)!;
    const workers = kernel.calls().filter(c => c.event === 'worker').length;
    const body = { action: 'prepare', revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: 'prepare-' + runId };
    const stale = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body: { ...body, expectedSha: base } });
    assert.equal(stale.status, 409);
    const seen = events.events.filter(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK').length;
    const prepared = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body });
    assert.equal(prepared.status, 200, JSON.stringify(prepared.body));
    assert.deepEqual(prepared.body, { ok: true, duplicate: false });
    await until(() => events.events.filter(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK').length > seen,
      'the result of the prepared review', 200_000);
    const after = await poll(async () => {
      const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
      return (view.body.deliveries as Receipt[]).find(d => d.runId === runId && d.reason !== 'MISSING_DEPENDENCY' && !['ACTIVE', 'RETURNED'].includes(d.reason));
    }, 'the receipt after the prepared review');
    assert.equal(after.reason, 'AWAITING_MERGE', JSON.stringify(after) + kernelLogTail(kernel));
    assert.equal(after.candidate, receipt.candidate, 'the same commit was checked');
    assert.deepEqual(after.preflight?.results, [{ name: 'test', exitCode: 0, status: 'passed' }]);
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, workers, 'no worker ran again');
    const reviews = kernel.calls().filter(c => c.event === 'review');
    assert.deepEqual(reviews.map(r => r.candidateSha), [receipt.candidate]);
    assert.equal(kernel.git('rev-parse', 'HEAD'), base, 'nothing was merged');
    assert.deepEqual(nodeModules(kernel.root, path.join(kernel.root, 'bin')), [], 'no installed packages are left in the workspace or the candidate');
    const again = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body });
    assert.equal(again.status, 200);
    assert.equal(again.body.duplicate, true);
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
