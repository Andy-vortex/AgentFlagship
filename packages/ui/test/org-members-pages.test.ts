// Block R14: positions on the pages that name members, and how a limit's refusal reads (org/refusal.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OrgSnapshot } from '@agent-office/shared';
import { ORG_GRANT_INFO } from '@agent-office/shared/org';
import { ERROR_COPY, describeFailure, kernelHttpError } from '../src/api/errors.ts';
import { GRANT_TEXT, ORG_TEXT, orgText } from '../src/components/org/orgText.ts';
import { cleanName, draftOf, problemsOf, requestOf } from '../src/components/org/orgDraft.ts';
import { addDepartment, departmentProblem } from '../src/components/org/orgTree.ts';
import { FIXTURE_ORG_DEMO } from '../src/org/fixture.ts';
import { memberOrgOf, memberRefText } from '../src/org/memberOrg.ts';
import { assignmentRefusalText, orgAlerts, orgButtonState, supervisorRefusal } from '../src/org/refusal.ts';

const on: OrgSnapshot = { ...FIXTURE_ORG_DEMO, enforced: true };
const off: OrgSnapshot = { ...FIXTURE_ORG_DEMO, enforced: false };
const read = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');

test('ruling Q4: while the restrictions are not in effect nobody is kept from leading and nothing is reported', () => {
  assert.equal(memberOrgOf(on, 'gemini')!.position!.grants.canSupervise, false, 'the stand-in staff may not lead');
  for (const m of off.members) assert.equal(supervisorRefusal(off, m.agentId), null, m.agentId);
  const error = { code: 'NO_REVIEWER_PATH', severity: 'error', message: '没人能复核' } as const;
  const warn = { code: 'UNKNOWN_MEMBER', severity: 'warn', message: '有人不在了' } as const;
  assert.deepEqual(orgAlerts({ enforced: false, diagnostics: [error, warn] }), []);
  assert.deepEqual(orgAlerts({ enforced: true, diagnostics: [error, warn] }), [error]);
  assert.deepEqual([supervisorRefusal(null, 'x'), orgAlerts(null)], [null, []]);
});

test('ruling Q9: a refusal names the position, the limit, its value, and where it is changed', () => {
  assert.equal(supervisorRefusal(on, 'gemini'), '「员工」这个职位不能当主控。要让他带队，在“设置 → 团队 → 组织架构”里改。');
  assert.equal(supervisorRefusal(on, 'claude'), null);
  assert.equal(supervisorRefusal(on, 'without-a-position'), null, 'no position, no restriction');
  for (const { key, code } of ORG_GRANT_INFO) {
    const text = assignmentRefusalText({ rule: code, positionId: 'pos.staff', message: ' ' }, on);
    assert.ok(text.includes('「员工」') && text.includes(GRANT_TEXT[key].label) && text.includes('设置 → 团队 → 组织架构'), text);
    assert.doesNotMatch(text, /拦下：可以/, 'no 「stopped: may」');
  }
  assert.match(assignmentRefusalText({ rule: 'G1', positionId: null, message: '' }, on), /主控只能把活派给自己的下属.*设置 → 团队 → 组织架构/);
  assert.match(assignmentRefusalText({ rule: 'G2', positionId: null, message: '' }, on), /复核人的职级.*设置 → 团队 → 组织架构/);
  assert.equal(assignmentRefusalText({ rule: 'P3', positionId: 'pos.gone', message: '' }, on), '职位限制不让这样派。要放开，在“设置 → 团队 → 组织架构”里改。', 'a position deleted since');
  // The service's own sentence is shown as it is, whatever the page thinks the position allows.
  const own = '「员工」不接「文档」类的任务，这项任务没有派出去。可以在“设置 → 团队 → 组织架构”里改。';
  for (const rule of ['P2', 'G1', 'G2'] as const) assert.equal(assignmentRefusalText({ rule, positionId: 'pos.staff', message: own }, on), own, rule);
  for (const code of ['SUPERVISOR_NOT_PERMITTED', 'ORG_ASSIGNMENT_REFUSED']) {
    assert.match(ERROR_COPY[code].hint!, /设置 → 团队 → 组织架构/, code);
    const shown = describeFailure('updateSession', kernelHttpError(409, { error: '「员工」不能当主控', code }, '/x'));
    assert.match(JSON.stringify(shown), /「员工」不能当主控/, 'the service says which limit');
  }
});

