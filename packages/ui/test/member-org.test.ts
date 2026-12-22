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
  for (const { key } of ORG_GRANT_INFO) assert.match(grantValue(key, ORG_UNRESTRICTED_GRANTS), /^(可以|不限|设计、实现、验证、文档)$/, key);
  const strict = { ...ORG_UNRESTRICTED_GRANTS, canWrite: false, roles: [], writeScope: ['src/ui/', 'docs/'], timeLimitSecs: 600, maxTasksPerRun: 0, maxAttempts: 2 };
  assert.deepEqual((['canWrite', 'roles', 'writeScope', 'timeLimitSecs', 'maxTasksPerRun', 'maxAttempts'] as const).map((k) => grantValue(k, strict)),
    ['不可以', '都不接', 'src/ui/、docs/', '600 秒', '0 个', '2 次']);
  assert.deepEqual(ownLimits(memberOrgOf(org, 'gemini')), ['每一轮最多接几个任务 2 个']);
  assert.deepEqual(ownLimits(memberOrgOf(org, 'codex')), []);
});

test('ruling Q4, Q2, Q3: the profile says whether limits are in effect, that only the supervisor splits work, and that no position approves', () => {
  for (const file of ['components/world/MemberProfileHead.tsx', 'components/world/MemberPositionTab.tsx']) {
    assert.match(read(file), /nforced \? ORG_TEXT\.active : ORG_TEXT\.inactive/, file);
  }
  const tab = read('components/world/MemberPositionTab.tsx');
  assert.match(tab, /\{!enforced && [^\n]*ORG_TEXT\.inactiveTag/, 'each permission is marked while not in effect');
  assert.match(tab, /<p>\{ORG_TEXT\.onlyYou\}<\/p>/);
  assert.match(tab, /<p>\{ORG_TEXT\.oneLeader\}<\/p>/);
});
