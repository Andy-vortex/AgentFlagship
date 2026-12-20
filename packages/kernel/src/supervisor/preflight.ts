import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFile, mkdtemp, rm } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { join, posix, win32 } from 'node:path';
import { promisify } from 'node:util';
import type { VerificationPlan } from '@agent-office/shared';
import { npmCommand, runTrustedChecks, type RunTrustedChecksInput } from './run-review.js';

const exec = promisify(execFile);
const managers: Record<string,string> = {
  'package-lock.json':'npm', 'npm-shrinkwrap.json':'npm', 'pnpm-lock.yaml':'pnpm',
  'yarn.lock':'yarn', 'bun.lock':'bun', 'bun.lockb':'bun',
};

export async function preflight(cwd: string, base: string, sha: string, signal?: AbortSignal) {
  const plan: VerificationPlan = {sha, manager:'未知', scripts:[], locks:[], eligible:false, note:'缺少可核对的可信清单，需人工准备'};
  const git = async (...args: string[]) => (await exec('git', args, {cwd,signal,timeout:8000,maxBuffer:2**21,windowsHide:true})).stdout;
  try {
    const files = (await git('ls-tree','-z','--name-only',base)).split('\0');
    plan.locks = files.filter(f => Object.hasOwn(managers,f));
    const manifest = JSON.parse(await git('show',base+':package.json'));
    const declared = String(manifest.packageManager ?? '').split('@')[0];
    const names = new Set([...plan.locks.map(f=>managers[f]), ...(declared ? [declared] : [])]);
    plan.manager = names.size === 1 && Object.values(managers).includes([...names][0]) ? [...names][0] : '未知或冲突';
    plan.scripts = ['test','typecheck','build'].filter(k => typeof manifest.scripts?.[k] === 'string' && manifest.scripts[k].trim());
    plan.note = '仅支持单包 npm、唯一 package-lock v3，其他项目需人工准备';
    if (plan.manager !== 'npm' || plan.locks.length !== 1 || plan.locks[0] !== 'package-lock.json' ||
        manifest.workspaces || files.some(f=>['.npmrc','node_modules'].includes(f))) return plan;
    const lock = await git('show',base+':package-lock.json');
    plan.lockHash = createHash('sha256').update(lock).digest('hex');
    plan.note = '清单、锁或安装配置变化，需重新确认基线';
    if (await git('diff','--name-only',base,sha,'--','package.json',...Object.keys(managers),'.npmrc','node_modules')) return plan;
    const parsed = JSON.parse(lock);
    if (parsed.lockfileVersion !== 3 || !parsed.packages?.[''] || parsed.dependencies) return plan;
    for (const [name, entry] of Object.entries<Record<string, unknown>>(parsed.packages)) {
      if (!name) continue;
      if (!/^node_modules\/(?:@[\w.-]+\/)?[\w-][\w.-]*$/.test(name) || entry.link ||
          !/^https:\/\/registry\.npmjs\.org\//.test(String(entry.resolved)) || !/^sha512-[a-zA-Z0-9+/]{86}==$/.test(String(entry.integrity))) return plan;
    }
    plan.eligible = true;
    plan.note = '可批准离线准备，需本机 npm 已缓存锁定包';
  } catch { /* No inferred permission on missing input. */ }
  return plan;
}

/**
 * npm's own default cache directory, for runs that point HOME at a temporary directory but
 * must still find packages the user already cached: `%LOCALAPPDATA%\npm-cache` on Windows,
 * `~/.npm` elsewhere.
 */
export function defaultNpmCache(
  platform: NodeJS.Platform = process.platform, env: NodeJS.ProcessEnv = process.env, home = homedir(),
): string {
  return platform === 'win32' ? win32.join(env.LOCALAPPDATA || home, 'npm-cache') : posix.join(home, '.npm');
}

// Keep package installation and the new checks outside all existing worktrees.
export async function preparedChecks(input: RunTrustedChecksInput & {trustedBaseSha:string}, lockHash: string) {
  const {cwd, candidateSha:sha, trustedBaseSha:base, signal} = input;
  const home = await mkdtemp(join(tmpdir(),'af-prepare-'));
  const copy = join(home,'copy');
  try {
    const env = {PATH:process.env.PATH, HOME:home, USERPROFILE:home, TMPDIR:home, CI:'1',
      SYSTEMROOT:process.env.SYSTEMROOT, GIT_CONFIG_NOSYSTEM:'1', GIT_TERMINAL_PROMPT:'0',
      npm_config_cache:defaultNpmCache(), npm_config_update_notifier:'false'};
    const opts = {cwd:copy, signal, env, timeout:90000, windowsHide:true};
    await exec('git',['clone','--no-local','--no-checkout','--',cwd,copy],{...opts,cwd:home});
    await exec('git',['checkout','--detach',sha],opts);
    const plan = await preflight(copy,base,sha,signal);
    if (!plan.eligible || plan.lockHash !== lockHash) throw new Error('清单或锁已变化');
    await appendFile(join(copy,'.git/info/exclude'),'\n/node_modules/\n');
    const npm = npmCommand(['ci','--offline','--ignore-scripts','--no-audit','--no-fund','--no-workspaces']);
    await exec(npm.file,npm.args,{...opts,windowsVerbatimArguments:npm.windowsVerbatimArguments});
    return await runTrustedChecks({...input,cwd:copy});
  } finally {
    await rm(home,{recursive:true,force:true});
  }
}
