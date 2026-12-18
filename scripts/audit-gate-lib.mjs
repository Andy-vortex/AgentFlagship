// Pure helpers for scripts/audit-gate.mjs, kept apart so tests can import them
// without running the command line.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const allowlistPath = fileURLToPath(new URL('./audit-allowlist.json', import.meta.url));
const gated = new Set(['high', 'critical']);

export function todayUtc(now = new Date()) {
  return now.toISOString().slice(0, 10);
}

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

// Reads a JSON file; throws with a readable message when it is missing or not JSON.
export function readJson(file, what) {
  let text;
  try {
    text = readFileSync(file, 'utf8');
  } catch (error) {
    throw new Error(`cannot read ${what} ${file}: ${error.message}`, { cause: error });
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new Error(`${what} ${file} is not valid JSON: ${error.message}`, { cause: error });
  }
}
