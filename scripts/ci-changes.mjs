// The first step after the checkout in every job of ci.yml (but `macos`): does what was pushed concern this job? In
// a push to a block branch a job whose checks the changes cannot touch ends right there, green. Every other run (by
// hand, a pull request, a push to one of the integration branches) checks everything. There is no job that decides
// for the others: they would all wait for a machine twice.
// The groups of paths, and the groups that each job looks at, are in scripts/ci-changes.json. Whatever this script
// is not sure about means "check": no base, no change, a path that nobody classified, an error.
//
// Two ways to skip by mistake would get past the step below, and neither can happen. The file for the answer holds
// `skip=true` before the script starts: GitHub gives each step a new, empty file. A process left behind writes it after
// the step has looked: this script starts nothing but git, waits for it, and git does not write to that file.
//
//   node scripts/ci-changes.mjs <job>    says skip=true or skip=false, and why on the summary page
import { spawnSync } from 'node:child_process';
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const TABLE = JSON.parse(readFileSync(new URL('./ci-changes.json', import.meta.url), 'utf8'));
// Never without checks itself, so what it says about the whole run is always there, and early.
const TELLS_ALL = 'verify';

/**
 * The step as it stands in ci.yml. The job skips its checks only if the script ended well within 100 s and wrote
 * `skip=true` and a line feed, byte for byte, and nothing else. After anything else the last word is `skip=false`;
 * and without any word the later steps run as well, because they ask for `!= 'true'`.
 */
export const scopeStep = job => `      - name: Does this change concern this job?
        id: scope
        shell: bash
        run: |
          timeout 100 node scripts/ci-changes.mjs ${job} &&
            printf 'skip=true\\n' | cmp -s - "$GITHUB_OUTPUT" ||
            printf '\\nskip=false\\n' >> "$GITHUB_OUTPUT"
`;

const ASKS = "steps.scope.outputs.skip != 'true'";
/** The text without a pair of brackets around all of it, or undefined if they are not one pair. */
function inBrackets(text) {
  let depth = 0;
  for (let i = 0; i < text.length; i++) {
    depth += text[i] === '(' ? 1 : text[i] === ')' ? -1 : 0;
    if (depth === 0) return i === text.length - 1 && i > 0 ? text.slice(1, -1) : undefined;
  }
}

/** What an `if:` of a later step says besides asking the scope step: '' for nothing. Undefined if it is not one of the three forms. */
export function besides(condition) {
  if (condition === ASKS) return '';
  const [, open, rest, close] = /^(\$\{\{ )?steps\.scope\.outputs\.skip != 'true' && (\(.+\))( \}\})?$/.exec(condition) ?? [];
  const inner = rest && !open === !close ? inBrackets(rest) : undefined;
  return inner && (open ? `\${{ ${inner} }}` : inner);
}

/** ci.yml without the scope steps and what the other steps ask them: what a full run does. For the other tests of ci.yml. */
export function withoutScope(workflow) {
  let text = workflow;
  for (const job of Object.keys(TABLE.jobs)) text = text.replace(scopeStep(job), '');
  return text.replace(/^( {8}| {6}- )if: (.+)\n/gm, (line, start, condition) => {
    const own = besides(condition);
    return own === undefined || (own === '' && start.includes('-')) ? line : own && `${start}if: ${own}\n`;
  });
}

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
  if (event !== 'push') return `由 ${event || '未知事件'} 触发，不是推送`;
  if (!ref?.startsWith('refs/heads/')) return `${ref || '未知的 ref'} 不是分支`;
  const branch = ref.slice('refs/heads/'.length);
  if (table.alwaysFull.includes(branch)) return `推送到 ${branch}`;
}

/** `files` are the changed paths. Gives { full: why or undefined, groups: Map of group to its files, run, skip }. */
export function planFor(files, table = TABLE) {
  const groups = new Map();
  for (const file of files) for (const name of groupsOf(file, table)) groups.set(name, [...(groups.get(name) ?? []), file]);
  const full = !files.length ? '和基底没有差别' : groups.has('all') ? `改了和每个任务都有关的路径，例如 ${groups.get('all')[0]}` : undefined;
  const jobs = Object.keys(table.jobs);
  const run = jobs.filter(job => full || table.jobs[job].some(name => groups.has(name)));
  return { full, groups, run, skip: jobs.filter(job => !run.includes(job)) };
}

/**
 * What the pushed commit changed since its branch left the formal one; without `files` if that cannot be told.
 * The checkout has one commit and stays as it is: the history (commits and folders, no files; 2.5 MB) goes to a
 * folder of its own.
 */
