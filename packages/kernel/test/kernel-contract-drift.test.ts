import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { checkWorldOperations, contractDir, generate, repoRoot } from './support/contract/generate.js';

// Guards docs/kernel-contract against drift from the kernel: the generated files must match the
// source, every registered route and every protocol message must be in the contract, and each
// needs a conformance case or a written reason in uncovered.json.

const generated = generate();
const suiteDir = path.join(repoRoot, 'packages', 'kernel-conformance', 'test');
const suiteText = readdirSync(suiteDir).filter(f => f.endsWith('.ts')).map(f => readFileSync(path.join(suiteDir, f), 'utf8')).join('\n');
const uncovered = JSON.parse(readFileSync(path.join(contractDir, 'uncovered.json'), 'utf8')) as {
  routes: Record<string, string>;
  successNotReached: Record<string, string>;
  serverEvents: Record<string, string>;
  clientMessages: Record<string, string>;
};

test('contract files are up to date with the kernel source', () => {
  const stale = Object.entries(generated.files)
    .filter(([name, text]) => {
      try { return readFileSync(path.join(contractDir, name), 'utf8') !== text; } catch { return true; }
    })
    .map(([name]) => name);
  assert.deepEqual(stale, [], 'refresh with: pnpm --filter @agent-office/kernel exec tsx test/support/contract/generate.ts --write');
});

test('the contract has no member whose type gives no information, except the listed ones', () => {
  assert.deepEqual(generated.opaque, ['GET /api/workspace/tree 200.changedFiles[]']);
});

test('every route registered on the running app is in openapi.yaml', async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-drift-')));
  const home = process.env.HOME;
  process.env.HOME = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const ui = path.join(root, 'ui');
  mkdirSync(ui);
  writeFileSync(path.join(ui, 'index.html'), '<!doctype html>');
  const kernel = await startKernelServer({ port: 0, workspacePath: root, dbPath: ':memory:', uiDistDir: ui });
  t.after(() => kernel.close());
  const registered = new Set(kernel.app.routes
    .filter(r => r.method !== 'ALL')
    .map(r => r.method + ' ' + (r.path === '*' || r.path === '/*' ? '/{uiPath}' : r.path.replace(/:([A-Za-z]+)/g, '{$1}'))));
  // Operations from world-operations.json (x-kernel: rust-only) are served by the Rust kernel only.
  const rustOnly = new Set(generated.rustOnly);
  const documented = new Set(generated.operations.filter(k => !rustOnly.has(k)));
  assert.deepEqual([...registered].filter(k => !documented.has(k)).sort(), [], 'registered but not in the contract');
  assert.deepEqual([...documented].filter(k => !registered.has(k)).sort(), [], 'in the contract but not registered');
});

test('rust-only operations are exactly the ones world-operations.json declares', () => {
  const world = (JSON.parse(readFileSync(path.join(contractDir, 'world-operations.json'), 'utf8')) as { operations: { method: string; path: string }[] })
    .operations.map(o => o.method + ' ' + o.path).sort();
  assert.deepEqual([...generated.rustOnly].sort(), world);
  const markers = generated.files['openapi.yaml'].split('\n').filter(line => /^\s*x-kernel:/.test(line));
  assert.deepEqual(markers.map(line => line.trim()), world.map(() => 'x-kernel: "rust-only"'), 'x-kernel appears only on the declared operations');
});

interface Op { path: string; description: string; pathParameters?: unknown[]; responses: Record<string, string>; errors?: Record<string, string[]> }

test('world-operations.json is refused when it disagrees with world.ts or with itself', () => {
  const doc = JSON.parse(readFileSync(path.join(contractDir, 'world-operations.json'), 'utf8')) as { operations: Op[] };
  assert.equal(checkWorldOperations(doc).length, doc.operations.length);
  const broken = (change: (ops: Op[]) => void) => {
    const copy = structuredClone(doc);
    change(copy.operations);
    return () => checkWorldOperations(copy);
  };
  assert.throws(broken(ops => { ops.pop(); }), /WORLD_ROUTES/);
  assert.throws(broken(ops => { ops.push({ ...ops[0], path: '/api/world/extra' }); }), /WORLD_ROUTES/);
  assert.throws(broken(ops => { ops.push({ ...ops[0] }); }), /duplicate/);
  assert.throws(broken(ops => { ops[0].errors = { '503': ['NOT_A_WORLD_CODE'] }; }), /WORLD_ERROR_CODES/);
  assert.throws(broken(ops => { ops[0].path = '/world'; }), /outside \/api/);
  assert.throws(broken(ops => { ops[3].pathParameters = []; }), /path parameters/);
  assert.throws(broken(ops => { ops[0].responses = { '404': 'WorldSnapshot' }; }), /2xx/);
  assert.throws(broken(ops => { ops[0].errors = { '401': ['WORLD_LEDGER_CORRUPT'] }; }), /error status 401/);
  assert.throws(broken(ops => { ops[0].responses = { '200': 'import("x")' }; }), /type/);
  assert.throws(broken(ops => { ops[0].description = ''; }), /description/);
});

test('every route has a conformance case or a reason in uncovered.json', () => {
  const routeLiteral = (key: string) => suiteText.includes("'" + key + "'");
  const missing = generated.operations.filter(key => !routeLiteral(key) && !(key in uncovered.routes));
  assert.deepEqual(missing, [], 'add a case to packages/kernel-conformance/test or a reason to uncovered.json');
  const stale = Object.keys(uncovered.routes).filter(key => !generated.operations.includes(key) || routeLiteral(key));
  assert.deepEqual(stale, [], 'uncovered.json lists routes that are covered or do not exist');
  for (const [key, reason] of Object.entries({ ...uncovered.routes, ...uncovered.successNotReached })) {
    assert.ok(generated.operations.includes(key), key + ' is not a route');
    assert.ok(reason.trim().length > 20, key + ' needs a written reason');
  }
});

test('every protocol message is observed by the suite or has a reason in uncovered.json', () => {
  const observed = (type: string) => suiteText.includes("waitFor('" + type + "'");
  const sent = (type: string) => suiteText.includes("send({ type: '" + type + "'");
  const missingEvents = generated.serverEvents.filter(type => !observed(type) && !(type in uncovered.serverEvents));
  assert.deepEqual(missingEvents, [], 'server events without a case or reason');
  assert.deepEqual(Object.keys(uncovered.serverEvents).filter(type => !generated.serverEvents.includes(type) || observed(type)), [], 'stale uncovered server events');
  const missingClient = generated.clientMessages.filter(type => !sent(type) && !(type in uncovered.clientMessages));
  assert.deepEqual(missingClient, [], 'client messages without a case or reason');
  for (const reason of [...Object.values(uncovered.serverEvents), ...Object.values(uncovered.clientMessages)]) assert.ok(reason.trim().length > 20);
});
