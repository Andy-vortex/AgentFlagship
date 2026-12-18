// Pure helpers for scripts/audit-gate.mjs, kept apart so tests can import them
// without running the command line.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const allowlistPath = fileURLToPath(new URL('./audit-allowlist.json', import.meta.url));

// Severities that fail the gate, in rising order. Lower ones are only listed.
const severityRank = { high: 1, critical: 2 };
// How many days before an allowlist entry expires the gate starts warning about it.
export const warnDays = 30;
const dayMs = 24 * 60 * 60 * 1000;

// Parses a YYYY-MM-DD calendar date into a whole day number (days since 1970-01-01, UTC).
// Returns NaN for anything else, including dates that do not exist such as 2027-02-30.
export function dayNumber(text) {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(typeof text === 'string' ? text : '');
  if (!match) return Number.NaN;
  const [year, month, day] = match.slice(1).map(Number);
  const time = Date.UTC(year, month - 1, day);
  const date = new Date(time);
  if (date.getUTCFullYear() !== year || date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return Number.NaN;
  return time / dayMs;
}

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
    if (!Object.hasOwn(severityRank, entry?.severity ?? '')) problems.push(`${where}: severity must be high or critical`);
    if (typeof entry?.reason !== 'string' || entry.reason.trim().length < 20) problems.push(`${where}: a written reason is required`);
    if (Number.isNaN(dayNumber(entry?.expires))) problems.push(`${where}: expires must be a real YYYY-MM-DD date`);
  }
  return problems;
}

// report: parsed `pnpm audit --json`; allowlist: parsed audit-allowlist.json;
// today: YYYY-MM-DD (UTC). An entry is honoured up to and including its expiry date.
export function evaluateAudit(report, allowlist, today) {
  const empty = { known: [], other: [], stale: [], expiring: [] };
  if (!report || typeof report.advisories !== 'object' || report.advisories === null) {
    return { ok: false, failures: ['audit output has no advisories section (registry error?)'], ...empty };
  }
  const todayNumber = dayNumber(today);
  if (Number.isNaN(todayNumber)) {
    return { ok: false, failures: [`today must be a YYYY-MM-DD date, got ${today}`], ...empty };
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
    if (!Object.hasOwn(severityRank, advisory.severity)) {
      other.push(label);
      continue;
    }
    const entry = byId.get(id);
    if (!entry) {
      failures.push(`new ${label}`);
    } else if (entry.package !== advisory.module_name) {
      failures.push(`allowlist entry ${id} is for ${entry.package}, not ${advisory.module_name}: ${label}`);
    } else if (!Object.hasOwn(severityRank, entry.severity) || severityRank[advisory.severity] > severityRank[entry.severity]) {
      failures.push(`severity raised from ${entry.severity} to ${advisory.severity}, the allowlist entry no longer covers it: ${label}`);
    } else if (todayNumber > dayNumber(entry.expires)) {
      failures.push(`allowlist entry expired on ${entry.expires}: ${label}`);
    } else {
      known.push(`${label} (allowed until ${entry.expires})`);
    }
  }
  // Entries close to their expiry date, whether or not the advisory is still reported.
  const expiring = [];
  for (const entry of entries) {
    const left = dayNumber(entry?.expires) - todayNumber;
    if (left >= 0 && left <= warnDays) {
      expiring.push(`${entry.package} ${entry.id} expires on ${entry.expires} (${left} day${left === 1 ? '' : 's'} left): fix it or re-review and extend the entry`);
    }
  }
  const stale = entries.filter((e) => !seen.has(e.id)).map((e) => `${e.package} ${e.id}`);
  return { ok: failures.length === 0, failures, known, other, stale, expiring };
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