function changedFiles(env, table) {
  // An empty one would fetch the default branch.
  if (!/^[0-9a-f]{40,64}$/.test(env.GITHUB_SHA ?? '')) return {};
  const dir = mkdtempSync(path.join(env.RUNNER_TEMP || tmpdir(), 'ci-changes-'));
  const git = (...args) => {
    const r = spawnSync('git', args, { cwd: dir, encoding: 'utf8', timeout: 60_000, maxBuffer: 64 * 1024 * 1024, env: { ...env, GIT_TERMINAL_PROMPT: '0' } });
    if (r.status !== 0) console.log(`git ${args.join(' ')}: ${r.error?.message ?? `exit ${r.status}`} ${r.stderr ?? ''}`);
    return r.status === 0 ? r.stdout : undefined;
  };
  try {
    const fetched = git('init', '-q', '--bare') !== undefined && git('-c', 'http.lowSpeedLimit=1000', '-c', 'http.lowSpeedTime=20',
      'fetch', '-q', '--no-tags', '--filter=blob:none', `${env.GITHUB_SERVER_URL}/${env.GITHUB_REPOSITORY}`,
      `+refs/heads/${table.base}:refs/ci/base`, `+${env.GITHUB_SHA}:refs/ci/head`) !== undefined;
    const base = fetched ? git('merge-base', 'refs/ci/base', 'refs/ci/head')?.trim() : undefined;
    // Without renames a moved file counts at its old place as well.
    const names = base && git('diff', '--name-only', '--no-renames', '-z', base, 'refs/ci/head');
    return names === undefined || !base ? {} : { base, files: names.split('\0').filter(Boolean) };
  } finally {
    try { rmSync(dir, { recursive: true, force: true, maxRetries: 3 }); } catch (e) { console.log(`left behind: ${e.message}`); }
  }
}

function main(job, env) {
  const jobs = Object.keys(TABLE.jobs);
  if (!jobs.includes(job)) throw new Error(`scripts/ci-changes.json has no job ${job}`);
  let plan = { full: alwaysFull(env.GITHUB_EVENT_NAME, env.GITHUB_REF), groups: new Map(), run: jobs, skip: [] };
  let base;
  if (!plan.full) {
    const changed = changedFiles(env, TABLE);
    base = changed.base;
    if (changed.files) plan = planFor(changed.files);
    else plan.full = `算不出相对 ${TABLE.base} 改了什么`;
  }
  const list = names => names.map(n => '`' + n + '`').join('、') || '无';
  const from = `基底 \`${base}\``;
  const run = plan.run.includes(job);
  const lines = [run ? `${job}：跑全部检查。${plan.full ? `全量：${plan.full}` : `改动碰到 ${list(TABLE.jobs[job].filter(g => plan.groups.has(g)))}；${from}`}。`
    : `**${job}：本任务这一轮没有跑检查。** 改动没有碰到 ${list(TABLE.jobs[job])}；${from}；全量结果以预备分支那一轮为准。`, ''];
  const notices = run ? [] : [`${job} 没有跑检查::改动没有碰到 ${TABLE.jobs[job].join('、')}。绿不等于通过，全量结果以预备分支那一轮为准。`];
  if (job === TELLS_ALL && env.RUNNER_OS !== 'Windows') {
    if (plan.skip.length) {
      lines.push(`### 这一轮是裁剪过的：${jobs.length} 种任务里有 ${plan.skip.length} 种没有跑检查，全绿不等于全部通过`, '', `- ${from}，本分支从 \`${TABLE.base}\` 分出来的地方`);
      notices.push(`裁剪过的一轮::没有跑检查的任务：${plan.skip.join('、')}。全绿不等于全部通过。`);
    } else lines.push('### 这一轮每种任务都跑全部检查', '');
    for (const [name, files] of plan.groups) lines.push(`- 组 \`${name}\`：改了 ${files.length} 个，例如 ${list(files.slice(0, 5))}`);
    lines.push(`- 跑检查：${list(plan.run)}`, `- 没有跑检查：${list(plan.skip)}`, '- `macos` 只在手动运行时跑，不在此列', '');
  }
  console.log(lines.join('\n'));
  for (const text of notices) console.log(`::notice title=${text}`);
  if (env.GITHUB_STEP_SUMMARY) appendFileSync(env.GITHUB_STEP_SUMMARY, lines.join('\n') + '\n');
  if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `skip=${!run}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv[2], process.env);
