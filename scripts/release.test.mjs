import test from 'node:test';
import {readFileSync} from 'node:fs';
import {verifyVersion} from './verify-version.mjs';
import assert from 'node:assert/strict';
import {checkAssets, checkRefs, checkCI, checkRuns, checkPairs, checkLinks} from './release.mjs';

const commit = 'a'.repeat(40), tag = 'v1.6.3';
const name = 'AgentFlagship-1.6.3-arm64.dmg';
const hashes = {[name]: 'a'.repeat(64), SHA256SUMS: 'b'.repeat(64)};
const assets = Object.entries(hashes).map(([name, h]) => ({name, state:'uploaded', digest:'sha256:' + h}));
const sample = {tag_name: tag, draft:true, prerelease:false, assets};

test('草稿资产必须完整、无重复、版本和两个摘要都正确', () => {
  checkAssets(sample,tag,true,hashes);
  for (const overrides of [{draft:false},{tag_name:'v1.2.0'},{prerelease:true},{assets:assets.slice(1)},
    {assets:[...assets,assets[0]]},{assets:[assets[0],{...assets[1],digest:'sha256:bad'}]},
    {assets:[{...assets[0],state:'new'},assets[1]]}]) {
    assert.throws(() => checkAssets({...sample,...overrides},tag,true,hashes));
  }
});

test('拒绝 main 漂移、无标签和错指的附注标签', () => {
  const main = commit+'\trefs/heads/main', ref = commit+'\trefs/tags/'+tag+'^{}';
  checkRefs(main+'\n'+ref,commit,tag);
  for (const bad of [main,ref,main+'\n0'+ref,'0'+main+'\n'+ref]) assert.throws(() => checkRefs(bad,commit,tag));
});

test('必须是同一提交的 main push CI 验证完成', () => {
  const data = {head_sha:commit,head_branch:'main',event:'push',status:'completed',conclusion:'success'};
  checkCI(data,commit);
  for (const overrides of [{head_sha:'b'.repeat(40)},{status:'queued'},{conclusion:'cancelled'},{event:'pull_request'}]) {
    assert.throws(() => checkCI({...data,...overrides},commit));
  }
});

// What GitHub answers, by the start of the path. The run by hand is green, and so is its job macos, unless told otherwise.
function github({ push = {}, manual = [{}], macos = {} } = {}) {
  const asked = [];
  const run = {id:7, head_sha:commit, status:'completed', conclusion:'success'};
  const get = path => {
    asked.push(path);
    if (path.includes('event=push')) return {workflow_runs:[{...run,id:1,event:'push',head_branch:'main',...push}]};
    if (path.includes('event=workflow_dispatch')) return {workflow_runs:manual.map(m => ({...run,event:'workflow_dispatch',head_branch:'integration/next',...m}))};
    const id = /^actions\/runs\/(\d+)\/jobs/.exec(path)[1];
    const own = macos[id] ?? macos;
    return {jobs:[{name:'verify (ubuntu-24.04)',status:'completed',conclusion:'success'},
      ...(own === 'none' ? [] : [{name:'macos (self-hosted)',status:'completed',conclusion:'success',...own}])]};
  };
  return {get, asked};
}

