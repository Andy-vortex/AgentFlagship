// Dependency audit gate. Reads the JSON output of `pnpm audit --json` and fails when
// a high or critical advisory is not in audit-allowlist.json, or when an allowlist
// entry has passed its expiry date. Lower severities are listed but do not fail.
//
//   pnpm audit --json > audit.json
//   node scripts/audit-gate.mjs audit.json
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const allowlistPath = fileURLToPath(new URL('./audit-allowlist.json', import.meta.url));
const gated = new Set(['high', 'critical']);

export function validateAllowlist(entries) {
  const problems = [];
  if (!Array.isArray(entries)) return ['allowlist must be a JSON array'];
  for (const [i, entry] of entries.entries()) {
    const where = `allowlist entry ${i + 1}`;
    if (!/^GHSA(-[23456789cfghjmpqrvwx]{4}){3}$/.test(entry?.id ?? '')) problems.push(`${where}: id must be a GHSA id`);
    if (typeof entry?.package !== 'string' || !entry.package) problems.push(`${where}: package is required`);
    if (typeof entry?.reason !== 'string' || entry.reason.trim().length < 20) problems.push(`${where}: a written reason is required`);
    if (!/^\d{4}-\d{2}-\d{2}$/.test(entry?.expires ?? '') || Number.isNaN(Date.parse(entry.expires))) {
      problems.push(`${where}: expires must be a YYYY-MM-DD date`);
    }
  }
  return problems;
}

export function evaluateAudit(report, allowlist, today) {
  if (!report || typeof report.advisories !== 'object' || report.advisories === null) {
    return { ok: false, failures: ['audit output has no advisories section (registry error?)'], known: [], other: [], stale: [] };
  }
  const failures = validateAllowlist(allowlist);
  const entries = Array.isArray(allowlist) ? allowlist : [];
  const byId = new Map(entries.map((e) => [e.id, e]));
  const seen = new Set();
  const known = [];
  const other = [];
  for (const advisory of Object.values(report.advisories)) {
    const id = advisory.github_advisory_id;
    const label = `${advisory.severity} ${advisory.module_name} ${id}: ${advisory.title}`;
    seen.add(id);
    if (!gated.has(advisory.severity)) {
      other.push(label);
      continue;
    }
    const entry = byId.get(id);
    if (!entry) failures.push(`new ${label}`);
    else if (entry.expires < today) failures.push(`allowlist entry expired on ${entry.expires}: ${label}`);
    else known.push(`${label} (allowed until ${entry.expires})`);
  }
  const stale = entries.filter((e) => !seen.has(e.id)).map((e) => `${e.package} ${e.id}`);
  return { ok: failures.length === 0, failures, known, other, stale };
}

function main() {
  const file = process.argv[2];
  if (!file) {
    console.error('usage: node scripts/audit-gate.mjs <pnpm-audit.json>');
    process.exit(2);
  }
  let report;
  try {
    report = JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    console.error(`audit gate: cannot read ${file}: ${error.message}`);
    process.exit(1);
  }
  const allowlist = JSON.parse(readFileSync(allowlistPath, 'utf8'));
  const today = new Date().toISOString().slice(0, 10);
  const result = evaluateAudit(report, allowlist, today);
  for (const line of result.known) console.log(`known (allowlisted): ${line}`);
  for (const line of result.other) console.log(`below gate: ${line}`);
  for (const line of result.stale) console.log(`allowlist entry no longer reported, remove it: ${line}`);
  for (const line of result.failures) console.error(`FAIL: ${line}`);
  if (!result.ok) process.exit(1);
  console.log('audit gate: ok, no new high or critical advisories.');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