test('a bare id gets the given name and the title in brackets', () => {
  assert.equal(memberRefText('codex', '小柯', memberOrgOf(on, 'codex')), 'codex（小柯，部门经理 · 前端部）');
  assert.equal(memberRefText('codex', 'Codex', memberOrgOf(on, 'codex')), 'codex（部门经理 · 前端部）');
  assert.equal(memberRefText('codex', 'Codex', null), 'codex');
});

test('names that only differ in how a character is spelled are one name (R2 review, note 1)', () => {
  const composed = 'Caf\u00e9'; // é as one character
  const decomposed = 'Cafe\u0301 '; // e + accent, and a space
  assert.equal(cleanName(decomposed), composed);
  const draft = draftOf(off);
  const two = { ...draft, positions: draft.positions.map((p, i) => (i < 2 ? { ...p, name: [composed, decomposed][i] } : p)) };
  assert.equal(problemsOf(two).filter((p) => p.field === 'name').length, 2, 'both are marked as the same name');
  assert.equal(requestOf(two, false).positions[1].name, composed);
  const more = addDepartment(draft, 'dept_00000000000000aa', decomposed);
  assert.equal(more.departments.at(-1)!.name, composed);
  assert.equal(departmentProblem(more, composed), '已经有这个部门了');
  // Also when the stored one came from somewhere that did not clean it.
  const stored = { ...draft, departments: [{ id: 'dept_00000000000000ab', name: decomposed, sortOrder: 0 }] };
  assert.equal(departmentProblem(stored, composed), '已经有这个部门了');
  assert.equal(departmentProblem(more, decomposed), '已经有这个部门了');
  // Counted as people see it: 12 letters with accents are 12 characters, not 24.
  assert.equal(problemsOf({ ...draft, positions: draft.positions.map((p, i) => (i ? p : { ...p, name: 'e\u0301'.repeat(12) })) }).filter((p) => p.field === 'name').length, 0);
});

test('every page that names members shows the title; greying out goes through supervisorRefusal only', () => {
  for (const file of ['components/OfficeDirectoryView.tsx', 'components/SupervisorPicker.tsx', 'components/PlanMember.tsx']) assert.match(read(file), /<MemberTitle agentId=/, file);
  for (const file of ['components/DispatchAdvice.tsx', 'components/TeamTemplates.tsx']) assert.match(read(file), /useMemberRefText\(\)/, file);
  assert.match(read('components/CommandPaletteModal.tsx'), /positionTitle\(orgOf\(agent\.id\)\)/);
  assert.match(read('components/TopBar.tsx'), /<OrgButton \/>/);
  for (const file of ['components/OfficeDirectoryView.tsx', 'components/SupervisorPicker.tsx', 'components/CommandPaletteModal.tsx', 'components/PlanMember.tsx', 'components/DispatchAdvice.tsx']) {
    assert.doesNotMatch(read(file), /canSupervise|\.grants\b/, `${file} decides for itself what a position allows`);
  }
});

test('rulings Q2, Q8: the words next to the titles promise nothing a position does not do', () => {
  assert.match(read('components/SupervisorPicker.tsx'), /拆任务的只有带队这一位，经理不会自己再往下拆/);
  assert.match(read('components/SupervisorPicker.tsx'), /\{orgText\(org\.enforced\)\.leading\}/);
  assert.match(read('components/OfficeDirectoryView.tsx'), /\{orgText\(org\.enforced\)\.roster\}/);
  assert.match(read('components/CommandPaletteModal.tsx'), /subtitle: `安排职位和职责 · \$\{orgText\(org\.enforced\)\.state\}`/);
  assert.match(read('components/org/OrgButton.tsx'), /= orgButtonState\(org\);/);
  const none = { diagnostics: [] };
  const error = { code: 'NO_REVIEWER_PATH', severity: 'error', message: '没人能复核' } as const;
  assert.equal(orgButtonState({ enforced: false, diagnostics: [error] }), ORG_TEXT.inactive);
  assert.equal(orgButtonState({ enforced: true, ...none }), ORG_TEXT.active);
  assert.equal(orgButtonState({ enforced: true, diagnostics: [error] }), '1 处要处理：没人能复核');
  assert.match(orgText(false).roster, /未生效.*派工照旧/);
  assert.match(orgText(false).leading, /未生效，谁都可以带队/);
  for (const text of [orgText(true).roster, orgText(true).leading]) assert.equal(text, ORG_TEXT.active);
  assert.match(read('components/TeamTemplates.tsx'), /不带职位：导入或导出模板都不会改动组织架构/);
  assert.match(ORG_TEXT.inactive, /未生效/);
  // Exporting sends the template itself; no organization data goes into it.
  assert.doesNotMatch(read('components/TeamTemplates.tsx'), /positionId|useOrgStore|departmentId/);
});
