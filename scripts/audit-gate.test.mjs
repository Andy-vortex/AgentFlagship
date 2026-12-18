import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { allowlistPath, evaluateAudit, readJson, validateAllowlist } from './audit-gate-lib.mjs';

const cli = fileURLToPath(new URL('./audit-gate.mjs', import.meta.url));
// Same fields as one advisory in the output of `pnpm audit --json` (pnpm 12).
const advisory = (id, severity, module_name = 'pkg') => ({
  findings: [{ version: '1.0.0', paths: ['. > ' + module_name] }], id: 1, title: 't', module_name,
  vulnerable_versions: '<2.0.0', patched_versions: '>=2.0.0', severity, cwe: [], github_advisory_id: id, url: 'u',
});
const report = (...list) => ({ advisories: Object.fromEntries(list.map((a, i) => [String(i), a])), metadata: {} });
const entry = (id, expires = '2099-01-01') => ({
  id, package: 'pkg', severity: 'high', expires, reason: 'fix only in next major; tracked separately',
});
const ID_A = 'GHSA-mrhx-c7xc-m3w5';
const ID_B = 'GHSA-c6wh-w8c3-cv3g';

function tempDir(t) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'audit-gate-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function writeJson(dir, name, value) {
  const file = path.join(dir, name);
  writeFileSync(file, typeof value === 'string' ? value : JSON.stringify(value));
  return file;
}

function run(args, options = {}) {
  return spawnSync(process.execPath, [cli, ...args], { encoding: 'utf8', windowsHide: true, timeout: 30_000, ...options });
}

test('audit gate fails on a new high or critical advisory', () => {
  const result = evaluateAudit(report(advisory(ID_A, 'critical')), [], '2026-12-17');
  assert.equal(result.ok, false);
  assert.match(result.failures[0], /^new critical/);
});

test('audit gate passes allowlisted advisories and lists lower severities without failing', () => {
  const result = evaluateAudit(report(advisory(ID_A, 'high'), advisory(ID_B, 'moderate')), [entry(ID_A)], '2026-12-17');
  assert.equal(result.ok, true);
  assert.equal(result.known.length, 1);
  assert.equal(result.other.length, 1);
});

test('audit gate fails once an allowlist entry has expired', () => {
  const result = evaluateAudit(report(advisory(ID_A, 'high')), [entry(ID_A, '2026-12-01')], '2026-12-17');
  assert.equal(result.ok, false);
  assert.match(result.failures[0], /expired/);
});

test('audit gate reports allowlist entries that are no longer needed', () => {
  const result = evaluateAudit(report(), [entry(ID_A)], '2026-12-17');
  assert.equal(result.ok, true);
  assert.deepEqual(result.stale, ['pkg ' + ID_A]);
});

test('audit gate fails when the audit output is not a report', () => {
  assert.equal(evaluateAudit({ error: { code: 'ERR' } }, [], '2026-12-17').ok, false);
  assert.equal(evaluateAudit(null, [], '2026-12-17').ok, false);
});

test('allowlist entries need a GHSA id, a written reason and an expiry date', () => {
  assert.equal(validateAllowlist([{ id: 'CVE-1', package: 'x', reason: 'short', expires: 'soon' }]).length, 3);
  assert.deepEqual(validateAllowlist(readJson(allowlistPath, 'allowlist')), []);
});

test('audit gate command passes a covered report', (t) => {
  const dir = tempDir(t);
  const file = writeJson(dir, 'audit.json', report(advisory(ID_A, 'high'), advisory(ID_B, 'low')));
  const list = writeJson(dir, 'allow.json', [entry(ID_A)]);
  const child = run([file, '--allowlist', list]);
  assert.equal(child.status, 0, child.stderr);
  assert.match(child.stdout, /audit gate: ok/);
});

test('audit gate command fails on an uncovered advisory', (t) => {
  const dir = tempDir(t);
  const file = writeJson(dir, 'audit.json', report(advisory(ID_A, 'high')));
  const list = writeJson(dir, 'allow.json', []);
  const child = run([file, '--allowlist', list]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /FAIL: new high/);
});

test('audit gate command fails when the report cannot be read', (t) => {
  const child = run([path.join(tempDir(t), 'missing.json')]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /cannot read audit report/);
});

test('audit gate command fails when the report is not JSON', (t) => {
  const child = run([writeJson(tempDir(t), 'audit.json', 'ERR_PNPM_AUDIT_BAD_RESPONSE')]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /audit report .* is not valid JSON/);
});

test('audit gate command fails when the report is JSON but not an audit report', (t) => {
  const child = run([writeJson(tempDir(t), 'audit.json', { error: { code: 'ERR_PNPM_AUDIT_BAD_RESPONSE' } })]);
  assert.equal(child.status, 1, child.stderr);
  assert.match(child.stderr, /no advisories section/);
});

test('audit gate command fails when the allowlist cannot be read or parsed', (t) => {
  const dir = tempDir(t);
  const file = writeJson(dir, 'audit.json', report());
  const missing = run([file, '--allowlist', path.join(dir, 'missing.json')]);
  assert.equal(missing.status, 1, missing.stderr);
  assert.match(missing.stderr, /cannot read allowlist/);
  const broken = run([file, '--allowlist', writeJson(dir, 'allow.json', '[{')]);
  assert.equal(broken.status, 1, broken.stderr);
  assert.match(broken.stderr, /allowlist .* is not valid JSON/);
});

test('audit gate command needs the report argument', () => {
  const child = run([]);
  assert.equal(child.status, 2, child.stderr);
  assert.match(child.stderr, /usage/);
});

test('audit gate command runs however its path is written', (t) => {
  const dir = tempDir(t);
  const missing = path.join(dir, 'missing.json');
  const root = path.dirname(path.dirname(cli));
  const expectFailure = (script, options) => {
    const child = spawnSync(process.execPath, [script, missing], { encoding: 'utf8', windowsHide: true, timeout: 30_000, ...options });
    assert.equal(child.status, 1, `${script}: ${child.stderr}`);
    assert.match(child.stderr, /cannot read audit report/);
  };
  expectFailure(path.relative(root, cli), { cwd: root });
  // Through a directory link (a junction on Windows) the path differs from the module's
  // real path; the gate must still run instead of exiting 0 without checking anything.
  const link = path.join(dir, 'scripts-link');
  symlinkSync(path.dirname(cli), link, process.platform === 'win32' ? 'junction' : 'dir');
  try {
    expectFailure(path.join(link, path.basename(cli)));
  } finally {
    unlinkSync(link);
  }
});
