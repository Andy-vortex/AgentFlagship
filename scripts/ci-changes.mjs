// The job `changes` of ci.yml: which jobs does this run need? A push to a block branch runs only those that its
// changes can touch; every other run (by hand, a pull request, a push to one of the integration branches) runs all.
// The groups of paths, and the groups that each job looks at, are in scripts/ci-changes.json. Whatever this script
// is not sure about means "all jobs": no base, no change, a path that nobody classified.
//
//   GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/<block> node scripts/ci-changes.mjs    prints it for the checkout
import { spawnSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const TABLE = JSON.parse(readFileSync(new URL('./ci-changes.json', import.meta.url), 'utf8'));

/**
 * The two lines that make a job of ci.yml wait for `changes` and ask it. If `changes` did not succeed, or said
 * nothing, the job runs. `!cancelled()` and not `always()`: a run that a newer push cancels has to stop.
 */
export const gate = job => `    needs: changes\n    if: \${{ !cancelled() && (needs.changes.result != 'success' || !contains(fromJSON(needs.changes.outputs.skip || '[]'), '${job}')) }}\n`;

export function matches(pattern, file) {
  const source = pattern.split(/(\*\*|\*)/).map(part => (part === '**' ? '.*' : part === '*' ? '[^/]*' : part.replace(/[\\^$.|?+()[\]{}]/g, '\\$&'))).join('');
  return new RegExp(`^${source}$`, 's').test(file);
}

/** The groups of a path: all that match, or `all` if none does. */
export function groupsOf(file, table = TABLE) {
  const found = Object.keys(table.groups).filter(name => table.groups[name].some(p => matches(p, file)));
  return found.length ? found : ['all'];
}

/** Why a run has to be a full one whatever was changed, or undefined. */
export function alwaysFull(event, ref, table = TABLE) {
  if (event !== 'push') return `started by ${event || 'an unknown event'}, not by a push`;
  if (!ref?.startsWith('refs/heads/')) return `${ref || 'an unknown ref'} is not a branch`;
  const branch = ref.slice('refs/heads/'.length);
  if (table.alwaysFull.includes(branch)) return `a push to ${branch}`;
}

/** `files` are the changed paths. Gives { full: why or undefined, groups: Map of group to its files, run, skip }. */
export function planFor(files, table = TABLE) {
  const groups = new Map();
  for (const file of files) for (const name of groupsOf(file, table)) groups.set(name, [...(groups.get(name) ?? []), file]);
  const full = !files.length ? 'no change against the base' : groups.has('all') ? `changes that concern every job, such as ${groups.get('all')[0]}` : undefined;
  const jobs = Object.keys(table.jobs);
  const run = jobs.filter(job => full || table.jobs[job].some(name => groups.has(name)));
  return { full, groups, run, skip: jobs.filter(job => !run.includes(job)) };
}

const git = (...args) => {
  const r = spawnSync('git', args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  return r.status === 0 ? r.stdout : undefined;
};

/** What the branch of the checkout changed since it left the formal branch; undefined if that cannot be told. */
function changedFiles(table) {
  const base = git('merge-base', `refs/remotes/origin/${table.base}`, 'HEAD')?.trim();
  // Without renames a moved file counts at its old place as well. Only trees are compared: the checkout has no blobs.
  const names = base && git('diff', '--name-only', '--no-renames', '-z', base, 'HEAD');
  return names === undefined || !base ? { base } : { base, files: names.split('\0').filter(Boolean) };
}

function main(env) {
  const jobs = Object.keys(TABLE.jobs);
  let plan = { full: alwaysFull(env.GITHUB_EVENT_NAME, env.GITHUB_REF), groups: new Map(), run: jobs, skip: [] };
  let base;
  if (!plan.full) {
    const changed = changedFiles(TABLE);
    base = changed.base;
    if (changed.files) plan = planFor(changed.files);
    else plan.full = `cannot tell what changed against ${TABLE.base}`;
  }
  const list = names => names.map(n => '`' + n + '`').join(', ') || 'none';
  const headline = plan.full ? `Full run: ${plan.full}.` : `REDUCED run: ${plan.skip.length} of ${jobs.length} kinds of jobs are skipped. It does not count for a merge.`;
  const lines = [`### ${headline}`, '', `- Base: ${base ? `\`${base}\`, where this branch left \`${TABLE.base}\`` : 'not needed or not found'}`];
  for (const [name, files] of plan.groups) lines.push(`- Group \`${name}\`: ${files.length} changed, such as ${list(files.slice(0, 5))}`);
  lines.push(`- Run: ${list(plan.run)}`, `- Skipped: ${list(plan.skip)}`, '- The job `macos` is not part of this: it runs only when CI is started by hand.', '');
  console.log(lines.join('\n'));
  if (plan.skip.length) console.log(`::notice title=Reduced run::${headline} Skipped: ${plan.skip.join(', ')}`);
  if (env.GITHUB_STEP_SUMMARY) appendFileSync(env.GITHUB_STEP_SUMMARY, lines.join('\n') + '\n');
  if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `skip=${JSON.stringify(plan.skip)}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.env);
