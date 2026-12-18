// Dependency audit gate. Reads the JSON output of `pnpm audit --json` and fails when
// a high or critical advisory is not covered by audit-allowlist.json: not listed, listed
// for another package, listed at a lower severity than now reported, or past its expiry
// date. Entries within 30 days of expiry are warned about without failing. Lower
// severities are listed but do not fail.
//
//   pnpm audit --json > audit.json
//   node scripts/audit-gate.mjs audit.json
//   --allowlist <file>   use another allowlist (tests)
//   --today YYYY-MM-DD   evaluate as of another day (tests)
//
// This file is only the command line: it always runs, however its path was written.
// The helpers live in audit-gate-lib.mjs.
import { allowlistPath, evaluateAudit, readJson, todayUtc } from './audit-gate-lib.mjs';

const usage = 'usage: node scripts/audit-gate.mjs <pnpm-audit.json> [--allowlist <file>] [--today YYYY-MM-DD]';

function parseArgs(argv) {
  const options = { report: undefined, allowlist: allowlistPath, today: todayUtc() };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--allowlist' && i + 1 < argv.length) options.allowlist = argv[++i];
    else if (arg === '--today' && i + 1 < argv.length) options.today = argv[++i];
    else if (!arg.startsWith('--') && options.report === undefined) options.report = arg;
    else throw new Error(`unexpected argument ${arg}`);
  }
  if (options.report === undefined) throw new Error('the audit report file is required');
  return options;
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`audit gate: ${error.message}`);
    console.error(usage);
    return 2;
  }
  let report;
  let allowlist;
  try {
    report = readJson(options.report, 'audit report');
    allowlist = readJson(options.allowlist, 'allowlist');
  } catch (error) {
    console.error(`audit gate: ${error.message}`);
    return 1;
  }
  const result = evaluateAudit(report, allowlist, options.today);
  for (const line of result.known) console.log(`known (allowlisted): ${line}`);
  for (const line of result.other) console.log(`below gate: ${line}`);
  for (const line of result.stale) console.log(`allowlist entry no longer reported, remove it: ${line}`);
  for (const line of result.expiring) {
    // The first form is a GitHub Actions annotation, shown on the run's summary page.
    console.log(`::warning title=Audit allowlist entry expiring::${line}`);
    console.log(`WARNING: allowlist entry expiring soon: ${line}`);
  }
  for (const line of result.failures) console.error(`FAIL: ${line}`);
  if (!result.ok) return 1;
  console.log('audit gate: ok, no new high or critical advisories.');
  return 0;
}

process.exitCode = main();
