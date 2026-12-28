// A member's place in the organization as other pages show it (org/memberOrg.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { ORG_GRANT_INFO, ORG_UNRESTRICTED_GRANTS } from '@agent-office/shared/org';
import { FIXTURE_ORG_DEMO as org } from '../src/org/fixture.ts';
import { grantValue, memberOrgOf, ownLimits, positionTitle, superiorName } from '../src/org/memberOrg.ts';

const read = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');
const nameOf = (id: string) => id.toUpperCase();

test('a member is shown with position, department and superior; without a row there is nothing to show', () => {
  const codex = memberOrgOf(org, 'codex')!;
  assert.equal(positionTitle(codex), '部门经理 · 前端部');
  assert.equal(superiorName(memberOrgOf(org, 'claude'), nameOf), '你', 'the top reports to the user');
  assert.equal(superiorName({ ...codex, member: { ...codex.member, reportsTo: 'claude' } }, nameOf), 'CLAUDE');
  assert.equal(superiorName({ ...codex, member: { ...codex.member, reportsTo: null } }, nameOf), null);
  assert.equal(positionTitle({ ...codex, position: null }), null);
  for (const none of [memberOrgOf(org, 'nobody'), memberOrgOf(null, 'codex'), memberOrgOf(org, null)]) {
    assert.equal(none, null);
    assert.equal(positionTitle(none), null);
  }
});

test('every permission has words for its value, and no limit reads as no limit', () => {
  for (const { key } of ORG_GRANT_INFO) assert.match(grantValue(key, ORG_UNRESTRICTED_GRANTS), /^(可以|不限|设计、实现、验证、文档|6 次（默认）|跟随通用设置)$/, key);
  const strict = { ...ORG_UNRESTRICTED_GRANTS, canWrite: false, roles: [], writeScope: ['src/ui/', 'docs/'], timeLimitSecs: 600, maxTasksPerRun: 0, maxAttempts: 2 };
  assert.deepEqual((['canWrite', 'roles', 'writeScope', 'timeLimitSecs', 'maxTasksPerRun', 'maxAttempts'] as const).map((k) => grantValue(k, strict)),
    ['不可以', '都不接', 'src/ui/、docs/', '600 秒', '0 个', '2 次']);
  const lists = (skills: string[] | null | undefined, mcpTools: string[] | null | undefined) =>
    (['skills', 'mcpTools'] as const).map((k) => grantValue(k, { ...ORG_UNRESTRICTED_GRANTS, skills, mcpTools }, undefined, nameOf));
  assert.deepEqual(lists(null, undefined), ['不限', '不限']);
  assert.deepEqual(lists([], []), ['一个都不能用', '一个都不能用']);
  assert.deepEqual(lists(['a', 'b'], ['get_repo_map']), ['只能用：A、B', '只能用：读取项目目录和代码签名（get_repo_map）']);
  assert.deepEqual(ownLimits(memberOrgOf(org, 'gemini')), ['每一轮最多接几个任务 2 个']);
  assert.deepEqual(ownLimits(memberOrgOf(org, 'codex')), []);
});

test('a field left empty shows what really holds then, with the numbers the local service uses', () => {
  const kernel = (p: string) => readFileSync(new URL(`../../../crates/kernel/src/orchestrator/${p}`, import.meta.url), 'utf8');
  const attempts = Number(/pub const MAX_ATTEMPTS: i64 = (\d+);/.exec(kernel('managed.rs'))![1]);
  const seconds = Number(/workerTimeoutSeconds"\]\.as_i64\(\)\)\.unwrap_or\((\d+)\)/.exec(kernel('worker.rs'))![1]);
  assert.equal(grantValue('maxAttempts', ORG_UNRESTRICTED_GRANTS), `${attempts} 次（默认）`);
  const shared = readFileSync(new URL('../../shared/src/model-routing.ts', import.meta.url), 'utf8');
  assert.match(shared, new RegExp(`DEFAULT_MODEL_ROUTING_POLICY[\\s\\S]*?workerTimeoutSeconds: ${seconds},`));
  const time = (timeLimitSecs: number | null, general?: number) => grantValue('timeLimitSecs', { ...ORG_UNRESTRICTED_GRANTS, timeLimitSecs }, general);
  assert.equal(time(null, seconds), `跟随通用设置：${seconds} 秒`);
  assert.equal(time(null, 0), '跟随通用设置：没有设上限');
  assert.equal(time(null), '跟随通用设置', 'not known yet: no number is made up');
  assert.equal(time(900, 600), '900 秒；通用设置更短，按 600 秒');
  for (const general of [0, 900, 1200, undefined]) assert.equal(time(900, general), '900 秒');
  assert.match(read('components/world/MemberPositionTab.tsx'), /grantValue\(key, position\.grants as OrgGrants, timeout, skillName\)/);
  assert.match(read('components/org/PositionEditor.tsx'), /maxAttempts: `默认 \$\{ORG_LIMITS\.maxAttempts\.max\}`, timeLimitSecs: '跟随通用'/);
});

test('ruling Q4, Q2, Q3: the profile says whether limits are in effect, that only the supervisor splits work, and that no position approves', () => {
  for (const file of ['components/world/MemberProfileHead.tsx', 'components/world/MemberPositionTab.tsx']) {
    assert.match(read(file), /nforced \? ORG_TEXT\.active : ORG_TEXT\.inactive/, file);
  }
  const tab = read('components/world/MemberPositionTab.tsx');
  assert.match(tab, /\{!enforced && [^\n]*ORG_TEXT\.inactiveTag/, 'each permission is marked while not in effect');
  assert.match(tab, /<p>\{ORG_TEXT\.onlyYou\}<\/p>/);
  assert.match(tab, /<p>\{ORG_TEXT\.yourSwitches\}<\/p>/);
  assert.match(tab, /<p>\{ORG_TEXT\.oneLeader\}<\/p>/);
});
