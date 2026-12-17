import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { allowlistPath, evaluateAudit, validateAllowlist } from './audit-gate.mjs';

const advisory = (id, severity, module_name = 'pkg') => ({ github_advisory_id: id, severity, module_name, title: 't' });
const report = (...list) => ({ advisories: Object.fromEntries(list.map((a, i) => [String(i), a])) });
const entry = (id, expires = '2099-01-01') => ({
  id, package: 'pkg', severity: 'high', expires, reason: 'fix only in next major; tracked separately',
});
const ID_A = 'GHSA-mrhx-c7xc-m3w5';
const ID_B = 'GHSA-c6wh-w8c3-cv3g';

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
});

test('allowlist entries need a GHSA id, a written reason and an expiry date', () => {
  assert.equal(validateAllowlist([{ id: 'CVE-1', package: 'x', reason: 'short', expires: 'soon' }]).length, 3);
  assert.deepEqual(validateAllowlist(JSON.parse(readFileSync(allowlistPath, 'utf8'))), []);
});
