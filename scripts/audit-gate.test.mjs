import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { allowlistPath, dayNumber, evaluateAudit, readJson, validateAllowlist, warnDays } from './audit-gate-lib.mjs';

const cli = fileURLToPath(new URL('./audit-gate.mjs', import.meta.url));
// Same fields as one advisory in the output of `pnpm audit --json` (pnpm 12).
const advisory = (id, severity, module_name = 'pkg') => ({
  findings: [{ version: '1.0.0', paths: ['. > ' + module_name] }], id: 1, title: 't', module_name,
  vulnerable_versions: '<2.0.0', patched_versions: '>=2.0.0', severity, cwe: [], github_advisory_id: id, url: 'u',
});
const report = (...list) => ({ advisories: Object.fromEntries(list.map((a, i) => [String(i), a])), metadata: {} });
const entry = (id, expires = '2099-01-01', severity = 'high') => ({
  id, package: 'pkg', severity, expires, reason: 'fix only in next major; tracked separately',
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
  assert.deepEqual(result.expiring, []);
});

test('audit gate honours an entry through its expiry day and fails the day after', () => {
  const list = [entry(ID_A, '2027-03-31')];
  assert.equal(evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-03-31').ok, true);
  const after = evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-04-01');
  assert.equal(after.ok, false);
  assert.match(after.failures[0], /expired on 2027-03-31/);
});

test('audit gate compares expiry as dates, not as text', () => {
  // As text, '2027-4-1' sorts after '2027-03-31'; as a date it is not even valid.
  assert.ok(Number.isNaN(dayNumber('2027-4-1')));
  assert.ok(Number.isNaN(dayNumber('2027-02-30')));
  assert.equal(dayNumber('2027-04-01') - dayNumber('2027-03-31'), 1);
  assert.equal(dayNumber('2028-01-01') - dayNumber('2027-12-31'), 1);
  const result = evaluateAudit(report(advisory(ID_A, 'high')), [entry(ID_A, '2027-4-1')], '2027-03-01');
  assert.equal(result.ok, false);
  assert.match(result.failures.join('\n'), /real YYYY-MM-DD date/);
  assert.equal(evaluateAudit(report(), [], 'yesterday').ok, false);
});

test(`audit gate warns from ${warnDays} days before an entry expires, without failing`, () => {
  const list = [entry(ID_A, '2027-03-31')];
  const early = evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-02-28');
  assert.equal(early.ok, true);
  assert.deepEqual(early.expiring, []);
  const first = evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-03-01');
  assert.equal(first.ok, true);
  assert.equal(first.expiring.length, 1);
  assert.match(first.expiring[0], /expires on 2027-03-31 \(30 days left\)/);
  const last = evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-03-31');
  assert.equal(last.ok, true);
  assert.match(last.expiring[0], /\(0 days left\)/);
  assert.deepEqual(evaluateAudit(report(advisory(ID_A, 'high')), list, '2027-04-01').expiring, []);
});

test('audit gate stops covering an advisory whose severity rose above the allowlisted one', () => {
  const result = evaluateAudit(report(advisory(ID_A, 'critical')), [entry(ID_A, '2099-01-01', 'high')], '2026-12-17');
  assert.equal(result.ok, false);
  assert.match(result.failures[0], /severity raised from high to critical/);
  // An entry written for critical still covers the advisory if it drops to high.
  assert.equal(evaluateAudit(report(advisory(ID_A, 'high')), [entry(ID_A, '2099-01-01', 'critical')], '2026-12-17').ok, true);
});

test('audit gate does not let an entry cover the same id reported for another package', () => {
  const result = evaluateAudit(report(advisory(ID_A, 'high', 'other-pkg')), [entry(ID_A)], '2026-12-17');
  assert.equal(result.ok, false);
  assert.match(result.failures[0], /is for pkg, not other-pkg/);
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

test('allowlist entries need a GHSA id, a package, a gated severity, a written reason and an expiry date', () => {
  assert.equal(validateAllowlist([{ id: 'CVE-1', package: 'x', severity: 'moderate', reason: 'short', expires: 'soon' }]).length, 4);
  assert.equal(validateAllowlist({}).length, 1);
  assert.deepEqual(validateAllowlist(readJson(allowlistPath, 'allowlist')), []);
});

test('audit gate command passes a covered report and prints the expiry warning', (t) => {
  const dir = tempDir(t);
  const file = writeJson(dir, 'audit.json', report(advisory(ID_A, 'high'), advisory(ID_B, 'low')));
  const list = writeJson(dir, 'allow.json', [entry(ID_A, '2027-03-31')]);
  const child = run([file, '--allowlist', list, '--today', '2027-03-20']);
  assert.equal(child.status, 0, child.stderr);
  assert.match(child.stdout, /^::warning title=Audit allowlist entry expiring::pkg GHSA-mrhx-c7xc-m3w5 expires on 2027-03-31 \(11 days left\)/m);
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
