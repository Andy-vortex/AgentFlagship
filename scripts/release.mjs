import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyVersion } from './verify-version.mjs';

const repo = '19871017/AgentFlagship';
const root = resolve(import.meta.dirname, '..');
const run = (tool, ...args) => execFileSync(tool, args, { cwd: root, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 }).trim();
const git = (...args) => run('git', ...args);
const gh = (...args) => run('gh', ...args);
const api = path => JSON.parse(gh('api', 'repos/' + repo + '/' + path));
const sha = data => createHash('sha256').update(data).digest('hex');
const fileName = v => 'AgentFlagship-' + v + '-arm64.dmg';

export function checkLinks(text, version) {
  const prefix = 'https://github.com/' + repo + '/releases/download/v' + version + '/';
  const links = Array.from(text.matchAll(/\]\((https:\/\/github\.com\/19871017\/AgentFlagship\/releases\/download\/[^)]+)\)/g), m => m[1]);
  const expected = [prefix + fileName(version), prefix + 'SHA256SUMS'];
  assert.deepEqual([...new Set(links)].sort(), expected.sort(), 'README 下载链接与正式版不一致');
}

export function checkAssets(data, tag, draft, hashes) {
  assert.equal(data.tag_name, tag);
  assert.equal(data.draft, draft);
  assert.equal(data.prerelease, false);
  assert.deepEqual(data.assets.map(a => a.name).sort(), Object.keys(hashes).sort());
  for (const file of data.assets) {
    assert.equal(file.state, 'uploaded');
    assert.equal(file.digest, 'sha256:' + hashes[file.name], '远端摘要错误：' + file.name);
  }
}

export function checkRefs(refs, commit, tag) {
  const entries = Object.fromEntries(refs.split('\n').map(line => line.split('\t').reverse()));
  assert.match(commit, /^[a-f0-9]{40}$/);
  assert.equal(entries['refs/heads/main'], commit, '远端 main 已变化');
  assert.equal(entries['refs/tags/' + tag + '^{}'], commit, '远端附注标签不符');
}

export function checkCI(data, commit) {
  assert.equal(data.head_sha, commit);
  assert.equal(data.head_branch, 'main');
  assert.equal(data.event, 'push');
  assert.equal(data.conclusion, 'success');
  assert.equal(data.status, 'completed');
}

/**
 * A push asks for no Mac, so its green CI says nothing about macOS. The same commit must also have a run started
 * by hand that is green and whose job `macos` passed, on any machine. `jobsOf(id)` gives the jobs of a run.
 */