test('发布前同一提交必须有一轮手动触发、macOS 任务跑到并通过的 CI', () => {
  const ok = github();
  checkRuns(ok.get, commit);
  assert.equal(ok.asked.length, 3);
  for (const path of ok.asked.slice(0, 2)) assert.ok(path.includes('head_sha=' + commit), path);
  // Any machine, any branch; and an older green run counts beside a red one.
  checkRuns(github({macos:{name:'macos (macos-15-intel)'}}).get, commit);
  checkRuns(github({manual:[{id:9,conclusion:'failure'},{id:8}]}).get, commit);
  checkRuns(github({manual:[{id:9},{id:8}], macos:{9:{conclusion:'skipped'}}}).get, commit);

  const refused = [
    ['没有手动轮', {manual:[]}, /没有手动触发的 CI/],
    ['手动轮红', {manual:[{conclusion:'failure'}]}, /运行 7 的结果是 failure/],
    ['手动轮被取消', {manual:[{conclusion:'cancelled'}]}, /运行 7 的结果是 cancelled/],
    ['手动轮还在跑', {manual:[{status:'in_progress',conclusion:null}]}, /运行 7 的结果是 in_progress/],
    ['手动轮是别的提交', {manual:[{head_sha:'b'.repeat(40)}]}, /没有手动触发的 CI/],
    ['不是手动触发', {manual:[{event:'push'}]}, /没有手动触发的 CI/],
    ['macos 被略过', {macos:{name:'macos (none)',conclusion:'skipped'}}, /运行 7 的 macOS 任务结果是 skipped/],
    ['macos 红', {macos:{conclusion:'failure'}}, /macOS 任务结果是 failure/],
    ['macos 没跑完', {macos:{status:'queued',conclusion:null}}, /macOS 任务结果是 queued/],
    ['没有 macos 任务', {macos:'none'}, /macOS 任务不存在/],
  ];
  for (const [name, answers, reason] of refused) {
    assert.throws(() => checkRuns(github(answers).get, commit), e => {
      assert.match(e.message, reason, name);
      assert.match(e.message, /^缺少 macOS 验证：提交 a{40} .*gh workflow run ci\.yml --ref <[^>]+> -f macos=self-hosted/, name);
      return true;
    }, name);
  }
  // The push to main is still needed.
  assert.throws(() => checkRuns(github({push:{conclusion:'failure'}}).get, commit));
});

test('草稿、公开和复验之前都查这两轮', () => {
  const source = readFileSync(new URL('./release.mjs', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
  // 没有任何开关能跳过检查：脚本不读环境变量，两项检查都无条件执行。
  assert.doesNotMatch(source, /\benv\b/);
  assert.match(source, /export function checkRuns\(get, commit\) \{\n {2}const runs = .+\n {2}checkCI\(.+\n {2}checkMac\(.+\n\}\n/);
  assert.match(source, /const verifyRemote = \(\) => \{\n(?: {4}.+\n)*? {4}checkRuns\(api, commit\);\n {2}\};\n {2}verifyRemote\(\);\n/);
  assert.match(source, /if \(mode === 'draft'\) return;\n {4}verifyRemote\(\);\n {4}console\.log\(release\('edit'/);
  assert.match(source, /^const api = path => JSON\.parse\(gh\('api', 'repos\/' \+ repo \+ '\/' \+ path\)\);$/m);
});

test('一标签一公开 Release，草稿不算', () => {
  checkPairs([tag],[{...sample,draft:false}]);
  assert.throws(() => checkPairs([tag],[sample]));
  assert.throws(() => checkPairs([],[{...sample,draft:false}]));
});

test('README 必须同时指向固定版本 DMG 和 SHA256SUMS', () => {
  const text = Object.keys(hashes).map(n => '[asset](https://github.com/19871017/AgentFlagship/releases/download/'+tag+'/'+n+')').join(' ');
  checkLinks(text,'1.6.3');
  assert.throws(() => checkLinks(text,'1.6.4'));
  assert.throws(() => checkLinks(text.replace('SHA256SUMS','other'),'1.6.3'));
});

test('v2.0.0: final release notes use the same assets as the stable packages', () => {
  const { version, channel } = verifyVersion();
  assert.equal(version, '2.0.0');
  assert.equal(channel, 'stable');
  const notes = readFileSync(new URL('../docs/releases/v' + version + '.md', import.meta.url), 'utf8');
  checkLinks(notes, version);
  assert.doesNotMatch(notes, /暂停发布|尚未发布|not yet released|release candidate/i);
  assert.match(notes, /最终开源版/);
  assert.match(notes, /final open-source release/i);
});

test('readme: reject a stale or unreleased direct link even alongside a matching pair', () => {
  const pair = Object.keys(hashes).map(n => '[asset](https://github.com/19871017/AgentFlagship/releases/download/'+tag+'/'+n+')').join(' ');
  assert.throws(()=>checkLinks(pair+' '+pair.replaceAll('1.6.3','2.0.0'),'1.6.3'));
});
