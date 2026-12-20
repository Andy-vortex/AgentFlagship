import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { checkWorldOperations, contractDir, generate } from '../../../scripts/contract/generate.mjs';

// Guards docs/kernel-contract against drift from the kernel: the generated files must match the
// source and every registered route must be in the contract. Route and event coverage against
// uncovered.json lives in packages/kernel-conformance/test/contract-coverage.test.ts.

const generated = generate();

test('contract files are up to date with the kernel source', () => {
  const stale = Object.entries(generated.files)
    .filter(([name, text]) => {
      try { return readFileSync(path.join(contractDir, name), 'utf8') !== text; } catch { return true; }
    })
    .map(([name]) => name);
  assert.deepEqual(stale, [], 'refresh with: pnpm --filter @agent-office/kernel exec tsx ../../scripts/contract/generate.mts --write');
});

test('the contract has no member whose type gives no information, except the listed ones', () => {
  assert.deepEqual(generated.opaque, ['GET /api/workspace/tree 200.changedFiles[]']);
});

test('every route registered on the running app is in openapi.yaml', async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-drift-')));
  const home = process.env.HOME;
  const userProfile = process.env.USERPROFILE;
  process.env.HOME = root;
  process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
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