export function checkMac(data, commit, jobsOf) {
  const found = data.workflow_runs.filter(r => r.event === 'workflow_dispatch' && r.head_sha === commit);
  const why = [];
  for (const r of found) {
    const state = x => (x.status === 'completed' ? x.conclusion : x.status);
    if (state(r) !== 'success') {
      why.push('运行 ' + r.id + ' 的结果是 ' + state(r));
      continue;
    }
    const macs = jobsOf(r.id).jobs.filter(j => /^macos \(/.test(j.name));
    if (macs.length === 1 && state(macs[0]) === 'success') return r.id;
    why.push('运行 ' + r.id + ' 的 macOS 任务' + (macs.length ? '结果是 ' + macs.map(state).join('、') : '不存在'));
  }
  assert.fail('缺少 macOS 验证：提交 ' + commit + (why.length ? ' 的手动 CI 都不算数（' + why.join('；') + '）' : ' 没有手动触发的 CI')
    + '。补法：gh workflow run ci.yml --ref <指向这个提交的分支> -f macos=self-hosted，等它全部通过后再试');
}

/** Both runs that a release needs of its commit: the push to main, and the one by hand with macOS. */
export function checkRuns(get, commit) {
  const runs = 'actions/workflows/ci.yml/runs?head_sha=' + commit;
  checkCI(get(runs + '&event=push&branch=main').workflow_runs[0], commit);
  checkMac(get(runs + '&event=workflow_dispatch&per_page=100'), commit, id => get('actions/runs/' + id + '/jobs?per_page=100'));
}

export function checkPairs(tags, releases) {
  const published = releases.filter(r => !r.draft).map(r => r.tag_name).sort();
  assert.deepEqual(published, [...tags].sort(), '远端标签与公开 Release 不一致');
}

async function main(mode) {
  const {version, channel} = verifyVersion(root);
  assert.equal(channel, 'stable');
  const tag = 'v' + version;
  const file = fileName(version);
  for (const name of ['README.md', 'README.en.md']) {
    const text = readFileSync(join(root, name), 'utf8');
    assert.ok(text.startsWith('# AgentFlagship · v' + version + ' '), name + ' 标题版本不一致');
    assert.ok(text.includes('](./docs/releases/' + tag + '.md)'), name + ' 版本说明不一致');
    checkLinks(text, version);
  }
  if (mode === 'check') return;
  if (mode === 'audit') {
    const list = endpoint => JSON.parse(gh('api', '--paginate', '--slurp', 'repos/' + repo + '/' + endpoint + '?per_page=100')).flat();
    const tags = list('tags').map(t => t.name);
    checkPairs(tags, list('releases'));
    console.log('Published releases match all tags:', tags.length);
    return;
  }
  assert.ok(['prepare','draft','publish','verify'].includes(mode), '使用 check / prepare / draft / publish / verify / audit');
  assert.equal(process.platform + '-' + process.arch, 'darwin-arm64');
  assert.equal(git('status','--porcelain'), '', '工作树必须干净');
  const commit = git('rev-parse', 'HEAD');
  const output = join(root, 'packages/desktop/release');
  const image = join(output, file);
  const sums = join(output, 'SHA256SUMS');
  const {verifyChecksum, verifyImage} = await import('../packages/desktop/scripts/package-mac.mjs');
  const line = await verifyChecksum(image);
  if (mode === 'prepare') {
    await verifyImage(image, version, undefined, git('rev-parse', '--short', 'HEAD'));
    writeFileSync(sums, line);
    console.log('Local image verified:', commit, line.trim());
    return;
  }
  assert.equal(readFileSync(sums, 'utf8'), line);
  const hashes = {[file]: line.slice(0,64), SHA256SUMS: sha(line)};
  const notes = join(root,'docs/releases',tag + '.md');
  const verifyRemote = () => {
    const origin = git('remote','get-url','origin');
    assert.ok(['https://github.com/','git@github.com:'].some(base => [base+repo,base+repo+'.git'].includes(origin)));
    checkRefs(git('ls-remote','origin','refs/heads/main','refs/tags/'+tag+'^{}'), commit, tag);
    checkRuns(api, commit);
  };
  verifyRemote();
  const release = (...args) => gh('release', ...args, '-R', repo);
  if (mode === 'draft') {
    await verifyImage(image, version, undefined, git('rev-parse','--short','HEAD'));
    console.log(release('create', tag, '--draft','--verify-tag','--target',commit,'--title','AgentFlagship '+tag,
      '--notes-file',notes,image,sums));
  }
  if (mode !== 'verify') {
    const id = JSON.parse(release('view', tag, '--json','databaseId')).databaseId;
    const draft = api('releases/' + id);
    checkAssets(draft,tag,true,hashes);
    assert.equal(draft.body.replaceAll('\r\n','\n').trim(),readFileSync(notes,'utf8').trim());
    console.log('Draft verified', id, tag, hashes);
    if (mode === 'draft') return;
    verifyRemote();
    console.log(release('edit', tag,'--draft=false','--latest'));
  }
  const latest = api('releases/latest');
  checkAssets(latest, tag, false, hashes);
  const dir = mkdtempSync(join(tmpdir(),'agentflagship-download-'));
  try {
    release('download',tag,'--dir',dir,'--pattern',file,'--pattern','SHA256SUMS');
    for (const name of Object.keys(hashes)) assert.equal(sha(readFileSync(join(dir,name))),hashes[name]);
    console.log('Latest verified by download:',latest.html_url,commit,hashes);
  } finally { rmSync(dir,{recursive:true,force:true}); }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main(process.argv[2] ?? 'check');
